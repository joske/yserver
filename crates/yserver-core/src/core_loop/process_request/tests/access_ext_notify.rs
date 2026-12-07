//! Receive checks for selected-extension notifications covered by PR 4d.

use super::access_notify_support::{
    DENY, ExpectedReceive, NOTIFY_RECEIVER_ALLOWED as ALLOWED, NOTIFY_RECEIVER_DENIED as DENIED,
    NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row, check_row, dec32, enc32, receive_trace,
    request_opcodes, split_frames,
};
use crate::{
    access::{Decision, EventDescription, EventSubject},
    backend::recording::RecordingBackend,
    resources::SERVER_OWNER,
    rootless::{self, CoordinatePolicy, SelectionEvent},
};
use yserver_protocol::x11::{
    AtomId, ClientByteOrder, ClientId, CreateWindowRequest, RequestHeader, ResourceId,
    SequenceNumber, shape as x11shape, xfixes as x11xfixes,
};

const SHAPE_WINDOW: ResourceId = ResourceId(0x0051_0021);
const CURSOR_DENIED_FIRST: ResourceId = ResourceId(0x0051_0101);
const CURSOR_DENIED_SECOND: ResourceId = ResourceId(0x0051_0102);
const CURSOR_ALLOWED: ResourceId = ResourceId(0x0051_0103);
const SELECTION: AtomId = AtomId(0x0051_0201);
const SELECTION_OWNER: ResourceId = ResourceId(0x0051_0202);
const SELECTION_OLD_OWNER: ResourceId = ResourceId(0x0051_0203);
const SELECTION_DENIED: ResourceId = ResourceId(0x0051_0204);
const SELECTION_ALLOWED: ResourceId = ResourceId(0x0051_0205);
const DESTROY_OWNER: ResourceId = ResourceId(0x0051_0301);
const DESTROY_DENIED: ResourceId = ResourceId(0x0051_0302);
const DESTROY_ALLOWED: ResourceId = ResourceId(0x0051_0303);
const CLOSE_OWNER: ResourceId = ResourceId(0x0051_0401);
const CLOSE_SENDER: ResourceId = ResourceId(0x0051_0402);
const CLOSE_DENIED: ResourceId = ResourceId(0x0051_0403);
const CLOSE_ALLOWED: ResourceId = ResourceId(0x0051_0404);
const BRIDGE_SUBSCRIBER: ResourceId = ResourceId(0x0051_0501);

fn create_notify_window(f: &mut NotifyFixture, owner: ClientId, window: ResourceId) {
    f.state.resources.create_window(
        owner,
        CreateWindowRequest {
            depth: 24,
            window,
            parent: crate::resources::ROOT_WINDOW,
            width: 48,
            height: 48,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
}

fn xfixes_request(f: &mut NotifyFixture, client: ClientId, sequence: u16, minor: u8, body: &[u8]) {
    f.request(
        client,
        SequenceNumber(sequence),
        RequestHeader {
            opcode: crate::nested::XFIXES_MAJOR_OPCODE,
            data: minor,
            length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
        },
        body,
    )
    .expect("XFIXES selection request through production dispatcher");
}

fn ensure_xfixes_version(f: &mut NotifyFixture, client: ClientId) {
    if f.state.xfixes_client_major.contains_key(&client.0) {
        return;
    }
    let body = [5_u32.to_le_bytes(), 0_u32.to_le_bytes()].concat();
    xfixes_request(f, client, 0, x11xfixes::QUERY_VERSION, &body);
    let reply = f.drain(client);
    assert_eq!(reply.first(), Some(&1), "XFIXES QueryVersion reply");
}

fn select_cursor(f: &mut NotifyFixture, client: ClientId, window: ResourceId, sequence: u16) {
    ensure_xfixes_version(f, client);
    let mut body = window.0.to_le_bytes().to_vec();
    body.extend_from_slice(&x11xfixes::DISPLAY_CURSOR_NOTIFY_MASK.to_le_bytes());
    xfixes_request(f, client, sequence, x11xfixes::SELECT_CURSOR_INPUT, &body);
}

fn select_selection(
    f: &mut NotifyFixture,
    client: ClientId,
    window: ResourceId,
    selection: AtomId,
    mask: u32,
    sequence: u16,
) {
    ensure_xfixes_version(f, client);
    let mut body = window.0.to_le_bytes().to_vec();
    body.extend_from_slice(&selection.0.to_le_bytes());
    body.extend_from_slice(&mask.to_le_bytes());
    xfixes_request(
        f,
        client,
        sequence,
        x11xfixes::SELECT_SELECTION_INPUT,
        &body,
    );
    let selected_mask = f
        .state
        .xfixes_selection_masks
        .get(&(client.0, window, selection))
        .copied();
    let output = f.drain(client);
    assert_eq!(
        selected_mask,
        Some(mask),
        "SelectSelectionInput must install its requested mask; wire output: {:?}",
        output
    );
}

fn set_selection_owner(f: &mut NotifyFixture, window: ResourceId, sequence: u16) {
    let mut body = window.0.to_le_bytes().to_vec();
    body.extend_from_slice(&SELECTION.0.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes());
    f.request(
        SENDER,
        SequenceNumber(sequence),
        RequestHeader {
            opcode: 22,
            data: 0,
            length_units: 4,
        },
        &body,
    )
    .expect("SetSelectionOwner through production dispatcher");
}

fn xfixes_selection_description() -> EventDescription {
    EventDescription::extension(
        crate::nested::XFIXES_FIRST_EVENT,
        crate::nested::XFIXES_MAJOR_OPCODE,
        0,
    )
}

fn xfixes_cursor_description() -> EventDescription {
    EventDescription::extension(
        crate::nested::XFIXES_FIRST_EVENT + 1,
        crate::nested::XFIXES_MAJOR_OPCODE,
        1,
    )
}

/// Select ShapeNotify on `window` for both receivers through SHAPE dispatch.
fn select_shape(f: &mut NotifyFixture, window: ResourceId) {
    for (index, client) in [DENIED, ALLOWED].into_iter().enumerate() {
        let mut body = window.0.to_le_bytes().to_vec();
        body.extend_from_slice(&[1, 0, 0, 0]);
        f.request(
            client,
            SequenceNumber(u16::try_from(index + 1).unwrap()),
            RequestHeader {
                opcode: crate::nested::SHAPE_MAJOR_OPCODE,
                data: x11shape::SELECT_INPUT,
                length_units: 3,
            },
            &body,
        )
        .expect("ShapeSelectInput through production dispatcher");
    }
}

fn setup(f: &mut NotifyFixture) {
    f.state.resources.create_window(
        SENDER,
        yserver_protocol::x11::CreateWindowRequest {
            depth: 24,
            window: SHAPE_WINDOW,
            parent: crate::resources::ROOT_WINDOW,
            width: 48,
            height: 48,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
    select_shape(f, SHAPE_WINDOW);
}

fn shape_rectangles_body(window: ResourceId) -> Vec<u8> {
    let mut body = vec![
        x11shape::OP_SET,
        x11shape::KIND_BOUNDING,
        x11shape::ORDERING_YX_BANDED,
        0,
    ];
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&0_i16.to_le_bytes());
    body.extend_from_slice(&0_i16.to_le_bytes());
    body.extend_from_slice(&7_i16.to_le_bytes());
    body.extend_from_slice(&9_i16.to_le_bytes());
    body.extend_from_slice(&13_u16.to_le_bytes());
    body.extend_from_slice(&11_u16.to_le_bytes());
    body
}

fn drive(f: &mut NotifyFixture) {
    let body = shape_rectangles_body(SHAPE_WINDOW);
    f.request(
        SENDER,
        SequenceNumber(7),
        RequestHeader {
            opcode: crate::nested::SHAPE_MAJOR_OPCODE,
            data: x11shape::RECTANGLES,
            length_units: u32::try_from(1 + body.len().div_ceil(4)).unwrap(),
        },
        &body,
    )
    .expect("ShapeRectangles through production dispatcher");
}

fn expect(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    [DENIED, ALLOWED]
        .into_iter()
        .map(|client| ExpectedReceive {
            client,
            request: request_opcodes(crate::nested::SHAPE_MAJOR_OPCODE, x11shape::RECTANGLES),
            subject: EventSubject::Window(SHAPE_WINDOW),
            events: vec![EventDescription::extension(
                crate::nested::SHAPE_FIRST_EVENT,
                crate::nested::SHAPE_MAJOR_OPCODE,
                0,
            )],
        })
        .collect()
}

fn describe(_: &NotifyFixture, _: ClientByteOrder, frame: &[u8]) -> Option<EventDescription> {
    (frame[0] == crate::nested::SHAPE_FIRST_EVENT).then(|| {
        EventDescription::extension(
            crate::nested::SHAPE_FIRST_EVENT,
            crate::nested::SHAPE_MAJOR_OPCODE,
            0,
        )
    })
}

fn fields(_: &NotifyFixture, order: ClientByteOrder) -> Vec<(EventDescription, usize, Vec<u8>)> {
    vec![(
        EventDescription::extension(
            crate::nested::SHAPE_FIRST_EVENT,
            crate::nested::SHAPE_MAJOR_OPCODE,
            0,
        ),
        4,
        enc32(order, SHAPE_WINDOW.0),
    )]
}

/// Receive denial must leave the window's bounding shape region unchanged.
fn effects(f: &NotifyFixture) -> String {
    format!(
        "{:?}",
        crate::nested::shape_region_or_default(&f.state, SHAPE_WINDOW, x11shape::KIND_BOUNDING)
    )
}

fn setup_cursor_row(f: &mut NotifyFixture) {
    for (client, window) in [
        (DENIED, CURSOR_DENIED_FIRST),
        (DENIED, CURSOR_DENIED_SECOND),
        (ALLOWED, CURSOR_ALLOWED),
    ] {
        create_notify_window(f, client, window);
    }
    select_cursor(f, DENIED, CURSOR_DENIED_FIRST, 1);
    select_cursor(f, DENIED, CURSOR_DENIED_SECOND, 2);
    select_cursor(f, ALLOWED, CURSOR_ALLOWED, 1);
}

fn drive_cursor_row(f: &mut NotifyFixture) {
    f.backend.displayed_cursor_change = Some(crate::backend::DisplayedCursor {
        host_xid: 0x0044_0001,
        serial: 0x1234,
    });
    crate::core_loop::run::run_iteration_tail(&mut f.state, &mut f.backend);
}

fn expect_cursor_row(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    [
        (DENIED, CURSOR_DENIED_FIRST),
        (DENIED, CURSOR_DENIED_SECOND),
        (ALLOWED, CURSOR_ALLOWED),
    ]
    .into_iter()
    .map(|(client, window)| ExpectedReceive {
        client,
        request: None,
        subject: EventSubject::Window(window),
        events: vec![xfixes_cursor_description()],
    })
    .collect()
}

fn describe_cursor_row(
    _: &NotifyFixture,
    _: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    (frame[0] == crate::nested::XFIXES_FIRST_EVENT + 1).then(xfixes_cursor_description)
}

fn fields_cursor_row(
    _: &NotifyFixture,
    _: ClientByteOrder,
) -> Vec<(EventDescription, usize, Vec<u8>)> {
    vec![(
        xfixes_cursor_description(),
        1,
        vec![x11xfixes::DISPLAY_CURSOR_NOTIFY],
    )]
}

fn effects_cursor_row(f: &NotifyFixture) -> String {
    format!(
        "report-consumed={}",
        f.backend.displayed_cursor_change.is_none()
    )
}

fn setup_selection_owner_row(f: &mut NotifyFixture) {
    assert!(
        f.state
            .atoms
            .intern_at(SELECTION, "ACCESS_EXT_NOTIFY_SELECTION")
    );
    create_notify_window(f, SENDER, SELECTION_OWNER);
    create_notify_window(f, DENIED, SELECTION_OLD_OWNER);
    create_notify_window(f, DENIED, SELECTION_DENIED);
    create_notify_window(f, ALLOWED, SELECTION_ALLOWED);
    f.state.selections.insert(
        SELECTION,
        crate::server::SelectionOwner {
            window: SELECTION_OLD_OWNER,
            last_time_changed: 0,
            client: Some(DENIED),
        },
    );
    select_selection(
        f,
        DENIED,
        SELECTION_DENIED,
        SELECTION,
        x11xfixes::SELECTION_MASK_SET_OWNER,
        1,
    );
    select_selection(
        f,
        ALLOWED,
        SELECTION_ALLOWED,
        SELECTION,
        x11xfixes::SELECTION_MASK_SET_OWNER,
        1,
    );
}

fn drive_selection_owner_row(f: &mut NotifyFixture) {
    set_selection_owner(f, SELECTION_OWNER, 9);
}

fn expect_selection_owner_row(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    [(DENIED, SELECTION_DENIED), (ALLOWED, SELECTION_ALLOWED)]
        .into_iter()
        .map(|(client, window)| ExpectedReceive {
            client,
            request: request_opcodes(22, 0),
            subject: EventSubject::Window(window),
            events: vec![xfixes_selection_description()],
        })
        .collect()
}

fn describe_selection_row(
    _: &NotifyFixture,
    _: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    (frame[0] == crate::nested::XFIXES_FIRST_EVENT).then(xfixes_selection_description)
}

fn fields_selection_owner_row(
    _: &NotifyFixture,
    _: ClientByteOrder,
) -> Vec<(EventDescription, usize, Vec<u8>)> {
    vec![(
        xfixes_selection_description(),
        1,
        vec![x11xfixes::SELECTION_NOTIFY_SET_OWNER],
    )]
}

fn effects_selection_owner_row(f: &NotifyFixture) -> String {
    format!("{:?}", f.state.selections.get(&SELECTION))
}

fn keep_xfixes_selection(call: &ExpectedReceive) -> bool {
    call.events == [xfixes_selection_description()]
}

fn setup_selection_destroy_row(f: &mut NotifyFixture) {
    assert!(
        f.state
            .atoms
            .intern_at(SELECTION, "ACCESS_EXT_NOTIFY_SELECTION")
    );
    create_notify_window(f, SENDER, DESTROY_OWNER);
    create_notify_window(f, DENIED, DESTROY_DENIED);
    create_notify_window(f, ALLOWED, DESTROY_ALLOWED);
    f.state.selections.insert(
        SELECTION,
        crate::server::SelectionOwner {
            window: DESTROY_OWNER,
            last_time_changed: 0,
            client: Some(SENDER),
        },
    );
    select_selection(
        f,
        DENIED,
        DESTROY_DENIED,
        SELECTION,
        x11xfixes::SELECTION_MASK_WINDOW_DESTROY,
        1,
    );
    select_selection(
        f,
        ALLOWED,
        DESTROY_ALLOWED,
        SELECTION,
        x11xfixes::SELECTION_MASK_WINDOW_DESTROY,
        1,
    );
}

fn drive_selection_destroy_row(f: &mut NotifyFixture) {
    f.request(
        SENDER,
        SequenceNumber(7),
        RequestHeader {
            opcode: 4,
            data: 0,
            length_units: 2,
        },
        &DESTROY_OWNER.0.to_le_bytes(),
    )
    .expect("DestroyWindow through production dispatcher");
}

fn expect_selection_destroy_row(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    [(DENIED, DESTROY_DENIED), (ALLOWED, DESTROY_ALLOWED)]
        .into_iter()
        .map(|(client, window)| ExpectedReceive {
            client,
            request: request_opcodes(4, 0),
            subject: EventSubject::Window(window),
            events: vec![xfixes_selection_description()],
        })
        .collect()
}

fn fields_selection_destroy_row(
    _: &NotifyFixture,
    _: ClientByteOrder,
) -> Vec<(EventDescription, usize, Vec<u8>)> {
    vec![(
        xfixes_selection_description(),
        1,
        vec![x11xfixes::SELECTION_NOTIFY_WINDOW_DESTROY],
    )]
}

fn effects_selection_destroy_row(f: &NotifyFixture) -> String {
    format!(
        "{:?};window-exists={}",
        f.state.selections.get(&SELECTION),
        f.state.resources.window(DESTROY_OWNER).is_some()
    )
}

// Mutations: changing the checked subject to Global mismatches the Receive trace;
// ignoring Receive's decision while keeping the hook call lets DENIED receive the frame.
const ROWS: &[Row] = &[
    Row {
        name: "S1 ShapeNotify from ShapeRectangles",
        setup,
        drive,
        expect,
        order: Order::PerClient,
        describe,
        fields,
        effects,
    },
    // Mutation: reuse DENIED's first Receive decision for its second cursor window;
    // the total-order trace must contain one call per selected (client, window).
    Row {
        name: "X1 DisplayCursorNotify after iteration tail",
        setup: setup_cursor_row,
        drive: drive_cursor_row,
        expect: expect_cursor_row,
        order: Order::Total,
        describe: describe_cursor_row,
        fields: fields_cursor_row,
        effects: effects_cursor_row,
    },
    // Mutation: use the selection owner's window as the XFIXES subject;
    // the subscriber-window Receive trace differs from the expected trace.
    Row {
        name: "X2 XFIXES SelectionNotify SetOwner",
        setup: setup_selection_owner_row,
        drive: drive_selection_owner_row,
        expect: expect_selection_owner_row,
        order: Order::PerClientOnly(keep_xfixes_selection),
        describe: describe_selection_row,
        fields: fields_selection_owner_row,
        effects: effects_selection_owner_row,
    },
    // Mutation: use Global for SelectionWindowDestroy; the expected subscriber window
    // subject then fails the Receive trace comparison.
    Row {
        name: "X3 XFIXES SelectionNotify WindowDestroy",
        setup: setup_selection_destroy_row,
        drive: drive_selection_destroy_row,
        expect: expect_selection_destroy_row,
        order: Order::PerClient,
        describe: describe_selection_row,
        fields: fields_selection_destroy_row,
        effects: effects_selection_destroy_row,
    },
];

#[test]
fn selected_extension_notifications_match_receive_checks() {
    for row in ROWS {
        check_row(row);
    }
}

// Mutation: remove the `client.gone` policy-enabled precheck in shared fanout;
// this records a Receive call for the gone DENIED selector.
#[test]
fn shape_notify_skips_gone_recipient_before_receive() {
    let mut f = NotifyFixture::new();
    setup(&mut f);
    f.state.clients.get_mut(&DENIED.0).unwrap().gone = true;
    let calls = f.install_policy(|_, _| Decision::Allow);

    drive(&mut f);

    let trace = receive_trace(
        "gone ShapeNotify selector",
        "policy",
        &calls.lock().unwrap(),
    );
    assert_eq!(
        trace.iter().map(|call| call.client).collect::<Vec<_>>(),
        vec![ALLOWED],
        "only the live ShapeNotify selector is asked to Receive"
    );
}

// Mutation: consume the backend cursor report only when at least one recipient is allowed;
// the second iteration tail then records another Receive call.
#[test]
fn x1_cursor_report_consumed_when_every_copy_is_denied() {
    let mut f = NotifyFixture::new();
    create_notify_window(&mut f, DENIED, CURSOR_DENIED_FIRST);
    select_cursor(&mut f, DENIED, CURSOR_DENIED_FIRST, 1);
    f.backend.displayed_cursor_change = Some(crate::backend::DisplayedCursor {
        host_xid: 0x0044_0001,
        serial: 0x5678,
    });
    let calls = f.install_policy(|_, _| DENY);

    crate::core_loop::run::run_iteration_tail(&mut f.state, &mut f.backend);
    assert!(
        f.drain(DENIED).is_empty(),
        "the denied cursor copy is omitted"
    );
    assert_eq!(
        receive_trace("cursor report", "first tail", &calls.lock().unwrap()).len(),
        1
    );

    crate::core_loop::run::run_iteration_tail(&mut f.state, &mut f.backend);
    assert!(
        f.drain(DENIED).is_empty(),
        "the consumed cursor report emits no copy on a second tail"
    );
    assert_eq!(
        receive_trace("cursor report", "second tail", &calls.lock().unwrap()).len(),
        1,
        "the consumed report asks no recipient a second time"
    );
    assert!(f.backend.displayed_cursor_change.is_none());
}

// Mutation: reuse the first XFIXES selection decision for every window of one client;
// this trace then lacks a fresh Receive call for one of DENIED's two subscriptions.
#[test]
fn x2_two_subscriptions_two_decisions() {
    let mut f = NotifyFixture::new();
    setup_selection_owner_row(&mut f);
    let second = ResourceId(0x0051_02f0);
    create_notify_window(&mut f, DENIED, second);
    select_selection(
        &mut f,
        DENIED,
        second,
        SELECTION,
        x11xfixes::SELECTION_MASK_SET_OWNER,
        2,
    );
    f.state
        .xfixes_selection_masks
        .retain(|(client, _, _), _| *client != ALLOWED.0);
    let calls = f.install_policy(move |_, call| {
        if call.hook == super::extensions::ExtensionHook::Receive
            && call.client == DENIED
            && call.receive == Some(EventSubject::Window(SELECTION_DENIED))
        {
            DENY
        } else {
            Decision::Allow
        }
    });

    drive_selection_owner_row(&mut f);

    let trace = receive_trace(
        "two selection subscriptions",
        "policy",
        &calls.lock().unwrap(),
    );
    let extension_calls: Vec<_> = trace
        .iter()
        .filter(|call| call.events == [xfixes_selection_description()])
        .collect();
    assert_eq!(
        extension_calls.len(),
        2,
        "one decision for each subscription"
    );
    let mut subjects: Vec<_> = extension_calls.iter().map(|call| call.subject).collect();
    subjects.sort_by_key(|subject| match subject {
        EventSubject::Window(window) => window.0,
        _ => 0,
    });
    assert_eq!(
        subjects,
        [
            EventSubject::Window(SELECTION_DENIED),
            EventSubject::Window(second),
        ]
    );

    let bytes = f.drain(DENIED);
    let order = f.state.clients[&DENIED.0].byte_order;
    let delivered: Vec<_> = split_frames(&bytes, order)
        .into_iter()
        .filter(|frame| frame[0] == crate::nested::XFIXES_FIRST_EVENT)
        .map(|frame| dec32(&frame[4..8], order))
        .collect();
    assert_eq!(
        delivered,
        [second.0],
        "only the independently allowed copy arrives"
    );
}

fn run_rootless_owner_change(
    policy: Option<bool>,
) -> (
    NotifyFixture,
    AtomId,
    Vec<u8>,
    Vec<SelectionEvent>,
    Vec<ExpectedReceive>,
) {
    let mut f = NotifyFixture::new();
    f.backend = RecordingBackend::new().with_redirect_activation();
    rootless::enable(&mut f.state, &mut f.backend, CoordinatePolicy::Opaque)
        .expect("enable the real socketless rootless selection bridge");
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    assert!(
        f.state
            .atoms
            .intern_at(SELECTION, "ACCESS_EXT_NOTIFY_SELECTION")
    );
    create_notify_window(&mut f, SENDER, SELECTION_OWNER);
    create_notify_window(&mut f, ALLOWED, BRIDGE_SUBSCRIBER);
    rootless::selection::watch_selection(&mut f.state, SELECTION, true)
        .expect("watch the selection as the rootless host");
    select_selection(
        &mut f,
        ALLOWED,
        BRIDGE_SUBSCRIBER,
        SELECTION,
        x11xfixes::SELECTION_MASK_SET_OWNER,
        1,
    );
    let calls = policy.map(|deny_bridge| {
        f.install_policy(move |_, call| {
            if deny_bridge
                && call.hook == super::extensions::ExtensionHook::Receive
                && call.client == SERVER_OWNER
                && call.receive == Some(EventSubject::Global)
                && call.events == Some(vec![xfixes_selection_description()])
            {
                DENY
            } else {
                Decision::Allow
            }
        })
    });

    set_selection_owner(&mut f, SELECTION_OWNER, 12);
    let socket_copy = f.drain(ALLOWED);
    let queued = rootless::selection::take_selection_events(&mut f.state);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace("rootless owner update", "policy", &calls.lock().unwrap())
    });
    (f, SELECTION, socket_copy, queued, trace)
}

// Mutation: queue SelectionEvent::Owner before checking SERVER_OWNER Receive;
// the deny run below then finds an Owner event in the rootless queue.
#[test]
fn x2_bridge_owner_change_checked_before_queue() {
    let (baseline, selection, baseline_bytes, baseline_events, no_policy_calls) =
        run_rootless_owner_change(None);
    assert!(no_policy_calls.is_empty());
    super::access_notify_selection::assert_xfixes_event_matches_expected(
        &baseline_bytes,
        (0, 0),
        1,
        BRIDGE_SUBSCRIBER,
        SELECTION_OWNER,
        selection,
        0,
    );
    assert_eq!(
        baseline_events,
        [SelectionEvent::Owner {
            selection,
            owner: Some(SELECTION_OWNER),
            time: 0,
        }]
    );
    let baseline_owner = baseline.state.selections.get(&selection).cloned();
    assert!(
        baseline_owner
            .as_ref()
            .is_some_and(|owner| owner.window == SELECTION_OWNER && owner.client == Some(SENDER))
    );
    let (allow, allow_selection, allow_bytes, allow_events, allow_calls) =
        run_rootless_owner_change(Some(false));
    assert_eq!(allow_selection, selection);
    assert_eq!(
        allow_bytes, baseline_bytes,
        "allow-all preserves socket bytes"
    );
    assert_eq!(
        allow_events, baseline_events,
        "allow-all preserves queued owner change"
    );
    assert_eq!(
        allow.state.selections.get(&selection),
        baseline_owner.as_ref(),
        "allow-all preserves the no-policy selection owner"
    );
    assert_eq!(
        allow_calls,
        [
            ExpectedReceive {
                client: SERVER_OWNER,
                request: request_opcodes(22, 0),
                subject: EventSubject::Global,
                events: vec![xfixes_selection_description()],
            },
            ExpectedReceive {
                client: ALLOWED,
                request: request_opcodes(22, 0),
                subject: EventSubject::Window(BRIDGE_SUBSCRIBER),
                events: vec![xfixes_selection_description()],
            },
        ]
    );

    let (denied, denied_selection, denied_bytes, denied_events, denied_calls) =
        run_rootless_owner_change(Some(true));
    assert_eq!(denied_selection, selection);
    assert_eq!(
        denied_bytes, baseline_bytes,
        "socket subscriber remains independent"
    );
    assert!(
        denied_events.is_empty(),
        "denied bridge owner update is not queued"
    );
    assert_eq!(
        denied_calls, allow_calls,
        "bridge denial still checks every selected recipient once"
    );
    assert_eq!(
        denied.state.selections.get(&selection),
        baseline_owner.as_ref(),
        "bridge denial preserves the no-policy selection owner"
    );
}

fn run_client_close(policy: bool) -> (NotifyFixture, Vec<u8>, Vec<u8>, Vec<ExpectedReceive>) {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    assert!(
        f.state
            .atoms
            .intern_at(SELECTION, "ACCESS_EXT_NOTIFY_SELECTION")
    );
    create_notify_window(&mut f, SENDER, CLOSE_OWNER);
    create_notify_window(&mut f, SENDER, CLOSE_SENDER);
    create_notify_window(&mut f, DENIED, CLOSE_DENIED);
    create_notify_window(&mut f, ALLOWED, CLOSE_ALLOWED);
    set_selection_owner(&mut f, CLOSE_OWNER, 8);
    for (client, window, sequence) in [
        (SENDER, CLOSE_SENDER, 9),
        (DENIED, CLOSE_DENIED, 1),
        (ALLOWED, CLOSE_ALLOWED, 1),
    ] {
        select_selection(
            &mut f,
            client,
            window,
            SELECTION,
            x11xfixes::SELECTION_MASK_CLIENT_CLOSE,
            sequence,
        );
    }
    for client in [SENDER, DENIED, ALLOWED] {
        let _ = f.drain(client);
    }
    assert_eq!(
        f.state
            .selections
            .get(&SELECTION)
            .and_then(|owner| owner.client),
        Some(SENDER),
        "the setup SetSelectionOwner must install the departing client's selection"
    );
    assert_eq!(f.state.xfixes_selection_masks.len(), 3);
    let calls = policy.then(|| {
        f.install_policy(|_, call| {
            if call.hook == super::extensions::ExtensionHook::Receive && call.client == DENIED {
                DENY
            } else {
                Decision::Allow
            }
        })
    });

    crate::core_loop::process_disconnect::process_disconnect(&mut f.state, &mut f.backend, SENDER);
    let denied_bytes = f.drain(DENIED);
    let allowed_bytes = f.drain(ALLOWED);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace("client close", "policy", &calls.lock().unwrap())
    });
    (f, denied_bytes, allowed_bytes, trace)
}

// Mutation: remove the `gone` precheck in checked fanout; this assertion rejects a
// Receive call for the departing owner. Retaining `owner.window` on ClientClose is
// rejected by the full cleared-record assertions below.
#[test]
fn x4_client_close_skips_the_departing_client() {
    let (baseline, baseline_denied, baseline_allowed, no_policy_calls) = run_client_close(false);
    assert!(no_policy_calls.is_empty());
    assert_eq!(
        split_frames(&baseline_denied, ClientByteOrder::LittleEndian).len(),
        1
    );
    assert_eq!(
        baseline.state.selections.get(&SELECTION),
        Some(&crate::server::SelectionOwner {
            window: ResourceId(0),
            last_time_changed: 0,
            client: None,
        }),
        "the selection is cleared without a policy"
    );
    let (denied, denied_bytes, allowed_bytes, calls) = run_client_close(true);
    assert!(
        !denied.state.clients.contains_key(&SENDER.0),
        "the departing client has been removed"
    );
    assert_eq!(calls.len(), 2);
    let mut recipients: Vec<_> = calls
        .iter()
        .map(|call| (call.client, call.subject))
        .collect();
    recipients.sort_by_key(|(client, _)| client.0);
    assert_eq!(
        recipients,
        [
            (DENIED, EventSubject::Window(CLOSE_DENIED)),
            (ALLOWED, EventSubject::Window(CLOSE_ALLOWED)),
        ]
    );
    assert!(calls.iter().all(|call| call.request.is_none()));
    assert!(
        calls
            .iter()
            .all(|call| call.events == [xfixes_selection_description()])
    );
    assert!(
        denied_bytes.is_empty(),
        "only the denied selector loses its copy"
    );
    assert_eq!(
        allowed_bytes, baseline_allowed,
        "allowed bytes match no-policy"
    );
    let allowed_frames = split_frames(&allowed_bytes, ClientByteOrder::LittleEndian);
    assert_eq!(
        allowed_frames.len(),
        1,
        "the allowed stream contains exactly one XFIXES notification"
    );
    assert_eq!(
        allowed_frames[0][0],
        crate::nested::XFIXES_FIRST_EVENT,
        "the allowed frame is XFIXES SelectionNotify"
    );
    assert_eq!(
        allowed_frames[0][1],
        x11xfixes::SELECTION_NOTIFY_CLIENT_CLOSE
    );
    assert_eq!(
        denied.state.selections.get(&SELECTION),
        Some(&crate::server::SelectionOwner {
            window: ResourceId(0),
            last_time_changed: 0,
            client: None,
        }),
        "the selection is cleared despite the denied copy"
    );
    assert_eq!(baseline_allowed, allowed_bytes);
}
