//! Receive checks for selected-extension notifications covered by PR 4d.

use super::{
    access_notify_support::{
        DENY, ExpectedReceive, NOTIFY_RECEIVER_ALLOWED as ALLOWED,
        NOTIFY_RECEIVER_DENIED as DENIED, NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row,
        Streams, by_client, check_row, create_notify_window, dec32, event_frame_matches,
        expected_receive, receive_trace, request_opcodes, split_frames,
    },
    access_resources::words,
    access_saver::{select_input_body as saver_select_input_body, set_attributes_body},
    extensions::RecordedExtensionCheck,
};
use crate::{
    access::{Decision, EventDescription, EventSubject},
    backend::recording::{RecordedCall, RecordingBackend},
    resources::{ROOT_WINDOW, SERVER_OWNER},
    rootless::{self, CoordinatePolicy, SelectionEvent},
    server::{DamageObject, ScreenSaverActive, XFixesRegion},
};
use std::sync::{Arc, Mutex};
use yserver_protocol::x11::{
    AtomId, ClientByteOrder, ClientId, ResourceId, damage as x11damage, dpms as x11dpms,
    screensaver as x11ss, shape as x11shape, sync as x11sync, xfixes as x11xfixes,
    xfixes::RegionRect,
};

const SHAPE_WINDOW: ResourceId = ResourceId(0x0051_0021);
const CURSOR_DENIED_FIRST: ResourceId = ResourceId(0x0051_0101);
const CURSOR_DENIED_SECOND: ResourceId = ResourceId(0x0051_0102);
const CURSOR_ALLOWED: ResourceId = ResourceId(0x0051_0103);
const SELECTION: AtomId = AtomId(0x0051_0201);
const SELECTION_OWNER: ResourceId = ResourceId(0x0051_0202);
const SELECTION_OLD_OWNER: ResourceId = ResourceId(0x0051_0203);
const SELECTION_DENIED: ResourceId = ResourceId(0x0051_0204);
const SELECTION_DENIED_SECOND: ResourceId = ResourceId(0x0051_02f0);
const SELECTION_ALLOWED: ResourceId = ResourceId(0x0051_0205);
const DESTROY_OWNER: ResourceId = ResourceId(0x0051_0301);
const DESTROY_DENIED: ResourceId = ResourceId(0x0051_0302);
const DESTROY_ALLOWED: ResourceId = ResourceId(0x0051_0303);
const CLOSE_OWNER: ResourceId = ResourceId(0x0051_0401);
const CLOSE_SENDER: ResourceId = ResourceId(0x0051_0402);
const CLOSE_DENIED: ResourceId = ResourceId(0x0051_0403);
const CLOSE_ALLOWED: ResourceId = ResourceId(0x0051_0404);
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
const SELECTION_DESTROY_MASK: u32 = x11xfixes::SELECTION_MASK_WINDOW_DESTROY;
const SELECTION_SET_OWNER_MASK: u32 = x11xfixes::SELECTION_MASK_SET_OWNER;
const SELECTION_CLOSE_MASK: u32 = x11xfixes::SELECTION_MASK_CLIENT_CLOSE;

const SHAPE_EVENT: EventDescription = EventDescription::extension(
    crate::nested::SHAPE_FIRST_EVENT,
    crate::nested::SHAPE_MAJOR_OPCODE,
    0,
);
const CURSOR_EVENT: EventDescription = EventDescription::extension(
    crate::nested::XFIXES_FIRST_EVENT + 1,
    crate::nested::XFIXES_MAJOR_OPCODE,
    1,
);
const SELECTION_EVENT: EventDescription = EventDescription::extension(
    crate::nested::XFIXES_FIRST_EVENT,
    crate::nested::XFIXES_MAJOR_OPCODE,
    0,
);
const ALARM_EVENT: EventDescription = EventDescription::extension(
    crate::nested::SYNC_FIRST_EVENT + 1,
    crate::nested::SYNC_MAJOR_OPCODE,
    1,
);
const SAVER_EVENT: EventDescription = EventDescription::extension(
    crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
    crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
    0,
);
const DPMS_EVENT: EventDescription =
    EventDescription::extension(35, crate::nested::DPMS_MAJOR_OPCODE, 0);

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
        extents: None,
        pending_notify_fired,
        last_reported_geometry: None,
        list_pos,
        created: list_pos,
    }
}

fn damage_rect(x: i16, y: i16, width: u16, height: u16) -> RegionRect {
    RegionRect {
        x,
        y,
        width,
        height,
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
    f.dispatch(SENDER, sequence, 1, 0, &body);
}

fn setup_split_clip_damage(f: &mut NotifyFixture) {
    for (sequence, window, x, y, width, height, background) in [
        (1, DAMAGE_PARENT, 50, 50, 400, 300, None),
        (2, DAMAGE_WINDOW, 20, 20, 200, 150, Some(0x0040_4040)),
        (3, DAMAGE_OCCLUDER, 120, 95, 150, 100, Some(0x0000_ff00)),
    ] {
        let parent = if window == DAMAGE_PARENT {
            ROOT_WINDOW
        } else {
            DAMAGE_PARENT
        };
        create_clear_area_window(f, sequence, window, parent, x, y, width, height, background);
    }
    for (sequence, opcode) in [(4, 9), (5, 8)] {
        f.dispatch(SENDER, sequence, opcode, 0, &DAMAGE_PARENT.0.to_le_bytes());
    }
    assert_eq!(
        crate::core_loop::clip_list::clip_list(&f.state, DAMAGE_WINDOW).len(),
        2,
        "the later sibling splits the ClearArea clip list"
    );

    for (id, owner, list_pos) in [
        (DAMAGE_DENIED_FIRST, DENIED, 3),
        (DAMAGE_ALLOWED_FIRST, ALLOWED, 2),
        (DAMAGE_ALLOWED_SECOND, ALLOWED, 1),
    ] {
        f.state.damage_objects.insert(
            id,
            damage_object(
                owner,
                DAMAGE_WINDOW,
                x11damage::report_level::DELTA_RECTANGLES,
                Vec::new(),
                false,
                list_pos,
            ),
        );
    }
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
    f.dispatch(SENDER, 61, 61, 0, &body);
    let sender_bytes = f.drain(SENDER);
    let denied_bytes = f.drain(DENIED);
    let allowed_bytes = f.drain(ALLOWED);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace("DamageNotify ClearArea", "policy", &calls.lock().unwrap())
    });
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

// Rows cannot represent one Receive decision covering multiple report frames
// and the state advance from the same request.
// Mutation: split a Damage report across Receive calls, memoize by (owner, drawable),
// gate the flush latch on an allowed copy, change ClearArea state or report IDs, clear
// MORE_FLAG, emit an issuer error, use the alias pixmap as the subject, or check a gone
// owner; the matching projection fails.
#[test]
fn d1_delta_report_is_one_decision() {
    let plain = run_split_clip_clear(None, false);
    let allow = run_split_clip_clear(Some(&[]), false);
    assert_eq!(allow.denied_bytes, plain.denied_bytes);
    assert_eq!(allow.allowed_bytes, plain.allowed_bytes);
    assert_eq!(allow.damage_state, plain.damage_state);
    assert_eq!(allow.flush_pending, plain.flush_pending);

    let ids_and_more = |frames: &[Vec<u8>]| {
        frames
            .iter()
            .map(|frame| {
                (
                    dec32(&frame[8..12], ClientByteOrder::LittleEndian),
                    frame[1] & x11damage::MORE_FLAG != 0,
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        (
            ids_and_more(&plain.denied_frames),
            ids_and_more(&plain.allowed_frames)
        ),
        (
            vec![(DAMAGE_DENIED_FIRST, true), (DAMAGE_DENIED_FIRST, false)],
            vec![
                (DAMAGE_ALLOWED_FIRST, true),
                (DAMAGE_ALLOWED_FIRST, false),
                (DAMAGE_ALLOWED_SECOND, true),
                (DAMAGE_ALLOWED_SECOND, false),
            ]
        ),
        "wire order keeps both Damage IDs and each report's MORE_FLAG"
    );

    let expected_rects = vec![damage_rect(0, 0, 200, 75), damage_rect(0, 75, 100, 75)];
    let geometry = Some(x11damage::Rectangle {
        x: 70,
        y: 70,
        width: 200,
        height: 150,
    });
    assert_eq!(
        plain.damage_state,
        [
            DAMAGE_DENIED_FIRST,
            DAMAGE_ALLOWED_FIRST,
            DAMAGE_ALLOWED_SECOND
        ]
        .into_iter()
        .map(|id| (id, expected_rects.clone(), true, geometry))
        .collect::<Vec<_>>(),
        "ClearArea advances every Damage report state"
    );
    assert!(plain.flush_pending);

    let denied_both = run_split_clip_clear(Some(&[DENIED, ALLOWED]), false);
    assert!(denied_both.denied_bytes.is_empty());
    assert!(denied_both.allowed_bytes.is_empty());
    assert_eq!(
        denied_both.flush_pending, plain.flush_pending,
        "all-denied reports still schedule the compositor flush"
    );
    assert_eq!(denied_both.damage_state, plain.damage_state);
    let report = |client| ExpectedReceive {
        client,
        request: request_opcodes(61, 0),
        subject: EventSubject::Drawable(DAMAGE_WINDOW),
        events: vec![damage_description(); 2],
    };
    let expected = [DENIED, ALLOWED, ALLOWED].map(report);
    assert_eq!(by_client(&denied_both.trace), by_client(&expected));
    assert!(
        denied_both.sender_bytes.is_empty(),
        "denial sends no X error"
    );

    let gone = run_split_clip_clear(Some(&[]), true);
    assert!(gone.denied_bytes.is_empty());
    assert_eq!(gone.allowed_bytes, plain.allowed_bytes);
    assert_eq!(gone.trace, [ALLOWED, ALLOWED].map(report));

    let mut alias = NotifyFixture::new();
    create_notify_window(&mut alias, SENDER, ALIAS_WINDOW, 48, 48);
    let _ = alias.state.resources.map_window(ALIAS_WINDOW);
    alias
        .state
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
    alias.state.damage_objects.insert(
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
    let alias_calls = alias.install_policy(|_, _| Decision::Allow);
    let _ = crate::core_loop::damage_fanout::accumulate_damage_full_to_state(
        &mut alias.state,
        ALIAS_WINDOW,
    );
    let alias_trace = receive_trace("DamageNotify alias", "policy", &alias_calls.lock().unwrap());
    let alias_bytes = alias.drain(DENIED);
    let alias_frames = damage_frames(&alias, DENIED, &alias_bytes);
    assert_eq!(
        (
            alias_trace,
            dec32(&alias_frames[0][4..8], ClientByteOrder::LittleEndian)
        ),
        (
            vec![expected_receive(
                DENIED,
                None,
                EventSubject::Drawable(ALIAS_WINDOW),
                damage_description(),
            )],
            ALIAS_WINDOW.0,
        ),
        "A19 alias Receive subject and event drawable use the window XID"
    );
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
    create_notify_window(&mut f, DENIED, SUBTRACT_WINDOW, 48, 48);
    let _ = f.state.resources.map_window(SUBTRACT_WINDOW);
    let old_rects = vec![damage_rect(0, 0, 10, 10), damage_rect(20, 0, 10, 10)];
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
    let repair = damage_rect(0, 0, 5, 10);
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
    f.dispatch(
        DENIED,
        143,
        crate::nested::DAMAGE_MAJOR_OPCODE,
        x11damage::SUBTRACT,
        &body,
    );

    let bytes = f.drain(DENIED);
    let frames = damage_frames(&f, DENIED, &bytes);
    let damage = &f.state.damage_objects[&SUBTRACT_DAMAGE];
    let parts = f.state.xfixes_regions[&SUBTRACT_PARTS].rects();
    let backend_calls = f.backend.calls();
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace("DamageNotify Subtract", "policy", &calls.lock().unwrap())
    });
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

// Mutation: split the Subtract rereport decision, drop rereport delivery, append an
// issuer error or a non-DAMAGE frame, or clear its MORE_FLAG; the stream and trace fail.
#[test]
fn d2_subtract_rereport_is_one_decision() {
    let plain = run_subtract_rereport(None);
    let allow = run_subtract_rereport(Some(&[]));
    let denied = run_subtract_rereport(Some(&[DENIED]));
    assert_eq!(
        plain
            .frames
            .iter()
            .map(|frame| frame[1] & x11damage::MORE_FLAG != 0)
            .collect::<Vec<_>>(),
        [true, false],
        "Subtract's two-frame report retains MORE_FLAG only on its first frame"
    );
    assert_eq!(
        plain.bytes,
        plain.frames.concat(),
        "stream contains only DAMAGE frames"
    );
    assert_eq!(
        allow.bytes, plain.bytes,
        "allow-all preserves the complete stream"
    );
    assert!(
        denied.bytes.is_empty(),
        "denial emits neither events nor errors"
    );

    assert_eq!(
        (
            denied.damage_rects.as_slice(),
            denied.parts.as_slice(),
            denied.pending_notify_fired,
            denied.last_reported_geometry,
            denied.backend_calls.as_slice(),
        ),
        (
            plain.damage_rects.as_slice(),
            plain.parts.as_slice(),
            plain.pending_notify_fired,
            plain.last_reported_geometry,
            plain.backend_calls.as_slice(),
        )
    );

    let expected = ExpectedReceive {
        client: DENIED,
        request: request_opcodes(crate::nested::DAMAGE_MAJOR_OPCODE, x11damage::SUBTRACT),
        subject: EventSubject::Drawable(SUBTRACT_WINDOW),
        events: vec![damage_description(); 2],
    };
    assert_eq!(denied.trace.as_slice(), std::slice::from_ref(&expected));
}

fn ensure_xfixes_version(f: &mut NotifyFixture, client: ClientId) {
    if f.state.xfixes_client_major.contains_key(&client.0) {
        return;
    }
    let body = [5_u32.to_le_bytes(), 0_u32.to_le_bytes()].concat();
    f.dispatch(
        client,
        0,
        crate::nested::XFIXES_MAJOR_OPCODE,
        x11xfixes::QUERY_VERSION,
        &body,
    );
    let reply = f.drain(client);
    assert_eq!(reply.first(), Some(&1), "XFIXES QueryVersion reply");
}

fn select_cursor(f: &mut NotifyFixture, client: ClientId, window: ResourceId, sequence: u16) {
    ensure_xfixes_version(f, client);
    let mut body = window.0.to_le_bytes().to_vec();
    body.extend_from_slice(&x11xfixes::DISPLAY_CURSOR_NOTIFY_MASK.to_le_bytes());
    f.dispatch(
        client,
        sequence,
        crate::nested::XFIXES_MAJOR_OPCODE,
        x11xfixes::SELECT_CURSOR_INPUT,
        &body,
    );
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
    f.dispatch(
        client,
        sequence,
        crate::nested::XFIXES_MAJOR_OPCODE,
        x11xfixes::SELECT_SELECTION_INPUT,
        &body,
    );
    let _ = f.drain(client);
}

fn setup_xfixes_selection(
    f: &mut NotifyFixture,
    owner_client: ClientId,
    owner_window: ResourceId,
    subscriptions: &[(ClientId, ResourceId, u32, u16)],
) {
    assert!(
        f.state
            .atoms
            .intern_at(SELECTION, "ACCESS_EXT_NOTIFY_SELECTION")
    );
    create_notify_window(f, owner_client, owner_window, 48, 48);
    f.state.selections.insert(
        SELECTION,
        crate::server::SelectionOwner {
            window: owner_window,
            last_time_changed: 0,
            client: Some(owner_client),
        },
    );
    for &(client, window, mask, sequence) in subscriptions {
        create_notify_window(f, client, window, 48, 48);
        select_selection(f, client, window, SELECTION, mask, sequence);
    }
}

fn set_selection_owner(f: &mut NotifyFixture, window: ResourceId, sequence: u16) {
    let mut body = window.0.to_le_bytes().to_vec();
    body.extend_from_slice(&SELECTION.0.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes());
    f.dispatch(SENDER, sequence, 22, 0, &body);
}

fn xfixes_selection_description() -> EventDescription {
    EventDescription::extension(
        crate::nested::XFIXES_FIRST_EVENT,
        crate::nested::XFIXES_MAJOR_OPCODE,
        0,
    )
}

/// Select ShapeNotify on `window` for both receivers through SHAPE dispatch.
fn select_shape(f: &mut NotifyFixture, window: ResourceId) {
    for (index, client) in [DENIED, ALLOWED].into_iter().enumerate() {
        let mut body = window.0.to_le_bytes().to_vec();
        body.extend_from_slice(&[1, 0, 0, 0]);
        f.dispatch(
            client,
            u16::try_from(index + 1).unwrap(),
            crate::nested::SHAPE_MAJOR_OPCODE,
            x11shape::SELECT_INPUT,
            &body,
        );
    }
}

fn setup(f: &mut NotifyFixture) {
    create_notify_window(f, SENDER, SHAPE_WINDOW, 48, 48);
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
    f.dispatch(
        SENDER,
        7,
        crate::nested::SHAPE_MAJOR_OPCODE,
        x11shape::RECTANGLES,
        &body,
    );
}

fn no_effects(_: &NotifyFixture) -> String {
    String::new()
}

fn setup_cursor_row(f: &mut NotifyFixture) {
    for (client, window) in [
        (DENIED, CURSOR_DENIED_FIRST),
        (DENIED, CURSOR_DENIED_SECOND),
        (ALLOWED, CURSOR_ALLOWED),
    ] {
        create_notify_window(f, client, window, 48, 48);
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

fn setup_selection_destroy_row(f: &mut NotifyFixture) {
    setup_xfixes_selection(
        f,
        SENDER,
        DESTROY_OWNER,
        &[
            (DENIED, DESTROY_DENIED, SELECTION_DESTROY_MASK, 1),
            (ALLOWED, DESTROY_ALLOWED, SELECTION_DESTROY_MASK, 1),
        ],
    );
}

fn drive_selection_destroy_row(f: &mut NotifyFixture) {
    f.dispatch(SENDER, 7, 4, 0, &DESTROY_OWNER.0.to_le_bytes());
}

fn setup_client_close_row(f: &mut NotifyFixture) {
    setup_xfixes_selection(
        f,
        SENDER,
        CLOSE_OWNER,
        &[
            (SENDER, CLOSE_SENDER, SELECTION_CLOSE_MASK, 9),
            (DENIED, CLOSE_DENIED, SELECTION_CLOSE_MASK, 1),
            (ALLOWED, CLOSE_ALLOWED, SELECTION_CLOSE_MASK, 1),
        ],
    );
}

fn drive_client_close_row(f: &mut NotifyFixture) {
    crate::core_loop::process_disconnect::process_disconnect(&mut f.state, &mut f.backend, SENDER);
    assert!(!f.state.clients.contains_key(&SENDER.0));
}

fn setup_alarm_row(
    f: &mut NotifyFixture,
    counter_value: i64,
    trigger_value: u32,
    select_other_client: bool,
) {
    f.dispatch(
        SENDER,
        1,
        crate::nested::SYNC_MAJOR_OPCODE,
        x11sync::CREATE_COUNTER,
        &sync_counter_body(ALARM_COUNTER, counter_value),
    );
    let mask = x11sync::CA_COUNTER
        | x11sync::CA_VALUE_TYPE
        | x11sync::CA_VALUE
        | x11sync::CA_TEST_TYPE
        | x11sync::CA_DELTA
        | x11sync::CA_EVENTS;
    f.dispatch(
        DENIED,
        1,
        crate::nested::SYNC_MAJOR_OPCODE,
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
        f.dispatch(
            ALLOWED,
            1,
            crate::nested::SYNC_MAJOR_OPCODE,
            x11sync::CHANGE_ALARM,
            &sync_alarm_body(ALARM_ID, x11sync::CA_EVENTS, &[1]),
        );
    }
}

#[derive(Clone, Copy)]
enum AlarmTrigger {
    Counter(i64),
    Change(u32),
}

struct AlarmCase {
    name: &'static str,
    counter: i64,
    alarm_value: u32,
    select_other: bool,
    trigger: AlarmTrigger,
    recipients: &'static [ClientId],
}

const ALARM_ROWS: &[AlarmCase] = &[
    AlarmCase {
        name: "A1 AlarmNotify on counter crossing",
        counter: 0,
        alarm_value: 10,
        select_other: true,
        trigger: AlarmTrigger::Counter(10),
        recipients: &[DENIED, ALLOWED],
    },
    AlarmCase {
        name: "A2 AlarmNotify immediate on ChangeAlarm",
        counter: 10,
        alarm_value: 100,
        select_other: false,
        trigger: AlarmTrigger::Change(10),
        recipients: &[DENIED],
    },
];

fn drive_alarm_row(f: &mut NotifyFixture, case: &AlarmCase) {
    let (client, minor, body) = match case.trigger {
        AlarmTrigger::Counter(value) => (
            SENDER,
            x11sync::SET_COUNTER,
            sync_counter_body(ALARM_COUNTER, value),
        ),
        AlarmTrigger::Change(value) => (
            DENIED,
            x11sync::CHANGE_ALARM,
            sync_alarm_body(ALARM_ID, x11sync::CA_VALUE, &[0, value]),
        ),
    };
    f.dispatch(client, 2, crate::nested::SYNC_MAJOR_OPCODE, minor, &body);
}

fn run_alarm_row(case: &AlarmCase, policy: Option<bool>) -> (Streams, Vec<ExpectedReceive>, i64) {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    setup_alarm_row(&mut f, case.counter, case.alarm_value, case.select_other);
    for client in [SENDER, DENIED, ALLOWED] {
        f.drain(client);
    }
    let calls = policy.map(|deny| {
        f.install_policy(move |_, call| {
            if deny
                && call.hook == super::extensions::ExtensionHook::Receive
                && call.client == DENIED
            {
                DENY
            } else {
                Decision::Allow
            }
        })
    });
    drive_alarm_row(&mut f, case);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace(case.name, "policy", &calls.lock().unwrap())
    });
    let wait_value = f.state.sync_alarms[&ALARM_ID.0].wait_value;
    let streams = [SENDER, DENIED, ALLOWED]
        .into_iter()
        .map(|client| (client, f.drain(client)))
        .collect();
    (streams, trace, wait_value)
}

// Mutations: A20 changes AlarmNotify's Global subject; A21 rearms ChangeAlarm only after an
// allowed copy, which changes the denied A2 wait value.
#[test]
fn sync_alarm_notifications_match_receive_checks() {
    for case in ALARM_ROWS {
        let (plain, _, plain_wait) = run_alarm_row(case, None);
        let (allow, _, _) = run_alarm_row(case, Some(false));
        let (denied, denied_trace, denied_wait) = run_alarm_row(case, Some(true));
        assert_eq!(allow, plain, "{} allow-all byte parity", case.name);
        let expected: Vec<_> = case
            .recipients
            .iter()
            .map(|client| {
                expected_receive(
                    *client,
                    Some(crate::access::RequestOpcodes {
                        major: crate::nested::SYNC_MAJOR_OPCODE,
                        minor: match case.trigger {
                            AlarmTrigger::Counter(_) => x11sync::SET_COUNTER,
                            AlarmTrigger::Change(_) => x11sync::CHANGE_ALARM,
                        },
                    }),
                    EventSubject::Global,
                    ALARM_EVENT,
                )
            })
            .collect();
        assert_eq!(
            denied_trace, expected,
            "{} denial preserves Receive trace",
            case.name
        );
        assert!(
            denied
                .iter()
                .find(|(client, _)| *client == DENIED)
                .unwrap()
                .1
                .is_empty(),
            "{} denied event",
            case.name
        );
        if matches!(case.trigger, AlarmTrigger::Change(_)) {
            assert_eq!(denied_wait, plain_wait, "A2 ChangeAlarm wait state");
        }
    }
}

fn select_saver_notify_inputs(f: &mut NotifyFixture, sequence_offset: u16) {
    for (sequence, client) in [(2, DENIED), (3, ALLOWED)] {
        f.dispatch(
            client,
            sequence + sequence_offset,
            crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
            x11ss::SELECT_INPUT,
            &saver_select_input_body(ROOT_WINDOW),
        );
    }
}

fn setup_saver_notify_row(f: &mut NotifyFixture) {
    f.dispatch(
        SENDER,
        1,
        crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
        x11ss::SET_ATTRIBUTES,
        &set_attributes_body(ROOT_WINDOW, 0, &[]),
    );
    select_saver_notify_inputs(f, 0);
}

fn drive_saver_notify_row(f: &mut NotifyFixture) {
    f.dispatch(SENDER, 4, 115, 1, &[]);
}

fn effects_saver_state(f: &NotifyFixture) -> String {
    let mut saver_selected: Vec<_> = f
        .state
        .screensaver
        .selected_by
        .iter()
        .map(|(client, mask)| (*client, *mask))
        .collect();
    saver_selected.sort_by_key(|(client, _)| client.0);
    format!("{saver_selected:?}")
}

fn setup_dpms_notify_row(f: &mut NotifyFixture) {
    f.dispatch(
        SENDER,
        1,
        crate::nested::DPMS_MAJOR_OPCODE,
        x11dpms::ENABLE,
        &[],
    );
    for (sequence, client) in [(2, DENIED), (3, ALLOWED)] {
        f.dispatch(
            client,
            sequence,
            crate::nested::DPMS_MAJOR_OPCODE,
            x11dpms::SELECT_INPUT,
            &words(&[x11dpms::DPMS_INFO_NOTIFY_MASK]),
        );
    }
    select_saver_notify_inputs(f, 2);
}

fn drive_dpms_notify_row(f: &mut NotifyFixture) {
    f.dispatch(
        SENDER,
        6,
        crate::nested::DPMS_MAJOR_OPCODE,
        x11dpms::FORCE_LEVEL,
        &words(&[u32::from(x11dpms::DPMS_MODE_OFF)]),
    );
}

// The row runner cannot sample a due cycle across loop tails.
// Mutation: reschedule only after an allowed copy; the deadline bracket fails.
#[test]
fn v2_cycle_reschedules_when_every_copy_is_denied() {
    let cycle = std::time::Duration::from_millis(u64::from(SAVER_CYCLE_MS));
    let mut f = NotifyFixture::new();
    f.state.screensaver.active = ScreenSaverActive::On;
    f.state.screensaver.interval_ms = SAVER_CYCLE_MS;
    f.state.screensaver.next_cycle =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    f.dispatch(
        DENIED,
        1,
        crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
        x11ss::SELECT_INPUT,
        &words(&[ROOT_WINDOW.0, x11ss::SCREEN_SAVER_CYCLE_MASK]),
    );
    let calls = f.install_policy(|_, call| {
        if call.hook == super::extensions::ExtensionHook::Receive && call.client == DENIED {
            DENY
        } else {
            Decision::Allow
        }
    });

    let before = std::time::Instant::now();
    crate::core_loop::run::evaluate_screen_saver_post_poll(&mut f.state, &mut f.backend);
    let after = std::time::Instant::now();
    let next_cycle = f
        .state
        .screensaver
        .next_cycle
        .expect("cycle evaluator reschedules the next deadline");
    let bytes = f.drain(DENIED);
    let trace = receive_trace("V2 saver Cycle", "deny", &calls.lock().unwrap());
    assert!(
        next_cycle >= before + cycle && next_cycle <= after + cycle,
        "cycle deadline must be based on this evaluator run: {next_cycle:?} not in [{:?}, {:?}]",
        before + cycle,
        after + cycle,
    );
    assert!(bytes.is_empty(), "denied Cycle copy must not be delivered");
    assert_eq!(
        trace,
        [expected_receive(
            DENIED,
            None,
            EventSubject::Window(ROOT_WINDOW),
            EventDescription::extension(
                crate::nested::MIT_SCREEN_SAVER_FIRST_EVENT,
                crate::nested::MIT_SCREEN_SAVER_MAJOR_OPCODE,
                0,
            ),
        )]
    );
}

macro_rules! notify_row {
    ($name:expr, $setup:expr, $drive:expr, $order:expr, $effects:expr; $(($client:expr, $request:expr, $subject:expr, $event:expr)),+ $(,)?) => {
        Row {
            name: $name,
            setup: $setup,
            drive: $drive,
            expect: |_| vec![$(expected_receive($client, $request, $subject, $event)),+],
            order: $order,
            describe: |_, order, frame| {
                [$($event),+]
                    .into_iter()
                    .find(|event| event_frame_matches(frame, order, *event))
            },
            fields: |_, _| Vec::new(),
            effects: $effects,
        }
    };
}

const ROWS: &[Row] = &[
    // A01/A02: wrong Shape subject or ignored denial changes trace or bytes.
    notify_row!(
        "S1 ShapeNotify from ShapeRectangles", setup, drive, Order::PerClient, no_effects;
        (DENIED, request_opcodes(crate::nested::SHAPE_MAJOR_OPCODE, x11shape::RECTANGLES), EventSubject::Window(SHAPE_WINDOW), SHAPE_EVENT),
        (ALLOWED, request_opcodes(crate::nested::SHAPE_MAJOR_OPCODE, x11shape::RECTANGLES), EventSubject::Window(SHAPE_WINDOW), SHAPE_EVENT),
    ),
    // A04 reuses DENIED's first cursor verdict for its second subscribed window.
    notify_row!(
        "X1 DisplayCursorNotify after iteration tail", setup_cursor_row, drive_cursor_row, Order::PerClient, no_effects;
        (DENIED, None, EventSubject::Window(CURSOR_DENIED_FIRST), CURSOR_EVENT),
        (DENIED, None, EventSubject::Window(CURSOR_DENIED_SECOND), CURSOR_EVENT),
        (ALLOWED, None, EventSubject::Window(CURSOR_ALLOWED), CURSOR_EVENT),
    ),
    // A06: WindowDestroy uses each subscriber window as its subject.
    notify_row!(
        "X3 XFIXES SelectionNotify WindowDestroy", setup_selection_destroy_row, drive_selection_destroy_row, Order::PerClient, no_effects;
        (DENIED, request_opcodes(4, 0), EventSubject::Window(DESTROY_DENIED), SELECTION_EVENT),
        (ALLOWED, request_opcodes(4, 0), EventSubject::Window(DESTROY_ALLOWED), SELECTION_EVENT),
    ),
    // Mutation A25 unsubscribes the ScreenSaver selector on Receive denial; selected_by must persist.
    notify_row!(
        "V1 ScreenSaverNotify from ForceScreenSaver(Activate)", setup_saver_notify_row, drive_saver_notify_row, Order::PerClient, effects_saver_state;
        (DENIED, request_opcodes(115, 0), EventSubject::Window(ROOT_WINDOW), SAVER_EVENT),
        (ALLOWED, request_opcodes(115, 0), EventSubject::Window(ROOT_WINDOW), SAVER_EVENT),
    ),
    // Mutation A27 emits DPMSInfoNotify before ScreenSaverNotify; the per-client trace order fails.
    notify_row!(
        "V3 DPMSInfoNotify from DPMSForceLevel", setup_dpms_notify_row, drive_dpms_notify_row, Order::PerClient, no_effects;
        (DENIED, request_opcodes(134, x11dpms::FORCE_LEVEL), EventSubject::Window(ROOT_WINDOW), SAVER_EVENT),
        (DENIED, request_opcodes(134, x11dpms::FORCE_LEVEL), EventSubject::Global, DPMS_EVENT),
        (ALLOWED, request_opcodes(134, x11dpms::FORCE_LEVEL), EventSubject::Window(ROOT_WINDOW), SAVER_EVENT),
        (ALLOWED, request_opcodes(134, x11dpms::FORCE_LEVEL), EventSubject::Global, DPMS_EVENT),
    ),
];

#[test]
fn selected_extension_notifications_match_receive_checks() {
    for row in ROWS {
        check_row(row);
    }
}

// A28 retains an all-denied cursor report for tail two.
#[test]
fn x1_cursor_report_consumed_when_every_copy_is_denied() {
    let mut f = NotifyFixture::new();
    setup_cursor_row(&mut f);
    let calls = f.install_policy(|_, call| {
        if call.hook == super::extensions::ExtensionHook::Receive {
            DENY
        } else {
            Decision::Allow
        }
    });
    drive_cursor_row(&mut f);
    let expected = [
        (DENIED, CURSOR_DENIED_FIRST),
        (DENIED, CURSOR_DENIED_SECOND),
        (ALLOWED, CURSOR_ALLOWED),
    ]
    .map(|(client, window)| {
        expected_receive(client, None, EventSubject::Window(window), CURSOR_EVENT)
    });
    let first_tail = receive_trace("cursor report", "first tail", &calls.lock().unwrap());
    assert_eq!(
        by_client(&first_tail),
        by_client(&expected),
        "one Receive per window"
    );

    crate::core_loop::run::run_iteration_tail(&mut f.state, &mut f.backend);
    let streams = [DENIED, ALLOWED].map(|client| f.drain(client));
    assert!(
        streams.iter().all(Vec::is_empty),
        "all denied cursor copies stay absent"
    );
    let second_tail = receive_trace("cursor report", "second tail", &calls.lock().unwrap());
    assert_eq!(
        second_tail.len(),
        first_tail.len(),
        "second tail does not retry an all-denied cursor report"
    );
    assert!(f.backend.displayed_cursor_change.is_none());
}

fn run_rootless_owner_change(
    policy: Option<bool>,
) -> (Vec<u8>, Vec<u8>, Vec<SelectionEvent>, Vec<ExpectedReceive>) {
    let mut f = NotifyFixture::new();
    f.backend = RecordingBackend::new().with_redirect_activation();
    rootless::enable(&mut f.state, &mut f.backend, CoordinatePolicy::Opaque)
        .expect("enable the real socketless rootless selection bridge");
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    setup_xfixes_selection(
        &mut f,
        DENIED,
        SELECTION_OLD_OWNER,
        &[
            (DENIED, SELECTION_DENIED, SELECTION_SET_OWNER_MASK, 1),
            (DENIED, SELECTION_DENIED_SECOND, SELECTION_SET_OWNER_MASK, 2),
            (ALLOWED, SELECTION_ALLOWED, SELECTION_SET_OWNER_MASK, 1),
        ],
    );
    create_notify_window(&mut f, SENDER, SELECTION_OWNER, 48, 48);
    rootless::selection::watch_selection(&mut f.state, SELECTION, true)
        .expect("watch the selection as the rootless host");
    let calls = policy.map(|deny_bridge| {
        f.install_policy(move |_, call| {
            if deny_bridge
                && call.hook == super::extensions::ExtensionHook::Receive
                && ((call.client == SERVER_OWNER && call.receive == Some(EventSubject::Global))
                    || (call.client == DENIED
                        && call.receive == Some(EventSubject::Window(SELECTION_DENIED))))
            {
                DENY
            } else {
                Decision::Allow
            }
        })
    });

    set_selection_owner(&mut f, SELECTION_OWNER, 12);
    let denied_copy = f.drain(DENIED);
    let allowed_copy = f.drain(ALLOWED);
    let queued = rootless::selection::take_selection_events(&mut f.state);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace("rootless owner update", "policy", &calls.lock().unwrap())
    });
    (denied_copy, allowed_copy, queued, trace)
}

// Mutations: use the owner window as the SetOwner subject, reuse one per-client
// verdict across windows, queue the bridge event before SERVER_OWNER Receive, or
// skip the SERVER_OWNER check; the keyed trace, surviving window, or empty queue fails.
#[test]
fn x2_bridge_owner_change_checked_before_queue() {
    let (baseline_denied, baseline_allowed, _, _) = run_rootless_owner_change(None);
    let (allow_denied, allow_allowed, _, _) = run_rootless_owner_change(Some(false));
    let by_window = |bytes: &[u8]| {
        split_frames(bytes, ClientByteOrder::LittleEndian)
            .into_iter()
            .map(|frame| {
                let event = frame[0] & 0x7f;
                let offset = if event == crate::nested::XFIXES_FIRST_EVENT {
                    4
                } else {
                    8
                };
                (
                    (
                        event,
                        dec32(&frame[offset..offset + 4], ClientByteOrder::LittleEndian),
                    ),
                    frame.to_vec(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(
        by_window(&allow_denied),
        by_window(&baseline_denied),
        "denied subscriber parity by event window"
    );
    assert_eq!(allow_allowed, baseline_allowed, "allowed subscriber parity");
    let (denied_denied, denied_allowed, denied_events, denied_calls) =
        run_rootless_owner_change(Some(true));
    let denied_frames: Vec<_> = split_frames(&denied_denied, ClientByteOrder::LittleEndian)
        .into_iter()
        .filter(|frame| {
            frame[0] & 0x7f == crate::nested::XFIXES_FIRST_EVENT
                && frame[1] == x11xfixes::SELECTION_NOTIFY_SET_OWNER
        })
        .collect();
    assert_eq!(
        denied_frames.len(),
        1,
        "only one XFIXES SetOwner frame arrives"
    );
    super::access_notify_selection::assert_xfixes_event_matches_expected(
        denied_frames[0],
        (0, 0),
        2,
        SELECTION_DENIED_SECOND,
        SELECTION_OWNER,
        SELECTION,
        0,
    );
    assert_eq!(
        denied_allowed, baseline_allowed,
        "separate allowed subscriber remains unchanged"
    );
    assert!(
        denied_events.is_empty(),
        "denied bridge owner update is not queued"
    );
    let request = request_opcodes(22, 0);
    let selection = |client, window| {
        expected_receive(
            client,
            request,
            EventSubject::Window(window),
            xfixes_selection_description(),
        )
    };
    let expected = [
        expected_receive(
            SERVER_OWNER,
            request,
            EventSubject::Global,
            xfixes_selection_description(),
        ),
        expected_receive(
            DENIED,
            request,
            EventSubject::Window(SELECTION_OLD_OWNER),
            EventDescription::core(29),
        ),
        selection(DENIED, SELECTION_DENIED),
        selection(DENIED, SELECTION_DENIED_SECOND),
        selection(ALLOWED, SELECTION_ALLOWED),
    ]
    .to_vec();
    let by_window = |calls: Vec<ExpectedReceive>| {
        let mut grouped = std::collections::BTreeMap::new();
        for call in calls {
            let window = match &call.subject {
                EventSubject::Window(window) => window.0,
                _ => 0,
            };
            grouped
                .entry((call.client.0, window))
                .or_insert_with(Vec::new)
                .push(call);
        }
        grouped
    };
    assert_eq!(
        by_window(denied_calls),
        by_window(expected),
        "denial preserves per-window SetOwner checks"
    );
}

fn run_client_close(policy: bool) -> (Vec<u8>, Vec<u8>, Vec<ExpectedReceive>, String) {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    setup_client_close_row(&mut f);
    let calls = policy.then(|| {
        f.install_policy(|_, call| {
            if call.hook == super::extensions::ExtensionHook::Receive && call.client == DENIED {
                DENY
            } else {
                Decision::Allow
            }
        })
    });
    drive_client_close_row(&mut f);
    let denied = f.drain(DENIED);
    let allowed = f.drain(ALLOWED);
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace("client close", "policy", &calls.lock().unwrap())
    });
    let mut selection_state = f
        .state
        .xfixes_selection_masks
        .iter()
        .map(|(key, mask)| format!("{key:?}:{mask}"))
        .collect::<Vec<_>>();
    selection_state.sort();
    (
        denied,
        allowed,
        trace,
        format!(
            "{selection_state:?}:{:?}",
            f.state.selections.get(&SELECTION).copied()
        ),
    )
}

// A08 removes the checked fanout's gone-recipient guard; X4's survivor trace fails.
// The existing selection::client_close test pins the cleared `owner.window` field.
// X4-OWNER-DENIAL keeps the owner record under policy; this test's denial equality fails.
#[test]
fn x4_client_close_skips_the_departing_client() {
    let (_, baseline_allowed, _, baseline_selections) = run_client_close(false);
    let (denied_bytes, allowed_bytes, calls, denied_selections) = run_client_close(true);
    let expected = [DENIED, ALLOWED]
        .into_iter()
        .zip([CLOSE_DENIED, CLOSE_ALLOWED])
        .map(|(client, window)| {
            expected_receive(
                client,
                None,
                EventSubject::Window(window),
                xfixes_selection_description(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(by_client(&calls), by_client(&expected));
    assert!(
        denied_bytes.is_empty(),
        "only the denied selector loses its copy"
    );
    assert_eq!(
        allowed_bytes, baseline_allowed,
        "allowed bytes match no-policy"
    );
    assert_eq!(
        denied_selections, baseline_selections,
        "denial preserves XFIXES masks and the selection owner record"
    );
}
