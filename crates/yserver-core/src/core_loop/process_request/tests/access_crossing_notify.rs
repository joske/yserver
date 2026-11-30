//! Receive checks on crossing, focus, barrier and ConfigureNotify sites (PR 4c
//! plan 2: R1–R4, C1–C5, F1–F2, B1).
//!
//! Each row drives one site through its production entry under the shared runner
//! (`access_notify_support::check_row`): the Receive trace, the frames, the pinned
//! fields, the sequence and the denial's effect. Focused tests cover what a row
//! cannot express: grab chains (core and XI2, grab and ungrab legs) with a denied
//! link, the grab owner's denial, XI2-over-core dedup, the XI1 focus and state
//! batch, keyboard re-grab, grab-mask input, cooked pointer events, the per-copy
//! window and detail fields.

use super::{
    access_notify_support::{
        DENY, ExpectedReceive, FieldPins, NOTIFY_RECEIVER_ALLOWED as ALLOWED,
        NOTIFY_RECEIVER_DENIED as DENIED, NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row,
        append_event_u16, append_event_u32, check_row, receive_trace, request_opcodes,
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
    server::PresentEventSelection,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use yserver_protocol::x11::{
    ClientByteOrder, ClientId, CreateWindowRequest, ResourceId, SequenceNumber,
};

use crate::{
    core_loop::{client_io::failed_writers, xi1_focus::device_focus},
    server::XI_FIRST_EVENT,
    xinput::{
        DEVICEID_MASTER_KEYBOARD as MASTER_KEYBOARD, DEVICEID_MASTER_POINTER as MASTER_POINTER,
        DEVICEID_XTEST_KEYBOARD as XTEST_KEYBOARD, DEVICEID_XTEST_POINTER as XTEST_POINTER,
        XI_DEVICE_FOCUS_IN_OFFSET, XI_DEVICE_FOCUS_OUT_OFFSET, XI_DEVICE_KEY_STATE_NOTIFY_OFFSET,
        XI_DEVICE_STATE_NOTIFY_OFFSET,
    },
};

type Calls = Arc<Mutex<Vec<RecordedExtensionCheck>>>;

const STRUCTURE_NOTIFY: u32 = 0x0002_0000;
const SUBSTRUCTURE_NOTIFY: u32 = 0x0008_0000;
const SCREEN_WIDTH: u16 = 1280;
const SCREEN_HEIGHT: u16 = 960;
const PRESENT_EVENT_ID: u32 = 0x0003_0042;
const XI_MAJOR: u8 = 137;

const CROSS_PARENT: ResourceId = ResourceId(0x0051_0010);
const CROSS_CHILD: ResourceId = ResourceId(0x0051_0011);
const CROSS_PARENT_XID: u32 = 0xA010;
const CROSS_CHILD_XID: u32 = 0xA011;
const ENTER_LEAVE_MASK: u32 = 0x0000_0030;
const POINTER_MOTION_MASK: u32 = 0x0000_0040;
const BUTTON_PRESS_MASK: u32 = 0x0000_0004;
const XI2_ENTER_LEAVE_MASK: u64 = (1 << 7) | (1 << 8);
const CROSS_START_X: i16 = 25;
const CROSS_START_Y: i16 = 20;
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

// ---- fixtures ------------------------------------------------------------------

/// The receiver's client state, by id.
macro_rules! rx {
    ($f:expr, $c:expr) => {
        $f.state.clients.get_mut(&$c.0).expect("fixture client")
    };
}

fn new_fixture() -> NotifyFixture {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + Duration::from_secs(30);
    f
}

/// Byte orders of the three clients: the denied receiver is big-endian.
fn set_byte_orders(f: &mut NotifyFixture) {
    for (client, order) in [
        (SENDER, ClientByteOrder::LittleEndian),
        (DENIED, ClientByteOrder::BigEndian),
        (ALLOWED, ClientByteOrder::LittleEndian),
    ] {
        rx!(f, client).byte_order = order;
    }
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
    (x, y, width, height): (i16, i16, u16, u16),
) {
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
    f.state.pointer_root = (CROSS_START_X, CROSS_START_Y);
    f.state.master_sprite_root = (CROSS_START_X, CROSS_START_Y);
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
    for (client, window) in [(DENIED, denied_on), (ALLOWED, allowed_on)] {
        rx!(f, client)
            .xi2_masks
            .insert((window, MASTER_POINTER), XI2_ENTER_LEAVE_MASK);
    }
}

/// Windows and pointer for the grab rows; the receivers select nothing, so the only
/// Receive calls are the grab's own synthetic notifications.
fn grab_setup(f: &mut NotifyFixture) {
    crossing_windows(f);
    for client in [DENIED, ALLOWED] {
        rx!(f, client).event_masks.clear();
        rx!(f, client).xi2_masks.clear();
    }
}

fn assert_no_writer_failures(fixture: &NotifyFixture) {
    assert!(
        failed_writers(&fixture.state.clients).is_empty(),
        "Receive denial is not a transport failure"
    );
}

// ---- requests and server work ----------------------------------------------------

/// Sends one request from `client` and asserts it completed without disconnecting it.
fn send(f: &mut NotifyFixture, client: ClientId, sequence: u16, opcode: u8, data: u8, body: &[u8]) {
    let outcome = f
        .request(
            client,
            SequenceNumber(sequence),
            RequestHeader {
                opcode,
                data,
                length_units: u32::try_from((4 + body.len()) / 4).expect("request length"),
            },
            body,
        )
        .expect("request through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_no_writer_failures(f);
}

fn grab_pointer(
    f: &mut NotifyFixture,
    owner: ClientId,
    owner_events: bool,
    window: ResourceId,
    event_mask: u16,
    sequence: u16,
) {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&event_mask.to_le_bytes());
    body.extend_from_slice(&[1, 1]); // async pointer and keyboard modes
    body.extend_from_slice(&0_u32.to_le_bytes()); // no confinement
    body.extend_from_slice(&0_u32.to_le_bytes()); // no cursor
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    send(f, owner, sequence, 26, u8::from(owner_events), &body);
}

fn ungrab_pointer(f: &mut NotifyFixture, sequence: u16) {
    send(f, SENDER, sequence, 27, 0, &0_u32.to_le_bytes());
}

/// XIGrabDevice by `owner` on `window` with `event_mask` (0 = no mask). Its reply must be
/// a success: the owner's stream ends with a reply whose status byte is 0. The stream is
/// restored afterwards, so the rows see the synthetic frames too.
fn xi_grab_device(
    f: &mut NotifyFixture,
    owner: ClientId,
    deviceid: u16,
    window: ResourceId,
    sequence: u16,
    event_mask: u32,
) {
    let mut body = Vec::with_capacity(28);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&0_u32.to_le_bytes()); // no cursor
    body.extend_from_slice(&deviceid.to_le_bytes());
    body.extend_from_slice(&[1, 1, 0, 0]); // async modes, owner_events false, pad
    body.extend_from_slice(&u16::from(event_mask != 0).to_le_bytes()); // mask_len in 4-byte units
    if event_mask != 0 {
        body.extend_from_slice(&event_mask.to_le_bytes());
    }
    send(f, owner, sequence, XI_MAJOR, 51, &body);
    let bytes = f.drain(owner);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[8]), (1, 0), "XIGrabDevice replies success");
    write_or_buffer(rx!(f, owner), &bytes).expect("restore the owner's stream");
}

fn xi_ungrab_device(f: &mut NotifyFixture, deviceid: u16, sequence: u16) {
    let mut body = Vec::with_capacity(8);
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&deviceid.to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    send(f, DENIED, sequence, XI_MAJOR, 52, &body);
}

fn xi_grab_event_mask(deviceid: u16) -> u32 {
    if deviceid == MASTER_POINTER {
        1 << 4 // XI_ButtonPress
    } else {
        1 << 2 // XI_KeyPress
    }
}

fn set_input_focus(f: &mut NotifyFixture, window: ResourceId, sequence: u16) {
    send(
        f,
        SENDER,
        sequence,
        42,
        0,
        &[window.0.to_le_bytes(), 0u32.to_le_bytes()].concat(),
    );
}

fn set_device_focus(f: &mut NotifyFixture, window: ResourceId, device: u16, sequence: u16) {
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes()); // CurrentTime
    body.push(0); // RevertToNone
    body.push(u8::try_from(device).expect("XI1 device id fits CARD8"));
    body.extend_from_slice(&[0, 0]);
    send(f, SENDER, sequence, XI_MAJOR, 21, &body); // XI1 SetDeviceFocus
}

/// One core pointer event at the crossing's root position.
fn feed(f: &mut NotifyFixture, kind: PointerEventKind, xid: u32, detail: u8, time: u32) {
    feed_event(
        f,
        &crossing_xid_map(),
        core_pointer_event(kind, xid, detail, time, CROSS_X, CROSS_Y),
    );
}

fn core_pointer_event(
    kind: PointerEventKind,
    host_xid: u32,
    detail: u8,
    time: u32,
    root_x: i16,
    root_y: i16,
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
        root_x,
        root_y,
        // translate_host_event uses the producer window's parent-relative
        // origin plus these coordinates to recover the root position.
        event_x: root_x - host_x,
        event_y: root_y - host_y,
        state: 0,
        crossing_mode: 0,
        child: 0,
        raw_dx: 0,
        raw_dy: 0,
        device_axes: None,
        tree_change: false,
    }
}

fn feed_event(fixture: &mut NotifyFixture, xid_map: &HostXidMap, event: HostPointerEvent) {
    let dropped = pointer_event_fanout_to_state(
        &mut fixture.state,
        &mut fixture.backend,
        xid_map,
        event,
        true,
        false,
    );
    assert!(
        dropped.is_empty(),
        "pointer event fanout does not report a client disconnect"
    );
    assert_no_writer_failures(fixture);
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

fn feed_barrier_motion(fixture: &mut NotifyFixture, time: u32, x: i16, y: i16) {
    let (old_x, old_y) = fixture.state.pointer_root;
    let mut event = core_pointer_event(PointerEventKind::MotionNotify, 0, 0, time, x, y);
    event.event_x = x;
    event.event_y = y;
    event.raw_dx = i32::from(x - old_x);
    event.raw_dy = i32::from(y - old_y);
    feed_event(fixture, &HostXidMap::new(), event);
}

// ---- policies and traces ---------------------------------------------------------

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

fn per_client(calls: &[ExpectedReceive]) -> BTreeMap<u32, Vec<ExpectedReceive>> {
    let mut grouped: BTreeMap<u32, Vec<ExpectedReceive>> = BTreeMap::new();
    for call in calls {
        grouped.entry(call.client.0).or_default().push(call.clone());
    }
    grouped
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

/// Two calls for a pair of windows, `denied` first: each names its window's event.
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

// ---- descriptions, fields and effects ----------------------------------------------

/// Core ConfigureNotify (type 22); every other frame is unchecked here.
fn configure_describe(
    _: &NotifyFixture,
    _: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    (frame[0] == 22).then(|| EventDescription::core(22))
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
    (frame[0] == 35 && frame[1] == XI_MAJOR).then(|| {
        let bytes: [u8; 2] = frame[8..10].try_into().expect("evtype bytes");
        xi2_event(match order {
            ClientByteOrder::LittleEndian => u16::from_le_bytes(bytes),
            ClientByteOrder::BigEndian => u16::from_be_bytes(bytes),
        })
    })
}

/// XI1 events (the XI1 event range); the focus rows select no DeviceStateNotify.
fn xi1_describe(_: &NotifyFixture, _: ClientByteOrder, frame: &[u8]) -> Option<EventDescription> {
    let first = XI_FIRST_EVENT;
    (first..first + 20)
        .contains(&frame[0])
        .then(|| EventDescription::extension(frame[0], XI_MAJOR, u16::from(frame[0] - first)))
}

fn enc16(order: ClientByteOrder, value: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    append_event_u16(&mut bytes, order, value);
    bytes
}

fn enc32(order: ClientByteOrder, value: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    append_event_u32(&mut bytes, order, value);
    bytes
}

/// Root copies of R1–R4 carry the root's width and height.
fn size_fields(order: ClientByteOrder, width: u16, height: u16) -> FieldPins {
    vec![
        (EventDescription::core(22), 20, enc16(order, width)),
        (EventDescription::core(22), 22, enc16(order, height)),
    ]
}

/// Core Leave (detail NotifyInferior 2) and Enter (detail NotifyAncestor 0): mode 0 and
/// the focus flag of Enter.
fn core_crossing_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    vec![
        (EventDescription::core(8), 1, vec![2]),
        (EventDescription::core(8), 30, vec![0]),
        (EventDescription::core(7), 1, vec![0]),
        (EventDescription::core(7), 30, vec![0]),
        (EventDescription::core(7), 31, vec![3]),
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
        device_focus(&f.state, XTEST_KEYBOARD).focus,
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

// ---- rows: R1–R4 ConfigureNotify ---------------------------------------------------

/// RRSetMonitor's root ConfigureNotify (800x600) to both root selectors. Both copies are
/// on the root, so the event and window fields are pinned too.
const R1_MONITOR_ROOT: Row = Row {
    name: "R1 root ConfigureNotify from RRSetMonitor",
    setup: |f| {
        set_byte_orders(f);
        rx!(f, DENIED)
            .event_masks
            .insert(ROOT_WINDOW, STRUCTURE_NOTIFY);
        rx!(f, ALLOWED)
            .event_masks
            .insert(ROOT_WINDOW, STRUCTURE_NOTIFY);
    },
    drive: |f| {
        let name = f.state.atoms.intern("PR4C_CONFIGURE_NOTIFY", false).0;
        let mut body = Vec::with_capacity(28);
        body.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
        body.extend_from_slice(&name.to_le_bytes());
        body.extend_from_slice(&[0, 0]); // primary=false, automatic=false
        body.extend_from_slice(&0_u16.to_le_bytes()); // no output ids
        body.extend_from_slice(&0_i16.to_le_bytes());
        body.extend_from_slice(&0_i16.to_le_bytes());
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
    expect: |_| {
        let request = request_opcodes(128, yserver_protocol::x11::randr::RR_SET_MONITOR);
        vec![
            call(DENIED, request, ROOT_WINDOW, EventDescription::core(22)),
            call(ALLOWED, request, ROOT_WINDOW, EventDescription::core(22)),
        ]
    },
    order: Order::PerClient,
    describe: configure_describe,
    fields: |_, order| {
        let mut pins = size_fields(order, 800, 600);
        pins.push((EventDescription::core(22), 4, enc32(order, ROOT_WINDOW.0)));
        pins.push((EventDescription::core(22), 8, enc32(order, ROOT_WINDOW.0)));
        pins
    },
    effects: |f| format!("monitors {}", f.state.randr_client_monitors.len()),
};

/// RRSetScreenSize. The root gets the StructureNotify copy (R2, to both root selectors
/// because DENIED selects both root bits) and the parent SubstructureNotify copy (R4,
/// for the overlay's parent); the overlay gets its StructureNotify copy (R3). DENIED
/// receives three copies, in that emitter order; ALLOWED receives R2.
fn resize_setup(f: &mut NotifyFixture) {
    set_byte_orders(f);
    f.state
        .resources
        .materialize_cow_resource(WindowHandle::from_raw_for_test(COMPOSITE_OVERLAY_WINDOW.0));
    rx!(f, ALLOWED)
        .event_masks
        .insert(ROOT_WINDOW, STRUCTURE_NOTIFY);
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
    f.state.present_event_selections.insert(
        PRESENT_EVENT_ID,
        PresentEventSelection {
            owner: DENIED,
            window: COMPOSITE_OVERLAY_WINDOW,
            event_mask: yserver_protocol::x11::present::EVENT_MASK_CONFIGURE_NOTIFY,
        },
    );
}

fn resize_drive(f: &mut NotifyFixture) {
    let mut body = Vec::with_capacity(16);
    body.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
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

const R234_SCREEN_RESIZE: Row = Row {
    name: "R2+R3+R4 ConfigureNotify from a screen resize",
    setup: resize_setup,
    drive: resize_drive,
    expect: |_| {
        let request = request_opcodes(128, yserver_protocol::x11::randr::RR_SET_SCREEN_SIZE);
        vec![
            call(DENIED, request, ROOT_WINDOW, EventDescription::core(22)),
            call(
                DENIED,
                request,
                COMPOSITE_OVERLAY_WINDOW,
                EventDescription::core(22),
            ),
            call(DENIED, request, ROOT_WINDOW, EventDescription::core(22)),
            call(ALLOWED, request, ROOT_WINDOW, EventDescription::core(22)),
        ]
    },
    order: Order::PerClient,
    describe: configure_describe,
    fields: |_, order| size_fields(order, SCREEN_WIDTH, SCREEN_HEIGHT),
    effects: resize_effects,
};

// ---- rows: C1 and C3 Enter/Leave, one window per receiver -----------------------------

const C1_CORE_OLD_WINDOW_DENIED: Row = Row {
    name: "C1 core Leave and Enter, DENIED selects the old window",
    setup: |f| select_core_crossings(f, CROSS_PARENT, CROSS_CHILD),
    drive: run_explicit_parent_child_crossings,
    expect: |_| {
        pair(
            None,
            core_event,
            (DENIED, CROSS_PARENT),
            (ALLOWED, CROSS_CHILD),
        )
    },
    order: Order::PerClient,
    describe: core_crossing_describe,
    fields: core_crossing_fields,
    effects: pointer_effects,
};

const C1_CORE_NEW_WINDOW_DENIED: Row = Row {
    name: "C1 core Enter and Leave, DENIED selects the new window",
    setup: |f| select_core_crossings(f, CROSS_CHILD, CROSS_PARENT),
    drive: run_explicit_parent_child_crossings,
    expect: |_| {
        pair(
            None,
            core_event,
            (DENIED, CROSS_CHILD),
            (ALLOWED, CROSS_PARENT),
        )
    },
    order: Order::PerClient,
    describe: core_crossing_describe,
    fields: core_crossing_fields,
    effects: pointer_effects,
};

const C3_XI2_OLD_WINDOW_DENIED: Row = Row {
    name: "C3 XI2 Leave and Enter, DENIED selects the old window",
    setup: |f| select_xi2_crossings(f, CROSS_PARENT, CROSS_CHILD),
    drive: run_explicit_parent_child_crossings,
    expect: |_| {
        pair(
            None,
            xi2_crossing_event,
            (DENIED, CROSS_PARENT),
            (ALLOWED, CROSS_CHILD),
        )
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: xi2_crossing_fields,
    effects: pointer_effects,
};

const C3_XI2_NEW_WINDOW_DENIED: Row = Row {
    name: "C3 XI2 Enter and Leave, DENIED selects the new window",
    setup: |f| select_xi2_crossings(f, CROSS_CHILD, CROSS_PARENT),
    drive: run_explicit_parent_child_crossings,
    expect: |_| {
        pair(
            None,
            xi2_crossing_event,
            (DENIED, CROSS_CHILD),
            (ALLOWED, CROSS_PARENT),
        )
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: xi2_crossing_fields,
    effects: pointer_effects,
};

// ---- rows: C5 XIGrabDevice and XIUngrabDevice -----------------------------------------

/// Pointer activation by DENIED's grab on the child: the root (8), the parent (7) and the
/// child (7), all NotifyGrab (mode 1). The per-window details are in
/// `receive_xi_pointer_grab_chain_details`.
const C5_GRAB_POINTER: Row = Row {
    name: "C5 XIGrabDevice synthetic pointer notifications",
    setup: grab_setup,
    drive: |f| {
        xi_grab_device(
            f,
            DENIED,
            MASTER_POINTER,
            CROSS_CHILD,
            XI_GRAB_SEQUENCE,
            xi_grab_event_mask(MASTER_POINTER),
        );
    },
    expect: |_| {
        let request = request_opcodes(XI_MAJOR, 51);
        vec![
            call(DENIED, request, ROOT_WINDOW, xi2_event(8)),
            call(DENIED, request, CROSS_PARENT, xi2_event(7)),
            call(DENIED, request, CROSS_CHILD, xi2_event(7)),
        ]
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: |_, _| vec![(xi2_event(7), 18, vec![1]), (xi2_event(8), 18, vec![1])],
    effects: pointer_effects,
};

/// XIUngrabDevice by DENIED: the NotifyUngrab chain (mode 2) of the child's grab.
const C5_UNGRAB_POINTER: Row = Row {
    name: "C5 XIUngrabDevice synthetic pointer notifications",
    setup: |f| {
        grab_setup(f);
        xi_grab_device(
            f,
            DENIED,
            MASTER_POINTER,
            CROSS_CHILD,
            XI_GRAB_SEQUENCE,
            xi_grab_event_mask(MASTER_POINTER),
        );
    },
    drive: |f| xi_ungrab_device(f, MASTER_POINTER, XI_UNGRAB_SEQUENCE),
    expect: |_| {
        let request = request_opcodes(XI_MAJOR, 52);
        vec![
            call(DENIED, request, CROSS_CHILD, xi2_event(8)),
            call(DENIED, request, CROSS_PARENT, xi2_event(8)),
            call(DENIED, request, ROOT_WINDOW, xi2_event(7)),
        ]
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: |_, _| vec![(xi2_event(7), 18, vec![2]), (xi2_event(8), 18, vec![2])],
    effects: pointer_effects,
};

// ---- rows: F1 and F2 focus, one window per receiver ------------------------------------

fn focus_windows(f: &mut NotifyFixture) {
    set_byte_orders(f);
    create_window(f, FOCUS_WINDOW, ROOT_WINDOW, (0, 0, 80, 60));
    create_window(f, FOCUS_OTHER, ROOT_WINDOW, (100, 0, 80, 60));
}

/// Focus moves from FOCUS_WINDOW to FOCUS_OTHER. Each receiver selects XI2 focus on one
/// window of the pair.
fn xi2_focus_setup(f: &mut NotifyFixture, denied_on: ResourceId, allowed_on: ResourceId) {
    focus_windows(f);
    set_input_focus(f, FOCUS_WINDOW, 50);
    for (client, window) in [(DENIED, denied_on), (ALLOWED, allowed_on)] {
        rx!(f, client).xi2_masks.insert(
            (window, MASTER_KEYBOARD),
            (1 << XI_FOCUS_IN) | (1 << XI_FOCUS_OUT),
        );
    }
}

fn xi2_focus_drive(f: &mut NotifyFixture) {
    set_input_focus(f, FOCUS_OTHER, 51);
    assert_eq!(f.state.core_focus.raw, FOCUS_OTHER.0);
}

fn xi2_focus_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    vec![
        (xi2_event(XI_FOCUS_OUT), 18, vec![0]),
        (xi2_event(XI_FOCUS_OUT), 19, vec![3]),
        (xi2_event(XI_FOCUS_IN), 18, vec![0]),
        (xi2_event(XI_FOCUS_IN), 19, vec![3]),
    ]
}

const F1_XI2_OLD_WINDOW_DENIED: Row = Row {
    name: "F1 XI2 FocusOut and FocusIn, DENIED selects the old window",
    setup: |f| xi2_focus_setup(f, FOCUS_WINDOW, FOCUS_OTHER),
    drive: xi2_focus_drive,
    expect: |_| {
        pair(
            request_opcodes(42, 0),
            focus_out_in,
            (DENIED, FOCUS_WINDOW),
            (ALLOWED, FOCUS_OTHER),
        )
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: xi2_focus_fields,
    effects: focus_effects,
};

const F1_XI2_NEW_WINDOW_DENIED: Row = Row {
    name: "F1 XI2 FocusIn and FocusOut, DENIED selects the new window",
    setup: |f| xi2_focus_setup(f, FOCUS_OTHER, FOCUS_WINDOW),
    drive: xi2_focus_drive,
    expect: |_| {
        pair(
            request_opcodes(42, 0),
            focus_out_in,
            (DENIED, FOCUS_OTHER),
            (ALLOWED, FOCUS_WINDOW),
        )
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: xi2_focus_fields,
    effects: focus_effects,
};

/// XI1 keyboard focus move (SetDeviceFocus). The receivers select only the focus
/// classes, not DeviceStateNotify, so the state batch stays out of these rows.
fn xi1_focus_setup(f: &mut NotifyFixture, denied_on: ResourceId, allowed_on: ResourceId) {
    focus_windows(f);
    let keyboard = XTEST_KEYBOARD;
    set_device_focus(f, FOCUS_WINDOW, keyboard, 60);
    let focus_in =
        (u32::from(keyboard) << 8) | u32::from(XI_FIRST_EVENT + XI_DEVICE_FOCUS_IN_OFFSET);
    let focus_out =
        (u32::from(keyboard) << 8) | u32::from(XI_FIRST_EVENT + XI_DEVICE_FOCUS_OUT_OFFSET);
    for (client, window) in [(DENIED, denied_on), (ALLOWED, allowed_on)] {
        rx!(f, client)
            .xi1_window_event_classes
            .entry(window)
            .or_default()
            .extend([focus_in, focus_out]);
    }
}

fn xi1_focus_drive(f: &mut NotifyFixture) {
    let keyboard = XTEST_KEYBOARD;
    set_device_focus(f, FOCUS_OTHER, keyboard, 61);
    assert_eq!(device_focus(&f.state, keyboard).focus, FOCUS_OTHER.0);
}

fn xi1_focus_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    let keyboard = XTEST_KEYBOARD as u8;
    vec![
        (xi1_focus_event(false), 1, vec![3]),
        (xi1_focus_event(true), 1, vec![3]),
        (xi1_focus_event(false), 12, vec![0]),
        (xi1_focus_event(true), 12, vec![0]),
        (xi1_focus_event(false), 13, vec![keyboard]),
        (xi1_focus_event(true), 13, vec![keyboard]),
    ]
}

const F2_XI1_OLD_WINDOW_DENIED: Row = Row {
    name: "F2 XI1 DeviceFocusOut and DeviceFocusIn, DENIED selects the old window",
    setup: |f| xi1_focus_setup(f, FOCUS_WINDOW, FOCUS_OTHER),
    drive: xi1_focus_drive,
    expect: |_| {
        pair(
            request_opcodes(XI_MAJOR, 21),
            xi1_focus_out_in,
            (DENIED, FOCUS_WINDOW),
            (ALLOWED, FOCUS_OTHER),
        )
    },
    order: Order::PerClient,
    describe: xi1_describe,
    fields: xi1_focus_fields,
    effects: focus_effects,
};

const F2_XI1_NEW_WINDOW_DENIED: Row = Row {
    name: "F2 XI1 DeviceFocusIn and DeviceFocusOut, DENIED selects the new window",
    setup: |f| xi1_focus_setup(f, FOCUS_OTHER, FOCUS_WINDOW),
    drive: xi1_focus_drive,
    expect: |_| {
        pair(
            request_opcodes(XI_MAJOR, 21),
            xi1_focus_out_in,
            (DENIED, FOCUS_OTHER),
            (ALLOWED, FOCUS_WINDOW),
        )
    },
    order: Order::PerClient,
    describe: xi1_describe,
    fields: xi1_focus_fields,
    effects: focus_effects,
};

// ---- rows: B1 barrier selectors ---------------------------------------------------------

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

const B1_BARRIER_SELECTORS: Row = Row {
    name: "B1 BarrierHit and BarrierLeave to the barrier selectors",
    setup: barrier_setup,
    drive: barrier_drive,
    expect: |_| {
        [DENIED, ALLOWED]
            .into_iter()
            .flat_map(|client| {
                [25, 26].map(|evtype| call(client, None, BARRIER_WINDOW, xi2_event(evtype)))
            })
            .collect()
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: |_, order| {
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
    effects: barrier_effects,
};

// ---- the rows ---------------------------------------------------------------------------

const ROWS: &[Row] = &[
    R1_MONITOR_ROOT,
    R234_SCREEN_RESIZE,
    C1_CORE_OLD_WINDOW_DENIED,
    C1_CORE_NEW_WINDOW_DENIED,
    C3_XI2_OLD_WINDOW_DENIED,
    C3_XI2_NEW_WINDOW_DENIED,
    C5_GRAB_POINTER,
    C5_UNGRAB_POINTER,
    F1_XI2_OLD_WINDOW_DENIED,
    F1_XI2_NEW_WINDOW_DENIED,
    F2_XI1_OLD_WINDOW_DENIED,
    F2_XI1_NEW_WINDOW_DENIED,
    B1_BARRIER_SELECTORS,
];

#[test]
fn receive_crossing_sites() {
    for row in ROWS {
        check_row(row);
    }
}

// ---- focused ----------------------------------------------------------------------------

/// The window a frame reports: a core crossing's event window (offset 12), or an XI2
/// event's (offset 24), in the receiver's byte order.
fn frame_window(frame: &[u8], order: ClientByteOrder) -> u32 {
    let at = if frame[0] == 35 { 24 } else { 12 };
    let bytes: [u8; 4] = frame[at..at + 4].try_into().expect("window bytes");
    match order {
        ClientByteOrder::LittleEndian => u32::from_le_bytes(bytes),
        ClientByteOrder::BigEndian => u32::from_be_bytes(bytes),
    }
}

/// (type, window, detail, mode) of every core crossing frame of `bytes`.
fn core_details(bytes: &[u8], order: ClientByteOrder) -> Vec<(u8, u32, u8, u8)> {
    split_frames(bytes, order)
        .into_iter()
        .filter(|frame| matches!(frame[0], 7 | 8))
        .map(|frame| (frame[0], frame_window(frame, order), frame[1], frame[30]))
        .collect()
}

/// Core and XI2 GrabPointer on the parent, then UngrabPointer, with the grab's child
/// link denied. Each phase's trace is checked per client; the denied link drops only its
/// own frame; the mode is 1 for the grab and 2 for the ungrab; the grab state follows.
#[test]
fn receive_pointer_grab_chains_drop_only_the_denied_link() {
    for xi2 in [false, true] {
        let run = |deny: bool| {
            let mut f = new_fixture();
            if xi2 {
                grab_setup(&mut f);
                f.state.pointer_root = (CROSS_X, CROSS_Y);
                f.state.master_sprite_root = (CROSS_X, CROSS_Y);
                for client in [DENIED, ALLOWED] {
                    for window in [CROSS_PARENT, CROSS_CHILD] {
                        rx!(f, client)
                            .xi2_masks
                            .insert((window, MASTER_POINTER), XI2_ENTER_LEAVE_MASK);
                    }
                }
            } else {
                select_core_on_both(&mut f);
                f.state.pointer_root = (CROSS_X, CROSS_Y);
                f.state.master_sprite_root = (CROSS_X, CROSS_Y);
            }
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
            let all = trace("ungrab chain", &calls);
            let ungrab_trace = all[grab_trace.len()..].to_vec();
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
            per_client(&allow_grab_trace),
            per_client(&grab_want),
            "xi2={xi2}: grab chain order"
        );
        assert_eq!(
            per_client(&denied_grab_trace),
            per_client(&grab_want),
            "xi2={xi2}: every grab link is checked"
        );
        assert_eq!(
            per_client(&allow_ungrab_trace),
            per_client(&ungrab_want),
            "xi2={xi2}: ungrab chain order"
        );
        assert_eq!(
            per_client(&denied_ungrab_trace),
            per_client(&ungrab_want),
            "xi2={xi2}: ungrab links are not denied"
        );

        // The mode of every frame: NotifyGrab (1) for the grab, NotifyUngrab (2) for the ungrab.
        let order = ClientByteOrder::BigEndian;
        for stream in [&allow_grab[0], &denied_grab[0]] {
            for frame in split_frames(stream, order)
                .into_iter()
                .filter(|f| matches!(f[0], 7 | 8) || f[0] == 35)
            {
                let mode = if frame[0] == 35 { frame[18] } else { frame[30] };
                assert_eq!(mode, 1, "xi2={xi2}: NotifyGrab mode");
            }
        }
        for stream in [&allow_ungrab[0], &denied_ungrab[0]] {
            for frame in split_frames(stream, order)
                .into_iter()
                .filter(|f| matches!(f[0], 7 | 8) || f[0] == 35)
            {
                let mode = if frame[0] == 35 { frame[18] } else { frame[30] };
                assert_eq!(mode, 2, "xi2={xi2}: NotifyUngrab mode");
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

        if !xi2 {
            // Core details: Leave of the child (detail 0), Enter of the parent (detail 2).
            assert_eq!(
                core_details(&allow_grab[0], order),
                vec![(8, CROSS_CHILD.0, 0, 1), (7, CROSS_PARENT.0, 2, 1)],
                "core grab frames: window, detail and mode"
            );
            assert_eq!(
                core_details(&allow_ungrab[0], order),
                vec![(8, CROSS_PARENT.0, 2, 2), (7, CROSS_CHILD.0, 0, 2)],
                "core ungrab frames: window, detail and mode"
            );
        }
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
        let calls_seen = trace("grabbed crossing", &calls);
        let streams = [DENIED, ALLOWED].map(|client| f.drain(client));
        (f, calls_seen, streams)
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
        per_client(&allow_trace),
        per_client(&both),
        "the core form is not a second check"
    );
    assert_eq!(per_client(&denied_trace), per_client(&both));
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
        let seen = trace("barrier owner", &calls);
        let streams = [SENDER, DENIED, ALLOWED].map(|client| f.drain(client));
        (f, seen, streams)
    };
    let (allow_f, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let owner_hit = call(SENDER, None, BARRIER_WINDOW, xi2_event(25));
    assert_eq!(allow_trace, vec![owner_hit.clone()]);
    assert_eq!(denied_trace, vec![owner_hit]);
    let has_hit = |bytes: &[u8], order| {
        split_frames(bytes, order)
            .into_iter()
            .any(|frame| xi2_describe(&denied_f, order, frame) == Some(xi2_event(25)))
    };
    let order_of = |client: ClientId| denied_f.state.clients[&client.0].byte_order;
    assert!(
        has_hit(&allow_streams[0], order_of(SENDER)),
        "allow-all delivers it to the owner"
    );
    assert!(
        !has_hit(&denied_streams[0], order_of(SENDER)),
        "the owner loses its BarrierHit"
    );
    assert!(
        !has_hit(&denied_streams[1], order_of(DENIED)),
        "DENIED gets no BarrierHit"
    );
    assert!(
        !has_hit(&denied_streams[2], order_of(ALLOWED)),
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
    let keyboard = XTEST_KEYBOARD;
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
        let focus_class =
            (u32::from(keyboard) << 8) | u32::from(XI_FIRST_EVENT + XI_DEVICE_FOCUS_IN_OFFSET);
        let state_class =
            (u32::from(keyboard) << 8) | u32::from(XI_FIRST_EVENT + XI_DEVICE_STATE_NOTIFY_OFFSET);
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
        set_device_focus(&mut f, FOCUS_WINDOW, keyboard, 61);
        let seen = trace("xi1 batches", &calls);
        let streams = [DENIED, ALLOWED].map(|client| f.drain(client));
        (f, seen, streams)
    };
    let expected = |client| {
        [
            call(client, request_opcodes(XI_MAJOR, 21), FOCUS_WINDOW, focus),
            ExpectedReceive {
                client,
                request: request_opcodes(XI_MAJOR, 21),
                subject: EventSubject::Window(FOCUS_WINDOW),
                events: batch.clone(),
            },
        ]
    };
    let both = [expected(DENIED), expected(ALLOWED)].concat();
    let (_, allow_trace, allow_streams) = run(None);
    assert_eq!(
        per_client(&allow_trace),
        per_client(&both),
        "focus, then the batch, per client"
    );

    for deny in [vec![focus], batch.clone()] {
        let deny_focus = deny.len() == 1;
        let (f, seen, streams) = run(Some(deny));
        assert_eq!(per_client(&seen), per_client(&both), "every check is made");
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
/// old window's FocusOut precedes the new window's FocusIn.
#[test]
fn receive_xi_keyboard_regrab_orders_focus_out_before_in() {
    let mut f = new_fixture();
    grab_setup(&mut f);
    let keyboard = MASTER_KEYBOARD;
    // No selections: the synthetic notifications go to the grab owner only.
    drain_all(&mut f);
    let calls = allow_all(&mut f);
    let mask = xi_grab_event_mask(keyboard);
    xi_grab_device(
        &mut f,
        DENIED,
        keyboard,
        CROSS_CHILD,
        XI_GRAB_SEQUENCE,
        mask,
    );
    xi_grab_device(
        &mut f,
        DENIED,
        keyboard,
        CROSS_PARENT,
        XI_REGRAB_SEQUENCE,
        mask,
    );
    assert!(
        f.state.active_keyboard_grab.is_some(),
        "the re-grab is active"
    );

    let request = request_opcodes(XI_MAJOR, 51);
    let denied: Vec<ExpectedReceive> = trace("keyboard regrab", &calls)
        .into_iter()
        .filter(|seen| seen.client == DENIED)
        .collect();
    assert_eq!(
        denied,
        vec![
            call(DENIED, request, CROSS_CHILD, xi2_event(XI_FOCUS_IN)),
            call(DENIED, request, CROSS_CHILD, xi2_event(XI_FOCUS_OUT)),
            call(DENIED, request, CROSS_PARENT, xi2_event(XI_FOCUS_IN)),
        ],
        "activation, then the old window's FocusOut before the new window's FocusIn"
    );
    assert!(
        trace("keyboard regrab", &calls)
            .iter()
            .all(|seen| seen.client == DENIED),
        "the grab's notifications reach only the owner"
    );
    assert_no_writer_failures(&f);
}

/// A ButtonPress delivered through the XIGrabDevice mask (not XISelectEvents) arrives
/// unchanged when the owner's synthetic activation is denied, and adds no Receive call.
#[test]
fn receive_xi_pointer_grab_event_is_unchecked() {
    let run = |deny_activation: bool| {
        let mut f = new_fixture();
        grab_setup(&mut f);
        drain_all(&mut f);
        let activation = request_opcodes(XI_MAJOR, 51);
        let calls = if deny_activation {
            deny_receive(&mut f, DENIED, move |c| c.request == activation)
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
        let seen = trace("pointer grab mask", &calls);
        (f, stream, seen)
    };
    let (_, allow_stream, _) = run(false);
    let (denied_f, denied_stream, seen) = run(true);
    assert_eq!(
        denied_stream, allow_stream,
        "the grab-mask ButtonPress arrives unchanged"
    );
    let frames = split_frames(&denied_stream, ClientByteOrder::BigEndian);
    assert_eq!(frames.len(), 1, "one XI2 ButtonPress");
    assert_eq!(frames[0][8..10], [0, 4], "evtype 4 (ButtonPress)");
    assert!(
        seen.iter().all(|call| call.events != vec![xi2_event(4)]),
        "no Receive call for the ButtonPress"
    );
    assert!(
        denied_f.state.active_pointer_grab.is_some(),
        "the button does not end the grab"
    );
}

/// XIGrabDevice on the child: the activation chain is ROOT (evtype 8, detail 2), the parent
/// (evtype 7, detail 1) and the child (evtype 7, detail 0), all NotifyGrab (mode 1). The
/// ungrab is the reverse chain with mode 2. Each frame's window, detail and mode are
/// checked in the receiver's byte order.
#[test]
fn receive_xi_pointer_grab_chain_details() {
    let mut f = new_fixture();
    grab_setup(&mut f);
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
                let evtype = u16::from_be_bytes([frame[8], frame[9]]);
                (evtype, frame_window(frame, order), frame[19], frame[18])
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

/// Cooked pointer events are not checked: motion and ButtonPress, in core and XI2 form
/// (the XI2 ButtonPress and motion are selected on the XTEST pointer), arrive unchanged
/// under a deny-all policy, and no Receive call is recorded for them.
#[test]
fn receive_core_cooked_pointer_unchecked() {
    let run = |deny_all: bool| {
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
        let calls = if deny_all {
            f.install_policy(|_, _| DENY)
        } else {
            allow_all(&mut f)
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
        (streams, trace("cooked pointer", &calls))
    };
    let (plain, _) = run(false);
    let (denied, seen) = run(true);
    assert_eq!(
        denied, plain,
        "cooked motion and ButtonPress arrive unchanged"
    );
    let order = ClientByteOrder::BigEndian;
    let xi2_types: Vec<u16> = split_frames(&plain[0], order)
        .into_iter()
        .filter(|frame| frame[0] == 35)
        .map(|frame| u16::from_be_bytes([frame[8], frame[9]]))
        .collect();
    assert_eq!(
        xi2_types,
        vec![6, 4],
        "DENIED gets the XI2 motion and ButtonPress"
    );
    assert!(!plain[1].is_empty(), "ALLOWED got the core events");
    assert!(seen.is_empty(), "no Receive call for cooked pointer events");
}

/// A RRSetScreenSize copy carries its own window: DENIED's three copies (root, overlay,
/// root again) name the root, the overlay and the root's child as event and window. A
/// subject-only check cannot see a copy whose window field is wrong.
#[test]
fn receive_resize_copies_carry_their_windows() {
    let mut f = new_fixture();
    resize_setup(&mut f);
    drain_all(&mut f);
    resize_drive(&mut f);
    let order = f.state.clients[&DENIED.0].byte_order;
    let copies: Vec<(u32, u32)> = split_frames(&f.drain(DENIED), order)
        .into_iter()
        .filter(|frame| frame[0] == 22)
        .map(|frame| {
            // ConfigureNotify: event window at 4, window at 8, in the receiver's byte order.
            let at = |offset: usize| {
                let bytes: [u8; 4] = frame[offset..offset + 4].try_into().expect("window bytes");
                match order {
                    ClientByteOrder::LittleEndian => u32::from_le_bytes(bytes),
                    ClientByteOrder::BigEndian => u32::from_be_bytes(bytes),
                }
            };
            (at(4), at(8))
        })
        .collect();
    assert_eq!(
        copies,
        vec![
            (ROOT_WINDOW.0, ROOT_WINDOW.0),
            (COMPOSITE_OVERLAY_WINDOW.0, COMPOSITE_OVERLAY_WINDOW.0),
            (ROOT_WINDOW.0, COMPOSITE_OVERLAY_WINDOW.0),
        ],
        "R2 root, R3 overlay, R4 parent (the overlay as window)"
    );
}
