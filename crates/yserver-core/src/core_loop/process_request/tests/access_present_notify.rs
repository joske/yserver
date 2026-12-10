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
    ClientByteOrder, ClientId, CreatePixmapRequest, ResourceId, present as x11present,
    randr as x11randr,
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
const PRESENT_EID_ROOT: ResourceId = ResourceId(0x0051_1003);
const PRESENT_EID_COW: ResourceId = ResourceId(0x0051_1004);
const STRUCTURE_NOTIFY_MASK: u32 = 1 << 17;

type RootCowResizeRun = (Streams, Vec<ExpectedReceive>, (u16, u16, u16, u16));

const fn present_configure_description() -> EventDescription {
    EventDescription::extension(35, 145, x11present::EVENT_CONFIGURE_NOTIFY as u16)
}

fn select_present_inputs(
    fixture: &mut NotifyFixture,
    inputs: &[(ClientId, ResourceId, ResourceId, u32, u16)],
) {
    for &(client, eid, window, mask, sequence) in inputs {
        let body = select_input_body(eid, window, mask);
        fixture.dispatch(client, sequence, 145, x11present::SELECT_INPUT, &body);
    }
}

fn run_root_cow_resize(deny_root_present: bool) -> RootCowResizeRun {
    let mut fixture = NotifyFixture::new();
    fixture.state.randr = RandrState::from_outputs(0, vec![dp4_screen_resize_output()]);
    fixture
        .state
        .resources
        .materialize_cow_resource(WindowHandle::from_raw_for_test(COMPOSITE_OVERLAY_WINDOW.0));

    // One recipient observes both core notifications so the test pins their order.
    for (client, window) in [
        (PRESENT_OBSERVER, ROOT_WINDOW),
        (PRESENT_OBSERVER, COMPOSITE_OVERLAY_WINDOW),
        (PRESENT_ISSUER, COMPOSITE_OVERLAY_WINDOW),
    ] {
        fixture
            .state
            .clients
            .get_mut(&client.0)
            .unwrap()
            .event_masks
            .insert(window, STRUCTURE_NOTIFY_MASK);
    }
    let present_mask = x11present::EVENT_MASK_CONFIGURE_NOTIFY;
    let root_input = (
        PRESENT_OBSERVER,
        PRESENT_EID_ROOT,
        ROOT_WINDOW,
        present_mask,
        1,
    );
    let cow_input = (
        PRESENT_ISSUER,
        PRESENT_EID_COW,
        COMPOSITE_OVERLAY_WINDOW,
        present_mask,
        1,
    );
    select_present_inputs(&mut fixture, &[root_input, cow_input]);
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
    fixture.dispatch(NOTIFY_SENDER, 7, 128, x11randr::RR_SET_SCREEN_SIZE, &body);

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

fn configure_event_windows(frames: &[&[u8]]) -> Vec<(u8, u32)> {
    let order = ClientByteOrder::LittleEndian;
    frames
        .iter()
        .map(|frame| match frame[0] & 0x7f {
            22 => (22, dec32(&frame[8..12], order)),
            35 => {
                assert!(
                    event_frame_matches(frame, order, present_configure_description()),
                    "unexpected Present GenericEvent in ConfigureNotify projection"
                );
                (35, dec32(&frame[16..20], order))
            }
            event => panic!("unexpected event type {event} in ConfigureNotify projection"),
        })
        .collect()
}

// A row cannot distinguish Present copies from root/COW core event ordering.
// Mutations: skip the COW Present resize check, move either Present frame before its core ConfigureNotify,
// reverse the root/COW core ConfigureNotify order, or inject an X11 error into the RRSetScreenSize sender stream;
// each expected trace/order/empty-stream assertion must fail.
#[test]
fn present_configure_notify_checks_root_and_materialized_cow_resize() {
    let (baseline, _, baseline_dimensions) = run_root_cow_resize(false);
    let (denied, trace, denied_dimensions) = run_root_cow_resize(true);
    assert_eq!(denied_dimensions, baseline_dimensions);

    let request = request_opcodes(128, 7);
    let (root_core, root_present, cow_core, cow_present) = (
        (22, ROOT_WINDOW.0),
        (35, ROOT_WINDOW.0),
        (22, COMPOSITE_OVERLAY_WINDOW.0),
        (35, COMPOSITE_OVERLAY_WINDOW.0),
    );
    let expected_trace = [
        (
            NOTIFY_RECEIVER_DENIED,
            ROOT_WINDOW,
            EventDescription::core(22),
        ),
        (
            NOTIFY_RECEIVER_DENIED,
            ROOT_WINDOW,
            present_configure_description(),
        ),
        (
            NOTIFY_RECEIVER_DENIED,
            COMPOSITE_OVERLAY_WINDOW,
            EventDescription::core(22),
        ),
        (
            NOTIFY_RECEIVER_ALLOWED,
            COMPOSITE_OVERLAY_WINDOW,
            EventDescription::core(22),
        ),
        (
            NOTIFY_RECEIVER_ALLOWED,
            COMPOSITE_OVERLAY_WINDOW,
            present_configure_description(),
        ),
    ]
    .map(|(client, window, event)| expected_present_receive(client, request, window, event));
    assert!(
        stream_for(&denied, NOTIFY_SENDER).is_empty(),
        "RRSetScreenSize sender gets no error or reply under Receive denial"
    );

    let baseline_cow = stream_for(&baseline, NOTIFY_RECEIVER_ALLOWED);
    let order = ClientByteOrder::LittleEndian;
    let baseline_observer_frames =
        split_frames(stream_for(&baseline, NOTIFY_RECEIVER_DENIED), order);
    assert_eq!(
        configure_event_windows(&baseline_observer_frames),
        [root_core, root_present, cow_core]
    );
    assert_eq!(
        stream_for(&denied, NOTIFY_RECEIVER_DENIED),
        [baseline_observer_frames[0], baseline_observer_frames[2]]
            .concat()
            .as_slice(),
        "whole denied stream is the first and third baseline frames"
    );
    assert_eq!(
        configure_event_windows(&split_frames(baseline_cow, order)),
        [cow_core, cow_present]
    );
    assert_eq!(stream_for(&denied, NOTIFY_RECEIVER_ALLOWED), baseline_cow);
    assert_eq!(
        by_client(&trace),
        by_client(&expected_trace),
        "full Receive trace for root and COW resize copies, ordered per client"
    );
}

fn setup_present_destroy_window(fixture: &mut NotifyFixture) {
    create_notify_window(fixture, NOTIFY_SENDER, NOTIFY_WINDOW, 50, 50);
    select_present_inputs(
        fixture,
        &[(
            PRESENT_OBSERVER,
            PRESENT_EID_DENIED,
            NOTIFY_WINDOW,
            x11present::EVENT_MASK_CONFIGURE_NOTIFY,
            1,
        )],
    );
}

fn drive_present_destroy_window(fixture: &mut NotifyFixture) {
    fixture.dispatch(NOTIFY_SENDER, 4, 4, 0, &NOTIFY_WINDOW.0.to_le_bytes());
    assert!(
        fixture.drain(NOTIFY_SENDER).is_empty(),
        "B09 DestroyWindow leaves the sender stream empty"
    );
}

fn present_destroy_selections(fixture: &NotifyFixture) -> String {
    fixture
        .state
        .present_event_selections
        .values()
        .filter(|selection| selection.window == NOTIFY_WINDOW)
        .count()
        .to_string()
}

const DESTROY_WINDOW_ROW: Row = Row {
    name: "Present ConfigureNotify on WindowDestroyed",
    setup: setup_present_destroy_window,
    drive: drive_present_destroy_window,
    expect: |_| {
        vec![expected_present_receive(
            PRESENT_OBSERVER,
            request_opcodes(4, 0),
            NOTIFY_WINDOW,
            present_configure_description(),
        )]
    },
    order: Order::PerClient,
    describe: |_, order, frame| {
        event_frame_matches(frame, order, present_configure_description())
            .then_some(present_configure_description())
    },
    fields: |_, _| Vec::new(),
    effects: present_destroy_selections,
};

// B08 gates purge on an allowed copy; B09 adds a DestroyWindow error to the sender stream.
#[test]
fn present_window_destroyed_is_checked_and_selections_are_always_purged() {
    check_row(&DESTROY_WINDOW_ROW);
}

fn setup_present_pixmaps(fixture: &mut NotifyFixture, pixmaps: &[ResourceId], synced: bool) {
    create_notify_window(fixture, NOTIFY_SENDER, NOTIFY_WINDOW, 32, 32);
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

fn drain_notify_streams(fixture: &mut NotifyFixture) -> Streams {
    [NOTIFY_SENDER, PRESENT_OBSERVER, PRESENT_ISSUER]
        .into_iter()
        .map(|client| (client, fixture.drain(client)))
        .collect()
}

fn present_by_eid(
    bytes: &[u8],
    order: ClientByteOrder,
) -> std::collections::BTreeMap<(u16, u32), &[u8]> {
    let mut frames = std::collections::BTreeMap::new();
    for (event_type, eid, frame) in present_frames(bytes, order) {
        assert!(frames.insert((event_type, eid), frame).is_none());
    }
    frames
}

fn assert_present_idle_precedes_complete(bytes: &[u8]) {
    let frames = present_frames(bytes, ClientByteOrder::LittleEndian);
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
            present_by_eid(stream_for(left, client), ClientByteOrder::LittleEndian),
            present_by_eid(stream_for(right, client), ClientByteOrder::LittleEndian),
            "{label}: client {client:?} Present frames by EID"
        );
    }
}

fn expected_present_receive(
    client: ClientId,
    request: Option<RequestOpcodes>,
    window: ResourceId,
    description: EventDescription,
) -> ExpectedReceive {
    expected_receive(client, request, EventSubject::Window(window), description)
}

fn run_present_pixmap_completion(
    minor: u8,
    policy: Option<bool>,
) -> (Streams, Vec<ExpectedReceive>) {
    let synced = minor == x11present::PIXMAP_SYNCED;
    let mut fixture = NotifyFixture::new();
    setup_present_pixmaps(&mut fixture, &[PRESENT_PIXMAP], synced);
    let mask = x11present::EVENT_MASK_IDLE_NOTIFY | x11present::EVENT_MASK_COMPLETE_NOTIFY;
    for (client, first, second) in [
        (PRESENT_ISSUER, PRESENT_EID_ISSUER_A, PRESENT_EID_ISSUER_B),
        (
            PRESENT_OBSERVER,
            PRESENT_EID_OBSERVER_A,
            PRESENT_EID_OBSERVER_B,
        ),
    ] {
        select_present_inputs(
            &mut fixture,
            &[
                (client, first, NOTIFY_WINDOW, mask, 1),
                (client, second, NOTIFY_WINDOW, mask, 2),
            ],
        );
    }
    let _ = drain_notify_streams(&mut fixture);
    set_present_observer_wire(&mut fixture, ClientByteOrder::LittleEndian, 0x2345);
    fixture.backend.present_ust_msc = (100, 0x1000);
    let body = notify_present_pixmap_body(minor, PRESENT_PIXMAP, u32::from(minor), 0);
    fixture.dispatch(PRESENT_ISSUER, 10, 145, minor, &body);
    assert_eq!(
        fixture.backend.enqueued_present_completions.len(),
        1,
        "request enqueues one normal Present completion"
    );
    let (event, _) = fixture.backend.enqueued_present_completions.remove(0);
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
    let owner_round_trip = run_present_owner_tail(&mut fixture, 20);
    let streams = drain_notify_streams(&mut fixture);
    assert_present_owner_tail_empty(
        &owner_round_trip,
        stream_for(&streams, NOTIFY_SENDER),
        "Present completion round trip",
    );
    let trace = recorded_calls.map_or_else(Vec::new, |calls| {
        receive_trace(
            "PresentPixmap and PixmapSynced completion notifications",
            "scripted recipient policy",
            &calls.lock().unwrap(),
        )
    });
    (streams, trace)
}

fn set_present_observer_wire(fixture: &mut NotifyFixture, order: ClientByteOrder, sequence: u16) {
    let observer = fixture
        .state
        .clients
        .get_mut(&PRESENT_OBSERVER.0)
        .expect("Present observer client");
    observer.byte_order = order;
    observer
        .last_sequence
        .store(sequence, std::sync::atomic::Ordering::Relaxed);
}

fn assert_present_owner_tail_empty(round_trip: &[u8], buffered: &[u8], phase: &str) {
    assert!(
        round_trip.is_empty() && buffered.is_empty(),
        "window owner gets no Present events during {phase}"
    );
}

fn run_present_owner_tail(fixture: &mut NotifyFixture, sequence: u16) -> Vec<u8> {
    let peer = fixture
        .peers
        .get_mut(&NOTIFY_SENDER.0)
        .expect("window owner's round-trip peer");
    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .expect("bound Present round-trip wait");
    run_core_present_wait_drain(&mut fixture.state, &mut fixture.backend, peer, sequence)
}

fn sorted_present_trace(trace: &[ExpectedReceive]) -> Vec<ExpectedReceive> {
    let mut trace = trace.to_vec();
    trace.sort_by_key(|call| {
        let event = call.events.first().expect("Present Receive description");
        (
            call.client.0,
            event.type_code,
            event.extension.map_or(0, |extension| extension.event_type),
        )
    });
    trace
}

// A row cannot model issuer exemptions, per-EID outcomes, and Idle/Complete order together.
// Mutations: use the window owner as issuer, collapse decisions across EIDs, or suppress Complete after a denied Idle; change the Receive window/descriptor/request tuple; reverse Idle and Complete writes; route a completion copy to the window owner; or source sequence from Present serial. The owner round-trip and wire-sequence pins must fail.
#[test]
fn present_pixmap_issuer_exempt_others_checked() {
    for minor in [x11present::PIXMAP, x11present::PIXMAP_SYNCED] {
        let (plain, _) = run_present_pixmap_completion(minor, None);
        let (allowed, _) = run_present_pixmap_completion(minor, Some(false));
        let (denied, trace) = run_present_pixmap_completion(minor, Some(true));
        assert_present_streams_equal_per_eid(
            &allowed,
            &plain,
            "allow-all changed completion bytes",
        );
        let first_plain = present_frames(
            stream_for(&plain, PRESENT_OBSERVER),
            ClientByteOrder::LittleEndian,
        )[0]
        .2;
        assert_eq!(
            dec16(&first_plain[2..4], ClientByteOrder::LittleEndian),
            0x2345,
            "observer sequence comes from the client's last request, not Present serial"
        );
        let idle = present_idle_description();
        let complete = present_complete_description();
        let expected_trace = vec![
            expected_present_receive(PRESENT_OBSERVER, None, NOTIFY_WINDOW, idle),
            expected_present_receive(PRESENT_OBSERVER, None, NOTIFY_WINDOW, complete),
            expected_present_receive(PRESENT_OBSERVER, None, NOTIFY_WINDOW, idle),
            expected_present_receive(PRESENT_OBSERVER, None, NOTIFY_WINDOW, complete),
        ];
        assert_eq!(
            sorted_present_trace(&trace),
            sorted_present_trace(&expected_trace),
            "denied copies still record each exact observer Receive call"
        );
        let plain_issuer = present_by_eid(
            stream_for(&plain, PRESENT_ISSUER),
            ClientByteOrder::LittleEndian,
        );
        let denied_issuer = present_by_eid(
            stream_for(&denied, PRESENT_ISSUER),
            ClientByteOrder::LittleEndian,
        );
        assert_eq!(
            denied_issuer, plain_issuer,
            "issuer frames remain byte-equal"
        );
        assert_present_idle_precedes_complete(stream_for(&allowed, PRESENT_OBSERVER));
        let observer_frames = present_frames(
            stream_for(&denied, PRESENT_OBSERVER),
            ClientByteOrder::LittleEndian,
        );
        let outcomes: std::collections::BTreeSet<_> = observer_frames
            .iter()
            .map(|(event, eid, _)| (*event, *eid))
            .collect();
        assert_eq!(outcomes.len(), 2, "each EID keeps its own outcome");
        let events: std::collections::BTreeSet<_> =
            outcomes.iter().map(|(event, _)| *event).collect();
        let eids: std::collections::BTreeSet<_> = outcomes.iter().map(|(_, eid)| *eid).collect();
        assert_eq!(
            events,
            [
                u16::from(x11present::EVENT_COMPLETE_NOTIFY),
                u16::from(x11present::EVENT_IDLE_NOTIFY),
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(
            eids,
            [PRESENT_EID_OBSERVER_A.0, PRESENT_EID_OBSERVER_B.0]
                .into_iter()
                .collect()
        );
    }
}

fn run_present_immediate_idle(policy: Option<bool>) -> (Streams, Streams, Vec<ExpectedReceive>) {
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
    select_present_inputs(
        &mut fixture,
        &[
            (
                PRESENT_ISSUER,
                PRESENT_EID_ISSUER,
                NOTIFY_WINDOW,
                notification_mask,
                1,
            ),
            (
                PRESENT_OBSERVER,
                PRESENT_EID_OBSERVER,
                NOTIFY_WINDOW,
                notification_mask,
                1,
            ),
        ],
    );
    let _ = drain_notify_streams(&mut fixture);
    set_present_observer_wire(&mut fixture, ClientByteOrder::BigEndian, 0x2345);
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
    fixture.dispatch(
        PRESENT_ISSUER,
        10,
        145,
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
        valid: PRESENT_VALID,
        update: ResourceId(0),
        target_crtc: PRESENT_CRTC,
        wait_fence: ResourceId(0),
        idle_fence: ResourceId(0),
        target_msc: TARGET_MSC,
        ..PixmapArgs::default()
    });
    fixture.dispatch(PRESENT_ISSUER, 11, 145, x11present::PIXMAP, &successor_body);
    let immediate = drain_notify_streams(&mut fixture);
    assert_present_owner_tail_empty(
        &[],
        stream_for(&immediate, NOTIFY_SENDER),
        "immediate scrap",
    );

    fixture.backend.present_ust_msc = (TARGET_MSC, 0x2000);
    let owner_round_trip = run_present_owner_tail(&mut fixture, 20);
    let completed = drain_notify_streams(&mut fixture);
    assert_present_owner_tail_empty(
        &owner_round_trip,
        stream_for(&completed, NOTIFY_SENDER),
        "round-trip reply and buffered Skip completion",
    );
    let trace = recorded_calls.map_or_else(Vec::new, |calls| {
        receive_trace(
            "Present request-time supersession IdleNotify",
            "scripted recipient policy",
            &calls.lock().unwrap(),
        )
    });
    (immediate, completed, trace)
}

fn run_present_notify_msc(
    target_msc: u64,
    force_after_epoch_change: bool,
    deny_receive: Option<bool>,
    issuer_selects: bool,
) -> (Streams, Vec<ExpectedReceive>) {
    let mut fixture = NotifyFixture::new();
    create_notify_window(&mut fixture, NOTIFY_SENDER, NOTIFY_WINDOW, 50, 50);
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

    let mut selections = Vec::with_capacity(3);
    let complete_mask = x11present::EVENT_MASK_COMPLETE_NOTIFY;
    if issuer_selects {
        selections.extend([
            (
                PRESENT_ISSUER,
                PRESENT_EID_ISSUER_A,
                NOTIFY_WINDOW,
                complete_mask,
                1,
            ),
            (
                PRESENT_ISSUER,
                PRESENT_EID_ISSUER_B,
                NOTIFY_WINDOW,
                complete_mask,
                2,
            ),
        ]);
    }
    selections.push((
        PRESENT_OBSERVER,
        PRESENT_EID_OBSERVER,
        NOTIFY_WINDOW,
        complete_mask,
        1,
    ));
    select_present_inputs(&mut fixture, &selections);
    let _ = drain_notify_streams(&mut fixture);
    set_present_observer_wire(&mut fixture, ClientByteOrder::LittleEndian, 0x3456);
    let calls = deny_receive.map(|deny| {
        fixture.install_policy(move |_, call| {
            if deny && call.hook == ExtensionHook::Receive {
                DENY
            } else {
                Decision::Allow
            }
        })
    });
    let body = notify_msc_body(NOTIFY_WINDOW, target_msc);
    fixture.dispatch(PRESENT_ISSUER, 10, 145, x11present::NOTIFY_MSC, &body);

    let mut owner_round_trips = Vec::new();
    if target_msc != 2 {
        assert_eq!(fixture.state.present_pending_msc.len(), 1);
        let parked_round_trip = run_present_owner_tail(&mut fixture, 19);
        owner_round_trips.extend(parked_round_trip);
        let before_clock_change = drain_notify_streams(&mut fixture);
        assert!(
            before_clock_change
                .iter()
                .all(|(_, bytes)| bytes.is_empty()),
            "B18 parked NotifyMSC sends no event before its clock advance or epoch change"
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
        let owner_round_trip = run_present_owner_tail(&mut fixture, 20);
        owner_round_trips.extend(owner_round_trip);

        if deny_receive == Some(true) && !issuer_selects {
            let later_round_trip = run_present_owner_tail(&mut fixture, 21);
            owner_round_trips.extend(later_round_trip);
            assert!(
                fixture.state.present_pending_msc.is_empty(),
                "all-denied second tail retires the NotifyMSC entry"
            );
        } else {
            assert!(
                fixture.state.present_pending_msc.is_empty(),
                "loop-tail completion retires the NotifyMSC entry"
            );
        }
    }

    let streams = drain_notify_streams(&mut fixture);
    assert_present_owner_tail_empty(
        &owner_round_trips,
        stream_for(&streams, NOTIFY_SENDER),
        "NotifyMSC completion tails",
    );
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace(
            "Present NotifyMSC CompleteNotify",
            "deny-all Receive",
            &calls.lock().unwrap(),
        )
    });
    (streams, trace)
}

// A row cannot express immediate, parked, and forced NotifyMSC paths or second-tail retirement.
// Mutations: fire parked NotifyMSC before its target, skip Receive on the forced path, use the window owner instead of the issuer as exempt, deduplicate copies by client, send an unsolicited denied issuer frame, or retain an all-denied entry so the second tail asks again.
#[test]
fn present_notify_msc_issuer_exempt_and_denied_copies_retire() {
    // Parked to its target, forced by an epoch change, and immediate: a
    // denial drops the observer's copy and keeps both issuer copies.
    for (target_msc, epoch_change) in [(101, false), (200, true), (2, false)] {
        let (streams, _) = run_present_notify_msc(target_msc, epoch_change, None, true);
        let (denied, _) = run_present_notify_msc(target_msc, epoch_change, Some(true), true);
        let le = ClientByteOrder::LittleEndian;
        let observer = present_frames(stream_for(&streams, PRESENT_OBSERVER), le);
        assert_eq!(observer.len(), 1, "msc {target_msc}");
        let observer = present_frames(stream_for(&denied, PRESENT_OBSERVER), le);
        assert!(observer.is_empty(), "msc {target_msc}");
        let issuer = present_by_eid(stream_for(&streams, PRESENT_ISSUER), le);
        assert_eq!(issuer.len(), 2, "msc {target_msc}");
        let denied_issuer = present_by_eid(stream_for(&denied, PRESENT_ISSUER), le);
        assert_eq!(denied_issuer, issuer, "msc {target_msc}");
    }

    let (denied, trace) = run_present_notify_msc(101, false, Some(true), false);
    assert!(
        present_frames(
            stream_for(&denied, PRESENT_OBSERVER),
            ClientByteOrder::LittleEndian
        )
        .is_empty(),
        "the only denied selection emits no CompleteNotify"
    );
    assert_eq!(
        trace,
        vec![expected_present_receive(
            PRESENT_OBSERVER,
            None,
            NOTIFY_WINDOW,
            present_complete_description(),
        )],
        "the later loop-tail drain does not ask again after denied copies retire"
    );

    let (plain, _) = run_present_notify_msc(2, false, None, true);
    let (allow, allow_trace) = run_present_notify_msc(2, false, Some(false), true);
    assert_present_streams_equal_per_eid(&plain, &allow, "NotifyMSC allow-all parity");
    assert_eq!(
        allow_trace,
        [expected_present_receive(
            PRESENT_OBSERVER,
            request_opcodes(145, x11present::NOTIFY_MSC),
            NOTIFY_WINDOW,
            present_complete_description(),
        )],
        "only the non-issuer selection is checked"
    );
    let observer = present_frames(
        stream_for(&plain, PRESENT_OBSERVER),
        ClientByteOrder::LittleEndian,
    )[0]
    .2;
    assert_eq!(
        dec16(&observer[2..4], ClientByteOrder::LittleEndian),
        0x3456,
        "same-endian NotifyMSC sequence uses the observer's last request"
    );
}

// A row cannot express request-time scrap and the later Skip completion.
// Mutations: leave fire_present_idle_notify_now unchecked, change its Receive window/descriptor/request tuple or issuer routing, or encode IdleNotify in issuer byte order; its stream and sequence assertions must fail.
#[test]
fn present_immediate_idle_is_checked() {
    let (plain_immediate, plain_complete, _) = run_present_immediate_idle(None);
    let (allowed_immediate, allowed_complete, _) = run_present_immediate_idle(Some(false));
    let (denied_immediate, denied_complete, trace) = run_present_immediate_idle(Some(true));

    let idle = present_frames(
        stream_for(&plain_immediate, PRESENT_OBSERVER),
        ClientByteOrder::BigEndian,
    );
    assert_eq!(dec16(&idle[0].2[2..4], ClientByteOrder::BigEndian), 0x2345);
    assert_eq!(allowed_immediate, plain_immediate);
    assert_eq!(allowed_complete, plain_complete);
    assert!(
        present_frames(
            stream_for(&denied_immediate, PRESENT_OBSERVER),
            ClientByteOrder::BigEndian
        )
        .is_empty(),
        "denied observer Idle is absent"
    );
    let expected_trace = vec![
        expected_present_receive(
            PRESENT_OBSERVER,
            request_opcodes(145, x11present::PIXMAP),
            NOTIFY_WINDOW,
            present_idle_description(),
        ),
        expected_present_receive(
            PRESENT_OBSERVER,
            None,
            NOTIFY_WINDOW,
            present_complete_description(),
        ),
    ];
    assert_eq!(trace, expected_trace, "denial preserves the Receive trace");
    let denied_observer_frames = present_frames(
        stream_for(&denied_complete, PRESENT_OBSERVER),
        ClientByteOrder::BigEndian,
    );
    assert_eq!(
        denied_observer_frames.len(),
        1,
        "immediate Idle denial leaves exactly one later Present completion"
    );
    let (event_type, _, skip) = denied_observer_frames[0];
    assert_eq!(
        event_type,
        u16::from(x11present::EVENT_COMPLETE_NOTIFY),
        "the later frame is Present CompleteNotify"
    );
    assert_eq!(skip[11], x11present::COMPLETE_MODE_SKIP);
}
