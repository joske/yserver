//! Receive checks for selected-extension notifications covered by PR 4d.

use super::{
    access_notify_support::{
        DENY, ExpectedReceive, NOTIFY_RECEIVER_ALLOWED as ALLOWED,
        NOTIFY_RECEIVER_DENIED as DENIED, NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row,
        check_row, dec16, dec32, enc16, enc32, receive_trace, request_opcodes, split_frames,
    },
    access_resources::words,
    access_saver::{select_input_body as saver_select_input_body, set_attributes_body},
    extensions::RecordedExtensionCheck,
};
use crate::{
    access::{Decision, EventDescription, EventSubject},
    backend::recording::{RecordedCall, RecordingBackend},
    resources::{ROOT_WINDOW, SCREEN_SAVER_WINDOW, SERVER_OWNER},
    rootless::{self, CoordinatePolicy, SelectionEvent},
    server::{DamageObject, ScreenSaverActive, XFixesRegion},
};
use std::sync::{Arc, Mutex};
use yserver_protocol::x11::{
    AtomId, ClientByteOrder, ClientId, CreateWindowRequest, RequestHeader, ResourceId,
    SequenceNumber, damage as x11damage, dpms as x11dpms, screensaver as x11ss, shape as x11shape,
    sync as x11sync, xfixes as x11xfixes, xfixes::RegionRect,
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
const DAMAGE_PARENT: ResourceId = ResourceId(0x0051_0601);
const DAMAGE_WINDOW: ResourceId = ResourceId(0x0051_0602);
const DAMAGE_OCCLUDER: ResourceId = ResourceId(0x0051_0603);
const DAMAGE_DENIED_FIRST: u32 = 0x0051_0611;
const DAMAGE_ALLOWED_FIRST: u32 = 0x0051_0612;
const DAMAGE_ALLOWED_SECOND: u32 = 0x0051_0613;
const SUBTRACT_WINDOW: ResourceId = ResourceId(0x0051_0621);
const SUBTRACT_DAMAGE: u32 = 0x0051_0622;
const SUBTRACT_REPAIR: u32 = 0x0051_0623;
const SUBTRACT_PARTS: u32 = 0x0051_0624;
const ALIAS_WINDOW: ResourceId = ResourceId(0x0051_0631);
const ALIAS_PIXMAP: ResourceId = ResourceId(0x0051_0632);
const ALIAS_DAMAGE: u32 = 0x0051_0633;
const ALARM_COUNTER: ResourceId = ResourceId(0x0051_0701);
const ALARM_ID: ResourceId = ResourceId(0x0051_0702);
const SAVER_CYCLE_MS: u32 = 2_400;

fn saver_request(f: &mut NotifyFixture, client: ClientId, sequence: u16, minor: u8, body: &[u8]) {
    f.request(
        client,
        SequenceNumber(sequence),
        RequestHeader {
            opcode: crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
            data: minor,
            length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
        },
        body,
    )
    .expect("MIT-SCREEN-SAVER request through production dispatcher");
}

fn dpms_request(f: &mut NotifyFixture, client: ClientId, sequence: u16, minor: u8, body: &[u8]) {
    f.request(
        client,
        SequenceNumber(sequence),
        RequestHeader {
            opcode: crate::nested::DPMS_MAJOR_OPCODE,
            data: minor,
            length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
        },
        body,
    )
    .expect("DPMS request through production dispatcher");
}

fn damage_description() -> EventDescription {
    EventDescription::extension(
        crate::nested::DAMAGE_FIRST_EVENT,
        crate::nested::DAMAGE_MAJOR_OPCODE,
        0,
    )
}

fn damage_object(
    owner: ClientId,
    drawable: ResourceId,
    level: u8,
    rects: Vec<RegionRect>,
    pending_notify_fired: bool,
    list_pos: u64,
) -> DamageObject {
    DamageObject {
        owner,
        drawable,
        level,
        rects,
        pending_notify_fired,
        last_reported_geometry: None,
        list_pos,
        created: list_pos,
    }
}

fn damage_frames(f: &NotifyFixture, client: ClientId, bytes: &[u8]) -> Vec<Vec<u8>> {
    let order = f.state.clients[&client.0].byte_order;
    split_frames(bytes, order)
        .into_iter()
        .filter(|frame| frame[0] == crate::nested::DAMAGE_FIRST_EVENT)
        .map(<[u8]>::to_vec)
        .collect()
}

fn damage_areas(frames: &[Vec<u8>]) -> Vec<(i16, i16, u16, u16)> {
    frames
        .iter()
        .map(|frame| {
            (
                i16::from_le_bytes(frame[16..18].try_into().unwrap()),
                i16::from_le_bytes(frame[18..20].try_into().unwrap()),
                u16::from_le_bytes(frame[20..22].try_into().unwrap()),
                u16::from_le_bytes(frame[22..24].try_into().unwrap()),
            )
        })
        .collect()
}

fn sync_i64_words(value: i64) -> [u32; 2] {
    let bytes = value.to_be_bytes();
    let high = u32::from_be_bytes(bytes[..4].try_into().unwrap());
    let low = u32::from_be_bytes(bytes[4..].try_into().unwrap());
    [high, low]
}

fn sync_counter_body(counter: ResourceId, value: i64) -> Vec<u8> {
    let [high, low] = sync_i64_words(value);
    words(&[counter.0, high, low])
}

fn sync_alarm_body(alarm: ResourceId, mask: u32, values: &[u32]) -> Vec<u8> {
    let mut body_words = Vec::with_capacity(2 + values.len());
    body_words.extend_from_slice(&[alarm.0, mask]);
    body_words.extend_from_slice(values);
    words(&body_words)
}

fn sync_request(f: &mut NotifyFixture, client: ClientId, sequence: u16, minor: u8, body: &[u8]) {
    f.request(
        client,
        SequenceNumber(sequence),
        RequestHeader {
            opcode: 142,
            data: minor,
            length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
        },
        body,
    )
    .expect("SYNC request through production dispatcher");
}

fn alarm_description() -> EventDescription {
    EventDescription::extension(
        crate::nested::SYNC_FIRST_EVENT + 1,
        crate::nested::SYNC_MAJOR_OPCODE,
        1,
    )
}

fn damage_state(
    f: &NotifyFixture,
    ids: &[u32],
) -> Vec<(u32, Vec<RegionRect>, bool, Option<x11damage::Rectangle>)> {
    ids.iter()
        .map(|id| {
            let damage = f.state.damage_objects.get(id).expect("damage object");
            (
                *id,
                damage.rects.clone(),
                damage.pending_notify_fired,
                damage.last_reported_geometry,
            )
        })
        .collect()
}

fn create_clear_area_window(
    f: &mut NotifyFixture,
    sequence: u16,
    window: ResourceId,
    parent: ResourceId,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    background: Option<u32>,
) {
    let mut body = Vec::with_capacity(40);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&parent.0.to_le_bytes());
    body.extend_from_slice(&x.to_le_bytes());
    body.extend_from_slice(&y.to_le_bytes());
    body.extend_from_slice(&width.to_le_bytes());
    body.extend_from_slice(&height.to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    body.extend_from_slice(&1_u16.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes());
    body.extend_from_slice(&background.map_or(0, |_| 0x0002_u32).to_le_bytes());
    if let Some(background) = background {
        body.extend_from_slice(&background.to_le_bytes());
    }
    f.request(
        SENDER,
        SequenceNumber(sequence),
        RequestHeader {
            opcode: 1,
            data: 0,
            length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
        },
        &body,
    )
    .expect("CreateWindow through production dispatcher");
}

fn setup_split_clip_damage(f: &mut NotifyFixture) {
    create_clear_area_window(
        f,
        1,
        DAMAGE_PARENT,
        crate::resources::ROOT_WINDOW,
        50,
        50,
        400,
        300,
        None,
    );
    create_clear_area_window(
        f,
        2,
        DAMAGE_WINDOW,
        DAMAGE_PARENT,
        20,
        20,
        200,
        150,
        Some(0x0040_4040),
    );
    create_clear_area_window(
        f,
        3,
        DAMAGE_OCCLUDER,
        DAMAGE_PARENT,
        120,
        95,
        150,
        100,
        Some(0x0000_ff00),
    );
    for (sequence, opcode) in [(4, 9), (5, 8)] {
        f.request(
            SENDER,
            SequenceNumber(sequence),
            RequestHeader {
                opcode,
                data: 0,
                length_units: 2,
            },
            &DAMAGE_PARENT.0.to_le_bytes(),
        )
        .expect("MapSubwindows/MapWindow through production dispatcher");
    }
    assert_eq!(
        crate::core_loop::clip_list::clip_list(&f.state, DAMAGE_WINDOW).len(),
        2,
        "the later sibling splits the ClearArea clip list"
    );

    f.state.damage_objects.insert(
        DAMAGE_DENIED_FIRST,
        damage_object(
            DENIED,
            DAMAGE_WINDOW,
            x11damage::report_level::DELTA_RECTANGLES,
            Vec::new(),
            false,
            3,
        ),
    );
    f.state.damage_objects.insert(
        DAMAGE_ALLOWED_FIRST,
        damage_object(
            ALLOWED,
            DAMAGE_WINDOW,
            x11damage::report_level::DELTA_RECTANGLES,
            Vec::new(),
            false,
            2,
        ),
    );
    f.state.damage_objects.insert(
        DAMAGE_ALLOWED_SECOND,
        damage_object(
            ALLOWED,
            DAMAGE_WINDOW,
            x11damage::report_level::DELTA_RECTANGLES,
            Vec::new(),
            false,
            1,
        ),
    );
}

#[derive(Debug)]
struct ClearDamageRun {
    sender_bytes: Vec<u8>,
    denied_bytes: Vec<u8>,
    allowed_bytes: Vec<u8>,
    denied_frames: Vec<Vec<u8>>,
    allowed_frames: Vec<Vec<u8>>,
    damage_state: Vec<(u32, Vec<RegionRect>, bool, Option<x11damage::Rectangle>)>,
    flush_pending: bool,
    trace: Vec<ExpectedReceive>,
}

fn damage_report_fixture(
    policy: Option<&[ClientId]>,
) -> (
    NotifyFixture,
    Option<Arc<Mutex<Vec<RecordedExtensionCheck>>>>,
) {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let calls = policy.map(|deny| {
        let deny = deny.to_vec();
        f.install_policy(move |_, call| {
            if call.hook == super::extensions::ExtensionHook::Receive && deny.contains(&call.client)
            {
                DENY
            } else {
                Decision::Allow
            }
        })
    });
    (f, calls)
}

fn damage_receive_trace(
    name: &str,
    calls: Option<Arc<Mutex<Vec<RecordedExtensionCheck>>>>,
) -> Vec<ExpectedReceive> {
    calls.map_or_else(Vec::new, |calls| {
        receive_trace(name, "policy", &calls.lock().unwrap())
    })
}

fn run_split_clip_clear(policy: Option<&[ClientId]>, gone_owner: bool) -> ClearDamageRun {
    let (mut f, calls) = damage_report_fixture(policy);
    setup_split_clip_damage(&mut f);
    if gone_owner {
        f.state.clients.get_mut(&DENIED.0).unwrap().gone = true;
    }
    let mut body = DAMAGE_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&0_i16.to_le_bytes());
    body.extend_from_slice(&0_i16.to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    f.drain(SENDER);
    f.request(
        SENDER,
        SequenceNumber(61),
        RequestHeader {
            opcode: 61,
            data: 0,
            length_units: 4,
        },
        &body,
    )
    .expect("ClearArea through production dispatcher");
    let sender_bytes = f.drain(SENDER);
    let denied_bytes = f.drain(DENIED);
    let allowed_bytes = f.drain(ALLOWED);
    let trace = damage_receive_trace("DamageNotify ClearArea", calls);
    ClearDamageRun {
        sender_bytes,
        denied_frames: damage_frames(&f, DENIED, &denied_bytes),
        allowed_frames: damage_frames(&f, ALLOWED, &allowed_bytes),
        denied_bytes,
        allowed_bytes,
        damage_state: damage_state(
            &f,
            &[
                DAMAGE_DENIED_FIRST,
                DAMAGE_ALLOWED_FIRST,
                DAMAGE_ALLOWED_SECOND,
            ],
        ),
        flush_pending: f.state.damage_notify_flush_pending,
        trace,
    }
}

fn assert_delta_reports(frames: &[Vec<u8>], report_count: usize, drawable: ResourceId) {
    assert_eq!(frames.len(), report_count * 2, "complete two-frame reports");
    for report in frames.chunks_exact(2) {
        assert_eq!(report[0][0], crate::nested::DAMAGE_FIRST_EVENT);
        assert_eq!(report[1][0], crate::nested::DAMAGE_FIRST_EVENT);
        assert_ne!(report[0][1] & x11damage::MORE_FLAG, 0, "first frame MORE");
        assert_eq!(
            report[1][1] & x11damage::MORE_FLAG,
            0,
            "last frame clears MORE"
        );
        assert_eq!(
            dec32(&report[0][4..8], ClientByteOrder::LittleEndian),
            drawable.0
        );
        assert_eq!(
            dec32(&report[1][4..8], ClientByteOrder::LittleEndian),
            drawable.0
        );
        assert_eq!(
            &report[0][8..12],
            &report[1][8..12],
            "one Damage object per report"
        );
    }
}

// Mutation: check each pending frame separately; Receive calls then have one
// description each and this report-count assertion fails. Mutation: memoize
// by (owner, drawable); ALLOWED then gets one call instead of two. Mutation:
// set damage_notify_flush_pending only after an allowed report; all-denied
// state differs from the no-policy snapshot. Mutation: leave report state
// unchanged during ClearArea; the pinned post-request state fails. Mutation:
// skip report-state advancement whenever a policy is installed; allow-all's state
// comparison fails. Mutation: encode a different Damage ID; the pinned
// wire-order IDs fail. Mutation: emit an X error to the ClearArea issuer; its
// drained stream is no longer empty. Mutation: remove DAMAGE's gone-owner
// guard; the folded case below then records a Receive call for DENIED.
#[test]
fn d1_delta_report_is_one_decision() {
    let plain = run_split_clip_clear(None, false);
    let allow = run_split_clip_clear(Some(&[]), false);
    assert_eq!(allow.denied_bytes, plain.denied_bytes);
    assert_eq!(allow.allowed_bytes, plain.allowed_bytes);
    assert_eq!(
        allow.damage_state, plain.damage_state,
        "allow-all advances every Damage object's report state"
    );
    assert_eq!(
        allow.flush_pending, plain.flush_pending,
        "allow-all sets the damage flush latch"
    );
    assert_delta_reports(&plain.denied_frames, 1, DAMAGE_WINDOW);
    assert_delta_reports(&plain.allowed_frames, 2, DAMAGE_WINDOW);
    assert_eq!(
        plain
            .denied_frames
            .iter()
            .map(|frame| dec32(&frame[8..12], ClientByteOrder::LittleEndian))
            .collect::<Vec<_>>(),
        [DAMAGE_DENIED_FIRST, DAMAGE_DENIED_FIRST]
    );
    assert_eq!(
        plain
            .allowed_frames
            .iter()
            .map(|frame| dec32(&frame[8..12], ClientByteOrder::LittleEndian))
            .collect::<Vec<_>>(),
        [
            DAMAGE_ALLOWED_FIRST,
            DAMAGE_ALLOWED_FIRST,
            DAMAGE_ALLOWED_SECOND,
            DAMAGE_ALLOWED_SECOND
        ]
    );
    let clip_areas = [(0, 0, 200, 75), (0, 75, 100, 75)];
    assert_eq!(damage_areas(&plain.denied_frames), clip_areas);
    assert_eq!(
        damage_areas(&plain.allowed_frames),
        [clip_areas, clip_areas].concat()
    );
    let expected_rects = vec![
        RegionRect {
            x: 0,
            y: 0,
            width: 200,
            height: 75,
        },
        RegionRect {
            x: 0,
            y: 75,
            width: 100,
            height: 75,
        },
    ];
    let expected_geometry = Some(x11damage::Rectangle {
        x: 70,
        y: 70,
        width: 200,
        height: 150,
    });
    assert_eq!(
        plain.damage_state,
        vec![
            (
                DAMAGE_DENIED_FIRST,
                expected_rects.clone(),
                true,
                expected_geometry,
            ),
            (
                DAMAGE_ALLOWED_FIRST,
                expected_rects.clone(),
                true,
                expected_geometry,
            ),
            (
                DAMAGE_ALLOWED_SECOND,
                expected_rects,
                true,
                expected_geometry,
            ),
        ],
        "ClearArea advances every Damage object's report state"
    );
    assert!(plain.flush_pending, "ClearArea sets the damage flush latch");

    let denied_one = run_split_clip_clear(Some(&[DENIED]), false);
    assert!(
        denied_one.denied_frames.is_empty(),
        "DENIED gets no DamageNotify"
    );
    assert!(
        denied_one.denied_bytes.is_empty(),
        "DENIED gets no event or error"
    );
    assert_eq!(denied_one.allowed_bytes, plain.allowed_bytes);
    assert_eq!(denied_one.damage_state, plain.damage_state);
    assert_eq!(denied_one.flush_pending, plain.flush_pending);
    assert_eq!(denied_one.trace.len(), 3, "one decision per Damage object");

    let denied_both = run_split_clip_clear(Some(&[DENIED, ALLOWED]), false);
    assert!(denied_both.denied_frames.is_empty());
    assert!(denied_both.allowed_frames.is_empty());
    assert!(denied_both.denied_bytes.is_empty());
    assert!(denied_both.allowed_bytes.is_empty());
    assert_eq!(denied_both.damage_state, plain.damage_state);
    assert_eq!(denied_both.flush_pending, plain.flush_pending);

    for (mode, run) in [
        ("no policy", &plain),
        ("allow-all", &allow),
        ("one-owner denial", &denied_one),
        ("all-denied", &denied_both),
    ] {
        assert!(
            run.sender_bytes.is_empty(),
            "{mode}: ClearArea issuer gets no error"
        );
    }

    for (mode, trace) in [
        ("allow-all", &allow.trace),
        ("one-owner denial", &denied_one.trace),
        ("all-denied", &denied_both.trace),
    ] {
        assert_eq!(trace.len(), 3, "{mode}: one Receive call per Damage object");
        for call in trace {
            assert_eq!(call.request, request_opcodes(61, 0), "{mode}");
            assert_eq!(
                call.subject,
                EventSubject::Drawable(DAMAGE_WINDOW),
                "{mode}"
            );
            assert_eq!(call.events, vec![damage_description(); 2], "{mode}");
        }
        assert_eq!(
            trace.iter().filter(|call| call.client == DENIED).count(),
            1,
            "{mode}: one call for DENIED's Damage object"
        );
        assert_eq!(
            trace.iter().filter(|call| call.client == ALLOWED).count(),
            2,
            "{mode}: separate calls for ALLOWED's two Damage objects"
        );
    }

    let gone_owner = run_split_clip_clear(Some(&[]), true);
    assert_eq!(gone_owner.sender_bytes, plain.sender_bytes);
    assert!(
        gone_owner.denied_bytes.is_empty(),
        "gone owner gets no frame"
    );
    assert_eq!(gone_owner.allowed_bytes, plain.allowed_bytes);
    assert_eq!(gone_owner.damage_state, plain.damage_state);
    assert_eq!(gone_owner.flush_pending, plain.flush_pending);
    assert_eq!(gone_owner.trace.len(), 2);
    assert!(gone_owner.trace.iter().all(|call| call.client == ALLOWED));
    assert!(gone_owner.trace.iter().all(|call| {
        call.request == request_opcodes(61, 0)
            && call.subject == EventSubject::Drawable(DAMAGE_WINDOW)
            && call.events == vec![damage_description(); 2]
    }));
}

#[derive(Debug)]
struct SubtractDamageRun {
    bytes: Vec<u8>,
    frames: Vec<Vec<u8>>,
    damage_rects: Vec<RegionRect>,
    parts: Vec<RegionRect>,
    pending_notify_fired: bool,
    last_reported_geometry: Option<x11damage::Rectangle>,
    backend_calls: Vec<RecordedCall>,
    trace: Vec<ExpectedReceive>,
}

fn run_subtract_rereport(policy: Option<&[ClientId]>) -> SubtractDamageRun {
    let (mut f, calls) = damage_report_fixture(policy);
    create_notify_window(&mut f, DENIED, SUBTRACT_WINDOW);
    let _ = f.state.resources.map_window(SUBTRACT_WINDOW);
    let old_rects = vec![
        RegionRect {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        },
        RegionRect {
            x: 20,
            y: 0,
            width: 10,
            height: 10,
        },
    ];
    f.state.damage_objects.insert(
        SUBTRACT_DAMAGE,
        damage_object(
            DENIED,
            SUBTRACT_WINDOW,
            x11damage::report_level::DELTA_RECTANGLES,
            old_rects,
            true,
            1,
        ),
    );
    let repair = RegionRect {
        x: 0,
        y: 0,
        width: 5,
        height: 10,
    };
    f.state.xfixes_regions.insert(
        SUBTRACT_REPAIR,
        XFixesRegion {
            owner: DENIED,
            region: crate::region::Region::from_rects(&[repair]),
        },
    );
    f.state.xfixes_regions.insert(
        SUBTRACT_PARTS,
        XFixesRegion {
            owner: DENIED,
            region: crate::region::Region::default(),
        },
    );
    let body: Vec<u8> = [SUBTRACT_DAMAGE, SUBTRACT_REPAIR, SUBTRACT_PARTS]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    f.request(
        DENIED,
        SequenceNumber(143),
        RequestHeader {
            opcode: crate::nested::DAMAGE_MAJOR_OPCODE,
            data: x11damage::SUBTRACT,
            length_units: 4,
        },
        &body,
    )
    .expect("DAMAGE Subtract through production dispatcher");

    let bytes = f.drain(DENIED);
    let frames = damage_frames(&f, DENIED, &bytes);
    let damage = &f.state.damage_objects[&SUBTRACT_DAMAGE];
    let parts = f.state.xfixes_regions[&SUBTRACT_PARTS].rects();
    let backend_calls = f.backend.calls();
    let trace = damage_receive_trace("DamageNotify Subtract", calls);
    SubtractDamageRun {
        bytes,
        frames,
        damage_rects: damage.rects.clone(),
        parts,
        pending_notify_fired: damage.pending_notify_fired,
        last_reported_geometry: damage.last_reported_geometry,
        backend_calls,
        trace,
    }
}

// Mutation: check each rereport frame independently; two calls replace one
// report decision. Mutation: drop the whole report regardless of policy;
// the no-policy and allow-all byte assertions then miss both frames. Mutation:
// append a reply/error under denial; the whole-stream empty assertion fails.
// Mutation: append a non-DAMAGE frame without policy; the exact frame-stream
// comparison fails.
#[test]
fn d2_subtract_rereport_is_one_decision() {
    let plain = run_subtract_rereport(None);
    let allow = run_subtract_rereport(Some(&[]));
    let denied = run_subtract_rereport(Some(&[DENIED]));

    assert_eq!(
        plain.frames.len(),
        2,
        "residual Delta report has two frames"
    );
    assert_eq!(allow.frames, plain.frames);
    assert_eq!(
        plain.bytes,
        plain.frames.concat(),
        "no-policy stream is only the two DAMAGE frames"
    );
    assert_eq!(allow.bytes, plain.bytes, "allow-all bytes match no policy");
    assert!(
        denied.bytes.is_empty(),
        "denied DAMAGE Subtract stream is empty"
    );
    for run in [&allow, &denied] {
        assert_eq!(run.damage_rects, plain.damage_rects);
        assert_eq!(run.parts, plain.parts);
        assert_eq!(run.pending_notify_fired, plain.pending_notify_fired);
        assert_eq!(run.last_reported_geometry, plain.last_reported_geometry);
        assert_eq!(run.backend_calls, plain.backend_calls);
    }
    assert_eq!(
        plain.damage_rects.len(),
        2,
        "two residual disjoint rectangles remain"
    );
    assert_eq!(
        plain.damage_rects,
        vec![
            RegionRect {
                x: 5,
                y: 0,
                width: 5,
                height: 10
            },
            RegionRect {
                x: 20,
                y: 0,
                width: 10,
                height: 10
            },
        ]
    );
    assert_eq!(
        plain.parts,
        vec![RegionRect {
            x: 0,
            y: 0,
            width: 5,
            height: 10,
        }]
    );
    assert_eq!(
        damage_areas(&plain.frames),
        [(5, 0, 5, 10), (20, 0, 10, 10)]
    );
    assert_delta_reports(&plain.frames, 1, SUBTRACT_WINDOW);
    let expected = ExpectedReceive {
        client: DENIED,
        request: request_opcodes(crate::nested::DAMAGE_MAJOR_OPCODE, x11damage::SUBTRACT),
        subject: EventSubject::Drawable(SUBTRACT_WINDOW),
        events: vec![damage_description(); 2],
    };
    assert_eq!(allow.trace, vec![expected.clone()]);
    assert_eq!(denied.trace, vec![expected]);
    assert_eq!(
        plain.backend_calls,
        vec![RecordedCall::FlushBeforeDamageNotify],
        "Subtract's explicit backend flush runs in every mode"
    );
}

// Mutation: use the Damage object's alias pixmap as the Receive subject;
// the trace must instead name the drawable written into DamageNotify.
#[test]
fn d3_alias_subject() {
    let mut f = NotifyFixture::new();
    create_notify_window(&mut f, SENDER, ALIAS_WINDOW);
    let _ = f.state.resources.map_window(ALIAS_WINDOW);
    f.state
        .resources
        .window_mut(ALIAS_WINDOW)
        .expect("alias window")
        .composite_named_pixmaps
        .push(crate::resources::NamedCompositePixmap {
            client_pixmap: ALIAS_PIXMAP,
            host_pixmap: crate::backend::PixmapHandle::from_raw_for_test(0xDEAD_BEEF),
            width: 48,
            height: 48,
        });
    f.state.damage_objects.insert(
        ALIAS_DAMAGE,
        damage_object(
            DENIED,
            ALIAS_PIXMAP,
            x11damage::report_level::DELTA_RECTANGLES,
            Vec::new(),
            false,
            1,
        ),
    );
    let calls = f.install_policy(|_, _| Decision::Allow);

    let _ = crate::core_loop::damage_fanout::accumulate_damage_full_to_state(
        &mut f.state,
        ALIAS_WINDOW,
    );

    assert_eq!(
        receive_trace("DamageNotify alias", "policy", &calls.lock().unwrap()),
        vec![ExpectedReceive {
            client: DENIED,
            request: None,
            subject: EventSubject::Drawable(ALIAS_WINDOW),
            events: vec![damage_description()],
        }]
    );
    let bytes = f.drain(DENIED);
    let frames = damage_frames(&f, DENIED, &bytes);
    assert_eq!(frames.len(), 1);
    assert_eq!(
        dec32(&frames[0][4..8], ClientByteOrder::LittleEndian),
        ALIAS_WINDOW.0
    );
}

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

fn setup_alarm_row(
    f: &mut NotifyFixture,
    counter_value: i64,
    trigger_value: u32,
    select_other_client: bool,
) {
    sync_request(
        f,
        SENDER,
        1,
        x11sync::CREATE_COUNTER,
        &sync_counter_body(ALARM_COUNTER, counter_value),
    );
    let mask = x11sync::CA_COUNTER
        | x11sync::CA_VALUE_TYPE
        | x11sync::CA_VALUE
        | x11sync::CA_TEST_TYPE
        | x11sync::CA_DELTA
        | x11sync::CA_EVENTS;
    sync_request(
        f,
        DENIED,
        1,
        x11sync::CREATE_ALARM,
        &sync_alarm_body(
            ALARM_ID,
            mask,
            &[
                ALARM_COUNTER.0,
                x11sync::VALUE_TYPE_ABSOLUTE,
                0,
                trigger_value,
                x11sync::TEST_POSITIVE_COMPARISON,
                0,
                5,
                1,
            ],
        ),
    );
    if select_other_client {
        sync_request(
            f,
            ALLOWED,
            1,
            x11sync::CHANGE_ALARM,
            &sync_alarm_body(ALARM_ID, x11sync::CA_EVENTS, &[1]),
        );
    }
}

fn setup_alarm_crossing_row(f: &mut NotifyFixture) {
    setup_alarm_row(f, 0, 10, true);
}

fn setup_alarm_immediate_row(f: &mut NotifyFixture) {
    setup_alarm_row(f, 10, 100, false);
}

fn drive_alarm_crossing_row(f: &mut NotifyFixture) {
    sync_request(
        f,
        SENDER,
        2,
        x11sync::SET_COUNTER,
        &sync_counter_body(ALARM_COUNTER, 10),
    );
}

fn expect_alarm_crossing_row(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    [DENIED, ALLOWED]
        .into_iter()
        .map(|client| ExpectedReceive {
            client,
            request: request_opcodes(142, x11sync::SET_COUNTER),
            subject: EventSubject::Global,
            events: vec![alarm_description()],
        })
        .collect()
}

fn drive_alarm_immediate_row(f: &mut NotifyFixture) {
    sync_request(
        f,
        DENIED,
        2,
        x11sync::CHANGE_ALARM,
        &sync_alarm_body(ALARM_ID, x11sync::CA_VALUE, &[0, 10]),
    );
}

fn expect_alarm_immediate_row(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    vec![ExpectedReceive {
        client: DENIED,
        request: request_opcodes(142, x11sync::CHANGE_ALARM),
        subject: EventSubject::Global,
        events: vec![alarm_description()],
    }]
}

fn describe_alarm(_: &NotifyFixture, _: ClientByteOrder, frame: &[u8]) -> Option<EventDescription> {
    (frame[0] == crate::nested::SYNC_FIRST_EVENT + 1).then(alarm_description)
}

fn enc_i64_words(order: ClientByteOrder, value: i64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let high = u32::from_be_bytes(bytes[..4].try_into().unwrap());
    let low = u32::from_be_bytes(bytes[4..].try_into().unwrap());
    [enc32(order, high), enc32(order, low)].concat()
}

fn fields_alarm_crossing_row(
    _: &NotifyFixture,
    order: ClientByteOrder,
) -> Vec<(EventDescription, usize, Vec<u8>)> {
    vec![
        (alarm_description(), 4, enc32(order, ALARM_ID.0)),
        (alarm_description(), 8, enc_i64_words(order, 10)),
        (alarm_description(), 16, enc_i64_words(order, 10)),
        (alarm_description(), 28, vec![x11sync::ALARM_STATE_ACTIVE]),
    ]
}

fn effects_alarm_crossing_row(f: &NotifyFixture) -> String {
    let counter = f
        .state
        .sync_counters
        .get(&ALARM_COUNTER.0)
        .expect("SYNC counter");
    let alarm = f.state.sync_alarms.get(&ALARM_ID.0).expect("SYNC alarm");
    format!(
        "counter={};alarm-state={};wait={}",
        counter.value, alarm.state, alarm.wait_value
    )
}

fn setup_saver_notify_row(f: &mut NotifyFixture) {
    saver_request(
        f,
        SENDER,
        1,
        x11ss::SET_ATTRIBUTES,
        &set_attributes_body(ROOT_WINDOW, 0, &[]),
    );
    for (sequence, client) in [(2, DENIED), (3, ALLOWED)] {
        saver_request(
            f,
            client,
            sequence,
            x11ss::SELECT_INPUT,
            &saver_select_input_body(ROOT_WINDOW),
        );
    }
}

fn drive_saver_notify_row(f: &mut NotifyFixture) {
    f.request(
        SENDER,
        SequenceNumber(4),
        RequestHeader {
            opcode: 115,
            data: 1,
            length_units: 1,
        },
        &[],
    )
    .expect("ForceScreenSaver(Activate) through production dispatcher");
}

fn expect_saver_notify_row(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    [DENIED, ALLOWED]
        .into_iter()
        .map(|client| ExpectedReceive {
            client,
            request: request_opcodes(115, 0),
            subject: EventSubject::Window(ROOT_WINDOW),
            events: vec![EventDescription::extension(
                crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
                crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
                0,
            )],
        })
        .collect()
}

fn describe_saver_notify_row(
    _: &NotifyFixture,
    _: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    (frame[0] == crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT).then(|| {
        EventDescription::extension(
            crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
            crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
            0,
        )
    })
}

fn fields_saver_notify_row(
    _: &NotifyFixture,
    order: ClientByteOrder,
) -> Vec<(EventDescription, usize, Vec<u8>)> {
    vec![(
        EventDescription::extension(
            crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
            crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
            0,
        ),
        8,
        enc32(order, ROOT_WINDOW.0),
    )]
}

fn effects_saver_notify_row(f: &NotifyFixture) -> String {
    let mut selected: Vec<_> = f
        .state
        .screensaver
        .selected_by
        .iter()
        .map(|(client, mask)| (*client, *mask))
        .collect();
    selected.sort_by_key(|(client, _)| client.0);
    format!(
        "{:?}|{}|{}|{selected:?}",
        f.state.screensaver.active,
        f.state.screensaver.forced,
        f.state.resources.window(SCREEN_SAVER_WINDOW).is_some(),
    )
}

fn setup_dpms_notify_row(f: &mut NotifyFixture) {
    dpms_request(f, SENDER, 1, x11dpms::ENABLE, &[]);
    for (sequence, client) in [(2, DENIED), (3, ALLOWED)] {
        dpms_request(
            f,
            client,
            sequence,
            x11dpms::SELECT_INPUT,
            &words(&[x11dpms::DPMS_INFO_NOTIFY_MASK]),
        );
        saver_request(
            f,
            client,
            sequence + 2,
            x11ss::SELECT_INPUT,
            &saver_select_input_body(ROOT_WINDOW),
        );
    }
}

fn drive_dpms_notify_row(f: &mut NotifyFixture) {
    dpms_request(
        f,
        SENDER,
        6,
        x11dpms::FORCE_LEVEL,
        &words(&[u32::from(x11dpms::DPMS_MODE_OFF)]),
    );
}

fn expect_dpms_notify_row(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    [DENIED, ALLOWED]
        .into_iter()
        .flat_map(|client| {
            [
                ExpectedReceive {
                    client,
                    request: request_opcodes(134, x11dpms::FORCE_LEVEL),
                    subject: EventSubject::Window(ROOT_WINDOW),
                    events: vec![EventDescription::extension(
                        crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
                        crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
                        0,
                    )],
                },
                ExpectedReceive {
                    client,
                    request: request_opcodes(134, x11dpms::FORCE_LEVEL),
                    subject: EventSubject::Global,
                    events: vec![EventDescription::extension(
                        35,
                        crate::nested::DPMS_MAJOR_OPCODE,
                        0,
                    )],
                },
            ]
        })
        .collect()
}

fn describe_dpms_notify_row(
    _: &NotifyFixture,
    order: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    if frame[0] == crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT {
        Some(EventDescription::extension(
            crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
            crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
            0,
        ))
    } else if frame[0] == 35
        && frame[1] == crate::nested::DPMS_MAJOR_OPCODE
        && dec16(&frame[8..10], order) == x11dpms::EVENT_INFO_NOTIFY
    {
        Some(EventDescription::extension(
            35,
            crate::nested::DPMS_MAJOR_OPCODE,
            0,
        ))
    } else {
        None
    }
}

fn fields_dpms_notify_row(
    _: &NotifyFixture,
    order: ClientByteOrder,
) -> Vec<(EventDescription, usize, Vec<u8>)> {
    vec![
        (
            EventDescription::extension(
                crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
                crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
                0,
            ),
            8,
            enc32(order, ROOT_WINDOW.0),
        ),
        (
            EventDescription::extension(35, crate::nested::DPMS_MAJOR_OPCODE, 0),
            16,
            enc16(order, x11dpms::DPMS_MODE_OFF),
        ),
    ]
}

fn effects_dpms_notify_row(f: &NotifyFixture) -> String {
    let mut saver_selected: Vec<_> = f
        .state
        .screensaver
        .selected_by
        .iter()
        .map(|(client, mask)| (*client, *mask))
        .collect();
    saver_selected.sort_by_key(|(client, _)| client.0);
    let mut dpms_selected: Vec<_> = f.state.dpms.selected_by.iter().copied().collect();
    dpms_selected.sort_by_key(|client| client.0);
    format!(
        "{}|{}|{:?}|{}|{}|{}|{saver_selected:?}|{dpms_selected:?}|{:?}",
        f.state.dpms.power_level,
        f.state.dpms.enabled,
        f.state.screensaver.active,
        f.state.screensaver.forced,
        f.state.screensaver.window_shown,
        f.state.resources.window(SCREEN_SAVER_WINDOW).is_some(),
        f.backend.calls(),
    )
}

fn run_saver_cycle(
    deny: bool,
) -> (
    Option<std::time::Instant>,
    std::time::Instant,
    std::time::Instant,
    Vec<u8>,
    Vec<ExpectedReceive>,
    Option<u32>,
) {
    let mut f = NotifyFixture::new();
    f.state.screensaver.active = ScreenSaverActive::On;
    f.state.screensaver.interval_ms = SAVER_CYCLE_MS;
    f.state.screensaver.next_cycle =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    saver_request(
        &mut f,
        DENIED,
        1,
        x11ss::SELECT_INPUT,
        &words(&[ROOT_WINDOW.0, x11ss::SCREEN_SAVER_CYCLE_MASK]),
    );
    let calls = deny.then(|| {
        f.install_policy(|_, call| {
            if call.hook == super::extensions::ExtensionHook::Receive && call.client == DENIED {
                DENY
            } else {
                Decision::Allow
            }
        })
    });

    let before = std::time::Instant::now();
    crate::core_loop::run::evaluate_screen_saver_post_poll(&mut f.state, &mut f.backend);
    let after = std::time::Instant::now();
    let bytes = f.drain(DENIED);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace("V2 saver Cycle", "deny", &calls.lock().unwrap())
    });
    (
        f.state.screensaver.next_cycle,
        before,
        after,
        bytes,
        trace,
        f.state.screensaver.selected_by.get(&DENIED).copied(),
    )
}

// Mutation: reschedule only after an allowed copy; under denial `next_cycle`
// remains expired and the interval assertion below fails.
#[test]
fn v2_cycle_reschedules_when_every_copy_is_denied() {
    let cycle = std::time::Duration::from_millis(u64::from(SAVER_CYCLE_MS));
    for deny in [false, true] {
        let (next_cycle, before, after, bytes, trace, selected) = run_saver_cycle(deny);
        let next_cycle = next_cycle.expect("cycle evaluator reschedules the next deadline");
        assert!(
            next_cycle >= before + cycle && next_cycle <= after + cycle,
            "cycle deadline must be based on this evaluator run: {next_cycle:?} not in [{:?}, {:?}]",
            before + cycle,
            after + cycle,
        );
        assert_eq!(selected, Some(x11ss::SCREEN_SAVER_CYCLE_MASK));
        if deny {
            assert!(bytes.is_empty(), "denied Cycle copy must not be delivered");
            assert_eq!(
                trace,
                [ExpectedReceive {
                    client: DENIED,
                    request: None,
                    subject: EventSubject::Window(ROOT_WINDOW),
                    events: vec![EventDescription::extension(
                        crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
                        crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
                        0,
                    )],
                }]
            );
        } else {
            assert_eq!(bytes[0], crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT);
            assert!(
                trace.is_empty(),
                "no-policy evaluation makes no Receive call"
            );
        }
    }
}

fn run_immediate_alarm(policy: bool) -> (NotifyFixture, Vec<u8>, Vec<ExpectedReceive>) {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    setup_alarm_immediate_row(&mut f);
    let calls = policy.then(|| {
        f.install_policy(|_, call| {
            if call.hook == super::extensions::ExtensionHook::Receive && call.client == DENIED {
                DENY
            } else {
                Decision::Allow
            }
        })
    });
    drive_alarm_immediate_row(&mut f);
    let bytes = f.drain(DENIED);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace("A2 immediate AlarmNotify", "deny", &calls.lock().unwrap())
    });
    (f, bytes, trace)
}

fn alarm_state_and_wait(f: &NotifyFixture) -> (u8, i64, i64) {
    let alarm = f.state.sync_alarms.get(&ALARM_ID.0).expect("SYNC alarm");
    let counter = f
        .state
        .sync_counters
        .get(&ALARM_COUNTER.0)
        .expect("SYNC counter");
    (alarm.state, alarm.wait_value, counter.value)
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
    // Mutation: use Window(ROOT_WINDOW) instead of Global; the AlarmNotify
    // Receive trace must retain the SYNC alarm's Global subject.
    Row {
        name: "A1 AlarmNotify on counter crossing",
        setup: setup_alarm_crossing_row,
        drive: drive_alarm_crossing_row,
        expect: expect_alarm_crossing_row,
        order: Order::Total,
        describe: describe_alarm,
        fields: fields_alarm_crossing_row,
        effects: effects_alarm_crossing_row,
    },
    // Mutation: defer ChangeAlarm re-arming until an allowed copy; the shared
    // state snapshot and the focused wait-value assertion below must fail.
    Row {
        name: "A2 AlarmNotify immediate on ChangeAlarm",
        setup: setup_alarm_immediate_row,
        drive: drive_alarm_immediate_row,
        expect: expect_alarm_immediate_row,
        order: Order::Total,
        describe: describe_alarm,
        fields: fields_alarm_crossing_row,
        effects: effects_alarm_crossing_row,
    },
    // Mutation: treat a Receive denial as a transport failure; V1's effects
    // snapshot then sees DENIED removed from selected_by.
    Row {
        name: "V1 ScreenSaverNotify from ForceScreenSaver(Activate)",
        setup: setup_saver_notify_row,
        drive: drive_saver_notify_row,
        expect: expect_saver_notify_row,
        order: Order::PerClient,
        describe: describe_saver_notify_row,
        fields: fields_saver_notify_row,
        effects: effects_saver_notify_row,
    },
    // Mutation: emit DPMSInfoNotify before the coupled saver transition;
    // the per-client expected order is ScreenSaverNotify, then DPMSInfoNotify.
    Row {
        name: "V3 DPMSInfoNotify from DPMSForceLevel",
        setup: setup_dpms_notify_row,
        drive: drive_dpms_notify_row,
        expect: expect_dpms_notify_row,
        order: Order::PerClient,
        describe: describe_dpms_notify_row,
        fields: fields_dpms_notify_row,
        effects: effects_dpms_notify_row,
    },
];

#[test]
fn selected_extension_notifications_match_receive_checks() {
    for row in ROWS {
        check_row(row);
    }
}

// Mutation: advance the wait value only when the Receive copy is allowed;
// denying DENIED's copy must still leave the alarm re-armed to 15.
#[test]
fn alarm_notify_rearms_even_when_receive_is_denied() {
    let (baseline, baseline_bytes, no_policy_calls) = run_immediate_alarm(false);
    assert!(no_policy_calls.is_empty());
    assert_eq!(baseline_bytes.len(), 32);
    assert_eq!(baseline_bytes[0], crate::nested::SYNC_FIRST_EVENT + 1);

    let (denied, denied_bytes, calls) = run_immediate_alarm(true);
    assert_eq!(
        alarm_state_and_wait(&denied),
        alarm_state_and_wait(&baseline),
        "Receive denial must not defer or suppress alarm re-arming"
    );
    assert_eq!(
        alarm_state_and_wait(&denied),
        (x11sync::ALARM_STATE_ACTIVE, 15, 10)
    );
    assert!(
        denied_bytes.is_empty(),
        "the denied ChangeAlarm gets neither an AlarmNotify nor an error"
    );
    assert_eq!(calls, expect_alarm_immediate_row(&denied));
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
