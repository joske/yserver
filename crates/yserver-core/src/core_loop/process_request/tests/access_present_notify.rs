use super::{
    access_notify_support::*,
    access_present::{
        PixmapArgs, PixmapSyncedArgs, notify_msc_body, pixmap_body, pixmap_synced_body,
        select_input_body, test_output,
    },
    extensions::ExtensionHook,
    present_pixmap::run_core_present_wait_drain,
    randr_crtc::{dp4_screen_resize_output, screen_resize_grow_body},
};
use crate::{
    access::{Decision, EventDescription, EventSubject, RequestOpcodes},
    backend::WindowHandle,
    randr::RandrState,
    resources::{COMPOSITE_OVERLAY_WINDOW, ROOT_WINDOW},
};
use yserver_protocol::x11::{
    ClientByteOrder, ClientId, CreatePixmapRequest, CreateWindowRequest, RequestHeader, ResourceId,
    SequenceNumber, present as x11present, randr as x11randr,
};

const PRESENT_ISSUER: ClientId = NOTIFY_RECEIVER_ALLOWED;
const PRESENT_OBSERVER: ClientId = NOTIFY_RECEIVER_DENIED;
const PRESENT_CRTC: ResourceId = ResourceId(0x0051_0010);
const PRESENT_VALID: ResourceId = ResourceId(0x0051_0011);
const PRESENT_UPDATE: ResourceId = ResourceId(0x0051_0012);
const PRESENT_IDLE_FENCE: ResourceId = ResourceId(0x0051_0013);
const PRESENT_ACQUIRE_SYNCOBJ: ResourceId = ResourceId(0x0051_0014);
const PRESENT_RELEASE_SYNCOBJ: ResourceId = ResourceId(0x0051_0015);
const PRESENT_PIXMAP: ResourceId = ResourceId(0x0051_0016);
const PRESENT_SUCCESSOR_PIXMAP: ResourceId = ResourceId(0x0051_0017);
const PRESENT_EID_ISSUER_A: ResourceId = ResourceId(0x0051_1011);
const PRESENT_EID_ISSUER_B: ResourceId = ResourceId(0x0051_1012);
const PRESENT_EID_OBSERVER_A: ResourceId = ResourceId(0x0051_1021);
const PRESENT_EID_OBSERVER_B: ResourceId = ResourceId(0x0051_1022);
const PRESENT_EID_ISSUER: ResourceId = ResourceId(0x0051_1031);
const PRESENT_EID_OBSERVER: ResourceId = ResourceId(0x0051_1032);

fn present_idle_description() -> EventDescription {
    EventDescription::extension(35, 145, u16::from(x11present::EVENT_IDLE_NOTIFY))
}

fn present_complete_description() -> EventDescription {
    EventDescription::extension(35, 145, u16::from(x11present::EVENT_COMPLETE_NOTIFY))
}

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

fn create_notify_window(fixture: &mut NotifyFixture, width: u16, height: u16) {
    fixture.state.resources.create_window(
        NOTIFY_SENDER,
        CreateWindowRequest {
            depth: 24,
            window: NOTIFY_WINDOW,
            parent: ROOT_WINDOW,
            width,
            height,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
}

fn select_present_input(
    fixture: &mut NotifyFixture,
    client: ClientId,
    eid: ResourceId,
    window: ResourceId,
    mask: u32,
    sequence: u16,
) {
    let body = select_input_body(eid, window, mask);
    fixture
        .request(
            client,
            SequenceNumber(sequence),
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
    create_notify_window(fixture, 50, 50);
    select_present_input(
        fixture,
        NOTIFY_RECEIVER_DENIED,
        PRESENT_EID_DENIED,
        NOTIFY_WINDOW,
        x11present::EVENT_MASK_CONFIGURE_NOTIFY,
        1,
    );
    select_present_input(
        fixture,
        NOTIFY_RECEIVER_ALLOWED,
        PRESENT_EID_ALLOWED,
        NOTIFY_WINDOW,
        x11present::EVENT_MASK_CONFIGURE_NOTIFY,
        1,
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
    select_present_input(
        &mut fixture,
        NOTIFY_RECEIVER_DENIED,
        PRESENT_EID_ROOT,
        ROOT_WINDOW,
        x11present::EVENT_MASK_CONFIGURE_NOTIFY,
        1,
    );
    select_present_input(
        &mut fixture,
        NOTIFY_RECEIVER_ALLOWED,
        PRESENT_EID_COW,
        COMPOSITE_OVERLAY_WINDOW,
        x11present::EVENT_MASK_CONFIGURE_NOTIFY,
        1,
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
    create_notify_window(&mut fixture, 50, 50);
    select_present_input(
        &mut fixture,
        NOTIFY_RECEIVER_DENIED,
        PRESENT_EID_DENIED,
        NOTIFY_WINDOW,
        x11present::EVENT_MASK_CONFIGURE_NOTIFY,
        1,
    );
    select_present_input(
        &mut fixture,
        NOTIFY_RECEIVER_ALLOWED,
        PRESENT_EID_ALLOWED,
        NOTIFY_WINDOW,
        x11present::EVENT_MASK_CONFIGURE_NOTIFY,
        1,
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

fn setup_present_pixmaps(fixture: &mut NotifyFixture, pixmaps: &[ResourceId], synced: bool) {
    create_notify_window(fixture, 32, 32);
    let window = fixture
        .state
        .resources
        .window_mut(NOTIFY_WINDOW)
        .expect("Present destination window");
    window.host_xid = Some(WindowHandle::from_raw_for_test(0x0041_0001));
    let _ = fixture.state.resources.map_window(NOTIFY_WINDOW);
    fixture.state.randr =
        RandrState::from_outputs(1, vec![test_output(1, PRESENT_CRTC.0, true, 1)]);

    fixture.state.xfixes_regions.insert(
        PRESENT_VALID.0,
        crate::server::XFixesRegion {
            owner: PRESENT_ISSUER,
            region: crate::region::Region::default(),
        },
    );
    fixture.state.xfixes_regions.insert(
        PRESENT_UPDATE.0,
        crate::server::XFixesRegion {
            owner: PRESENT_ISSUER,
            region: crate::region::Region::default(),
        },
    );
    if synced {
        for syncobj in [PRESENT_ACQUIRE_SYNCOBJ, PRESENT_RELEASE_SYNCOBJ] {
            assert!(
                fixture
                    .state
                    .resources
                    .register_dri3_syncobj(syncobj, PRESENT_ISSUER)
            );
            fixture
                .backend
                .seed_dri3_syncobj_for_test(syncobj.0, PRESENT_ISSUER);
        }
    } else {
        fixture.state.sync_fences.insert(
            PRESENT_IDLE_FENCE.0,
            crate::server::SyncFence {
                owner: PRESENT_ISSUER,
                triggered: false,
            },
        );
    }

    for pixmap in pixmaps {
        fixture.state.resources.create_pixmap(
            PRESENT_ISSUER,
            CreatePixmapRequest {
                depth: 24,
                pixmap: *pixmap,
                drawable: NOTIFY_WINDOW,
                width: 32,
                height: 32,
            },
        );
        assert!(fixture.state.resources.set_pixmap_host_xid(
            *pixmap,
            crate::backend::PixmapHandle::from_raw_for_test(0x0041_0000 | pixmap.0)
        ));
    }
}

fn notify_present_pixmap_body(
    minor: u8,
    pixmap: ResourceId,
    serial: u32,
    target_msc: u64,
) -> Vec<u8> {
    if minor == x11present::PIXMAP {
        let args = PixmapArgs {
            window: NOTIFY_WINDOW,
            pixmap,
            serial,
            valid: PRESENT_VALID,
            update: PRESENT_UPDATE,
            target_crtc: PRESENT_CRTC,
            wait_fence: ResourceId(0),
            idle_fence: PRESENT_IDLE_FENCE,
            target_msc,
            ..PixmapArgs::default()
        };
        pixmap_body(&args)
    } else {
        let args = PixmapSyncedArgs {
            window: NOTIFY_WINDOW,
            pixmap,
            serial,
            valid: PRESENT_VALID,
            update: PRESENT_UPDATE,
            target_crtc: PRESENT_CRTC,
            acquire_syncobj: PRESENT_ACQUIRE_SYNCOBJ,
            release_syncobj: PRESENT_RELEASE_SYNCOBJ,
            acquire_value: 1,
            release_value: 2,
            target_msc,
            ..PixmapSyncedArgs::default()
        };
        pixmap_synced_body(&args)
    }
}

fn send_present_pixmap(
    fixture: &mut NotifyFixture,
    client: ClientId,
    sequence: u16,
    minor: u8,
    body: &[u8],
) {
    fixture
        .request(
            client,
            SequenceNumber(sequence),
            RequestHeader {
                opcode: 145,
                data: minor,
                length_units: u32::try_from(1 + body.len() / 4).unwrap(),
            },
            body,
        )
        .expect("Present request through process_request");
}

fn drain_notify_streams(fixture: &mut NotifyFixture) -> Streams {
    [NOTIFY_SENDER, PRESENT_OBSERVER, PRESENT_ISSUER]
        .into_iter()
        .map(|client| (client, fixture.drain(client)))
        .collect()
}

fn present_event_frames(bytes: &[u8]) -> Vec<(u16, u32, Vec<u8>)> {
    present_event_frames_in_order(bytes, ClientByteOrder::LittleEndian)
}

fn present_event_frames_in_order(bytes: &[u8], order: ClientByteOrder) -> Vec<(u16, u32, Vec<u8>)> {
    split_frames(bytes, order)
        .into_iter()
        .map(|frame| {
            assert_eq!(frame[0] & 0x7f, 35, "Present stream has only XGE frames");
            assert_eq!(frame[1], 145, "Present stream has only Present events");
            (
                dec16(&frame[8..10], order),
                dec32(&frame[12..16], order),
                frame.to_vec(),
            )
        })
        .collect()
}

fn present_event_frame_map(bytes: &[u8]) -> std::collections::BTreeMap<(u16, u32), Vec<u8>> {
    present_event_frame_map_in_order(bytes, ClientByteOrder::LittleEndian)
}

fn present_event_frame_map_in_order(
    bytes: &[u8],
    order: ClientByteOrder,
) -> std::collections::BTreeMap<(u16, u32), Vec<u8>> {
    let mut frames = std::collections::BTreeMap::new();
    for (event_type, eid, frame) in present_event_frames_in_order(bytes, order) {
        assert!(frames.insert((event_type, eid), frame).is_none());
    }
    frames
}

fn assert_present_idle_precedes_complete(bytes: &[u8]) {
    let frames = present_event_frames(bytes);
    let eids: std::collections::BTreeSet<_> = frames.iter().map(|(_, eid, _)| *eid).collect();
    for eid in eids {
        let idle = frames
            .iter()
            .position(|(event_type, frame_eid, _)| {
                *frame_eid == eid && *event_type == u16::from(x11present::EVENT_IDLE_NOTIFY)
            })
            .expect("IdleNotify for EID");
        let complete = frames
            .iter()
            .position(|(event_type, frame_eid, _)| {
                *frame_eid == eid && *event_type == u16::from(x11present::EVENT_COMPLETE_NOTIFY)
            })
            .expect("CompleteNotify for EID");
        assert!(
            idle < complete,
            "IdleNotify precedes CompleteNotify for EID {eid:#x}"
        );
    }
}

fn assert_present_streams_equal_per_eid(left: &Streams, right: &Streams, label: &str) {
    for client in [NOTIFY_SENDER, PRESENT_OBSERVER, PRESENT_ISSUER] {
        assert_eq!(
            present_event_frame_map(stream_for(left, client)),
            present_event_frame_map(stream_for(right, client)),
            "{label}: client {client:?} Present frames by EID"
        );
    }
}

fn expected_present_receive(
    client: ClientId,
    request: Option<RequestOpcodes>,
    description: EventDescription,
) -> ExpectedReceive {
    ExpectedReceive {
        client,
        request,
        subject: EventSubject::Window(NOTIFY_WINDOW),
        events: vec![description],
    }
}

fn run_present_pixmap_completion(
    minor: u8,
    policy: Option<bool>,
    mismatched_observer_wire: bool,
) -> (Streams, Vec<ExpectedReceive>) {
    let synced = minor == x11present::PIXMAP_SYNCED;
    let mut fixture = NotifyFixture::new();
    setup_present_pixmaps(&mut fixture, &[PRESENT_PIXMAP], synced);
    for (client, eids) in [
        (PRESENT_ISSUER, [PRESENT_EID_ISSUER_A, PRESENT_EID_ISSUER_B]),
        (
            PRESENT_OBSERVER,
            [PRESENT_EID_OBSERVER_A, PRESENT_EID_OBSERVER_B],
        ),
    ] {
        for (index, eid) in eids.into_iter().enumerate() {
            select_present_input(
                &mut fixture,
                client,
                eid,
                NOTIFY_WINDOW,
                x11present::EVENT_MASK_IDLE_NOTIFY | x11present::EVENT_MASK_COMPLETE_NOTIFY,
                u16::try_from(index + 1).unwrap(),
            );
        }
    }
    let _ = drain_notify_streams(&mut fixture);
    if mismatched_observer_wire {
        set_present_observer_wire(&mut fixture);
    }
    fixture.backend.present_ust_msc = (100, 0x1000);
    let body = notify_present_pixmap_body(minor, PRESENT_PIXMAP, u32::from(minor), 0);
    send_present_pixmap(&mut fixture, PRESENT_ISSUER, 10, minor, &body);
    assert_eq!(
        fixture.backend.enqueued_present_completions.len(),
        1,
        "request enqueues one normal Present completion"
    );
    let (event, _) = fixture.backend.enqueued_present_completions.remove(0);
    let present_id = event.present_id;
    fixture
        .backend
        .completed_present_events_to_drain
        .push(event);

    let recorded_calls = policy.map(|deny_observer| {
        let idle_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let complete_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let idle_calls_in_policy = std::sync::Arc::clone(&idle_calls);
        let complete_calls_in_policy = std::sync::Arc::clone(&complete_calls);
        let idle_events = vec![present_idle_description()];
        let complete_events = vec![present_complete_description()];
        fixture.install_policy(move |_, call| {
            if call.hook != ExtensionHook::Receive || call.client != PRESENT_OBSERVER {
                return Decision::Allow;
            }
            if call.events.as_ref() == Some(&idle_events) {
                if deny_observer
                    && idle_calls_in_policy.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0
                {
                    DENY
                } else {
                    Decision::Allow
                }
            } else if call.events.as_ref() == Some(&complete_events) {
                if deny_observer
                    && complete_calls_in_policy.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                        == 1
                {
                    DENY
                } else {
                    Decision::Allow
                }
            } else {
                Decision::Allow
            }
        })
    });

    fixture.backend.present_ust_msc = (101, 0x2000);
    let peer = fixture
        .peers
        .get_mut(&NOTIFY_SENDER.0)
        .expect("window owner's round-trip peer");
    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .expect("bound window-owner round-trip wait");
    let owner_round_trip =
        run_core_present_wait_drain(&mut fixture.state, &mut fixture.backend, peer, 20);
    assert_present_owner_tail_empty(&owner_round_trip);
    let streams = drain_notify_streams(&mut fixture);
    let trace = recorded_calls.map_or_else(Vec::new, |calls| {
        receive_trace(
            "PresentPixmap and PixmapSynced completion notifications",
            "scripted recipient policy",
            &calls.lock().unwrap(),
        )
    });
    let wakes = &fixture.backend.signalled_present_wakes;
    assert_eq!(wakes, &[present_id], "normal completion signals its wake");
    assert!(fixture.state.present_pending_exec.is_empty());
    assert!(fixture.state.present_pending_complete.is_empty());
    assert!(fixture.state.present_complete_gate.is_empty());
    if !synced {
        assert!(fixture.state.sync_fences[&PRESENT_IDLE_FENCE.0].triggered);
    }
    (streams, trace)
}

fn set_present_observer_wire(fixture: &mut NotifyFixture) {
    let observer = fixture
        .state
        .clients
        .get_mut(&PRESENT_OBSERVER.0)
        .expect("Present observer client");
    observer.byte_order = ClientByteOrder::BigEndian;
    observer
        .last_sequence
        .store(0x2345, std::sync::atomic::Ordering::Relaxed);
}

fn assert_present_owner_tail_empty(bytes: &[u8]) {
    assert!(
        bytes.is_empty(),
        "window owner gets no events after the round-trip reply"
    );
}

// Mutations: use the window owner as issuer, collapse decisions across EIDs, or suppress Complete after a denied Idle; change the Receive window/descriptor/request tuple; reverse Idle and Complete writes; or route a completion copy to the window owner, whose round-trip must contain only its reply.
#[test]
fn present_pixmap_issuer_exempt_others_checked() {
    for minor in [x11present::PIXMAP, x11present::PIXMAP_SYNCED] {
        let (plain, plain_trace) = run_present_pixmap_completion(minor, None, false);
        let (allowed, allowed_trace) = run_present_pixmap_completion(minor, Some(false), false);
        let (denied, trace) = run_present_pixmap_completion(minor, Some(true), false);
        assert!(plain_trace.is_empty());
        assert_present_streams_equal_per_eid(
            &allowed,
            &plain,
            "allow-all changed completion bytes",
        );
        let idle = present_idle_description();
        let complete = present_complete_description();
        let expected_trace = vec![
            expected_present_receive(PRESENT_OBSERVER, None, idle),
            expected_present_receive(PRESENT_OBSERVER, None, complete),
            expected_present_receive(PRESENT_OBSERVER, None, idle),
            expected_present_receive(PRESENT_OBSERVER, None, complete),
        ];
        assert_eq!(
            allowed_trace, expected_trace,
            "allow-all checks each observer copy with exact Receive arguments"
        );
        assert_eq!(
            trace, expected_trace,
            "denial checks each observer copy with exact Receive arguments"
        );
        for streams in [&plain, &denied] {
            assert!(stream_for(streams, NOTIFY_SENDER).is_empty());
        }
        let plain_issuer = present_event_frame_map(stream_for(&plain, PRESENT_ISSUER));
        let denied_issuer = present_event_frame_map(stream_for(&denied, PRESENT_ISSUER));
        assert_eq!(plain_issuer.len(), 4);
        assert_eq!(
            denied_issuer, plain_issuer,
            "issuer frames remain byte-equal"
        );
        assert_present_idle_precedes_complete(stream_for(&allowed, PRESENT_ISSUER));
        assert_present_idle_precedes_complete(stream_for(&allowed, PRESENT_OBSERVER));
        assert_present_idle_precedes_complete(stream_for(&plain, PRESENT_ISSUER));
        assert_present_idle_precedes_complete(stream_for(&denied, PRESENT_ISSUER));
        assert_present_idle_precedes_complete(stream_for(&plain, PRESENT_OBSERVER));
        assert_eq!(
            present_event_frames(stream_for(&plain, PRESENT_OBSERVER)).len(),
            4,
            "no policy emits both events for both observer EIDs"
        );
        let observer_frames = present_event_frames(stream_for(&denied, PRESENT_OBSERVER));
        let idle_eids: Vec<_> = observer_frames
            .iter()
            .filter(|(event_type, _, _)| *event_type == u16::from(x11present::EVENT_IDLE_NOTIFY))
            .map(|(_, eid, _)| *eid)
            .collect();
        let complete_eids: Vec<_> = observer_frames
            .iter()
            .filter(|(event_type, _, _)| {
                *event_type == u16::from(x11present::EVENT_COMPLETE_NOTIFY)
            })
            .map(|(_, eid, _)| *eid)
            .collect();
        assert_eq!(idle_eids.len(), 1);
        assert_eq!(complete_eids.len(), 1);
        assert_ne!(idle_eids[0], complete_eids[0]);
        assert_eq!(observer_frames.len(), 2);
    }
}

fn run_present_immediate_idle(
    policy: Option<bool>,
    mismatched_observer_wire: bool,
) -> (Streams, Streams, Vec<ExpectedReceive>) {
    const OLDER_ID: u32 = 1;
    const SUCCESSOR_ID: u32 = 2;
    const TARGET_MSC: u64 = 105;
    const WAIT_ID: u64 = 0x7200;

    let mut fixture = NotifyFixture::new();
    setup_present_pixmaps(
        &mut fixture,
        &[PRESENT_PIXMAP, PRESENT_SUCCESSOR_PIXMAP],
        true,
    );
    let notification_mask =
        x11present::EVENT_MASK_IDLE_NOTIFY | x11present::EVENT_MASK_COMPLETE_NOTIFY;
    select_present_input(
        &mut fixture,
        PRESENT_ISSUER,
        PRESENT_EID_ISSUER,
        NOTIFY_WINDOW,
        notification_mask,
        1,
    );
    select_present_input(
        &mut fixture,
        PRESENT_OBSERVER,
        PRESENT_EID_OBSERVER,
        NOTIFY_WINDOW,
        notification_mask,
        1,
    );
    let _ = drain_notify_streams(&mut fixture);
    if mismatched_observer_wire {
        set_present_observer_wire(&mut fixture);
    }
    fixture.backend.present_ust_msc = (100, 0x1000);
    fixture.backend.present_display_idle = false;
    fixture.backend.present_absolute_vblank_arm_supported = true;
    fixture.backend.present_syncobj_wait = crate::backend::PresentSourceWait::Deferred(WAIT_ID);

    let older_body = notify_present_pixmap_body(
        x11present::PIXMAP_SYNCED,
        PRESENT_PIXMAP,
        OLDER_ID,
        TARGET_MSC,
    );
    send_present_pixmap(
        &mut fixture,
        PRESENT_ISSUER,
        10,
        x11present::PIXMAP_SYNCED,
        &older_body,
    );
    assert!(
        fixture
            .state
            .present_pending_exec
            .contains_key(&u64::from(OLDER_ID))
    );
    let recorded_calls = policy.map(|deny_idle| {
        let idle_events = vec![present_idle_description()];
        fixture.install_policy(move |_, call| {
            if deny_idle
                && call.hook == ExtensionHook::Receive
                && call.client == PRESENT_OBSERVER
                && call.events.as_ref() == Some(&idle_events)
            {
                DENY
            } else {
                Decision::Allow
            }
        })
    });
    let successor_body = pixmap_body(&PixmapArgs {
        window: NOTIFY_WINDOW,
        pixmap: PRESENT_SUCCESSOR_PIXMAP,
        serial: SUCCESSOR_ID,
        valid: ResourceId(0),
        update: ResourceId(0),
        target_crtc: PRESENT_CRTC,
        wait_fence: ResourceId(0),
        idle_fence: ResourceId(0),
        target_msc: TARGET_MSC,
        ..PixmapArgs::default()
    });
    send_present_pixmap(
        &mut fixture,
        PRESENT_ISSUER,
        11,
        x11present::PIXMAP,
        &successor_body,
    );
    assert!(
        fixture
            .state
            .present_pending_complete
            .iter()
            .any(|pending| {
                pending.event.present_id == u64::from(OLDER_ID)
                    && pending.mode == x11present::COMPLETE_MODE_SKIP
                    && !pending.emit_idle
            })
    );
    assert_eq!(
        *fixture.backend.signalled_dri3_syncobjs.lock().unwrap(),
        vec![(PRESENT_RELEASE_SYNCOBJ.0, 2)],
        "scrap signals the older PixmapSynced release point"
    );
    let immediate = drain_notify_streams(&mut fixture);

    fixture.backend.present_ust_msc = (TARGET_MSC, 0x2000);
    let peer = fixture
        .peers
        .get_mut(&NOTIFY_SENDER.0)
        .expect("window owner's round-trip peer");
    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .expect("bound window-owner round-trip wait");
    let owner_round_trip =
        run_core_present_wait_drain(&mut fixture.state, &mut fixture.backend, peer, 20);
    assert_present_owner_tail_empty(&owner_round_trip);
    let completed = drain_notify_streams(&mut fixture);
    let trace = recorded_calls.map_or_else(Vec::new, |calls| {
        receive_trace(
            "Present request-time supersession IdleNotify",
            "scripted recipient policy",
            &calls.lock().unwrap(),
        )
    });
    assert!(fixture.state.present_pending_complete.is_empty());
    assert_eq!(fixture.backend.present_skip_count, 1);
    assert_eq!(
        *fixture.backend.signalled_dri3_syncobjs.lock().unwrap(),
        vec![(PRESENT_RELEASE_SYNCOBJ.0, 2)],
        "scrap keeps the release point signalled through loop-tail completion"
    );
    (immediate, completed, trace)
}

fn run_present_notify_msc(
    target_msc: u64,
    force_after_epoch_change: bool,
    deny_receive: bool,
    issuer_selects: bool,
    mismatched_observer_wire: bool,
) -> (Streams, Vec<ExpectedReceive>) {
    let mut fixture = NotifyFixture::new();
    create_notify_window(&mut fixture, 50, 50);
    fixture.state.randr =
        RandrState::from_outputs(1, vec![test_output(1, PRESENT_CRTC.0, true, 1)]);
    fixture
        .backend
        .present_crtc_clock_epoch_by_crtc
        .insert(PRESENT_CRTC.0, 1);
    fixture
        .backend
        .present_ust_msc_by_crtc
        .insert(PRESENT_CRTC.0, (100, 0x1000));

    if issuer_selects {
        for (sequence, eid) in [PRESENT_EID_ISSUER_A, PRESENT_EID_ISSUER_B]
            .into_iter()
            .enumerate()
        {
            select_present_input(
                &mut fixture,
                PRESENT_ISSUER,
                eid,
                NOTIFY_WINDOW,
                x11present::EVENT_MASK_COMPLETE_NOTIFY,
                u16::try_from(sequence + 1).unwrap(),
            );
        }
    }
    select_present_input(
        &mut fixture,
        PRESENT_OBSERVER,
        PRESENT_EID_OBSERVER,
        NOTIFY_WINDOW,
        x11present::EVENT_MASK_COMPLETE_NOTIFY,
        1,
    );
    let _ = drain_notify_streams(&mut fixture);
    if mismatched_observer_wire {
        set_present_observer_wire(&mut fixture);
    }

    let calls = deny_receive.then(|| {
        fixture.install_policy(|_, call| {
            if call.hook == ExtensionHook::Receive {
                DENY
            } else {
                Decision::Allow
            }
        })
    });
    let body = notify_msc_body(NOTIFY_WINDOW, target_msc);
    send_present_pixmap(
        &mut fixture,
        PRESENT_ISSUER,
        10,
        x11present::NOTIFY_MSC,
        &body,
    );

    if target_msc != 2 {
        assert_eq!(fixture.state.present_pending_msc.len(), 1);
        // Mutation: fire a parked NotifyMSC before its clock advance or epoch change; the
        // resulting frame makes this no-delivery assertion fail.
        let before_clock_change = drain_notify_streams(&mut fixture);
        assert!(
            before_clock_change
                .iter()
                .all(|(_, bytes)| bytes.is_empty()),
            "parked NotifyMSC sends no event before its clock advance or epoch change"
        );
        if force_after_epoch_change {
            fixture
                .backend
                .present_crtc_clock_epoch_by_crtc
                .insert(PRESENT_CRTC.0, 2);
        } else {
            fixture
                .backend
                .present_ust_msc_by_crtc
                .insert(PRESENT_CRTC.0, (target_msc, 0x2000));
        }
        let peer = fixture
            .peers
            .get_mut(&NOTIFY_SENDER.0)
            .expect("window owner's round-trip peer");
        peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("bound production-tail round-trip wait");
        let owner_round_trip =
            run_core_present_wait_drain(&mut fixture.state, &mut fixture.backend, peer, 20);
        assert_present_owner_tail_empty(&owner_round_trip);
        assert!(
            fixture.state.present_pending_msc.is_empty(),
            "loop-tail completion retires the NotifyMSC entry"
        );

        if deny_receive && !issuer_selects {
            let first_tail_streams = drain_notify_streams(&mut fixture);
            assert!(
                first_tail_streams.iter().all(|(_, bytes)| bytes.is_empty()),
                "all client streams stay empty after the first all-denied drain"
            );

            let later_peer = fixture
                .peers
                .get_mut(&NOTIFY_SENDER.0)
                .expect("window owner's second round-trip peer");
            let later_round_trip = run_core_present_wait_drain(
                &mut fixture.state,
                &mut fixture.backend,
                later_peer,
                21,
            );
            assert_present_owner_tail_empty(&later_round_trip);

            let later_tail_streams = drain_notify_streams(&mut fixture);
            assert!(
                later_tail_streams.iter().all(|(_, bytes)| bytes.is_empty()),
                "all client streams stay empty after the later all-denied drain"
            );
        }
    }

    let streams = drain_notify_streams(&mut fixture);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace(
            "Present NotifyMSC CompleteNotify",
            "deny-all Receive",
            &calls.lock().unwrap(),
        )
    });
    (streams, trace)
}

// Mutations: use the window owner instead of the NotifyMSC issuer as exempt; deduplicate copies by client; send an unsolicited frame to the issuer on denial; or retain an entry after every selected copy is denied so the next loop-tail drain asks again.
#[test]
fn present_notify_msc_issuer_exempt_and_denied_copies_retire() {
    let (denied, trace) = run_present_notify_msc(101, false, true, false, false);
    assert!(
        present_event_frames(stream_for(&denied, PRESENT_OBSERVER)).is_empty(),
        "the only denied selection emits no CompleteNotify"
    );
    assert_eq!(
        trace,
        vec![expected_present_receive(
            PRESENT_OBSERVER,
            None,
            present_complete_description(),
        )],
        "the later loop-tail drain does not ask again after denied copies retire"
    );

    for (target_msc, force_after_epoch_change, request) in [
        (2, false, request_opcodes(145, x11present::NOTIFY_MSC)),
        (101, false, None),
        (200, true, None),
    ] {
        let (plain, plain_trace) =
            run_present_notify_msc(target_msc, force_after_epoch_change, false, true, false);
        let (denied, trace) =
            run_present_notify_msc(target_msc, force_after_epoch_change, true, true, false);

        assert!(plain_trace.is_empty());
        let plain_issuer_frames = present_event_frame_map(stream_for(&plain, PRESENT_ISSUER));
        assert_eq!(
            plain_issuer_frames.len(),
            2,
            "no-policy NotifyMSC sends both issuer-selected copies"
        );
        assert_eq!(
            present_event_frame_map(stream_for(&denied, PRESENT_ISSUER)),
            plain_issuer_frames,
            "both issuer copies are byte-equal under deny-all Receive"
        );
        assert!(
            present_event_frames(stream_for(&plain, PRESENT_OBSERVER)).len() == 1,
            "no-policy NotifyMSC sends the observer's selected copy"
        );
        assert!(
            present_event_frames(stream_for(&denied, PRESENT_OBSERVER)).is_empty(),
            "deny-all Receive suppresses the observer copy"
        );
        assert_eq!(
            trace,
            vec![expected_present_receive(
                PRESENT_OBSERVER,
                request,
                present_complete_description(),
            )],
            "only the observer receives one exact Receive check"
        );
        assert!(stream_for(&plain, NOTIFY_SENDER).is_empty());
        assert!(stream_for(&denied, NOTIFY_SENDER).is_empty());
    }
}

// Mutations: leave fire_present_idle_notify_now unchecked, change its Receive window/descriptor/request tuple, or route its copy to the window owner, whose round-trip must contain only its reply.
#[test]
fn present_immediate_idle_is_checked() {
    let (plain_immediate, plain_complete, plain_trace) = run_present_immediate_idle(None, false);
    let (allowed_immediate, allowed_complete, allowed_trace) =
        run_present_immediate_idle(Some(false), false);
    let (denied_immediate, denied_complete, trace) = run_present_immediate_idle(Some(true), false);

    assert!(plain_trace.is_empty());
    assert_eq!(allowed_immediate, plain_immediate);
    assert_eq!(allowed_complete, plain_complete);
    assert_eq!(
        present_event_frames(stream_for(&plain_immediate, PRESENT_OBSERVER)).len(),
        1,
        "no policy delivers the observer Idle"
    );
    assert!(
        present_event_frames(stream_for(&denied_immediate, PRESENT_OBSERVER))
            .iter()
            .all(|(event_type, _, _)| *event_type != u16::from(x11present::EVENT_IDLE_NOTIFY)),
        "denied observer Idle is absent"
    );
    let expected_trace = vec![
        expected_present_receive(
            PRESENT_OBSERVER,
            request_opcodes(145, x11present::PIXMAP),
            present_idle_description(),
        ),
        expected_present_receive(PRESENT_OBSERVER, None, present_complete_description()),
    ];
    assert_eq!(
        allowed_trace, expected_trace,
        "allow-all checks the observer with exact Receive arguments"
    );
    assert_eq!(
        trace, expected_trace,
        "denial checks the observer with exact Receive arguments"
    );
    let plain_issuer_idle = present_event_frame_map(stream_for(&plain_immediate, PRESENT_ISSUER));
    let denied_issuer_idle = present_event_frame_map(stream_for(&denied_immediate, PRESENT_ISSUER));
    assert_eq!(plain_issuer_idle.len(), 1);
    assert_eq!(denied_issuer_idle, plain_issuer_idle);
    let skip_frames = present_event_frames(stream_for(&denied_complete, PRESENT_OBSERVER));
    assert_eq!(
        skip_frames.len(),
        1,
        "denied Idle does not stop Skip Complete"
    );
    assert_eq!(
        skip_frames[0].0,
        u16::from(x11present::EVENT_COMPLETE_NOTIFY)
    );
    assert_eq!(skip_frames[0].2[11], x11present::COMPLETE_MODE_SKIP);
    assert_eq!(
        present_event_frame_map(stream_for(&denied_complete, PRESENT_ISSUER)),
        present_event_frame_map(stream_for(&plain_complete, PRESENT_ISSUER)),
        "issuer Skip completion remains byte-equal"
    );
}

// Mutation: source the completion sequence from the Present serial instead of the
// recipient's last_sequence; the full IdleNotify and CompleteNotify literals must fail.
#[test]
fn present_no_policy_pixmap_idle_and_complete_are_literal() {
    let (streams, trace) = run_present_pixmap_completion(x11present::PIXMAP, None, true);
    assert!(trace.is_empty());
    let observer_frames = present_event_frame_map_in_order(
        stream_for(&streams, PRESENT_OBSERVER),
        ClientByteOrder::BigEndian,
    );
    assert_eq!(
        observer_frames,
        std::collections::BTreeMap::from([
            (
                (1, PRESENT_EID_OBSERVER_A.0),
                vec![
                    35, 145, 0x23, 0x45, 0, 0, 0, 2, 0, 1, 0, 0, 0, 81, 16, 33, 0, 81, 0, 1, 0, 0,
                    0, 1, 0, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 101, 0, 0, 0, 0,
                ],
            ),
            (
                (1, PRESENT_EID_OBSERVER_B.0),
                vec![
                    35, 145, 0x23, 0x45, 0, 0, 0, 2, 0, 1, 0, 0, 0, 81, 16, 34, 0, 81, 0, 1, 0, 0,
                    0, 1, 0, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 101, 0, 0, 0, 0,
                ],
            ),
            (
                (2, PRESENT_EID_OBSERVER_A.0),
                vec![
                    35, 145, 0x23, 0x45, 0, 0, 0, 0, 0, 2, 0, 0, 0, 81, 16, 33, 0, 81, 0, 1, 0, 0,
                    0, 1, 0, 81, 0, 22, 0, 81, 0, 19,
                ],
            ),
            (
                (2, PRESENT_EID_OBSERVER_B.0),
                vec![
                    35, 145, 0x23, 0x45, 0, 0, 0, 0, 0, 2, 0, 0, 0, 81, 16, 34, 0, 81, 0, 1, 0, 0,
                    0, 1, 0, 81, 0, 22, 0, 81, 0, 19,
                ],
            ),
        ]),
        "no-policy Pixmap IdleNotify and CompleteNotify bytes remain literal"
    );
}

// Mutation: encode the request-time IdleNotify in the issuer's byte order; the raw frame
// must no longer match this recipient-order literal.
#[test]
fn present_no_policy_immediate_idle_is_literal() {
    let (immediate, _, trace) = run_present_immediate_idle(None, true);
    assert!(trace.is_empty());
    assert_eq!(
        stream_for(&immediate, PRESENT_OBSERVER),
        &[
            35, 145, 0x23, 0x45, 0, 0, 0, 0, 0, 2, 0, 0, 0, 81, 16, 50, 0, 81, 0, 1, 0, 0, 0, 1, 0,
            81, 0, 22, 0, 81, 0, 21,
        ],
        "no-policy request-time IdleNotify keeps its complete wire frame"
    );
}

// Mutation: encode NotifyMSC CompleteNotify in the recipient's byte order instead of the
// issuer's; these raw frames pin the existing mixed-endian encoding on each completion path.
#[test]
fn present_no_policy_notify_msc_is_literal_on_each_completion_path() {
    for (target_msc, force_after_epoch_change, expected) in [
        (
            2,
            false,
            vec![
                35, 145, 0x45, 0x23, 2, 0, 0, 0, 1, 0, 1, 0, 50, 16, 81, 0, 1, 0, 81, 0, 11, 0, 0,
                0, 0, 16, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
        (
            101,
            false,
            vec![
                35, 145, 0x45, 0x23, 2, 0, 0, 0, 1, 0, 1, 0, 50, 16, 81, 0, 1, 0, 81, 0, 11, 0, 0,
                0, 0, 32, 0, 0, 0, 0, 0, 0, 101, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
        (
            200,
            true,
            vec![
                35, 145, 0x45, 0x23, 2, 0, 0, 0, 1, 0, 1, 0, 50, 16, 81, 0, 1, 0, 81, 0, 11, 0, 0,
                0, 0, 16, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
    ] {
        let (streams, trace) =
            run_present_notify_msc(target_msc, force_after_epoch_change, false, true, true);
        assert!(trace.is_empty());
        // Keep this a raw-byte assertion: GenericEvent framing is in the recipient's order,
        // while this pre-existing NotifyMSC writer encodes the length in the issuer's order.
        assert_eq!(
            stream_for(&streams, PRESENT_OBSERVER),
            expected,
            "no-policy NotifyMSC raw frame for target {target_msc}"
        );
    }
}
