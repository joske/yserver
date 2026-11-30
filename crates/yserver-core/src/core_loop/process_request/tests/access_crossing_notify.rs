//! Receive checks on crossing, focus, barrier and ConfigureNotify sites (PR 4c
//! plan 2: R1–R4, C1–C5, F1–F2, B1).
//!
//! Each row drives one site through its production entry under the shared runner
//! (`access_notify_support::check_row`): the Receive trace, the frames, the pinned
//! fields, the sequence and the denial's effect. Focused tests cover what a row
//! cannot express: grab chains and their denied links, XI2-over-core dedup, a grab
//! owner's denial, the XI1 focus and state batch, keyboard re-grab, grab-mask input
//! and cooked pointer events.

use super::{
    access_notify_support::{
        DENY, ExpectedReceive, FieldPins, NOTIFY_RECEIVER_ALLOWED as ALLOWED,
        NOTIFY_RECEIVER_DENIED as DENIED, NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row,
        append_event_u16, append_event_u32, check_row, receive_trace, request_opcodes,
        split_frames,
    },
    extensions::ExtensionHook,
    *,
};
use crate::{
    access::{Decision, EventDescription, EventSubject},
    backend::WindowHandle,
    core_loop::{message::InputOrigin, process_request::RequestOutcome},
    host_x11::{HostPointerEvent, HostXidMap, PointerEventKind},
    resources::{COMPOSITE_OVERLAY_WINDOW, ROOT_WINDOW},
    server::PresentEventSelection,
};
use std::{collections::BTreeMap, time::Duration};
use yserver_protocol::x11::{ClientByteOrder, ClientId, CreateWindowRequest, ResourceId};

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

// ---- fixtures ----------------------------------------------------------------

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
        f.state
            .clients
            .get_mut(&client.0)
            .expect("fixture client")
            .byte_order = order;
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
    for (client, window) in [(DENIED, denied_on), (ALLOWED, allowed_on)] {
        f.state
            .clients
            .get_mut(&client.0)
            .expect("receiver")
            .event_masks
            .insert(window, ENTER_LEAVE_MASK);
    }
}

/// Core Enter/Leave on both windows for both receivers (the focused grab tests).
fn select_core_on_both(f: &mut NotifyFixture) {
    crossing_windows(f);
    for client in [DENIED, ALLOWED] {
        let state = f.state.clients.get_mut(&client.0).expect("receiver");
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
        f.state
            .clients
            .get_mut(&client.0)
            .expect("receiver")
            .xi2_masks
            .insert(
                (window, crate::xinput::DEVICEID_MASTER_POINTER),
                XI2_ENTER_LEAVE_MASK,
            );
    }
}

/// Windows and pointer for the grab rows; the receivers select nothing, so the only
/// Receive calls are the grab's own synthetic notifications.
fn grab_setup(f: &mut NotifyFixture) {
    crossing_windows(f);
    for client in [DENIED, ALLOWED] {
        let state = f.state.clients.get_mut(&client.0).expect("receiver");
        state.event_masks.clear();
        state.xi2_masks.clear();
    }
}

fn assert_no_writer_failures(fixture: &NotifyFixture) {
    assert!(
        crate::core_loop::client_io::failed_writers(&fixture.state.clients).is_empty(),
        "Receive denial is not a transport failure"
    );
}

// ---- requests and server work ------------------------------------------------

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

fn feed_core_pointer_event(
    fixture: &mut NotifyFixture,
    xid_map: &HostXidMap,
    event: HostPointerEvent,
) {
    let dropped = crate::core_loop::pointer_fanout::pointer_event_fanout_to_state(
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
fn run_explicit_parent_child_crossings(fixture: &mut NotifyFixture) {
    let xid_map = crossing_xid_map();
    feed_core_pointer_event(
        fixture,
        &xid_map,
        core_pointer_event(
            PointerEventKind::LeaveNotify,
            CROSS_PARENT_XID,
            2,
            0x1357,
            CROSS_X,
            CROSS_Y,
        ),
    );
    feed_core_pointer_event(
        fixture,
        &xid_map,
        core_pointer_event(
            PointerEventKind::EnterNotify,
            CROSS_CHILD_XID,
            0,
            0x1357,
            CROSS_X,
            CROSS_Y,
        ),
    );
    feed_core_pointer_event(
        fixture,
        &xid_map,
        core_pointer_event(
            PointerEventKind::MotionNotify,
            CROSS_CHILD_XID,
            0,
            0x1358,
            CROSS_X,
            CROSS_Y,
        ),
    );
    assert_eq!(fixture.state.pointer_root, (CROSS_X, CROSS_Y));
}

fn grab_pointer(
    fixture: &mut NotifyFixture,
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
    let outcome = fixture
        .request(
            owner,
            yserver_protocol::x11::SequenceNumber(sequence),
            RequestHeader {
                opcode: 26,
                data: u8::from(owner_events),
                length_units: 6,
            },
            &body,
        )
        .expect("GrabPointer through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_no_writer_failures(fixture);
}

/// XIGrabDevice by `owner` on `window` with `event_mask` (0 = no mask).
fn xi_grab_device(
    fixture: &mut NotifyFixture,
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
    let outcome = fixture
        .request(
            owner,
            yserver_protocol::x11::SequenceNumber(sequence),
            RequestHeader {
                opcode: XI_MAJOR,
                data: 51,
                length_units: if event_mask == 0 { 6 } else { 7 },
            },
            &body,
        )
        .expect("XIGrabDevice through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_no_writer_failures(fixture);
}

fn xi_ungrab_device(fixture: &mut NotifyFixture, owner: ClientId, deviceid: u16, sequence: u16) {
    let mut body = Vec::with_capacity(8);
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&deviceid.to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    let outcome = fixture
        .request(
            owner,
            yserver_protocol::x11::SequenceNumber(sequence),
            RequestHeader {
                opcode: XI_MAJOR,
                data: 52,
                length_units: 3,
            },
            &body,
        )
        .expect("XIUngrabDevice through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_no_writer_failures(fixture);
}

fn xi_grab_event_mask(deviceid: u16) -> u32 {
    if deviceid == crate::xinput::DEVICEID_MASTER_POINTER {
        1 << 4 // XI_ButtonPress
    } else {
        1 << 2 // XI_KeyPress
    }
}

fn set_input_focus(fixture: &mut NotifyFixture, window: ResourceId, sequence: u16) {
    let outcome = fixture
        .request(
            SENDER,
            yserver_protocol::x11::SequenceNumber(sequence),
            RequestHeader {
                opcode: 42,
                data: 0,
                length_units: 3,
            },
            &[window.0.to_le_bytes(), 0u32.to_le_bytes()].concat(),
        )
        .expect("SetInputFocus through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_no_writer_failures(fixture);
}

fn set_device_focus(fixture: &mut NotifyFixture, window: ResourceId, device: u16, sequence: u16) {
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes()); // CurrentTime
    body.push(0); // RevertToNone
    body.push(u8::try_from(device).expect("XI1 device id fits CARD8"));
    body.extend_from_slice(&[0, 0]);
    let outcome = fixture
        .request(
            SENDER,
            yserver_protocol::x11::SequenceNumber(sequence),
            RequestHeader {
                opcode: XI_MAJOR,
                data: 21, // XI1 SetDeviceFocus
                length_units: 4,
            },
            &body,
        )
        .expect("SetDeviceFocus through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_no_writer_failures(fixture);
}

fn feed_barrier_motion(fixture: &mut NotifyFixture, time: u32, x: i16, y: i16) {
    let (old_x, old_y) = fixture.state.pointer_root;
    let mut event = core_pointer_event(PointerEventKind::MotionNotify, 0, 0, time, x, y);
    event.event_x = x;
    event.event_y = y;
    event.raw_dx = i32::from(x - old_x);
    event.raw_dy = i32::from(y - old_y);
    feed_core_pointer_event(fixture, &HostXidMap::new(), event);
}

// ---- descriptions, fields and effects ---------------------------------------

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
        let evtype = match order {
            ClientByteOrder::LittleEndian => u16::from_le_bytes(bytes),
            ClientByteOrder::BigEndian => u16::from_be_bytes(bytes),
        };
        xi2_event(evtype)
    })
}

/// XI1 events (the XI1 event range); the focus rows select no DeviceStateNotify.
fn xi1_describe(_: &NotifyFixture, _: ClientByteOrder, frame: &[u8]) -> Option<EventDescription> {
    let first = crate::server::XI_FIRST_EVENT;
    (first..first + 20)
        .contains(&frame[0])
        .then(|| EventDescription::extension(frame[0], XI_MAJOR, u16::from(frame[0] - first)))
}

fn xi2_event(evtype: u16) -> EventDescription {
    EventDescription::extension(35, XI_MAJOR, evtype)
}

fn xi1_focus_event(focus_in: bool) -> EventDescription {
    let offset = if focus_in {
        crate::xinput::XI_DEVICE_FOCUS_IN_OFFSET
    } else {
        crate::xinput::XI_DEVICE_FOCUS_OUT_OFFSET
    };
    EventDescription::extension(
        crate::server::XI_FIRST_EVENT + offset,
        XI_MAJOR,
        u16::from(offset),
    )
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

fn resize_fields(order: ClientByteOrder) -> FieldPins {
    vec![
        (EventDescription::core(22), 20, enc16(order, SCREEN_WIDTH)),
        (EventDescription::core(22), 22, enc16(order, SCREEN_HEIGHT)),
    ]
}

/// Leave: detail NotifyInferior (2); Enter: detail NotifyAncestor (0). Mode is 0 and
/// the focus flag of Enter is set.
fn core_crossing_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    vec![
        (EventDescription::core(8), 1, vec![2]),
        (EventDescription::core(8), 30, vec![0]),
        (EventDescription::core(7), 1, vec![0]),
        (EventDescription::core(7), 30, vec![0]),
        (EventDescription::core(7), 31, vec![3]),
    ]
}

/// XI2 Enter (7) and Leave (8) on the master pointer: mode, detail and the focus flag.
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
        crate::core_loop::xi1_focus::device_focus(&f.state, crate::xinput::DEVICEID_XTEST_KEYBOARD)
            .focus,
    )
}

// ---- rows: R1–R4 ConfigureNotify -------------------------------------------------

/// RRSetScreenSize with only the root selected: DENIED Substructure on the root (the
/// parent copy of the overlay), ALLOWED Structure on the root (R2).
fn resize_root_setup(f: &mut NotifyFixture) {
    set_byte_orders(f);
    f.state
        .resources
        .materialize_cow_resource(WindowHandle::from_raw_for_test(COMPOSITE_OVERLAY_WINDOW.0));
    f.state
        .clients
        .get_mut(&ALLOWED.0)
        .expect("receiver")
        .event_masks
        .insert(ROOT_WINDOW, STRUCTURE_NOTIFY);
    f.state
        .clients
        .get_mut(&DENIED.0)
        .expect("receiver")
        .event_masks
        .insert(ROOT_WINDOW, SUBSTRUCTURE_NOTIFY);
}

/// The full resize: DENIED also selects StructureNotify on the overlay (R3), and a
/// RandR and a Present screen-change selection on it (frames that are not checked).
fn resize_full_setup(f: &mut NotifyFixture) {
    resize_root_setup(f);
    f.state
        .clients
        .get_mut(&DENIED.0)
        .expect("receiver")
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
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
    body.extend_from_slice(&SCREEN_WIDTH.to_le_bytes());
    body.extend_from_slice(&SCREEN_HEIGHT.to_le_bytes());
    body.extend_from_slice(&340_u32.to_le_bytes());
    body.extend_from_slice(&254_u32.to_le_bytes());
    let outcome = f
        .request(
            SENDER,
            yserver_protocol::x11::SequenceNumber(41),
            RequestHeader {
                opcode: 128,
                data: yserver_protocol::x11::randr::RR_SET_SCREEN_SIZE,
                length_units: 5,
            },
            &body,
        )
        .expect("RRSetScreenSize through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_eq!(
        (f.state.randr.screen_width, f.state.randr.screen_height),
        (SCREEN_WIDTH, SCREEN_HEIGHT),
        "RandR screen size changed"
    );
    assert!(f.drain(SENDER).is_empty());
}

fn resize_root_expect() -> Vec<ExpectedReceive> {
    let request = request_opcodes(128, yserver_protocol::x11::randr::RR_SET_SCREEN_SIZE);
    [DENIED, ALLOWED]
        .into_iter()
        .map(|client| ExpectedReceive {
            client,
            request,
            subject: EventSubject::Window(ROOT_WINDOW),
            events: vec![EventDescription::core(22)],
        })
        .collect()
}

fn resize_full_expect() -> Vec<ExpectedReceive> {
    let request = request_opcodes(128, yserver_protocol::x11::randr::RR_SET_SCREEN_SIZE);
    let mut expected = vec![ExpectedReceive {
        client: DENIED,
        request,
        subject: EventSubject::Window(COMPOSITE_OVERLAY_WINDOW),
        events: vec![EventDescription::core(22)],
    }];
    expected.extend(resize_root_expect());
    expected
}

/// R2: the root copy to the root selector and the parent copy of the overlay.
const R2_SCREEN_ROOT: Row = Row {
    name: "R2 ConfigureNotify on the root from a screen resize",
    setup: resize_root_setup,
    drive: resize_drive,
    expect: |_| resize_root_expect(),
    order: Order::PerClient,
    describe: configure_describe,
    fields: |_, order| resize_fields(order),
    effects: resize_effects,
};

/// R3 (the overlay's StructureNotify) and R4 (the root's SubstructureNotify) for DENIED,
/// emitted in that order, and R2 for ALLOWED.
const R34_SCREEN_OVERLAY_AND_PARENT: Row = Row {
    name: "R3+R4 ConfigureNotify on the overlay and its parent from a screen resize",
    setup: resize_full_setup,
    drive: resize_drive,
    expect: |_| resize_full_expect(),
    order: Order::PerClient,
    describe: configure_describe,
    fields: |_, order| resize_fields(order),
    effects: resize_effects,
};

fn monitor_request(f: &mut NotifyFixture) {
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
    let outcome = f
        .request(
            SENDER,
            yserver_protocol::x11::SequenceNumber(52),
            RequestHeader {
                opcode: 128,
                data: yserver_protocol::x11::randr::RR_SET_MONITOR,
                length_units: 8,
            },
            &body,
        )
        .expect("RRSetMonitor through process_request");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_eq!(f.state.randr_client_monitors.len(), 1);
    assert_eq!(f.state.randr_client_monitors[0].name, name);
    assert!(f.drain(SENDER).is_empty());
}

/// R1: RRSetMonitor's root ConfigureNotify (800x600), to both root selectors.
const R1_MONITOR_ROOT: Row = Row {
    name: "R1 root ConfigureNotify from RRSetMonitor",
    setup: |f| {
        set_byte_orders(f);
        for client in [DENIED, ALLOWED] {
            f.state
                .clients
                .get_mut(&client.0)
                .expect("receiver")
                .event_masks
                .insert(ROOT_WINDOW, STRUCTURE_NOTIFY);
        }
    },
    drive: monitor_request,
    expect: |_| {
        let request = request_opcodes(128, yserver_protocol::x11::randr::RR_SET_MONITOR);
        [DENIED, ALLOWED]
            .into_iter()
            .map(|client| ExpectedReceive {
                client,
                request,
                subject: EventSubject::Window(ROOT_WINDOW),
                events: vec![EventDescription::core(22)],
            })
            .collect()
    },
    order: Order::PerClient,
    describe: configure_describe,
    fields: |_, order| {
        vec![
            (EventDescription::core(22), 20, enc16(order, 800)),
            (EventDescription::core(22), 22, enc16(order, 600)),
        ]
    },
    effects: |f| format!("monitors {}", f.state.randr_client_monitors.len()),
};

// ---- rows: C1 and C3 Enter/Leave, one window per receiver -------------------------

/// The expected copies for a pair: each receiver gets the copy of the window it selects.
fn crossing_expect(
    entries: &[(ClientId, ResourceId)],
    event: fn(ResourceId) -> EventDescription,
) -> Vec<ExpectedReceive> {
    entries
        .iter()
        .map(|&(client, window)| ExpectedReceive {
            client,
            request: None,
            subject: EventSubject::Window(window),
            events: vec![event(window)],
        })
        .collect()
}

fn core_event(window: ResourceId) -> EventDescription {
    EventDescription::core(if window == CROSS_PARENT { 8 } else { 7 })
}

fn xi2_crossing_event(window: ResourceId) -> EventDescription {
    xi2_event(if window == CROSS_PARENT { 8 } else { 7 })
}

/// C1: the Leave of the parent to DENIED and the Enter of the child to ALLOWED.
const C1_CORE_OLD_WINDOW_DENIED: Row = Row {
    name: "C1 core Leave and Enter, DENIED selects the old window",
    setup: |f| select_core_crossings(f, CROSS_PARENT, CROSS_CHILD),
    drive: run_explicit_parent_child_crossings,
    expect: |_| {
        crossing_expect(
            &[(DENIED, CROSS_PARENT), (ALLOWED, CROSS_CHILD)],
            core_event,
        )
    },
    order: Order::PerClient,
    describe: core_crossing_describe,
    fields: core_crossing_fields,
    effects: pointer_effects,
};

/// C1, the reverse: DENIED selects the new window, ALLOWED the old one.
const C1_CORE_NEW_WINDOW_DENIED: Row = Row {
    name: "C1 core Enter and Leave, DENIED selects the new window",
    setup: |f| select_core_crossings(f, CROSS_CHILD, CROSS_PARENT),
    drive: run_explicit_parent_child_crossings,
    expect: |_| {
        crossing_expect(
            &[(ALLOWED, CROSS_PARENT), (DENIED, CROSS_CHILD)],
            core_event,
        )
    },
    order: Order::PerClient,
    describe: core_crossing_describe,
    fields: core_crossing_fields,
    effects: pointer_effects,
};

/// C3: the same two directions, with XI2 Enter and Leave on the master pointer.
const C3_XI2_OLD_WINDOW_DENIED: Row = Row {
    name: "C3 XI2 Leave and Enter, DENIED selects the old window",
    setup: |f| select_xi2_crossings(f, CROSS_PARENT, CROSS_CHILD),
    drive: run_explicit_parent_child_crossings,
    expect: |_| {
        crossing_expect(
            &[(DENIED, CROSS_PARENT), (ALLOWED, CROSS_CHILD)],
            xi2_crossing_event,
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
        crossing_expect(
            &[(ALLOWED, CROSS_PARENT), (DENIED, CROSS_CHILD)],
            xi2_crossing_event,
        )
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: xi2_crossing_fields,
    effects: pointer_effects,
};

// ---- rows: C5 XIGrabDevice and XIUngrabDevice -------------------------------------

/// Pointer activation by DENIED's grab on the child: ROOT Leave-equivalent (8), the
/// parent (7) and the child (7), NotifyGrab (mode 1).
const C5_GRAB_POINTER: Row = Row {
    name: "C5 XIGrabDevice synthetic pointer notifications",
    setup: grab_setup,
    drive: |f| {
        xi_grab_device(
            f,
            DENIED,
            crate::xinput::DEVICEID_MASTER_POINTER,
            CROSS_CHILD,
            XI_GRAB_SEQUENCE,
            xi_grab_event_mask(crate::xinput::DEVICEID_MASTER_POINTER),
        );
    },
    expect: |_| {
        let request = request_opcodes(XI_MAJOR, 51);
        [(ROOT_WINDOW, 8), (CROSS_PARENT, 7), (CROSS_CHILD, 7)]
            .into_iter()
            .map(|(window, evtype)| ExpectedReceive {
                client: DENIED,
                request,
                subject: EventSubject::Window(window),
                events: vec![xi2_event(evtype)],
            })
            .collect()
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
            crate::xinput::DEVICEID_MASTER_POINTER,
            CROSS_CHILD,
            XI_GRAB_SEQUENCE,
            xi_grab_event_mask(crate::xinput::DEVICEID_MASTER_POINTER),
        );
    },
    drive: |f| {
        xi_ungrab_device(
            f,
            DENIED,
            crate::xinput::DEVICEID_MASTER_POINTER,
            XI_UNGRAB_SEQUENCE,
        );
    },
    expect: |_| {
        let request = request_opcodes(XI_MAJOR, 52);
        [(CROSS_CHILD, 8), (CROSS_PARENT, 8), (ROOT_WINDOW, 7)]
            .into_iter()
            .map(|(window, evtype)| ExpectedReceive {
                client: DENIED,
                request,
                subject: EventSubject::Window(window),
                events: vec![xi2_event(evtype)],
            })
            .collect()
    },
    order: Order::PerClient,
    describe: xi2_describe,
    fields: |_, _| vec![(xi2_event(7), 18, vec![2]), (xi2_event(8), 18, vec![2])],
    effects: pointer_effects,
};

// ---- rows: F1 and F2 focus, one window per receiver -------------------------------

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
        f.state
            .clients
            .get_mut(&client.0)
            .expect("receiver")
            .xi2_masks
            .insert(
                (window, crate::xinput::DEVICEID_MASTER_KEYBOARD),
                (1 << XI_FOCUS_IN) | (1 << XI_FOCUS_OUT),
            );
    }
}

fn xi2_focus_drive(f: &mut NotifyFixture) {
    set_input_focus(f, FOCUS_OTHER, 51);
    assert_eq!(f.state.core_focus.raw, FOCUS_OTHER.0);
}

fn xi2_focus_expect(denied_on: ResourceId, allowed_on: ResourceId) -> Vec<ExpectedReceive> {
    let request = request_opcodes(42, 0);
    [(DENIED, denied_on), (ALLOWED, allowed_on)]
        .into_iter()
        .map(|(client, window)| ExpectedReceive {
            client,
            request,
            subject: EventSubject::Window(window),
            events: vec![xi2_event(if window == FOCUS_WINDOW {
                XI_FOCUS_OUT
            } else {
                XI_FOCUS_IN
            })],
        })
        .collect()
}

fn xi2_focus_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    vec![
        (xi2_event(XI_FOCUS_OUT), 18, vec![0]),
        (xi2_event(XI_FOCUS_OUT), 19, vec![3]),
        (xi2_event(XI_FOCUS_IN), 18, vec![0]),
        (xi2_event(XI_FOCUS_IN), 19, vec![3]),
    ]
}

/// F1: DeviceFocusOut-equivalent (FocusOut on the old window) to DENIED.
const F1_XI2_OLD_WINDOW_DENIED: Row = Row {
    name: "F1 XI2 FocusOut and FocusIn, DENIED selects the old window",
    setup: |f| xi2_focus_setup(f, FOCUS_WINDOW, FOCUS_OTHER),
    drive: xi2_focus_drive,
    expect: |_| xi2_focus_expect(FOCUS_WINDOW, FOCUS_OTHER),
    order: Order::PerClient,
    describe: xi2_describe,
    fields: xi2_focus_fields,
    effects: focus_effects,
};

const F1_XI2_NEW_WINDOW_DENIED: Row = Row {
    name: "F1 XI2 FocusIn and FocusOut, DENIED selects the new window",
    setup: |f| xi2_focus_setup(f, FOCUS_OTHER, FOCUS_WINDOW),
    drive: xi2_focus_drive,
    expect: |_| xi2_focus_expect(FOCUS_OTHER, FOCUS_WINDOW),
    order: Order::PerClient,
    describe: xi2_describe,
    fields: xi2_focus_fields,
    effects: focus_effects,
};

/// F2: XI1 keyboard focus moves (SetDeviceFocus). The receivers select only the focus
/// classes, not DeviceStateNotify, so the state batch stays out of these rows.
fn xi1_focus_setup(f: &mut NotifyFixture, denied_on: ResourceId, allowed_on: ResourceId) {
    focus_windows(f);
    let keyboard = crate::xinput::DEVICEID_XTEST_KEYBOARD;
    set_device_focus(f, FOCUS_WINDOW, keyboard, 60);
    let focus_in = (u32::from(keyboard) << 8)
        | u32::from(crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_FOCUS_IN_OFFSET);
    let focus_out = (u32::from(keyboard) << 8)
        | u32::from(crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_FOCUS_OUT_OFFSET);
    for (client, window) in [(DENIED, denied_on), (ALLOWED, allowed_on)] {
        f.state
            .clients
            .get_mut(&client.0)
            .expect("receiver")
            .xi1_window_event_classes
            .entry(window)
            .or_default()
            .extend([focus_in, focus_out]);
    }
}

fn xi1_focus_drive(f: &mut NotifyFixture) {
    let keyboard = crate::xinput::DEVICEID_XTEST_KEYBOARD;
    set_device_focus(f, FOCUS_OTHER, keyboard, 61);
    assert_eq!(
        crate::core_loop::xi1_focus::device_focus(&f.state, keyboard).focus,
        FOCUS_OTHER.0
    );
}

fn xi1_focus_expect(denied_on: ResourceId, allowed_on: ResourceId) -> Vec<ExpectedReceive> {
    let request = request_opcodes(XI_MAJOR, 21);
    [(DENIED, denied_on), (ALLOWED, allowed_on)]
        .into_iter()
        .map(|(client, window)| ExpectedReceive {
            client,
            request,
            subject: EventSubject::Window(window),
            events: vec![xi1_focus_event(window != FOCUS_WINDOW)],
        })
        .collect()
}

fn xi1_focus_fields(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    let keyboard = crate::xinput::DEVICEID_XTEST_KEYBOARD as u8;
    vec![
        (xi1_focus_event(false), 1, vec![3]),
        (xi1_focus_event(true), 1, vec![3]),
        (xi1_focus_event(false), 13, vec![keyboard]),
        (xi1_focus_event(true), 13, vec![keyboard]),
    ]
}

const F2_XI1_OLD_WINDOW_DENIED: Row = Row {
    name: "F2 XI1 DeviceFocusOut and DeviceFocusIn, DENIED selects the old window",
    setup: |f| xi1_focus_setup(f, FOCUS_WINDOW, FOCUS_OTHER),
    drive: xi1_focus_drive,
    expect: |_| xi1_focus_expect(FOCUS_WINDOW, FOCUS_OTHER),
    order: Order::PerClient,
    describe: xi1_describe,
    fields: xi1_focus_fields,
    effects: focus_effects,
};

const F2_XI1_NEW_WINDOW_DENIED: Row = Row {
    name: "F2 XI1 DeviceFocusIn and DeviceFocusOut, DENIED selects the new window",
    setup: |f| xi1_focus_setup(f, FOCUS_OTHER, FOCUS_WINDOW),
    drive: xi1_focus_drive,
    expect: |_| xi1_focus_expect(FOCUS_OTHER, FOCUS_WINDOW),
    order: Order::PerClient,
    describe: xi1_describe,
    fields: xi1_focus_fields,
    effects: focus_effects,
};

// ---- rows: B1 barrier selectors ----------------------------------------------------

fn barrier_setup(f: &mut NotifyFixture) {
    set_byte_orders(f);
    create_window(f, BARRIER_WINDOW, ROOT_WINDOW, (0, 0, 10, 10));
    for client in [DENIED, ALLOWED] {
        let state = f.state.clients.get_mut(&client.0).expect("receiver");
        state.event_masks.insert(ROOT_WINDOW, POINTER_MOTION_MASK);
        state.xi2_masks.insert(
            (BARRIER_WINDOW, crate::xinput::DEVICEID_MASTER_POINTER),
            BARRIER_EVENT_MASK,
        );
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

const B1_BARRIER_SELECTORS: Row = Row {
    name: "B1 BarrierHit and BarrierLeave to the barrier selectors",
    setup: barrier_setup,
    drive: barrier_drive,
    expect: |_| {
        [DENIED, ALLOWED]
            .into_iter()
            .flat_map(|client| {
                [25, 26].map(|evtype| ExpectedReceive {
                    client,
                    request: None,
                    subject: EventSubject::Window(BARRIER_WINDOW),
                    events: vec![xi2_event(evtype)],
                })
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

// ---- the rows -----------------------------------------------------------------------

const ROWS: &[Row] = &[
    R1_MONITOR_ROOT,
    R2_SCREEN_ROOT,
    R34_SCREEN_OVERLAY_AND_PARENT,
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

// ---- focused -----------------------------------------------------------------------

/// Calls grouped by client, in call order within each client.
fn per_client(calls: &[ExpectedReceive]) -> BTreeMap<u32, Vec<ExpectedReceive>> {
    let mut grouped: BTreeMap<u32, Vec<ExpectedReceive>> = BTreeMap::new();
    for call in calls {
        grouped.entry(call.client.0).or_default().push(call.clone());
    }
    grouped
}

/// The window an XI2 or core crossing frame reports (the event window).
fn event_window(frame: &[u8], order: ClientByteOrder) -> u32 {
    let bytes: [u8; 4] = if frame[0] == 35 {
        frame[24..28].try_into().expect("window bytes")
    } else {
        frame[4..8].try_into().expect("window bytes")
    };
    match order {
        ClientByteOrder::LittleEndian => u32::from_le_bytes(bytes),
        ClientByteOrder::BigEndian => u32::from_be_bytes(bytes),
    }
}

/// Core GrabPointer on the parent. The chain is the child's Leave then the parent's
/// Enter, per receiver. Denying the child Leave drops only that frame, and the grab stays.
#[test]
fn receive_core_grab_chain_drops_only_the_denied_leave() {
    let run = |deny_child_leave: bool| {
        let mut f = new_fixture();
        select_core_on_both(&mut f);
        f.state.pointer_root = (CROSS_X, CROSS_Y);
        f.state.master_sprite_root = (CROSS_X, CROSS_Y);
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        let calls = f.install_policy(move |_, call| {
            if deny_child_leave
                && call.hook == ExtensionHook::Receive
                && call.client == DENIED
                && call.receive == Some(EventSubject::Window(CROSS_CHILD))
            {
                DENY
            } else {
                Decision::Allow
            }
        });
        grab_pointer(&mut f, SENDER, false, CROSS_PARENT, 0, GRAB_SEQUENCE);
        assert_eq!(
            f.state.active_pointer_grab.map(|grab| grab.grab_window),
            Some(CROSS_PARENT),
            "the grab is active after its denied link"
        );
        let trace = receive_trace("core grab chain", "policy", &calls.lock().unwrap());
        let streams = [DENIED, ALLOWED].map(|client| (client, f.drain(client)));
        (f, trace, streams)
    };
    let (_, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let request = request_opcodes(26, 0);
    let expected: Vec<ExpectedReceive> = [DENIED, ALLOWED]
        .into_iter()
        .flat_map(|client| {
            [(CROSS_CHILD, 8), (CROSS_PARENT, 7)].map(|(window, evtype)| ExpectedReceive {
                client,
                request,
                subject: EventSubject::Window(window),
                events: vec![EventDescription::core(evtype)],
            })
        })
        .collect();
    assert_eq!(
        per_client(&allow_trace),
        per_client(&expected),
        "chain order per client"
    );
    assert_eq!(
        per_client(&denied_trace),
        per_client(&expected),
        "every link is checked"
    );

    let order = denied_f.state.clients[&DENIED.0].byte_order;
    let (_, allow_denied_bytes) = &allow_streams[0];
    let want: Vec<u8> = split_frames(allow_denied_bytes, order)
        .into_iter()
        .filter(|frame| frame[0] != 8)
        .flatten()
        .copied()
        .collect();
    assert_eq!(
        denied_streams[0].1, want,
        "DENIED loses only the child Leave"
    );
    assert_eq!(
        denied_streams[1].1, allow_streams[1].1,
        "ALLOWED keeps its whole chain"
    );
}

/// XI2 pointer grab chain (GrabPointer on the parent, XI2 selections): denying the
/// child's frames drops those frames and nothing else.
#[test]
fn receive_xi2_grab_chain_drops_only_the_denied_child_frames() {
    let run = |deny_child: bool| {
        let mut f = new_fixture();
        grab_setup(&mut f);
        f.state.pointer_root = (CROSS_X, CROSS_Y);
        f.state.master_sprite_root = (CROSS_X, CROSS_Y);
        for client in [DENIED, ALLOWED] {
            let state = f.state.clients.get_mut(&client.0).expect("receiver");
            for window in [CROSS_PARENT, CROSS_CHILD] {
                state.xi2_masks.insert(
                    (window, crate::xinput::DEVICEID_MASTER_POINTER),
                    XI2_ENTER_LEAVE_MASK,
                );
            }
        }
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        let calls = f.install_policy(move |_, call| {
            if deny_child
                && call.hook == ExtensionHook::Receive
                && call.client == DENIED
                && call.receive == Some(EventSubject::Window(CROSS_CHILD))
            {
                DENY
            } else {
                Decision::Allow
            }
        });
        grab_pointer(&mut f, SENDER, false, CROSS_PARENT, 0, GRAB_SEQUENCE);
        let trace = receive_trace("xi2 grab chain", "policy", &calls.lock().unwrap());
        let streams = [DENIED, ALLOWED].map(|client| (client, f.drain(client)));
        (f, trace, streams)
    };
    let (_, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let request = request_opcodes(26, 0);
    let expected: Vec<ExpectedReceive> = [DENIED, ALLOWED]
        .into_iter()
        .flat_map(|client| {
            [(CROSS_CHILD, 8), (CROSS_PARENT, 7)].map(|(window, evtype)| ExpectedReceive {
                client,
                request,
                subject: EventSubject::Window(window),
                events: vec![xi2_event(evtype)],
            })
        })
        .collect();
    assert_eq!(
        per_client(&allow_trace),
        per_client(&expected),
        "XI2 chain order per client"
    );
    assert_eq!(
        per_client(&denied_trace),
        per_client(&expected),
        "every link is checked"
    );

    let order = denied_f.state.clients[&DENIED.0].byte_order;
    let want: Vec<u8> = split_frames(&allow_streams[0].1, order)
        .into_iter()
        .filter(|frame| event_window(frame, order) != CROSS_CHILD.0)
        .flatten()
        .copied()
        .collect();
    assert!(
        !want.is_empty(),
        "the parent frame remains in the allow-all stream"
    );
    assert_eq!(
        denied_streams[0].1, want,
        "DENIED loses only its child frames"
    );
    assert_eq!(
        denied_streams[1].1, allow_streams[1].1,
        "ALLOWED keeps its whole chain"
    );
}

/// C1 grabbed leg: the grab owner is the only Receive call, and its denial leaves no frame
/// for the owner and no fallback copy for the selectors; the grab stays active.
#[test]
fn receive_core_grabbed_crossing_owner_denied() {
    let run = |deny_owner: bool| {
        let mut f = new_fixture();
        select_core_on_both(&mut f);
        *f.state
            .clients
            .get_mut(&DENIED.0)
            .expect("owner")
            .event_masks
            .entry(CROSS_CHILD)
            .or_default() |= BUTTON_PRESS_MASK;
        f.state.pointer_root = (CROSS_X, CROSS_Y);
        f.state.master_sprite_root = (CROSS_X, CROSS_Y);
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        grab_pointer(
            &mut f,
            DENIED,
            true,
            CROSS_PARENT,
            BUTTON_PRESS_MASK as u16,
            GRAB_SEQUENCE,
        );
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        let calls = f.install_policy(move |_, call| {
            if deny_owner
                && call.hook == ExtensionHook::Receive
                && call.client == DENIED
                && call.receive == Some(EventSubject::Window(CROSS_CHILD))
            {
                DENY
            } else {
                Decision::Allow
            }
        });
        feed_core_pointer_event(
            &mut f,
            &crossing_xid_map(),
            core_pointer_event(
                PointerEventKind::EnterNotify,
                CROSS_CHILD_XID,
                0,
                0x2468,
                CROSS_X,
                CROSS_Y,
            ),
        );
        let trace = receive_trace("grabbed crossing", "policy", &calls.lock().unwrap());
        let streams = [DENIED, ALLOWED].map(|client| (client, f.drain(client)));
        (f, trace, streams)
    };
    let (allow_f, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let owner_copy = ExpectedReceive {
        client: DENIED,
        request: None,
        subject: EventSubject::Window(CROSS_CHILD),
        events: vec![EventDescription::core(7)],
    };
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
        allow_streams[0].1.len(),
        32,
        "allow-all delivers the Enter to the owner"
    );
    assert!(
        allow_streams[1].1.is_empty(),
        "the selector gets no copy with allow-all"
    );
    assert!(
        denied_streams[0].1.is_empty(),
        "the denied owner gets no frame"
    );
    assert!(
        denied_streams[1].1.is_empty(),
        "no fallback to the selector"
    );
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

/// XI2 copy denied while the same client selects core Enter on the window: no form
/// reaches it, and a second XI2-only client still gets its frame.
#[test]
fn receive_xi2_crossing_denial_keeps_core_dedup() {
    let run = |deny_xi2: bool| {
        let mut f = new_fixture();
        crossing_windows(&mut f);
        {
            let denied = f.state.clients.get_mut(&DENIED.0).expect("receiver");
            denied.event_masks.insert(CROSS_CHILD, ENTER_LEAVE_MASK);
            denied.xi2_masks.insert(
                (CROSS_CHILD, crate::xinput::DEVICEID_MASTER_POINTER),
                XI2_ENTER_LEAVE_MASK,
            );
        }
        f.state
            .clients
            .get_mut(&ALLOWED.0)
            .expect("receiver")
            .xi2_masks
            .insert(
                (CROSS_CHILD, crate::xinput::DEVICEID_MASTER_POINTER),
                XI2_ENTER_LEAVE_MASK,
            );
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        let xi2_enter = vec![xi2_event(7)];
        let calls = f.install_policy(move |_, call| {
            if deny_xi2
                && call.hook == ExtensionHook::Receive
                && call.client == DENIED
                && call.events.as_ref() == Some(&xi2_enter)
            {
                DENY
            } else {
                Decision::Allow
            }
        });
        feed_core_pointer_event(
            &mut f,
            &crossing_xid_map(),
            core_pointer_event(
                PointerEventKind::EnterNotify,
                CROSS_CHILD_XID,
                0,
                0x2468,
                CROSS_X,
                CROSS_Y,
            ),
        );
        let trace = receive_trace("xi2 dedup", "policy", &calls.lock().unwrap());
        let streams = [DENIED, ALLOWED].map(|client| (client, f.drain(client)));
        (f, trace, streams)
    };
    let (_, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let copy = |client| ExpectedReceive {
        client,
        request: None,
        subject: EventSubject::Window(CROSS_CHILD),
        events: vec![xi2_event(7)],
    };
    let both = [copy(DENIED), copy(ALLOWED)];
    assert_eq!(
        per_client(&allow_trace),
        per_client(&both),
        "the core form is not a second check"
    );
    assert_eq!(per_client(&denied_trace), per_client(&both));
    assert_eq!(
        allow_streams[0].1.len(),
        76,
        "DENIED gets one XI2 Enter and no core form"
    );
    assert!(
        denied_streams[0].1.is_empty(),
        "the denied XI2 copy leaves neither form"
    );
    assert_eq!(
        denied_streams[1].1, allow_streams[1].1,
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
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        grab_pointer(
            &mut f,
            SENDER,
            false,
            BARRIER_WINDOW,
            POINTER_MOTION_MASK as u16,
            GRAB_SEQUENCE,
        );
        f.drain(SENDER);
        let hit = vec![xi2_event(25)];
        let calls = f.install_policy(move |_, call| {
            if deny_owner
                && call.hook == ExtensionHook::Receive
                && call.client == SENDER
                && call.events.as_ref() == Some(&hit)
            {
                DENY
            } else {
                Decision::Allow
            }
        });
        feed_barrier_motion(&mut f, 190, 95, 50);
        feed_barrier_motion(&mut f, 200, 110, 50);
        assert!(f.state.pointer_barriers[&BARRIER_XID].hit);
        let trace = receive_trace("barrier owner", "policy", &calls.lock().unwrap());
        let streams = [SENDER, DENIED, ALLOWED].map(|client| (client, f.drain(client)));
        (f, trace, streams)
    };
    let (allow_f, allow_trace, allow_streams) = run(false);
    let (denied_f, denied_trace, denied_streams) = run(true);

    let owner_hit = ExpectedReceive {
        client: SENDER,
        request: None,
        subject: EventSubject::Window(BARRIER_WINDOW),
        events: vec![xi2_event(25)],
    };
    assert_eq!(allow_trace, vec![owner_hit.clone()]);
    assert_eq!(denied_trace, vec![owner_hit]);
    let has_hit = |bytes: &[u8], order| {
        split_frames(bytes, order)
            .into_iter()
            .any(|frame| xi2_describe(&denied_f, order, frame) == Some(xi2_event(25)))
    };
    let order_of = |client: ClientId| denied_f.state.clients[&client.0].byte_order;
    assert!(
        !has_hit(&denied_streams[1].1, order_of(DENIED)),
        "DENIED gets no BarrierHit"
    );
    assert!(
        !has_hit(&denied_streams[2].1, order_of(ALLOWED)),
        "ALLOWED gets no BarrierHit"
    );
    assert!(
        has_hit(&allow_streams[0].1, order_of(SENDER)),
        "allow-all delivers it to the owner"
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
/// batch, the batch is one check of every encoded description in order, and each part
/// can be denied alone without touching the other.
#[test]
fn receive_xi1_focus_and_state_batches_independent() {
    let keyboard = crate::xinput::DEVICEID_XTEST_KEYBOARD;
    let focus = xi1_focus_event(true);
    let batch = vec![
        EventDescription::extension(
            crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_STATE_NOTIFY_OFFSET,
            XI_MAJOR,
            u16::from(crate::xinput::XI_DEVICE_STATE_NOTIFY_OFFSET),
        ),
        EventDescription::extension(
            crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_STATE_NOTIFY_OFFSET,
            XI_MAJOR,
            u16::from(crate::xinput::XI_DEVICE_KEY_STATE_NOTIFY_OFFSET),
        ),
    ];
    let run = |deny: Option<Vec<EventDescription>>| {
        let mut f = new_fixture();
        set_byte_orders(&mut f);
        create_window(&mut f, FOCUS_WINDOW, ROOT_WINDOW, (0, 0, 80, 60));
        let focus_class = (u32::from(keyboard) << 8)
            | u32::from(crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_FOCUS_IN_OFFSET);
        let state_class = (u32::from(keyboard) << 8)
            | u32::from(
                crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_STATE_NOTIFY_OFFSET,
            );
        for client in [DENIED, ALLOWED] {
            f.state
                .clients
                .get_mut(&client.0)
                .expect("receiver")
                .xi1_window_event_classes
                .entry(FOCUS_WINDOW)
                .or_default()
                .extend([focus_class, state_class]);
        }
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        let calls = f.install_policy(move |_, call| match &deny {
            Some(events)
                if call.hook == ExtensionHook::Receive
                    && call.client == DENIED
                    && call.events.as_ref() == Some(events) =>
            {
                DENY
            }
            _ => Decision::Allow,
        });
        set_device_focus(&mut f, FOCUS_WINDOW, keyboard, 61);
        let trace = receive_trace("xi1 batches", "policy", &calls.lock().unwrap());
        let streams = [DENIED, ALLOWED].map(|client| (client, f.drain(client)));
        (f, trace, streams)
    };
    let expected = |client| {
        [
            ExpectedReceive {
                client,
                request: request_opcodes(XI_MAJOR, 21),
                subject: EventSubject::Window(FOCUS_WINDOW),
                events: vec![focus],
            },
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
        let (f, trace, streams) = run(Some(deny));
        assert_eq!(per_client(&trace), per_client(&both), "every check is made");
        let order = f.state.clients[&DENIED.0].byte_order;
        let kept: Vec<u8> = split_frames(&allow_streams[0].1, order)
            .into_iter()
            .enumerate()
            .filter(|(index, _)| (*index == 0) != deny_focus)
            .flat_map(|(_, frame)| frame.iter().copied())
            .collect();
        assert_eq!(
            streams[0].1, kept,
            "only the denied part is missing from DENIED"
        );
        assert_eq!(streams[1].1, allow_streams[1].1, "ALLOWED keeps both parts");
    }
}

/// Keyboard re-grab: XIGrabDevice on the child, then on the parent by the same client.
/// The old window's FocusOut precedes the new window's FocusIn.
#[test]
fn receive_xi_keyboard_regrab_orders_focus_out_before_in() {
    let mut f = new_fixture();
    grab_setup(&mut f);
    let keyboard = crate::xinput::DEVICEID_MASTER_KEYBOARD;
    for client in [DENIED, ALLOWED] {
        let state = f.state.clients.get_mut(&client.0).expect("receiver");
        for window in [CROSS_CHILD, CROSS_PARENT] {
            state
                .xi2_masks
                .insert((window, keyboard), (1 << XI_FOCUS_IN) | (1 << XI_FOCUS_OUT));
        }
    }
    for client in [SENDER, DENIED, ALLOWED] {
        f.drain(client);
    }
    let calls = f.install_policy(|_, _| Decision::Allow);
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

    let trace = receive_trace("keyboard regrab", "allow-all", &calls.lock().unwrap());
    let request = request_opcodes(XI_MAJOR, 51);
    let focus = |window, evtype| ExpectedReceive {
        client: DENIED,
        request,
        subject: EventSubject::Window(window),
        events: vec![xi2_event(evtype)],
    };
    let denied: Vec<ExpectedReceive> = trace
        .into_iter()
        .filter(|call| call.client == DENIED)
        .collect();
    assert_eq!(
        denied,
        vec![
            focus(CROSS_CHILD, XI_FOCUS_IN),
            focus(CROSS_CHILD, XI_FOCUS_OUT),
            focus(CROSS_PARENT, XI_FOCUS_IN),
        ],
        "activation, then the old window's FocusOut before the new window's FocusIn"
    );
}

/// A ButtonPress delivered through the XIGrabDevice mask (not XISelectEvents) arrives
/// unchanged when the owner's synthetic activation is denied, and adds no Receive call.
#[test]
fn receive_xi_pointer_grab_event_is_unchecked() {
    let run = |deny_activation: bool| {
        let mut f = new_fixture();
        grab_setup(&mut f);
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        let activation = request_opcodes(XI_MAJOR, 51);
        let calls = f.install_policy(move |_, call| {
            if deny_activation
                && call.hook == ExtensionHook::Receive
                && call.client == DENIED
                && call.request == activation
            {
                DENY
            } else {
                Decision::Allow
            }
        });
        xi_grab_device(
            &mut f,
            DENIED,
            crate::xinput::DEVICEID_MASTER_POINTER,
            CROSS_CHILD,
            XI_GRAB_SEQUENCE,
            xi_grab_event_mask(crate::xinput::DEVICEID_MASTER_POINTER),
        );
        f.drain(DENIED);
        feed_core_pointer_event(
            &mut f,
            &crossing_xid_map(),
            core_pointer_event(
                PointerEventKind::ButtonPress,
                CROSS_CHILD_XID,
                1,
                0x3579,
                CROSS_X,
                CROSS_Y,
            ),
        );
        let stream = f.drain(DENIED);
        let trace = receive_trace("pointer grab mask", "policy", &calls.lock().unwrap());
        (f, stream, trace)
    };
    let (_, allow_stream, _) = run(false);
    let (denied_f, denied_stream, trace) = run(true);
    assert_eq!(
        denied_stream, allow_stream,
        "the grab-mask ButtonPress arrives unchanged"
    );
    let frames = split_frames(&denied_stream, ClientByteOrder::BigEndian);
    assert_eq!(frames.len(), 1, "one XI2 ButtonPress");
    assert_eq!(frames[0][8..10], [0, 4], "evtype 4 (ButtonPress)");
    assert!(
        trace.iter().all(|call| call.events != vec![xi2_event(4)]),
        "no Receive call for the ButtonPress"
    );
    assert!(
        denied_f.state.active_pointer_grab.is_some(),
        "the button does not end the grab"
    );
}

/// Cooked pointer events are not checked: motion and ButtonPress, in core and XI2 form,
/// arrive unchanged under a deny-all policy, and no Receive call is recorded for them.
#[test]
fn receive_core_cooked_pointer_unchecked() {
    let run = |deny_all: bool| {
        let mut f = new_fixture();
        crossing_windows(&mut f);
        f.state
            .clients
            .get_mut(&ALLOWED.0)
            .expect("receiver")
            .event_masks
            .insert(CROSS_CHILD, BUTTON_PRESS_MASK | POINTER_MOTION_MASK);
        {
            let denied = f.state.clients.get_mut(&DENIED.0).expect("receiver");
            denied.event_masks.insert(CROSS_CHILD, POINTER_MOTION_MASK);
            denied
                .xi2_masks
                .insert((CROSS_CHILD, crate::xinput::DEVICEID_XTEST_POINTER), 1 << 4);
        }
        for client in [SENDER, DENIED, ALLOWED] {
            f.drain(client);
        }
        let calls = f.install_policy(move |_, _| if deny_all { DENY } else { Decision::Allow });
        let xid_map = crossing_xid_map();
        feed_core_pointer_event(
            &mut f,
            &xid_map,
            core_pointer_event(
                PointerEventKind::MotionNotify,
                CROSS_CHILD_XID,
                0,
                0x3578,
                CROSS_X,
                CROSS_Y,
            ),
        );
        feed_core_pointer_event(
            &mut f,
            &xid_map,
            core_pointer_event(
                PointerEventKind::ButtonPress,
                CROSS_CHILD_XID,
                1,
                0x3579,
                CROSS_X,
                CROSS_Y,
            ),
        );
        let streams = [DENIED, ALLOWED].map(|client| (client, f.drain(client)));
        let trace = receive_trace("cooked pointer", "policy", &calls.lock().unwrap());
        (streams, trace)
    };
    let (plain, _) = run(false);
    let (denied, trace) = run(true);
    assert_eq!(
        denied, plain,
        "cooked motion and ButtonPress arrive unchanged"
    );
    assert!(
        !plain[0].1.is_empty() && !plain[1].1.is_empty(),
        "both receivers got events"
    );
    assert!(
        trace.is_empty(),
        "no Receive call for cooked pointer events"
    );
}
