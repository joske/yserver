use super::{
    access_notify_support::*,
    access_present::select_input_body,
    extensions::ExtensionHook,
    randr_crtc::{dp4_screen_resize_output, screen_resize_grow_body},
};
use crate::{
    access::{Decision, EventDescription, EventSubject},
    backend::WindowHandle,
    randr::RandrState,
    resources::{COMPOSITE_OVERLAY_WINDOW, ROOT_WINDOW},
};
use yserver_protocol::x11::{
    ClientByteOrder, ClientId, CreateWindowRequest, RequestHeader, ResourceId, SequenceNumber,
    present as x11present, randr as x11randr,
};

const PRESENT_EID_DENIED: ResourceId = ResourceId(0x0051_1001);
const PRESENT_EID_ALLOWED: ResourceId = ResourceId(0x0051_1002);
const PRESENT_EID_ROOT: ResourceId = ResourceId(0x0051_1003);
const PRESENT_EID_COW: ResourceId = ResourceId(0x0051_1004);
const STRUCTURE_NOTIFY_MASK: u32 = 1 << 17;

type RootCowResizeRun = (Streams, Vec<ExpectedReceive>, (u16, u16, u16, u16));
type DestroyWindowRun = (Streams, Vec<ExpectedReceive>, usize);

fn present_configure_description() -> EventDescription {
    EventDescription::extension(35, 145, u16::from(x11present::EVENT_CONFIGURE_NOTIFY))
}

fn create_notify_window(fixture: &mut NotifyFixture) {
    fixture.state.resources.create_window(
        NOTIFY_SENDER,
        CreateWindowRequest {
            depth: 24,
            window: NOTIFY_WINDOW,
            parent: ROOT_WINDOW,
            width: 50,
            height: 50,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
}

fn select_present_configure(
    fixture: &mut NotifyFixture,
    client: ClientId,
    eid: ResourceId,
    window: ResourceId,
) {
    let body = select_input_body(eid, window, x11present::EVENT_MASK_CONFIGURE_NOTIFY);
    fixture
        .request(
            client,
            SequenceNumber(1),
            RequestHeader {
                opcode: 145,
                data: x11present::SELECT_INPUT,
                length_units: 4,
            },
            &body,
        )
        .expect("PresentSelectInput through process_request");
}

fn present_configure_describe(
    _fixture: &NotifyFixture,
    order: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    if frame.len() >= 10
        && frame[0] & 0x7f == 35
        && frame[1] == 145
        && dec16(&frame[8..10], order) == u16::from(x11present::EVENT_CONFIGURE_NOTIFY)
    {
        Some(present_configure_description())
    } else {
        None
    }
}

fn no_present_field_pins(_: &NotifyFixture, _: ClientByteOrder) -> FieldPins {
    Vec::new()
}

fn configure_notify_setup(fixture: &mut NotifyFixture) {
    create_notify_window(fixture);
    select_present_configure(
        fixture,
        NOTIFY_RECEIVER_DENIED,
        PRESENT_EID_DENIED,
        NOTIFY_WINDOW,
    );
    select_present_configure(
        fixture,
        NOTIFY_RECEIVER_ALLOWED,
        PRESENT_EID_ALLOWED,
        NOTIFY_WINDOW,
    );
}

fn configure_notify_drive(fixture: &mut NotifyFixture) {
    let mut body = Vec::with_capacity(16);
    body.extend_from_slice(&NOTIFY_WINDOW.0.to_le_bytes());
    body.extend_from_slice(&12_u16.to_le_bytes()); // width and height
    body.extend_from_slice(&[0; 2]);
    body.extend_from_slice(&80_u32.to_le_bytes());
    body.extend_from_slice(&70_u32.to_le_bytes());
    fixture
        .request(
            NOTIFY_SENDER,
            SequenceNumber(12),
            RequestHeader {
                opcode: 12,
                data: 0,
                length_units: 5,
            },
            &body,
        )
        .expect("ConfigureWindow through process_request");
    let window = fixture
        .state
        .resources
        .window(NOTIFY_WINDOW)
        .expect("configured Present window");
    assert_eq!((window.width, window.height), (80, 70));
}

fn configure_notify_expect(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    let request = request_opcodes(12, 0);
    [NOTIFY_RECEIVER_DENIED, NOTIFY_RECEIVER_ALLOWED]
        .into_iter()
        .map(|client| ExpectedReceive {
            client,
            request,
            subject: EventSubject::Window(NOTIFY_WINDOW),
            events: vec![present_configure_description()],
        })
        .collect()
}

fn configure_notify_effects(fixture: &NotifyFixture) -> String {
    format!(
        "{:?}",
        fixture
            .state
            .resources
            .window(NOTIFY_WINDOW)
            .map(|window| (window.width, window.height))
    )
}

// Mutation: change the Present Receive subject from Window(window) to Global; the trace must mismatch.
#[test]
fn present_configure_notify_on_configure_window_is_checked_per_selector() {
    check_row(&Row {
        name: "Present ConfigureNotify on ConfigureWindow",
        setup: configure_notify_setup,
        drive: configure_notify_drive,
        expect: configure_notify_expect,
        order: Order::PerClient,
        describe: present_configure_describe,
        fields: no_present_field_pins,
        effects: configure_notify_effects,
    });
}

fn run_root_cow_resize(deny_root_present: bool) -> RootCowResizeRun {
    let mut fixture = NotifyFixture::new();
    fixture.state.randr = RandrState::from_outputs(0, vec![dp4_screen_resize_output()]);
    fixture
        .state
        .resources
        .materialize_cow_resource(WindowHandle::from_raw_for_test(COMPOSITE_OVERLAY_WINDOW.0));

    // One recipient observes both core notifications so the test pins their order.
    for window in [ROOT_WINDOW, COMPOSITE_OVERLAY_WINDOW] {
        fixture
            .state
            .clients
            .get_mut(&NOTIFY_RECEIVER_DENIED.0)
            .expect("notify receiver")
            .event_masks
            .insert(window, STRUCTURE_NOTIFY_MASK);
    }
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_ALLOWED.0)
        .expect("allowed notify receiver")
        .event_masks
        .insert(COMPOSITE_OVERLAY_WINDOW, STRUCTURE_NOTIFY_MASK);
    select_present_configure(
        &mut fixture,
        NOTIFY_RECEIVER_DENIED,
        PRESENT_EID_ROOT,
        ROOT_WINDOW,
    );
    select_present_configure(
        &mut fixture,
        NOTIFY_RECEIVER_ALLOWED,
        PRESENT_EID_COW,
        COMPOSITE_OVERLAY_WINDOW,
    );
    for client in [
        NOTIFY_SENDER,
        NOTIFY_RECEIVER_DENIED,
        NOTIFY_RECEIVER_ALLOWED,
    ] {
        fixture.drain(client);
    }

    let calls = deny_root_present.then(|| {
        fixture.install_policy(|_, call| {
            if call.hook == ExtensionHook::Receive
                && call.client == NOTIFY_RECEIVER_DENIED
                && call.events == Some(vec![present_configure_description()])
            {
                DENY
            } else {
                Decision::Allow
            }
        })
    });
    let body = screen_resize_grow_body();
    fixture
        .request(
            NOTIFY_SENDER,
            SequenceNumber(7),
            RequestHeader {
                opcode: 128,
                data: x11randr::RR_SET_SCREEN_SIZE,
                length_units: 5,
            },
            &body,
        )
        .expect("RRSetScreenSize through process_request");

    let streams = [
        NOTIFY_SENDER,
        NOTIFY_RECEIVER_DENIED,
        NOTIFY_RECEIVER_ALLOWED,
    ]
    .into_iter()
    .map(|client| (client, fixture.drain(client)))
    .collect();
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace(
            "Present ConfigureNotify on root and COW resize",
            "deny root",
            &calls.lock().unwrap(),
        )
    });
    let root = fixture
        .state
        .resources
        .window(ROOT_WINDOW)
        .expect("root after RRSetScreenSize");
    let cow = fixture
        .state
        .resources
        .window(COMPOSITE_OVERLAY_WINDOW)
        .expect("materialized COW after RRSetScreenSize");
    (
        streams,
        trace,
        (root.width, root.height, cow.width, cow.height),
    )
}

fn stream_for(streams: &[(ClientId, Vec<u8>)], client: ClientId) -> &[u8] {
    &streams
        .iter()
        .find(|(recipient, _)| *recipient == client)
        .expect("recipient stream")
        .1
}

fn is_core_configure(frame: &[u8]) -> bool {
    frame.first().is_some_and(|kind| kind & 0x7f == 22)
}

fn is_present_configure(frame: &[u8], order: ClientByteOrder) -> bool {
    frame.len() >= 10
        && frame[0] & 0x7f == 35
        && frame[1] == 145
        && dec16(&frame[8..10], order) == u16::from(x11present::EVENT_CONFIGURE_NOTIFY)
}

// Mutations: skip the COW Present resize check, move either Present frame before its core ConfigureNotify,
// reverse the root/COW core ConfigureNotify order, or inject an X11 error into the RRSetScreenSize sender stream;
// each expected trace/order/empty-stream assertion must fail.
#[test]
fn present_configure_notify_checks_root_and_materialized_cow_resize() {
    let (baseline, _, baseline_dimensions) = run_root_cow_resize(false);
    let (denied, trace, denied_dimensions) = run_root_cow_resize(true);
    assert_eq!(baseline_dimensions, (3440, 1440, 3440, 1440));
    assert_eq!(denied_dimensions, baseline_dimensions);

    let request = request_opcodes(128, 7);
    let expected_trace = vec![
        ExpectedReceive {
            client: NOTIFY_RECEIVER_DENIED,
            request,
            subject: EventSubject::Window(ROOT_WINDOW),
            events: vec![EventDescription::core(22)],
        },
        ExpectedReceive {
            client: NOTIFY_RECEIVER_DENIED,
            request,
            subject: EventSubject::Window(ROOT_WINDOW),
            events: vec![present_configure_description()],
        },
        ExpectedReceive {
            client: NOTIFY_RECEIVER_DENIED,
            request,
            subject: EventSubject::Window(COMPOSITE_OVERLAY_WINDOW),
            events: vec![EventDescription::core(22)],
        },
        ExpectedReceive {
            client: NOTIFY_RECEIVER_ALLOWED,
            request,
            subject: EventSubject::Window(COMPOSITE_OVERLAY_WINDOW),
            events: vec![EventDescription::core(22)],
        },
        ExpectedReceive {
            client: NOTIFY_RECEIVER_ALLOWED,
            request,
            subject: EventSubject::Window(COMPOSITE_OVERLAY_WINDOW),
            events: vec![present_configure_description()],
        },
    ];
    assert!(
        stream_for(&baseline, NOTIFY_SENDER).is_empty(),
        "RRSetScreenSize sender gets no error or reply"
    );
    assert!(
        stream_for(&denied, NOTIFY_SENDER).is_empty(),
        "RRSetScreenSize sender gets no error or reply under Receive denial"
    );

    let order = ClientByteOrder::LittleEndian;
    let baseline_root = split_frames(stream_for(&baseline, NOTIFY_RECEIVER_DENIED), order);
    let denied_root = split_frames(stream_for(&denied, NOTIFY_RECEIVER_DENIED), order);
    let baseline_cow = split_frames(stream_for(&baseline, NOTIFY_RECEIVER_ALLOWED), order);
    let denied_cow = split_frames(stream_for(&denied, NOTIFY_RECEIVER_ALLOWED), order);
    assert_eq!(
        baseline_root.len(),
        3,
        "root core, root Present, then COW core ConfigureNotify"
    );
    assert!(
        is_core_configure(baseline_root[0]),
        "root core ConfigureNotify arrives first"
    );
    assert!(
        is_present_configure(baseline_root[1], order),
        "root Present ConfigureNotify follows root core ConfigureNotify"
    );
    let baseline_core: Vec<_> = baseline_root
        .iter()
        .copied()
        .filter(|frame| is_core_configure(frame))
        .collect();
    let denied_core: Vec<_> = denied_root
        .iter()
        .copied()
        .filter(|frame| is_core_configure(frame))
        .collect();
    assert_eq!(baseline_core.len(), 2, "root and COW core notifications");
    assert_eq!(
        dec32(&baseline_core[0][8..12], order),
        ROOT_WINDOW.0,
        "root ConfigureNotify arrives first"
    );
    assert_eq!(
        dec32(&baseline_core[1][8..12], order),
        COMPOSITE_OVERLAY_WINDOW.0,
        "COW ConfigureNotify arrives second"
    );
    assert_eq!(
        denied_core, baseline_core,
        "denying Present preserves ordered core ConfigureNotify bytes"
    );
    assert_eq!(denied_root.len(), 2, "denied root Present copy is absent");
    assert!(denied_root.iter().all(|frame| is_core_configure(frame)));
    assert_eq!(
        baseline_cow.len(),
        2,
        "allowed COW selector gets core then Present ConfigureNotify"
    );
    assert!(is_core_configure(baseline_cow[0]));
    assert_eq!(
        dec32(&baseline_cow[0][8..12], order),
        COMPOSITE_OVERLAY_WINDOW.0,
        "allowed recipient's COW core ConfigureNotify arrives first"
    );
    assert!(
        is_present_configure(baseline_cow[1], order),
        "COW Present ConfigureNotify follows COW core ConfigureNotify"
    );
    assert_eq!(denied_cow, baseline_cow, "allowed COW bytes are unchanged");
    assert_eq!(
        by_client(&trace),
        by_client(&expected_trace),
        "full Receive trace for root and COW resize copies, ordered per client"
    );
}

fn run_destroy_window(deny_all: bool) -> DestroyWindowRun {
    let mut fixture = NotifyFixture::new();
    create_notify_window(&mut fixture);
    select_present_configure(
        &mut fixture,
        NOTIFY_RECEIVER_DENIED,
        PRESENT_EID_DENIED,
        NOTIFY_WINDOW,
    );
    select_present_configure(
        &mut fixture,
        NOTIFY_RECEIVER_ALLOWED,
        PRESENT_EID_ALLOWED,
        NOTIFY_WINDOW,
    );
    for client in [
        NOTIFY_SENDER,
        NOTIFY_RECEIVER_DENIED,
        NOTIFY_RECEIVER_ALLOWED,
    ] {
        fixture.drain(client);
    }
    let calls = fixture.install_policy(move |_, call| {
        if call.hook == ExtensionHook::Receive
            && (deny_all || call.client == NOTIFY_RECEIVER_DENIED)
        {
            DENY
        } else {
            Decision::Allow
        }
    });
    fixture
        .request(
            NOTIFY_SENDER,
            SequenceNumber(4),
            RequestHeader {
                opcode: 4,
                data: 0,
                length_units: 2,
            },
            &NOTIFY_WINDOW.0.to_le_bytes(),
        )
        .expect("DestroyWindow through process_request");

    let streams = [
        NOTIFY_SENDER,
        NOTIFY_RECEIVER_DENIED,
        NOTIFY_RECEIVER_ALLOWED,
    ]
    .into_iter()
    .map(|client| (client, fixture.drain(client)))
    .collect();
    let trace = receive_trace(
        "Present ConfigureNotify on WindowDestroyed",
        if deny_all { "deny all" } else { "deny one" },
        &calls.lock().unwrap(),
    );
    let remaining = fixture
        .state
        .present_event_selections
        .values()
        .filter(|selection| selection.window == NOTIFY_WINDOW)
        .count();
    (streams, trace, remaining)
}

// Mutations: purge selections only after an allowed copy, or inject an X11 error into the DestroyWindow sender stream; the purge and empty-stream assertions must fail.
#[test]
fn present_window_destroyed_is_checked_and_selections_are_always_purged() {
    let expected = vec![
        ExpectedReceive {
            client: NOTIFY_RECEIVER_DENIED,
            request: request_opcodes(4, 0),
            subject: EventSubject::Window(NOTIFY_WINDOW),
            events: vec![present_configure_description()],
        },
        ExpectedReceive {
            client: NOTIFY_RECEIVER_ALLOWED,
            request: request_opcodes(4, 0),
            subject: EventSubject::Window(NOTIFY_WINDOW),
            events: vec![present_configure_description()],
        },
    ];

    let (partial_streams, partial_trace, partial_remaining) = run_destroy_window(false);
    assert_eq!(
        by_client(&partial_trace),
        by_client(&expected),
        "deny-one Receive trace"
    );
    assert_eq!(
        partial_remaining, 0,
        "destroy purges selections after partial denial"
    );
    assert!(
        stream_for(&partial_streams, NOTIFY_SENDER).is_empty(),
        "DestroyWindow sender gets no error or reply under partial denial"
    );
    assert!(stream_for(&partial_streams, NOTIFY_RECEIVER_DENIED).is_empty());
    let allowed = split_frames(
        stream_for(&partial_streams, NOTIFY_RECEIVER_ALLOWED),
        ClientByteOrder::LittleEndian,
    );
    assert_eq!(allowed.len(), 1, "allowed selector gets one event");
    assert!(is_present_configure(
        allowed[0],
        ClientByteOrder::LittleEndian
    ));
    assert_eq!(dec32(&allowed[0][36..40], ClientByteOrder::LittleEndian), 1);

    let (all_denied_streams, all_denied_trace, all_denied_remaining) = run_destroy_window(true);
    assert_eq!(
        by_client(&all_denied_trace),
        by_client(&expected),
        "deny-all Receive trace"
    );
    assert_eq!(
        all_denied_remaining, 0,
        "destroy purges every selection when all copies are denied"
    );
    assert!(all_denied_streams.iter().all(|(_, bytes)| bytes.is_empty()));
}
