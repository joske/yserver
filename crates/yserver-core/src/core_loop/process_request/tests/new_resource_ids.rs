use super::*;
use crate::{
    backend::PictureHandle,
    nested::SYNC_MAJOR_OPCODE,
    resources::{PictureKind, PictureState, ROOT_VISUAL},
};
use yserver_protocol::x11::{self, xfixes};

const RENDER_MAJOR: u8 = 133;
const BASE: u32 = 0x0040_0000;
const OTHER_ID: u32 = 0x0060_0001;

fn words(xs: &[u32]) -> Vec<u8> {
    xs.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn send(
    state: &mut ServerState,
    backend: &mut RecordingBackend,
    peer: &mut UnixStream,
    seq: u16,
    (opcode, data): (u8, u8),
    body: &[u8],
) -> Vec<u8> {
    let header = RequestHeader {
        opcode,
        data,
        length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
    };
    process_request(
        state,
        backend,
        ClientId(1),
        SequenceNumber(seq),
        header,
        body,
        None,
    )
    .expect("process_request");
    read_all_available(peer)
}

fn id_choice_error(bytes: &[u8], id: u32, major: u8, minor: u8) -> Option<String> {
    if bytes.len() != 32 {
        return Some(format!("expected 32-byte error, got {} bytes", bytes.len()));
    }
    let val = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let got_minor = u16::from_le_bytes(bytes[8..10].try_into().unwrap());
    let expected = (0u8, x11::error::BAD_ID_CHOICE, id, u16::from(minor), major);
    let actual = (bytes[0], bytes[1], val, got_minor, bytes[10]);
    (actual != expected).then(|| format!("expected {expected:?}, got {actual:?}"))
}

fn setup_client_and_counter(id: u32) -> (ServerState, RecordingBackend, UnixStream) {
    let mut state = ServerState::new();
    let mut backend = RecordingBackend::new();
    let mut peer = tight_client(&mut state, 1, BASE);
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            1,
            (XFIXES_MAJOR_OPCODE, 0),
            &words(&[5, 0]),
        ),
        "XFIXES QueryVersion",
    );
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            2,
            (SYNC_MAJOR_OPCODE, x11sync::CREATE_COUNTER),
            &words(&[id, 0, 0]),
        ),
        "SYNC CreateCounter",
    );
    (state, backend, peer)
}

#[test]
fn partial_checks_see_extension_ids() {
    const COUNTER: u32 = BASE + 1;
    const CMAP: u32 = BASE + 2;
    const PIXMAP: u32 = BASE + 3;
    const CURSOR: u32 = BASE + 4;
    const GC: u32 = BASE + 5;
    const PICTURE: u32 = BASE + 6;
    let (mut state, mut backend, mut peer) = setup_client_and_counter(COUNTER);
    backend.picture_client_clip_rects_result = Some(Some(Vec::new()));

    let setup = [
        (
            "CreateColormap",
            (78u8, 0u8),
            words(&[CMAP, ROOT_WINDOW.0, ROOT_VISUAL.0]),
        ),
        (
            "CreatePixmap",
            (53, 24),
            words(&[PIXMAP, ROOT_WINDOW.0, 0x0004_0004]),
        ),
        (
            "CreateCursor",
            (93, 0),
            words(&[CURSOR, PIXMAP, 0, 0, 0, 0, 0]),
        ),
        ("CreateGC", (55, 0), words(&[GC, ROOT_WINDOW.0, 0])),
        (
            "SetClipRectangles",
            (59, 0),
            words(&[GC, 0, 0, 0x0004_0004]),
        ),
    ];
    for (i, (name, ops, body)) in setup.iter().enumerate() {
        let out = send(
            &mut state,
            &mut backend,
            &mut peer,
            3 + i as u16,
            *ops,
            body,
        );
        assert_no_error(&out, name);
    }
    state.resources.create_picture(
        ResourceId(PICTURE),
        PictureState {
            client: ClientId(1),
            host_picture_xid: Some(PictureHandle::from_raw_for_test(0x4413)),
            host_owned_pixmap: None,
            kind: PictureKind::Drawable,
            drawable: Some(ROOT_WINDOW),
            window: None,
        },
    );

    let xf = XFIXES_MAJOR_OPCODE;
    let mut failures = Vec::new();
    for i in 0..9u32 {
        let counter = BASE + 0x10 + i;
        assert_no_error(
            &send(
                &mut state,
                &mut backend,
                &mut peer,
                10 + i as u16 * 2,
                (SYNC_MAJOR_OPCODE, x11sync::CREATE_COUNTER),
                &words(&[counter, 0, 0]),
            ),
            "SYNC CreateCounter",
        );
        let (name, (major, minor), body) = match i {
            0 => (
                "CreateColormap",
                (78u8, 0u8),
                words(&[counter, ROOT_WINDOW.0, ROOT_VISUAL.0]),
            ),
            1 => ("CopyColormapAndFree", (80, 0), words(&[counter, CMAP])),
            2 => (
                "CreateCursor",
                (93, 0),
                words(&[counter, PIXMAP, 0, 0, 0, 0, 0]),
            ),
            3 => (
                "CreateAnimCursor",
                (RENDER_MAJOR, 31),
                words(&[counter, CURSOR, 100]),
            ),
            4 => (
                "CreateRegion",
                (xf, xfixes::CREATE_REGION),
                words(&[counter, 0, 0x0001_0001]),
            ),
            5 => (
                "CreateRegionFromBitmap",
                (xf, xfixes::CREATE_REGION_FROM_BITMAP),
                words(&[counter, PIXMAP]),
            ),
            6 => (
                "CreateRegionFromGC",
                (xf, xfixes::CREATE_REGION_FROM_GC),
                words(&[counter, GC]),
            ),
            7 => (
                "CreateRegionFromWindow",
                (xf, xfixes::CREATE_REGION_FROM_WINDOW),
                words(&[counter, ROOT_WINDOW.0, 0]),
            ),
            _ => (
                "CreateRegionFromPicture",
                (xf, xfixes::CREATE_REGION_FROM_PICTURE),
                words(&[counter, PICTURE]),
            ),
        };
        let out = send(
            &mut state,
            &mut backend,
            &mut peer,
            11 + i as u16 * 2,
            (major, minor),
            &body,
        );
        let counter_kept = state.sync_counters.contains_key(&counter);
        let created = state.resources.xid_in_use(ResourceId(counter))
            || state.xfixes_regions.contains_key(&counter);
        if let Some(err) = id_choice_error(&out, counter, major, minor) {
            failures.push(format!(
                "{name}: {err} (counter_kept={counter_kept}, created={created})"
            ));
        } else if !counter_kept || created {
            failures.push(format!(
                "{name}: counter_kept={counter_kept}, created={created}"
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn barrier_id_is_checked_first() {
    const OCCUPIED: u32 = BASE + 1;
    let (mut state, mut backend, mut peer) = setup_client_and_counter(OCCUPIED);
    let mut failures = Vec::new();
    for (i, bid) in [OCCUPIED, OTHER_ID].into_iter().enumerate() {
        let mut body = words(&[bid, ROOT_WINDOW.0]);
        for v in [0i16, 0, 50, 80] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        body.extend_from_slice(&[0u8; 8]);
        let ops = (XFIXES_MAJOR_OPCODE, xfixes::CREATE_POINTER_BARRIER);
        let out = send(
            &mut state,
            &mut backend,
            &mut peer,
            10 + i as u16,
            ops,
            &body,
        );
        if let Some(err) = id_choice_error(&out, bid, ops.0, ops.1) {
            failures.push(format!("0x{bid:08x}: {err}"));
        } else if state.pointer_barriers.contains_key(&bid) {
            failures.push(format!("0x{bid:08x}: barrier inserted"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
