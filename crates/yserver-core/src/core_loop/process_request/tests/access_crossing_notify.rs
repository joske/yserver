//! Receive checks on crossing, focus, barrier and ConfigureNotify sites (PR 4c
//! pointer: R1–R4, C1–C5, F1–F2, B1).
//!
//! Each row drives one site through its production entry under the shared runner
//! (`access_notify_support::check_row`): the Receive trace, the frames, the pinned
//! fields, the sequence and the denial's effect. Focused tests cover what a row
//! cannot express: grab chains (core and XI2, grab and ungrab legs) with a denied
//! link, the grab owner's denial, XI2-over-core dedup, the XI1 focus and state
//! batch, keyboard re-grab, grab-mask input, cooked pointer events, and the
//! per-copy window and detail fields.

use super::{
    access_notify_support::{
        DENY, ExpectedReceive, FieldPins, NOTIFY_RECEIVER_ALLOWED as ALLOWED,
        NOTIFY_RECEIVER_DENIED as DENIED, NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row,
        by_client, check_row, dec16, dec32, enc16, enc32, receive_trace, request_opcodes,
        split_frames,
    },
    extensions::{ExtensionHook, RecordedExtensionCheck},
    *,
};
use crate::{
    access::{Decision, EventDescription, EventSubject, RequestOpcodes},
    backend::WindowHandle,
    core_loop::{
        client_io::write_or_buffer, message::InputOrigin, process_request::RequestOutcome,
    },
    host_x11::{HostPointerEvent, HostXidMap, PointerEventKind},
    resources::{COMPOSITE_OVERLAY_WINDOW, ROOT_WINDOW},
    server::XI_FIRST_EVENT,
    xinput::{
        DEVICEID_MASTER_KEYBOARD as MASTER_KEYBOARD, DEVICEID_MASTER_POINTER as MASTER_POINTER,
        DEVICEID_XTEST_KEYBOARD as XTEST_KEYBOARD, DEVICEID_XTEST_POINTER as XTEST_POINTER,
        XI_DEVICE_FOCUS_IN_OFFSET, XI_DEVICE_FOCUS_OUT_OFFSET, XI_DEVICE_KEY_STATE_NOTIFY_OFFSET,
        XI_DEVICE_STATE_NOTIFY_OFFSET,
    },
};
use std::sync::{Arc, Mutex};
use yserver_protocol::x11::{
    ClientByteOrder, ClientId, CreateWindowRequest, ResourceId, SequenceNumber,
};

type Calls = Arc<Mutex<Vec<RecordedExtensionCheck>>>;

const STRUCTURE_NOTIFY: u32 = 0x0002_0000;
const SUBSTRUCTURE_NOTIFY: u32 = 0x0008_0000;
const SCREEN_WIDTH: u16 = 1280;
const SCREEN_HEIGHT: u16 = 960;
const XI_MAJOR: u8 = 137;

const CROSS_PARENT: ResourceId = ResourceId(0x0051_0010);
const CROSS_CHILD: ResourceId = ResourceId(0x0051_0011);
const CROSS_PARENT_XID: u32 = 0xA010;
const CROSS_CHILD_XID: u32 = 0xA011;
const ENTER_LEAVE_MASK: u32 = 0x0000_0030;
const POINTER_MOTION_MASK: u32 = 0x0000_0040;
const BUTTON_PRESS_MASK: u32 = 0x0000_0004;
const XI2_ENTER_LEAVE_MASK: u64 = (1 << 7) | (1 << 8);
const CROSS_START: (i16, i16) = (25, 20);
const CROSS_X: i16 = 35;
const CROSS_Y: i16 = 20;
const GRAB_SEQUENCE: u16 = 0x0041;
const UNGRAB_SEQUENCE: u16 = 0x0042;
const XI_GRAB_SEQUENCE: u16 = 0x5789;
const XI_REGRAB_SEQUENCE: u16 = 0x4b6d;
const XI_UNGRAB_SEQUENCE: u16 = 0x689a;

const FOCUS_WINDOW: ResourceId = ResourceId(0x0052_0001);
const FOCUS_OTHER: ResourceId = ResourceId(0x0052_0002);
const XI_FOCUS_IN: u16 = 9;
const XI_FOCUS_OUT: u16 = 10;

const BARRIER_XID: u32 = 0x0051_0044;
const BARRIER_WINDOW: ResourceId = ResourceId(0x0051_0045);
const BARRIER_EVENT_MASK: u64 = (1 << 25) | (1 << 26);

/// The receiver's client state, by id.
macro_rules! rx {
    ($f:expr, $c:expr) => {
        $f.state.clients.get_mut(&$c.0).expect("fixture client")
    };
}

// ---- fixtures ------------------------------------------------------------------

fn new_fixture() -> NotifyFixture {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    f
}

/// The denied receiver is big-endian; the others are little-endian.
fn set_byte_orders(f: &mut NotifyFixture) {
    rx!(f, SENDER).byte_order = ClientByteOrder::LittleEndian;
    rx!(f, DENIED).byte_order = ClientByteOrder::BigEndian;
    rx!(f, ALLOWED).byte_order = ClientByteOrder::LittleEndian;
}

fn drain_all(f: &mut NotifyFixture) {
    for client in [SENDER, DENIED, ALLOWED] {
        f.drain(client);
    }
}

fn create_window(
    f: &mut NotifyFixture,
    window: ResourceId,
    parent: ResourceId,
    geometry: (i16, i16, u16, u16),
) {
    let (x, y, width, height) = geometry;
    f.state.resources.create_window(
        SENDER,
        CreateWindowRequest {
            depth: 24,
            window,
            parent,
            x,
            y,
            width,
            height,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
    let _ = f.state.resources.map_window(window);
}

/// The parent and its child, with the pointer inside the parent and outside the child.
fn crossing_windows(f: &mut NotifyFixture) {
    set_byte_orders(f);
    create_window(f, CROSS_PARENT, ROOT_WINDOW, (20, 10, 100, 80));
    create_window(f, CROSS_CHILD, CROSS_PARENT, (10, 5, 40, 30));
    f.state.pointer_root = CROSS_START;
    f.state.master_sprite_root = CROSS_START;
}

fn crossing_xid_map() -> HostXidMap {
    let mut xid_map = HostXidMap::new();
    xid_map.insert(CROSS_PARENT_XID, CROSS_PARENT);
    xid_map.insert(CROSS_CHILD_XID, CROSS_CHILD);
    xid_map
}

/// Core Enter/Leave: each receiver selects the mask on one window of the pair.
fn select_core_crossings(f: &mut NotifyFixture, denied_on: ResourceId, allowed_on: ResourceId) {
    crossing_windows(f);
    rx!(f, DENIED)
        .event_masks
        .insert(denied_on, ENTER_LEAVE_MASK);
    rx!(f, ALLOWED)
        .event_masks
        .insert(allowed_on, ENTER_LEAVE_MASK);
}

/// Core Enter/Leave on both windows for both receivers (the focused grab tests).
fn select_core_on_both(f: &mut NotifyFixture) {
    crossing_windows(f);
    for client in [DENIED, ALLOWED] {
        let state = rx!(f, client);
        state.event_masks.insert(CROSS_PARENT, ENTER_LEAVE_MASK);
        state
            .event_masks
            .insert(CROSS_CHILD, ENTER_LEAVE_MASK | POINTER_MOTION_MASK);
    }
}

/// XI2 Enter/Leave on the master pointer, one window per receiver, no core forms.
fn select_xi2_crossings(f: &mut NotifyFixture, denied_on: ResourceId, allowed_on: ResourceId) {
    crossing_windows(f);
    rx!(f, DENIED)
        .xi2_masks
        .insert((denied_on, MASTER_POINTER), XI2_ENTER_LEAVE_MASK);
    rx!(f, ALLOWED)
        .xi2_masks
        .insert((allowed_on, MASTER_POINTER), XI2_ENTER_LEAVE_MASK);
}

/// Windows and pointer for the grab rows; the receivers select nothing, so the only
/// Receive calls are the grab's own synthetic keyboard notifications and grab-mask copies.
fn grab_setup(f: &mut NotifyFixture) {
    crossing_windows(f);
    for client in [DENIED, ALLOWED] {
        rx!(f, client).event_masks.clear();
        rx!(f, client).xi2_masks.clear();
    }
}

/// `grab_setup`, with DENIED (the grab owner) selecting XI2 Enter/Leave on the master pointer
/// on every window of the chain. Xorg's `ActivatePointerGrab` runs `DoEnterLeaveEvents`
/// before installing the grab and `DeactivatePointerGrab` after clearing it (dix/events.c),
/// so the master pointer's NotifyGrab/NotifyUngrab chain reaches window selectors only.
fn xi_pointer_grab_setup(f: &mut NotifyFixture) {
    grab_setup(f);
    for window in [ROOT_WINDOW, CROSS_PARENT, CROSS_CHILD] {
        rx!(f, DENIED)
            .xi2_masks
            .insert((window, MASTER_POINTER), XI2_ENTER_LEAVE_MASK);
    }
}

fn assert_no_writer_failures(f: &NotifyFixture) {
    assert!(
        crate::core_loop::client_io::failed_writers(&f.state.clients).is_empty(),
        "Receive denial is not a transport failure"
    );
}

// ---- requests and server work -------------------------------------------------------

/// Sends one request from `client` and asserts it completed without disconnecting it.
fn send(f: &mut NotifyFixture, client: ClientId, sequence: u16, opcode: u8, data: u8, body: &[u8]) {
    let length_units = u32::try_from((4 + body.len()) / 4).expect("request length");
    let header = RequestHeader {
        opcode,
        data,
        length_units,
    };
    let outcome = f
        .request(client, SequenceNumber(sequence), header, body)
        .expect("request through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_no_writer_failures(f);
}

fn grab_pointer(
    f: &mut NotifyFixture,
    owner: ClientId,
    owner_events: bool,
    window: ResourceId,
    mask: u16,
    seq: u16,
) {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&mask.to_le_bytes());
    body.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // async modes, no confinement or cursor, CurrentTime
    send(f, owner, seq, 26, u8::from(owner_events), &body);
}

fn ungrab_pointer(f: &mut NotifyFixture, seq: u16) {
    send(f, SENDER, seq, 27, 0, &0_u32.to_le_bytes());
}

/// XIGrabDevice by `owner` on `window` with `mask` (0 = no mask). Its reply must be a
/// success: the owner's stream ends with a reply whose status byte is 0. The stream is
/// restored afterwards, so the rows see the synthetic frames too.
fn xi_grab_device(
    f: &mut NotifyFixture,
    owner: ClientId,
    device: u16,
    window: ResourceId,
    seq: u16,
    mask: u32,
) {
    let mut body = Vec::with_capacity(28);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&[0; 8]); // CurrentTime, no cursor
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&[1, 1, 0, 0]); // async modes, owner_events false, pad
    body.extend_from_slice(&u16::from(mask != 0).to_le_bytes()); // mask_len in 4-byte units
    if mask != 0 {
        body.extend_from_slice(&mask.to_le_bytes());
    }
    send(f, owner, seq, XI_MAJOR, 51, &body);
    let bytes = f.drain(owner);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[8]), (1, 0), "XIGrabDevice replies success");
    write_or_buffer(rx!(f, owner), &bytes).expect("restore the owner's stream");
}

fn xi_ungrab_device(f: &mut NotifyFixture, device: u16, seq: u16) {
    let mut body = vec![0; 4]; // CurrentTime
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&[0, 0]);
    send(f, DENIED, seq, XI_MAJOR, 52, &body);
}

fn xi_grab_event_mask(device: u16) -> u32 {
    if device == MASTER_POINTER {
        1 << 4 // XI_ButtonPress
    } else {
        1 << 2 // XI_KeyPress
    }
}

fn set_input_focus(f: &mut NotifyFixture, window: ResourceId, seq: u16) {
    send(
        f,
        SENDER,
        seq,
        42,
        0,
        &[window.0.to_le_bytes(), 0u32.to_le_bytes()].concat(),
    );
}

fn set_device_focus(f: &mut NotifyFixture, window: ResourceId, device: u16, seq: u16) {
    let mut body = window.0.to_le_bytes().to_vec();
    body.extend_from_slice(&[0; 4]); // CurrentTime
    body.extend_from_slice(&[
        0,
        u8::try_from(device).expect("XI1 device id fits CARD8"),
        0,
        0,
    ]);
    send(f, SENDER, seq, XI_MAJOR, 21, &body); // XI1 SetDeviceFocus
}

fn core_pointer_event(
    kind: PointerEventKind,
    host_xid: u32,
    detail: u8,
    time: u32,
    root: (i16, i16),
) -> HostPointerEvent {
    let (host_x, host_y) = if host_xid == CROSS_PARENT_XID {
        (20, 10)
    } else {
        (10, 5)
    };
    HostPointerEvent {
        origin: InputOrigin::XTest(4),
        kind,
        host_xid,
        detail,
        time,
        root_x: root.0,
        root_y: root.1,
        // translate_host_event uses the producer window's parent-relative
        // origin plus these coordinates to recover the root position.
        event_x: root.0 - host_x,
        event_y: root.1 - host_y,
        state: 0,
        crossing_mode: 0,
        child: 0,
        raw_dx: 0,
        raw_dy: 0,
        device_axes: None,
        tree_change: false,
    }
}

fn feed_event(f: &mut NotifyFixture, xid_map: &HostXidMap, event: HostPointerEvent) {
    let dropped = crate::core_loop::pointer_fanout::pointer_event_fanout_to_state(
        &mut f.state,
        &mut f.backend,
        xid_map,
        event,
        true,
        false,
    );
    assert!(
        dropped.is_empty(),
        "pointer event fanout does not report a client disconnect"
    );
    assert_no_writer_failures(f);
}

/// One core pointer event at the crossing's root position.
fn feed(f: &mut NotifyFixture, kind: PointerEventKind, xid: u32, detail: u8, time: u32) {
    feed_event(
        f,
        &crossing_xid_map(),
        core_pointer_event(kind, xid, detail, time, (CROSS_X, CROSS_Y)),
    );
}

/// Leave of the parent (detail 2, NotifyInferior) and Enter of the child (detail 0),
/// then a cooked MotionNotify that no receiver selects.
fn run_explicit_parent_child_crossings(f: &mut NotifyFixture) {
    feed(
        f,
        PointerEventKind::LeaveNotify,
        CROSS_PARENT_XID,
        2,
        0x1357,
    );
    feed(f, PointerEventKind::EnterNotify, CROSS_CHILD_XID, 0, 0x1357);
    feed(
        f,
        PointerEventKind::MotionNotify,
        CROSS_CHILD_XID,
        0,
        0x1358,
    );
    assert_eq!(f.state.pointer_root, (CROSS_X, CROSS_Y));
}

fn feed_barrier_motion(f: &mut NotifyFixture, time: u32, x: i16, y: i16) {
    let (old_x, old_y) = f.state.pointer_root;
    let mut event = core_pointer_event(PointerEventKind::MotionNotify, 0, 0, time, (x, y));
    event.event_x = x;
    event.event_y = y;
    event.raw_dx = i32::from(x - old_x);
    event.raw_dy = i32::from(y - old_y);
    feed_event(f, &HostXidMap::new(), event);
}

// ---- policies, traces and expectations ------------------------------------------------

fn allow_all(f: &mut NotifyFixture) -> Calls {
    f.install_policy(|_, _| Decision::Allow)
}

/// Denies the Receive calls to `client` that `when` selects, and allows the rest.
fn deny_receive(
    f: &mut NotifyFixture,
    client: ClientId,
    when: impl Fn(&RecordedExtensionCheck) -> bool + Send + Sync + 'static,
) -> Calls {
    f.install_policy(move |_, call| {
        if call.hook == ExtensionHook::Receive && call.client == client && when(call) {
            DENY
        } else {
            Decision::Allow
        }
    })
}

fn trace(name: &str, calls: &Calls) -> Vec<ExpectedReceive> {
    receive_trace(name, "policy", &calls.lock().unwrap())
}

/// One expected Receive call.
fn call(
    client: ClientId,
    request: Option<RequestOpcodes>,
    window: ResourceId,
    event: EventDescription,
) -> ExpectedReceive {
    ExpectedReceive {
        client,
        request,
        subject: EventSubject::Window(window),
        events: vec![event],
    }
}

/// Two calls for a pair of windows: each receiver gets the event of the window it selects.
fn pair(
    request: Option<RequestOpcodes>,
    event: fn(ResourceId) -> EventDescription,
    denied: (ClientId, ResourceId),
    allowed: (ClientId, ResourceId),
) -> Vec<ExpectedReceive> {
    vec![
        call(denied.0, request, denied.1, event(denied.1)),
        call(allowed.0, request, allowed.1, event(allowed.1)),
    ]
}

fn core_event(window: ResourceId) -> EventDescription {
    EventDescription::core(if window == CROSS_PARENT { 8 } else { 7 })
}

fn xi2_crossing_event(window: ResourceId) -> EventDescription {
    xi2_event(if window == CROSS_PARENT { 8 } else { 7 })
}

fn focus_out_in(window: ResourceId) -> EventDescription {
    xi2_event(if window == FOCUS_WINDOW {
        XI_FOCUS_OUT
    } else {
        XI_FOCUS_IN
    })
}

fn xi1_focus_out_in(window: ResourceId) -> EventDescription {
    xi1_focus_event(window != FOCUS_WINDOW)
}

fn xi2_event(evtype: u16) -> EventDescription {
    EventDescription::extension(35, XI_MAJOR, evtype)
}

fn xi1_focus_event(focus_in: bool) -> EventDescription {
    let offset = if focus_in {
        XI_DEVICE_FOCUS_IN_OFFSET
    } else {
        XI_DEVICE_FOCUS_OUT_OFFSET
    };
    EventDescription::extension(XI_FIRST_EVENT + offset, XI_MAJOR, u16::from(offset))
}

// ---- descriptions, fields and effects -------------------------------------------------

/// Core ConfigureNotify; Present copies have their own rows in access_present_notify.
fn configure_describe(
    _: &NotifyFixture,
    _: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    (frame[0] == 22).then(|| EventDescription::core(22))
}

fn resize_describe(
    f: &NotifyFixture,
    order: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    if frame[0] & 0x7f == 89 {
        Some(EventDescription::extension(
            89,
            crate::nested::RANDR_MAJOR_OPCODE,
            0,
        ))
    } else {
        configure_describe(f, order, frame)
    }
}

/// Core Enter (7) and Leave (8); motion and the rest are unchecked.
fn core_crossing_describe(
    _: &NotifyFixture,
    _: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    matches!(frame[0], 7 | 8).then(|| EventDescription::core(frame[0]))
}

/// XI2 GenericEvents: the description is the event type in the client's byte order.
fn xi2_describe(
    _: &NotifyFixture,
    order: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    (frame[0] == 35 && frame[1] == XI_MAJOR).then(|| xi2_event(dec16(&frame[8..10], order)))
}

/// XI1 events (the XI1 event range); the focus rows select no DeviceStateNotify.
fn xi1_describe(_: &NotifyFixture, _: ClientByteOrder, frame: &[u8]) -> Option<EventDescription> {
    let first = XI_FIRST_EVENT;
    (first..first + 20)
        .contains(&frame[0])
        .then(|| EventDescription::extension(frame[0], XI_MAJOR, u16::from(frame[0] - first)))
}

/// Root copies of R1–R4 carry the root's width and height.
fn size_fields(order: ClientByteOrder, width: u16, height: u16) -> FieldPins {
    let event = EventDescription::core(22);
    vec![
        (event, 20, enc16(order, width)),
        (event, 22, enc16(order, height)),
    ]
}

/// Core Leave (detail NotifyInferior 2) and Enter (detail NotifyAncestor 0): mode 0 and
/// the focus flag of Enter.
fn core_crossing_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    let (leave, enter) = (EventDescription::core(8), EventDescription::core(7));
    vec![
        (leave, 1, vec![2]),
        (leave, 30, vec![0]),
        (enter, 1, vec![0]),
        (enter, 30, vec![0]),
        (enter, 31, vec![3]),
    ]
}

/// XI2 Enter (7) and Leave (8): mode, detail and the focus flag.
fn xi2_crossing_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    vec![
        (xi2_event(8), 18, vec![0]),
        (xi2_event(8), 19, vec![2]),
        (xi2_event(8), 49, vec![1]),
        (xi2_event(7), 18, vec![0]),
        (xi2_event(7), 19, vec![0]),
        (xi2_event(7), 49, vec![1]),
    ]
}

fn xi2_focus_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    vec![
        (xi2_event(XI_FOCUS_OUT), 18, vec![0]),
        (xi2_event(XI_FOCUS_OUT), 19, vec![3]),
        (xi2_event(XI_FOCUS_IN), 18, vec![0]),
        (xi2_event(XI_FOCUS_IN), 19, vec![3]),
    ]
}

fn xi1_focus_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    let keyboard = XTEST_KEYBOARD as u8;
    let (out, into) = (xi1_focus_event(false), xi1_focus_event(true));
    vec![
        (out, 1, vec![3]),
        (into, 1, vec![3]),
        (out, 12, vec![0]),
        (into, 12, vec![0]),
        (out, 13, vec![keyboard]),
        (into, 13, vec![keyboard]),
    ]
}

/// The pointer position and the active pointer grab.
fn pointer_effects(f: &NotifyFixture) -> String {
    format!(
        "pointer {:?} sprite {:?} grab {:?}",
        f.state.pointer_root,
        f.state.master_sprite_root,
        f.state
            .active_pointer_grab
            .map(|grab| (grab.owner, grab.grab_window, grab.via_xi2)),
    )
}

fn resize_effects(f: &NotifyFixture) -> String {
    let overlay = f
        .state
        .resources
        .window(COMPOSITE_OVERLAY_WINDOW)
        .map(|window| (window.width, window.height));
    format!(
        "screen {}x{} overlay {overlay:?}",
        f.state.randr.screen_width, f.state.randr.screen_height
    )
}

fn focus_effects(f: &NotifyFixture) -> String {
    format!(
        "core {} keyboard {}",
        f.state.core_focus.raw,
        crate::core_loop::xi1_focus::device_focus(&f.state, XTEST_KEYBOARD).focus,
    )
}

fn barrier_effects(f: &NotifyFixture) -> String {
    let barrier = &f.state.pointer_barriers[&BARRIER_XID];
    format!(
        "{} hit {} event {} release {}",
        pointer_effects(f),
        barrier.hit,
        barrier.event_id,
        barrier.release_event_id,
    )
}

/// A row: every row groups its Receive calls by client (`Order::PerClient`).
macro_rules! row {
    ($name:expr, $setup:expr, $drive:expr, $expect:expr, $describe:expr, $fields:expr, $effects:expr $(,)?) => {
        Row {
            name: $name,
            setup: $setup,
            drive: $drive,
            expect: $expect,
            order: Order::PerClient,
            describe: $describe,
            fields: $fields,
            effects: $effects,
        }
    };
}

/// Two rows for a site that has two windows: the first selects the old window for DENIED,
/// the second the new one (both directions are denied and checked).
macro_rules! two_way_rows {
    ($old:ident, $new:ident, $title:literal, $select:ident, $first:expr, $second:expr,
     $request:expr, $event:expr, $drive:expr, $describe:expr, $fields:expr, $effects:expr $(,)?) => {
        const $old: Row = row!(
            concat!($title, ", DENIED selects the first window"),
            |f| $select(f, $first, $second),
            $drive,
            |_| pair($request, $event, (DENIED, $first), (ALLOWED, $second)),
            $describe,
            $fields,
            $effects,
        );
        const $new: Row = row!(
            concat!($title, ", DENIED selects the second window"),
            |f| $select(f, $second, $first),
            $drive,
            |_| pair($request, $event, (DENIED, $second), (ALLOWED, $first)),
            $describe,
            $fields,
            $effects,
        );
    };
}

// ---- rows: R1–R4 ConfigureNotify ------------------------------------------------------

/// RRSetMonitor's root ConfigureNotify (800x600) to both root selectors. Both copies are
/// on the root, so the event and window fields are pinned too.
const R1_MONITOR_ROOT: Row = row!(
    "R1 root ConfigureNotify from RRSetMonitor",
    |f| {
        set_byte_orders(f);
        rx!(f, DENIED)
            .event_masks
            .insert(ROOT_WINDOW, STRUCTURE_NOTIFY);
        rx!(f, ALLOWED)
            .event_masks
            .insert(ROOT_WINDOW, STRUCTURE_NOTIFY);
    },
    |f| {
        let name = f.state.atoms.intern("PR4C_CONFIGURE_NOTIFY", false).0;
        let mut body = Vec::with_capacity(28);
        body.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
        body.extend_from_slice(&name.to_le_bytes());
        body.extend_from_slice(&[0, 0]); // primary=false, automatic=false
        body.extend_from_slice(&0_u16.to_le_bytes()); // no output ids
        body.extend_from_slice(&[0; 4]); // x, y
        body.extend_from_slice(&100_u16.to_le_bytes());
        body.extend_from_slice(&100_u16.to_le_bytes());
        body.extend_from_slice(&100_u32.to_le_bytes());
        body.extend_from_slice(&50_u32.to_le_bytes());
        send(
            f,
            SENDER,
            52,
            128,
            yserver_protocol::x11::randr::RR_SET_MONITOR,
            &body,
        );
        assert_eq!(f.state.randr_client_monitors.len(), 1);
        assert_eq!(f.state.randr_client_monitors[0].name, name);
        assert!(f.drain(SENDER).is_empty());
    },
    |_| {
        let request = request_opcodes(128, yserver_protocol::x11::randr::RR_SET_MONITOR);
        vec![
            call(DENIED, request, ROOT_WINDOW, EventDescription::core(22)),
            call(ALLOWED, request, ROOT_WINDOW, EventDescription::core(22)),
        ]
    },
    configure_describe,
    |_, order| {
        let mut pins = size_fields(order, 800, 600);
        pins.push((EventDescription::core(22), 4, enc32(order, ROOT_WINDOW.0)));
        pins.push((EventDescription::core(22), 8, enc32(order, ROOT_WINDOW.0)));
        pins
    },
    |f| format!("monitors {}", f.state.randr_client_monitors.len()),
);

/// RRSetScreenSize. The root gets the StructureNotify copy (R2, to both root selectors
/// because DENIED selects both root bits) and the parent SubstructureNotify copy (R4, for
/// the overlay's parent); the overlay gets its StructureNotify copy (R3). DENIED and ALLOWED
/// each receive the three core copies in that emitter order.
fn resize_setup(f: &mut NotifyFixture) {
    set_byte_orders(f);
    f.state
        .resources
        .materialize_cow_resource(WindowHandle::from_raw_for_test(COMPOSITE_OVERLAY_WINDOW.0));
    rx!(f, ALLOWED)
        .event_masks
        .insert(ROOT_WINDOW, STRUCTURE_NOTIFY | SUBSTRUCTURE_NOTIFY);
    rx!(f, ALLOWED)
        .event_masks
        .insert(COMPOSITE_OVERLAY_WINDOW, STRUCTURE_NOTIFY);
    rx!(f, DENIED)
        .event_masks
        .insert(ROOT_WINDOW, STRUCTURE_NOTIFY | SUBSTRUCTURE_NOTIFY);
    rx!(f, DENIED)
        .event_masks
        .insert(COMPOSITE_OVERLAY_WINDOW, STRUCTURE_NOTIFY);
    f.state.randr_select_masks.insert(
        (DENIED.0, COMPOSITE_OVERLAY_WINDOW),
        yserver_protocol::x11::randr::NOTIFY_MASK_SCREEN_CHANGE,
    );
}

fn resize_drive(f: &mut NotifyFixture) {
    let mut body = ROOT_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&SCREEN_WIDTH.to_le_bytes());
    body.extend_from_slice(&SCREEN_HEIGHT.to_le_bytes());
    body.extend_from_slice(&340_u32.to_le_bytes());
    body.extend_from_slice(&254_u32.to_le_bytes());
    send(
        f,
        SENDER,
        41,
        128,
        yserver_protocol::x11::randr::RR_SET_SCREEN_SIZE,
        &body,
    );
    assert_eq!(
        (f.state.randr.screen_width, f.state.randr.screen_height),
        (SCREEN_WIDTH, SCREEN_HEIGHT),
        "RandR screen size changed"
    );
    assert!(f.drain(SENDER).is_empty());
}

const R234_SCREEN_RESIZE: Row = row!(
    "R2+R3+R4 ConfigureNotify from a screen resize",
    resize_setup,
    resize_drive,
    |_| {
        let request = request_opcodes(128, yserver_protocol::x11::randr::RR_SET_SCREEN_SIZE);
        let root = EventDescription::core(22);
        vec![
            call(DENIED, request, ROOT_WINDOW, root),
            call(DENIED, request, COMPOSITE_OVERLAY_WINDOW, root),
            call(DENIED, request, ROOT_WINDOW, root),
            // Mutation: skip the ScreenChangeNotify check when topology lists are empty.
            call(
                DENIED,
                request,
                COMPOSITE_OVERLAY_WINDOW,
                EventDescription::extension(89, crate::nested::RANDR_MAJOR_OPCODE, 0),
            ),
            call(ALLOWED, request, ROOT_WINDOW, root),
            call(ALLOWED, request, COMPOSITE_OVERLAY_WINDOW, root),
            call(ALLOWED, request, ROOT_WINDOW, root),
        ]
    },
    resize_describe,
    |_, order| size_fields(order, SCREEN_WIDTH, SCREEN_HEIGHT),
    resize_effects,
);

// ---- rows: C1, C3, F1, F2 two-window sites --------------------------------------------

two_way_rows!(
    C1_CORE_OLD,
    C1_CORE_NEW,
    "C1 core Leave and Enter",
    select_core_crossings,
    CROSS_PARENT,
    CROSS_CHILD,
    None,
    core_event,
    run_explicit_parent_child_crossings,
    core_crossing_describe,
    core_crossing_fields,
    pointer_effects,
);

two_way_rows!(
    C3_XI2_OLD,
    C3_XI2_NEW,
    "C3 XI2 Leave and Enter",
    select_xi2_crossings,
    CROSS_PARENT,
    CROSS_CHILD,
    None,
    xi2_crossing_event,
    run_explicit_parent_child_crossings,
    xi2_describe,
    xi2_crossing_fields,
    pointer_effects,
);

/// Focus moves from FOCUS_WINDOW to FOCUS_OTHER. Each receiver selects XI2 focus on one
/// window of the pair.
fn xi2_focus_setup(f: &mut NotifyFixture, denied_on: ResourceId, allowed_on: ResourceId) {
    set_byte_orders(f);
    create_window(f, FOCUS_WINDOW, ROOT_WINDOW, (0, 0, 80, 60));
    create_window(f, FOCUS_OTHER, ROOT_WINDOW, (100, 0, 80, 60));
    set_input_focus(f, FOCUS_WINDOW, 50);
    let keyboard_focus = (1 << XI_FOCUS_IN) | (1 << XI_FOCUS_OUT);
    rx!(f, DENIED)
        .xi2_masks
        .insert((denied_on, MASTER_KEYBOARD), keyboard_focus);
    rx!(f, ALLOWED)
        .xi2_masks
        .insert((allowed_on, MASTER_KEYBOARD), keyboard_focus);
}

fn xi2_focus_drive(f: &mut NotifyFixture) {
    set_input_focus(f, FOCUS_OTHER, 51);
    assert_eq!(f.state.core_focus.raw, FOCUS_OTHER.0);
}

/// XI1 keyboard focus move (SetDeviceFocus). The receivers select only the focus classes,
/// not DeviceStateNotify, so the state batch stays out of these rows.
fn xi1_focus_setup(f: &mut NotifyFixture, denied_on: ResourceId, allowed_on: ResourceId) {
    set_byte_orders(f);
    create_window(f, FOCUS_WINDOW, ROOT_WINDOW, (0, 0, 80, 60));
    create_window(f, FOCUS_OTHER, ROOT_WINDOW, (100, 0, 80, 60));
    set_device_focus(f, FOCUS_WINDOW, XTEST_KEYBOARD, 60);
    let focus_in =
        (u32::from(XTEST_KEYBOARD) << 8) | u32::from(XI_FIRST_EVENT + XI_DEVICE_FOCUS_IN_OFFSET);
    let focus_out =
        (u32::from(XTEST_KEYBOARD) << 8) | u32::from(XI_FIRST_EVENT + XI_DEVICE_FOCUS_OUT_OFFSET);
    for (client, window) in [(DENIED, denied_on), (ALLOWED, allowed_on)] {
        rx!(f, client)
            .xi1_window_event_classes
            .entry(window)
            .or_default()
            .extend([focus_in, focus_out]);
    }
}

fn xi1_focus_drive(f: &mut NotifyFixture) {
    set_device_focus(f, FOCUS_OTHER, XTEST_KEYBOARD, 61);
    assert_eq!(
        crate::core_loop::xi1_focus::device_focus(&f.state, XTEST_KEYBOARD).focus,
        FOCUS_OTHER.0
    );
}

two_way_rows!(
    F1_XI2_OLD,
    F1_XI2_NEW,
    "F1 XI2 FocusOut and FocusIn",
    xi2_focus_setup,
    FOCUS_WINDOW,
    FOCUS_OTHER,
    request_opcodes(42, 0),
    focus_out_in,
    xi2_focus_drive,
    xi2_describe,
    xi2_focus_fields,
    focus_effects,
);

two_way_rows!(
    F2_XI1_OLD,
    F2_XI1_NEW,
    "F2 XI1 DeviceFocusOut and DeviceFocusIn",
    xi1_focus_setup,
    FOCUS_WINDOW,
    FOCUS_OTHER,
    request_opcodes(XI_MAJOR, 21),
    xi1_focus_out_in,
    xi1_focus_drive,
    xi1_describe,
    xi1_focus_fields,
    focus_effects,
);

// ---- rows: C5 XIGrabDevice and XIUngrabDevice -----------------------------------------

/// Pointer activation by DENIED's grab on the child, to DENIED as the selector on each
/// window: the root (8), the parent (7) and the child (7), all NotifyGrab (mode 1).
/// Per-window details are in `receive_xi_pointer_grab_chain_details`.
const C5_GRAB_POINTER: Row = row!(
    "C5 XIGrabDevice pointer crossings",
    xi_pointer_grab_setup,
    |f| xi_grab_device(
        f,
        DENIED,
        MASTER_POINTER,
        CROSS_CHILD,
        XI_GRAB_SEQUENCE,
        xi_grab_event_mask(MASTER_POINTER)
    ),
    |_| {
        let request = request_opcodes(XI_MAJOR, 51);
        vec![
            call(DENIED, request, ROOT_WINDOW, xi2_event(8)),
            call(DENIED, request, CROSS_PARENT, xi2_event(7)),
            call(DENIED, request, CROSS_CHILD, xi2_event(7)),
        ]
    },
    xi2_describe,
    |_, _| vec![(xi2_event(7), 18, vec![1]), (xi2_event(8), 18, vec![1])],
    pointer_effects,
);

/// XIUngrabDevice by DENIED: the NotifyUngrab chain (mode 2) of the child's grab, to DENIED
/// as the selector on each window.
const C5_UNGRAB_POINTER: Row = row!(
    "C5 XIUngrabDevice pointer crossings",
    |f| {
        xi_pointer_grab_setup(f);
        xi_grab_device(
            f,
            DENIED,
            MASTER_POINTER,
            CROSS_CHILD,
            XI_GRAB_SEQUENCE,
            xi_grab_event_mask(MASTER_POINTER),
        );
    },
    |f| xi_ungrab_device(f, MASTER_POINTER, XI_UNGRAB_SEQUENCE),
    |_| {
        let request = request_opcodes(XI_MAJOR, 52);
        vec![
            call(DENIED, request, CROSS_CHILD, xi2_event(8)),
            call(DENIED, request, CROSS_PARENT, xi2_event(8)),
            call(DENIED, request, ROOT_WINDOW, xi2_event(7)),
        ]
    },
    xi2_describe,
    |_, _| vec![(xi2_event(7), 18, vec![2]), (xi2_event(8), 18, vec![2])],
    pointer_effects,
);

// ---- rows: B1 barrier selectors -------------------------------------------------------

fn barrier_setup(f: &mut NotifyFixture) {
    set_byte_orders(f);
    create_window(f, BARRIER_WINDOW, ROOT_WINDOW, (0, 0, 10, 10));
    for client in [DENIED, ALLOWED] {
        let state = rx!(f, client);
        state.event_masks.insert(ROOT_WINDOW, POINTER_MOTION_MASK);
        state
            .xi2_masks
            .insert((BARRIER_WINDOW, MASTER_POINTER), BARRIER_EVENT_MASK);
    }
    f.state.pointer_barriers.insert(
        BARRIER_XID,
        crate::server::PointerBarrier {
            owner: SENDER,
            window: BARRIER_WINDOW,
            x1: 100,
            y1: 0,
            x2: 100,
            y2: 200,
            directions: 0,
            devices: Vec::new(),
            hit: false,
            seen: false,
            event_id: 1,
            release_event_id: 0,
            last_timestamp: 0,
        },
    );
    f.state.pointer_root = (90, 50);
    f.state.master_sprite_root = (90, 50);
}

/// Crosses the barrier (BarrierHit, evtype 25), then leaves it (BarrierLeave, 26).
fn barrier_drive(f: &mut NotifyFixture) {
    feed_barrier_motion(f, 90, 95, 50);
    feed_barrier_motion(f, 100, 110, 50);
    assert!(f.state.pointer_barriers[&BARRIER_XID].hit);
    feed_barrier_motion(f, 120, 99, 203);
    assert!(!f.state.pointer_barriers[&BARRIER_XID].hit);
}

/// A barrier notification (XI2 BarrierHit 25 or BarrierLeave 26). The drive also moves the
/// pointer, so the natural core motion copies are checked too; this row
/// pins only the barrier calls.
fn is_barrier_call(call: &ExpectedReceive) -> bool {
    call.events == [xi2_event(25)] || call.events == [xi2_event(26)]
}

const B1_BARRIER_SELECTORS: Row = row!(
    "B1 BarrierHit and BarrierLeave to the barrier selectors",
    barrier_setup,
    barrier_drive,
    |_| {
        [DENIED, ALLOWED]
            .into_iter()
            .flat_map(|client| {
                [25, 26].map(|evtype| call(client, None, BARRIER_WINDOW, xi2_event(evtype)))
            })
            .collect()
    },
    xi2_describe,
    |_, order| {
        [25, 26]
            .into_iter()
            .flat_map(|evtype| {
                let event = xi2_event(evtype);
                [
                    (event, 24, enc32(order, BARRIER_WINDOW.0)),
                    (event, 28, enc32(order, BARRIER_XID)),
                ]
            })
            .collect()
    },
    barrier_effects,
)
.only_calls(is_barrier_call);

const ROWS: &[Row] = &[
    R1_MONITOR_ROOT,
    R234_SCREEN_RESIZE,
    C1_CORE_OLD,
    C1_CORE_NEW,
    C3_XI2_OLD,
    C3_XI2_NEW,
    C5_GRAB_POINTER,
    C5_UNGRAB_POINTER,
    F1_XI2_OLD,
    F1_XI2_NEW,
    F2_XI1_OLD,
    F2_XI1_NEW,
    B1_BARRIER_SELECTORS,
];

#[test]
fn receive_crossing_sites() {
    for row in ROWS {
        check_row(row);
    }
}

// ---- focused --------------------------------------------------------------------------

/// The window a frame reports: a core crossing's event window (offset 12), or an XI2
/// event's (offset 24), in the receiver's byte order.
fn frame_window(frame: &[u8], order: ClientByteOrder) -> u32 {
    let at = if frame[0] == 35 { 24 } else { 12 };
    dec32(&frame[at..at + 4], order)
}

/// (evtype, window, detail, mode) of every crossing frame of `bytes`: core Enter/Leave
/// (7/8) and XI2 Enter/Leave (GenericEvent 35 with evtype 7/8).
fn core_details(bytes: &[u8], order: ClientByteOrder) -> Vec<(u8, u32, u8, u8)> {
    split_frames(bytes, order)
        .into_iter()
        .filter_map(|frame| match frame[0] {
            7 | 8 => Some((frame[0], frame_window(frame, order), frame[1], frame[30])),
            // XI2: evtype at 8, mode at 18, detail at 19.
            35 if matches!(dec16(&frame[8..10], order), 7 | 8) => Some((
                dec16(&frame[8..10], order) as u8,
                frame_window(frame, order),
                frame[19],
                frame[18],
            )),
            _ => None,
        })
        .collect()
}

/// Core and XI2 GrabPointer on the parent, then UngrabPointer, with the grab's child link
/// denied. Each phase's trace is checked per client; the denied link drops only its own
/// frame; the mode is 1 for the grab and 2 for the ungrab; the grab state follows.
#[test]
fn receive_pointer_grab_chains_drop_only_the_denied_link() {
    for xi2 in [false, true] {
        let run = |deny: bool| {
            let mut f = new_fixture();
            if xi2 {
                grab_setup(&mut f);
                for client in [DENIED, ALLOWED] {
                    for window in [CROSS_PARENT, CROSS_CHILD] {
                        rx!(f, client)
                            .xi2_masks
                            .insert((window, MASTER_POINTER), XI2_ENTER_LEAVE_MASK);
                    }
                }
            } else {
                select_core_on_both(&mut f);
            }
            f.state.pointer_root = (CROSS_X, CROSS_Y);
            f.state.master_sprite_root = (CROSS_X, CROSS_Y);
            drain_all(&mut f);
            let grab_request = request_opcodes(26, 0);
            let calls = if deny {
                deny_receive(&mut f, DENIED, move |c| {
                    c.receive == Some(EventSubject::Window(CROSS_CHILD))
                        && c.request == grab_request
                })
            } else {
                allow_all(&mut f)
            };
            grab_pointer(&mut f, SENDER, false, CROSS_PARENT, 0, GRAB_SEQUENCE);
            assert_eq!(
                f.state.active_pointer_grab.map(|grab| grab.grab_window),
                Some(CROSS_PARENT)
            );
            let grab_trace = trace("grab chain", &calls);
            let grab_streams = [DENIED, ALLOWED].map(|client| f.drain(client));
            ungrab_pointer(&mut f, UNGRAB_SEQUENCE);
            assert!(
                f.state.active_pointer_grab.is_none(),
                "UngrabPointer releases the grab"
            );
            let ungrab_trace = trace("ungrab chain", &calls)[grab_trace.len()..].to_vec();
            let ungrab_streams = [DENIED, ALLOWED].map(|client| f.drain(client));
            (f, grab_trace, grab_streams, ungrab_trace, ungrab_streams)
        };
        let (_, allow_grab_trace, allow_grab, allow_ungrab_trace, allow_ungrab) = run(false);
        let (denied_f, denied_grab_trace, denied_grab, denied_ungrab_trace, denied_ungrab) =
            run(true);

        let event = |evtype: u16| {
            if xi2 {
                xi2_event(evtype)
            } else {
                EventDescription::core(evtype as u8)
            }
        };
        let grab_req = request_opcodes(26, 0);
        let ungrab_req = request_opcodes(27, 0);
        let grab_want: Vec<ExpectedReceive> = [DENIED, ALLOWED]
            .into_iter()
            .flat_map(|client| {
                [
                    call(client, grab_req, CROSS_CHILD, event(8)),
                    call(client, grab_req, CROSS_PARENT, event(7)),
                ]
            })
            .collect();
        let ungrab_want: Vec<ExpectedReceive> = [DENIED, ALLOWED]
            .into_iter()
            .flat_map(|client| {
                [
                    call(client, ungrab_req, CROSS_PARENT, event(8)),
                    call(client, ungrab_req, CROSS_CHILD, event(7)),
                ]
            })
            .collect();
        assert_eq!(
            by_client(&allow_grab_trace),
            by_client(&grab_want),
            "xi2={xi2}: grab chain order"
        );
        assert_eq!(
            by_client(&denied_grab_trace),
            by_client(&grab_want),
            "xi2={xi2}: every grab link is checked"
        );
        assert_eq!(
            by_client(&allow_ungrab_trace),
            by_client(&ungrab_want),
            "xi2={xi2}: ungrab chain order"
        );
        assert_eq!(
            by_client(&denied_ungrab_trace),
            by_client(&ungrab_want),
            "xi2={xi2}: ungrab links are not denied"
        );

        // The mode of every frame: NotifyGrab (1) for the grab, NotifyUngrab (2) for the ungrab.
        let order = ClientByteOrder::BigEndian;
        let mode_of = |frame: &[u8]| if frame[0] == 35 { frame[18] } else { frame[30] };
        for (streams, want) in [
            (&allow_grab, 1),
            (&denied_grab, 1),
            (&allow_ungrab, 2),
            (&denied_ungrab, 2),
        ] {
            for frame in split_frames(&streams[0], order)
                .into_iter()
                .filter(|f| matches!(f[0], 7 | 8) || f[0] == 35)
            {
                assert_eq!(mode_of(frame), want, "xi2={xi2}: chain mode");
            }
        }

        // The denied link (the child's Leave of the grab) is the only frame DENIED loses.
        let want: Vec<u8> = split_frames(&allow_grab[0], order)
            .into_iter()
            .filter(|frame| frame_window(frame, order) != CROSS_CHILD.0)
            .flatten()
            .copied()
            .collect();
        assert_eq!(
            denied_grab[0], want,
            "xi2={xi2}: DENIED loses only its child frame of the grab"
        );
        assert_eq!(
            denied_grab[1], allow_grab[1],
            "xi2={xi2}: ALLOWED keeps its whole grab chain"
        );
        assert_eq!(
            denied_ungrab, allow_ungrab,
            "xi2={xi2}: the ungrab reaches both clients unchanged"
        );
        assert!(denied_f.state.active_pointer_grab.is_none());

        // Details: Leave of the child (detail 0), Enter of the parent (detail 2). XI2
        // frames carry the same triple, so the XI2 run must yield its frames too.
        assert_eq!(
            core_details(&allow_grab[0], order),
            vec![(8, CROSS_CHILD.0, 0, 1), (7, CROSS_PARENT.0, 2, 1)],
            "xi2={xi2}: grab frames: window, detail and mode"
        );
        assert_eq!(
            core_details(&allow_ungrab[0], order),
            vec![(8, CROSS_PARENT.0, 2, 2), (7, CROSS_CHILD.0, 0, 2)],
            "xi2={xi2}: ungrab frames: window, detail and mode"
        );
    }
}

/// C1 grabbed leg: the grab owner's copy is the only Receive call, and its denial leaves no
/// frame for the owner and no fallback copy for the selectors; the grab stays active.
#[test]
fn receive_core_grabbed_crossing_owner_denied() {
    let run = |deny_owner: bool| {
        let mut f = new_fixture();
        select_core_on_both(&mut f);
        *rx!(f, DENIED).event_masks.entry(CROSS_CHILD).or_default() |= BUTTON_PRESS_MASK;
        f.state.pointer_root = (CROSS_X, CROSS_Y);
        f.state.master_sprite_root = (CROSS_X, CROSS_Y);
        drain_all(&mut f);
        grab_pointer(
            &mut f,
            DENIED,
            true,
            CROSS_PARENT,
            BUTTON_PRESS_MASK as u16,
            GRAB_SEQUENCE,
        );
        drain_all(&mut f);
        let calls = if deny_owner {
            deny_receive(&mut f, DENIED, |c| {
                c.receive == Some(EventSubject::Window(CROSS_CHILD))
            })
        } else {
            allow_all(&mut f)
        };
        feed(
            &mut f,
            PointerEventKind::EnterNotify,
            CROSS_CHILD_XID,
            0,
            0x2468,
        );
        let seen = trace("grabbed crossing", &calls);
        let streams = [DENIED, ALLOWED].map(|client| f.drain(client));
        (f, seen, streams)
    };
    let (allow_f, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let owner_copy = call(DENIED, None, CROSS_CHILD, EventDescription::core(7));
    assert_eq!(
        allow_trace,
        vec![owner_copy.clone()],
        "the owner's copy is the only check"
    );
    assert_eq!(
        denied_trace,
        vec![owner_copy],
        "the denial is on that check"
    );
    assert_eq!(
        allow_streams[0].len(),
        32,
        "allow-all delivers the Enter to the owner"
    );
    assert!(
        allow_streams[1].is_empty(),
        "the selector gets no copy with allow-all"
    );
    assert!(
        denied_streams[0].is_empty(),
        "the denied owner gets no frame"
    );
    assert!(denied_streams[1].is_empty(), "no fallback to the selector");
    assert_eq!(
        denied_f
            .state
            .active_pointer_grab
            .map(|grab| (grab.owner, grab.grab_window)),
        allow_f
            .state
            .active_pointer_grab
            .map(|grab| (grab.owner, grab.grab_window)),
        "the grab is unchanged"
    );
}

/// XI2 copy denied while the same client selects core Enter on the window: no form reaches
/// it, and a second XI2-only client still gets its frame.
#[test]
fn receive_xi2_crossing_denial_keeps_core_dedup() {
    let run = |deny_xi2: bool| {
        let mut f = new_fixture();
        crossing_windows(&mut f);
        rx!(f, DENIED)
            .event_masks
            .insert(CROSS_CHILD, ENTER_LEAVE_MASK);
        rx!(f, DENIED)
            .xi2_masks
            .insert((CROSS_CHILD, MASTER_POINTER), XI2_ENTER_LEAVE_MASK);
        rx!(f, ALLOWED)
            .xi2_masks
            .insert((CROSS_CHILD, MASTER_POINTER), XI2_ENTER_LEAVE_MASK);
        drain_all(&mut f);
        let xi2_enter = vec![xi2_event(7)];
        let calls = if deny_xi2 {
            f.install_policy(move |_, call| {
                if call.hook == ExtensionHook::Receive
                    && call.client == DENIED
                    && call.events.as_ref() == Some(&xi2_enter)
                {
                    DENY
                } else {
                    Decision::Allow
                }
            })
        } else {
            allow_all(&mut f)
        };
        feed(
            &mut f,
            PointerEventKind::EnterNotify,
            CROSS_CHILD_XID,
            0,
            0x2468,
        );
        let seen = trace("xi2 dedup", &calls);
        let streams = [DENIED, ALLOWED].map(|client| f.drain(client));
        (f, seen, streams)
    };
    let (_, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let both = pair(
        None,
        |_| xi2_event(7),
        (DENIED, CROSS_CHILD),
        (ALLOWED, CROSS_CHILD),
    );
    assert_eq!(
        by_client(&allow_trace),
        by_client(&both),
        "the core form is not a second check"
    );
    assert_eq!(by_client(&denied_trace), by_client(&both));
    assert_eq!(
        allow_streams[0].len(),
        76,
        "DENIED gets one XI2 Enter and no core form"
    );
    assert!(
        denied_streams[0].is_empty(),
        "the denied XI2 copy leaves neither form"
    );
    assert_eq!(
        denied_streams[1], allow_streams[1],
        "the XI2-only client keeps its frame"
    );
    assert_eq!(denied_f.state.pointer_root, (CROSS_X, CROSS_Y));
}

/// Barrier grab owner: the owner's BarrierHit is dropped, no selector receives a
/// BarrierHit, and the pointer, the grab and the barrier state stay as allow-all left them.
#[test]
fn receive_barrier_grab_owner_denial() {
    let run = |deny_owner: bool| {
        let mut f = new_fixture();
        barrier_setup(&mut f);
        drain_all(&mut f);
        grab_pointer(
            &mut f,
            SENDER,
            false,
            BARRIER_WINDOW,
            POINTER_MOTION_MASK as u16,
            GRAB_SEQUENCE,
        );
        f.drain(SENDER);
        let calls = if deny_owner {
            deny_receive(&mut f, SENDER, |c| {
                c.events.as_deref() == Some(&[xi2_event(25)][..])
            })
        } else {
            allow_all(&mut f)
        };
        feed_barrier_motion(&mut f, 190, 95, 50);
        feed_barrier_motion(&mut f, 200, 110, 50);
        assert!(f.state.pointer_barriers[&BARRIER_XID].hit);
        let seen: Vec<ExpectedReceive> = trace("barrier owner", &calls)
            .into_iter()
            .filter(is_barrier_call)
            .collect();
        let streams = [SENDER, DENIED, ALLOWED].map(|client| f.drain(client));
        (f, seen, streams)
    };
    let (allow_f, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let owner_hit = call(SENDER, None, BARRIER_WINDOW, xi2_event(25));
    assert_eq!(allow_trace, vec![owner_hit.clone()]);
    assert_eq!(denied_trace, vec![owner_hit]);
    let has_hit = |bytes: &[u8], client: ClientId| {
        let order = denied_f.state.clients[&client.0].byte_order;
        split_frames(bytes, order)
            .into_iter()
            .any(|frame| xi2_describe(&denied_f, order, frame) == Some(xi2_event(25)))
    };
    assert!(
        has_hit(&allow_streams[0], SENDER),
        "allow-all delivers it to the owner"
    );
    assert!(
        !has_hit(&denied_streams[0], SENDER),
        "the owner loses its BarrierHit"
    );
    assert!(
        !has_hit(&denied_streams[1], DENIED),
        "DENIED gets no BarrierHit"
    );
    assert!(
        !has_hit(&denied_streams[2], ALLOWED),
        "ALLOWED gets no BarrierHit"
    );
    assert_eq!(denied_f.state.pointer_root, allow_f.state.pointer_root);
    assert_eq!(
        denied_f.state.pointer_barriers[&BARRIER_XID].hit,
        allow_f.state.pointer_barriers[&BARRIER_XID].hit
    );
    assert_eq!(
        denied_f
            .state
            .active_pointer_grab
            .map(|grab| grab.grab_window),
        allow_f
            .state
            .active_pointer_grab
            .map(|grab| grab.grab_window),
    );
}

/// XI1 keyboard focus with DeviceStateNotify selected. DeviceFocusIn precedes the state
/// batch, the batch is one check of every encoded description in order, and each part can
/// be denied alone without touching the other.
#[test]
fn receive_xi1_focus_and_state_batches_independent() {
    let focus = xi1_focus_event(true);
    let batch = vec![
        EventDescription::extension(
            XI_FIRST_EVENT + XI_DEVICE_STATE_NOTIFY_OFFSET,
            XI_MAJOR,
            u16::from(XI_DEVICE_STATE_NOTIFY_OFFSET),
        ),
        EventDescription::extension(
            XI_FIRST_EVENT + XI_DEVICE_KEY_STATE_NOTIFY_OFFSET,
            XI_MAJOR,
            u16::from(XI_DEVICE_KEY_STATE_NOTIFY_OFFSET),
        ),
    ];
    let run = |deny: Option<Vec<EventDescription>>| {
        let mut f = new_fixture();
        set_byte_orders(&mut f);
        create_window(&mut f, FOCUS_WINDOW, ROOT_WINDOW, (0, 0, 80, 60));
        let focus_class = (u32::from(XTEST_KEYBOARD) << 8)
            | u32::from(XI_FIRST_EVENT + XI_DEVICE_FOCUS_IN_OFFSET);
        let state_class = (u32::from(XTEST_KEYBOARD) << 8)
            | u32::from(XI_FIRST_EVENT + XI_DEVICE_STATE_NOTIFY_OFFSET);
        for client in [DENIED, ALLOWED] {
            rx!(f, client)
                .xi1_window_event_classes
                .entry(FOCUS_WINDOW)
                .or_default()
                .extend([focus_class, state_class]);
        }
        drain_all(&mut f);
        let calls = match &deny {
            Some(events) => {
                let events = events.clone();
                f.install_policy(move |_, call| {
                    if call.hook == ExtensionHook::Receive
                        && call.client == DENIED
                        && call.events.as_ref() == Some(&events)
                    {
                        DENY
                    } else {
                        Decision::Allow
                    }
                })
            }
            None => allow_all(&mut f),
        };
        set_device_focus(&mut f, FOCUS_WINDOW, XTEST_KEYBOARD, 61);
        let seen = trace("xi1 batches", &calls);
        let streams = [DENIED, ALLOWED].map(|client| f.drain(client));
        (f, seen, streams)
    };
    let expected = |client| {
        let request = request_opcodes(XI_MAJOR, 21);
        [
            call(client, request, FOCUS_WINDOW, focus),
            ExpectedReceive {
                client,
                request,
                subject: EventSubject::Window(FOCUS_WINDOW),
                events: batch.clone(),
            },
        ]
    };
    let both = [expected(DENIED), expected(ALLOWED)].concat();
    let (_, allow_trace, allow_streams) = run(None);
    assert_eq!(
        by_client(&allow_trace),
        by_client(&both),
        "focus, then the batch, per client"
    );

    for deny in [vec![focus], batch.clone()] {
        let deny_focus = deny.len() == 1;
        let (f, seen, streams) = run(Some(deny));
        assert_eq!(by_client(&seen), by_client(&both), "every check is made");
        let order = f.state.clients[&DENIED.0].byte_order;
        let kept: Vec<u8> = split_frames(&allow_streams[0], order)
            .into_iter()
            .enumerate()
            .filter(|(index, _)| (*index == 0) != deny_focus)
            .flat_map(|(_, frame)| frame.iter().copied())
            .collect();
        assert_eq!(
            streams[0], kept,
            "only the denied part is missing from DENIED"
        );
        assert_eq!(streams[1], allow_streams[1], "ALLOWED keeps both parts");
    }
}

/// Keyboard re-grab: XIGrabDevice on the child, then on the parent by the same client. The
/// old window's FocusOut precedes the new window's FocusIn. ALLOWED selects XI2 focus on both
/// windows, yet the synthetic notifications go to the grab owner only and ALLOWED is never checked.
#[test]
fn receive_xi_keyboard_regrab_orders_focus_out_before_in() {
    let mut f = new_fixture();
    grab_setup(&mut f);
    // ALLOWED selects XI2 focus on both windows, so a Receive check for it would show here.
    let keyboard_focus = (1 << XI_FOCUS_IN) | (1 << XI_FOCUS_OUT);
    for window in [CROSS_CHILD, CROSS_PARENT] {
        rx!(f, ALLOWED)
            .xi2_masks
            .insert((window, MASTER_KEYBOARD), keyboard_focus);
    }
    drain_all(&mut f);
    let calls = allow_all(&mut f);
    let mask = xi_grab_event_mask(MASTER_KEYBOARD);
    xi_grab_device(
        &mut f,
        DENIED,
        MASTER_KEYBOARD,
        CROSS_CHILD,
        XI_GRAB_SEQUENCE,
        mask,
    );
    xi_grab_device(
        &mut f,
        DENIED,
        MASTER_KEYBOARD,
        CROSS_PARENT,
        XI_REGRAB_SEQUENCE,
        mask,
    );
    assert!(
        f.state.active_keyboard_grab.is_some(),
        "the re-grab is active"
    );

    let request = request_opcodes(XI_MAJOR, 51);
    let seen = trace("keyboard regrab", &calls);
    assert!(
        seen.iter().all(|c| c.client == DENIED),
        "the grab's notifications reach only the owner"
    );
    assert!(
        !seen.iter().any(|c| c.client == ALLOWED),
        "no Receive call names ALLOWED, though it selects the focus"
    );
    let denied: Vec<ExpectedReceive> = seen.into_iter().filter(|c| c.client == DENIED).collect();
    assert_eq!(
        denied,
        vec![
            call(DENIED, request, CROSS_CHILD, xi2_event(XI_FOCUS_IN)),
            call(DENIED, request, CROSS_CHILD, xi2_event(XI_FOCUS_OUT)),
            call(DENIED, request, CROSS_PARENT, xi2_event(XI_FOCUS_IN)),
        ],
        "activation, then the old window's FocusOut before the new window's FocusIn"
    );
    assert_no_writer_failures(&f);
}

/// A ButtonPress delivered through the XIGrabDevice mask (not XISelectEvents) is the grab
/// owner's copy on the grab window: a fixed recipient, checked once, fresh, with that window as
/// subject. A denial counts as delivered (spec l.424-429): the owner gets no bytes and the grab
/// stays active. With the check allowed the frame arrives unchanged (evtype 4).
#[test]
fn receive_xi_pointer_grab_window_copy_is_checked_fresh() {
    let run = |deny_press: bool| {
        let mut f = new_fixture();
        grab_setup(&mut f);
        drain_all(&mut f);
        let calls = if deny_press {
            deny_receive(&mut f, DENIED, |c| {
                c.events.as_deref() == Some(&[xi2_event(4)][..])
            })
        } else {
            allow_all(&mut f)
        };
        xi_grab_device(
            &mut f,
            DENIED,
            MASTER_POINTER,
            CROSS_CHILD,
            XI_GRAB_SEQUENCE,
            xi_grab_event_mask(MASTER_POINTER),
        );
        f.drain(DENIED);
        feed(
            &mut f,
            PointerEventKind::ButtonPress,
            CROSS_CHILD_XID,
            1,
            0x3579,
        );
        let stream = f.drain(DENIED);
        (f, stream, trace("pointer grab mask", &calls))
    };
    let (_, allow_stream, allow_seen) = run(false);
    let (denied_f, denied_stream, seen) = run(true);
    let frames = split_frames(&allow_stream, ClientByteOrder::BigEndian);
    assert_eq!(frames.len(), 1, "one XI2 ButtonPress");
    assert_eq!(frames[0][8..10], [0, 4], "evtype 4 (ButtonPress)");
    assert!(
        denied_stream.is_empty(),
        "the denied grab-window ButtonPress is not written"
    );
    let presses = |seen: &[ExpectedReceive]| -> Vec<ExpectedReceive> {
        seen.iter()
            .filter(|c| c.events == vec![xi2_event(4)])
            .cloned()
            .collect()
    };
    let press = call(DENIED, None, CROSS_CHILD, xi2_event(4));
    assert_eq!(presses(&allow_seen), vec![press.clone()], "asked once");
    assert_eq!(presses(&seen), vec![press], "asked once, denied");
    assert!(
        denied_f.state.active_pointer_grab.is_some(),
        "a denial counts as delivered: the grab stays active"
    );
}

/// XIGrabDevice on the child: the activation chain is ROOT (evtype 8, detail 2), the parent
/// (evtype 7, detail 1) and the child (evtype 7, detail 0), all NotifyGrab (mode 1). The
/// ungrab is the reverse chain with mode 2. Each frame's window, detail and mode are checked
/// in the receiver's byte order. DENIED gets them as the selector on each window.
#[test]
fn receive_xi_pointer_grab_chain_details() {
    let mut f = new_fixture();
    xi_pointer_grab_setup(&mut f);
    drain_all(&mut f);
    xi_grab_device(
        &mut f,
        DENIED,
        MASTER_POINTER,
        CROSS_CHILD,
        XI_GRAB_SEQUENCE,
        xi_grab_event_mask(MASTER_POINTER),
    );
    let activation = f.drain(DENIED);
    xi_ungrab_device(&mut f, MASTER_POINTER, XI_UNGRAB_SEQUENCE);
    let ungrab = f.drain(DENIED);

    let order = ClientByteOrder::BigEndian;
    let details = |bytes: &[u8]| -> Vec<(u16, u32, u8, u8)> {
        split_frames(bytes, order)
            .into_iter()
            .filter(|frame| frame[0] == 35)
            .map(|frame| {
                (
                    dec16(&frame[8..10], ClientByteOrder::BigEndian),
                    frame_window(frame, order),
                    frame[19],
                    frame[18],
                )
            })
            .collect()
    };
    assert_eq!(
        details(&activation),
        vec![
            (8, ROOT_WINDOW.0, 2, 1),
            (7, CROSS_PARENT.0, 1, 1),
            (7, CROSS_CHILD.0, 0, 1)
        ],
        "activation: evtype, window, detail and mode"
    );
    assert_eq!(
        details(&ungrab),
        vec![
            (8, CROSS_CHILD.0, 0, 2),
            (8, CROSS_PARENT.0, 1, 2),
            (7, ROOT_WINDOW.0, 2, 2)
        ],
        "ungrab: evtype, window, detail and mode"
    );
    assert!(f.state.active_pointer_grab.is_none());
}

/// Natural pointer copies are checked (spec l.381-385: one Receive result per recipient per
/// attempt). DENIED selects core motion, the XTEST slave's XI2 ButtonPress and
/// the master's XI2 motion on the child; ALLOWED selects core motion and ButtonPress there. With
/// every Receive call to DENIED refused, DENIED receives none of its copies and each copy is asked
/// once with the child as subject. ALLOWED's ButtonPress frame equals the no-policy run's;
/// DENIED's denied master motion no longer absorbs ALLOWED's core motion, so ALLOWED gains it.
#[test]
fn receive_cooked_pointer_copies_are_checked() {
    let run = |policy: u8| {
        let mut f = new_fixture();
        crossing_windows(&mut f);
        rx!(f, ALLOWED)
            .event_masks
            .insert(CROSS_CHILD, BUTTON_PRESS_MASK | POINTER_MOTION_MASK);
        rx!(f, DENIED)
            .event_masks
            .insert(CROSS_CHILD, POINTER_MOTION_MASK);
        rx!(f, DENIED)
            .xi2_masks
            .insert((CROSS_CHILD, XTEST_POINTER), 1 << 4);
        rx!(f, DENIED)
            .xi2_masks
            .insert((CROSS_CHILD, MASTER_POINTER), 1 << 6);
        drain_all(&mut f);
        let calls = match policy {
            0 => None,
            1 => Some(allow_all(&mut f)),
            _ => Some(deny_receive(&mut f, DENIED, |_| true)),
        };
        feed(
            &mut f,
            PointerEventKind::MotionNotify,
            CROSS_CHILD_XID,
            0,
            0x3578,
        );
        feed(
            &mut f,
            PointerEventKind::ButtonPress,
            CROSS_CHILD_XID,
            1,
            0x3579,
        );
        let streams = [DENIED, ALLOWED].map(|client| f.drain(client));
        (streams, calls.map(|calls| trace("cooked pointer", &calls)))
    };
    let (plain, _) = run(0);
    let (allowed, allow_seen) = run(1);
    let (denied, seen) = run(2);
    let (seen, allow_seen) = (seen.unwrap(), allow_seen.unwrap());
    assert_eq!(allowed, plain, "allow-all changes no bytes");
    let xi2_types: Vec<u16> = split_frames(&plain[0], ClientByteOrder::BigEndian)
        .into_iter()
        .filter(|frame| frame[0] == 35)
        .map(|frame| dec16(&frame[8..10], ClientByteOrder::BigEndian))
        .collect();
    assert_eq!(
        xi2_types,
        vec![6, 4],
        "DENIED gets the XI2 motion and ButtonPress without a policy"
    );
    assert!(!plain[1].is_empty(), "ALLOWED got the core events");
    assert!(denied[0].is_empty(), "DENIED receives none of its copies");
    let denied_frames = split_frames(&denied[1], ClientByteOrder::BigEndian);
    assert_eq!(
        denied_frames.iter().map(|f| f[0]).collect::<Vec<_>>(),
        vec![6, 4],
        "ALLOWED gains the reopened core motion before its ButtonPress"
    );
    assert_eq!(
        denied_frames[1],
        plain[1].as_slice(),
        "ALLOWED's ButtonPress frame is unchanged"
    );
    let per_client = |calls: &[ExpectedReceive], client: ClientId| -> Vec<ExpectedReceive> {
        calls
            .iter()
            .filter(|c| c.client == client)
            .cloned()
            .collect()
    };
    let motion_xi2 = call(DENIED, None, CROSS_CHILD, xi2_event(6));
    let press_xi2 = call(DENIED, None, CROSS_CHILD, xi2_event(4));
    let core = |client, n| call(client, None, CROSS_CHILD, EventDescription::core(n));
    // Allow-all: DENIED's allowed master motion absorbs the core motion, so ALLOWED's motion
    // is never asked; each copy that is written is asked once.
    assert_eq!(
        per_client(&allow_seen, DENIED),
        vec![motion_xi2.clone(), press_xi2.clone()]
    );
    assert_eq!(per_client(&allow_seen, ALLOWED), vec![core(ALLOWED, 4)]);
    // Denied: the refused master motion neither absorbs nor shadows, so DENIED's own core
    // motion and ALLOWED's core motion are asked; the slave XI2 ButtonPress once, at the write.
    assert_eq!(
        per_client(&seen, DENIED),
        vec![motion_xi2, core(DENIED, 6), press_xi2]
    );
    assert_eq!(
        per_client(&seen, ALLOWED),
        vec![core(ALLOWED, 6), core(ALLOWED, 4)]
    );
}

/// A RRSetScreenSize copy carries its own window: each receiver's three copies name the root,
/// the overlay and the root again, as event and window. A subject-only check cannot see a copy
/// whose window field is wrong.
#[test]
fn receive_resize_copies_carry_their_windows() {
    let mut f = new_fixture();
    resize_setup(&mut f);
    drain_all(&mut f);
    resize_drive(&mut f);
    for client in [DENIED, ALLOWED] {
        let order = f.state.clients[&client.0].byte_order;
        let copies: Vec<(u32, u32)> = split_frames(&f.drain(client), order)
            .into_iter()
            .filter(|frame| frame[0] == 22)
            .map(|frame| (dec32(&frame[4..8], order), dec32(&frame[8..12], order)))
            .collect();
        assert_eq!(
            copies,
            vec![
                (ROOT_WINDOW.0, ROOT_WINDOW.0),
                (COMPOSITE_OVERLAY_WINDOW.0, COMPOSITE_OVERLAY_WINDOW.0),
                (ROOT_WINDOW.0, COMPOSITE_OVERLAY_WINDOW.0),
            ],
            "{client:?}: R2 root, R3 overlay, R4 parent (the overlay as window)"
        );
    }
}
