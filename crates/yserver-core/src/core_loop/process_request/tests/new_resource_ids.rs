use super::*;
use crate::{
    access::{AccessMode, DenyError},
    backend::{GlyphSetHandle, PictureHandle, WindowHandle},
    nested::{DRI3_MAJOR_OPCODE, GLX_MAJOR_OPCODE, SYNC_MAJOR_OPCODE},
    resources::{GlyphSetState, PictureKind, PictureState, ROOT_VISUAL},
    server::{CompositeRedirectMode, RedirectRecord},
};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use yserver_protocol::x11::{
    self, composite as x11comp, damage as x11dmg, dri3 as x11dri3, glx as x11glx,
    mit_shm as x11shm, present as x11pres, xfixes,
};

const SHM_MAJOR: u8 = 130;
const RENDER_MAJOR: u8 = 133;
const DAMAGE_MAJOR: u8 = 143;
const COMPOSITE_MAJOR: u8 = 144;
const PRESENT_MAJOR: u8 = 145;
const BASE: u32 = 0x0040_0000;
const OTHER_ID: u32 = 0x0060_0001;

fn words(xs: &[u32]) -> Vec<u8> {
    xs.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn send_fd(
    state: &mut ServerState,
    backend: &mut RecordingBackend,
    peer: &mut UnixStream,
    seq: u16,
    (opcode, data): (u8, u8),
    body: &[u8],
    fd: Option<OwnedFd>,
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
        fd,
    )
    .expect("process_request");
    read_all_available(peer)
}

fn send(
    state: &mut ServerState,
    backend: &mut RecordingBackend,
    peer: &mut UnixStream,
    seq: u16,
    ops: (u8, u8),
    body: &[u8],
) -> Vec<u8> {
    send_fd(state, backend, peer, seq, ops, body, None)
}

fn x_error(bytes: &[u8], code: u8, id: u32, major: u8, minor: u8) -> Option<String> {
    if bytes.len() != 32 {
        return Some(format!("expected 32-byte error, got {} bytes", bytes.len()));
    }
    let val = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let got_minor = u16::from_le_bytes(bytes[8..10].try_into().unwrap());
    let expected = (0u8, code, id, u16::from(minor), major);
    let actual = (bytes[0], bytes[1], val, got_minor, bytes[10]);
    (actual != expected).then(|| format!("expected {expected:?}, got {actual:?}"))
}

fn id_choice_error(bytes: &[u8], id: u32, major: u8, minor: u8) -> Option<String> {
    x_error(bytes, x11::error::BAD_ID_CHOICE, id, major, minor)
}

fn valid_shm_fd() -> OwnedFd {
    let fd = crate::anon_shm::create_anon_shm(c"yserver-id-test").expect("anon shm");
    // SAFETY: `fd` is a live anonymous shm fd.
    assert_eq!(unsafe { libc::ftruncate(fd.as_raw_fd(), 4096) }, 0);
    fd
}

fn other_namespace_occupied(state: &ServerState, id: u32) -> bool {
    state.resources.xid_in_use(ResourceId(id))
        || state.xfixes_regions.contains_key(&id)
        || state.pointer_barriers.contains_key(&id)
        || state.sync_alarms.contains_key(&id)
        || state.sync_fences.contains_key(&id)
        || state.damage_objects.contains_key(&id)
        || state.mit_shm_segments.contains_key(&id)
        || state.glx_contexts.contains_key(&id)
        || state.glx_drawables.contains_key(&id)
        || state.present_event_selections.contains_key(&id)
        || state.record.contains(id)
}

fn setup_mapped_window(state: &mut ServerState, id: u32, redirected: bool) {
    state.resources.create_window(
        ClientId(1),
        CreateWindowRequest {
            depth: 24,
            window: ResourceId(id),
            parent: ROOT_WINDOW,
            width: 32,
            height: 32,
            class: 1,
            visual: ROOT_VISUAL,
            ..Default::default()
        },
    );
    let _ = state.resources.map_window(ResourceId(id));
    if let Some(w) = state.resources.window_mut(ResourceId(id)) {
        w.host_xid = Some(WindowHandle::from_raw_for_test(0x5000 + id));
    }
    if redirected {
        state
            .composite_redirects
            .redirect_window(
                ResourceId(id),
                RedirectRecord {
                    mode: CompositeRedirectMode::Manual,
                    owner: ClientId(1),
                },
            )
            .unwrap();
    }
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

#[test]
fn missing_checks_reject_bad_ids() {
    const OCCUPIED: u32 = BASE + 1;
    const PIXMAP: u32 = BASE + 2;
    const PICTURE: u32 = BASE + 3;
    const GLYPHSET: u32 = BASE + 4;
    const WIN: u32 = BASE + 5;
    let (mut state, mut backend, mut peer) = setup_client_and_counter(OCCUPIED);
    backend = backend.with_composite_support();
    state.sync_counters.get_mut(&OCCUPIED).unwrap().value = 42;
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            3,
            (53, 24),
            &words(&[PIXMAP, ROOT_WINDOW.0, 0x0004_0004]),
        ),
        "CreatePixmap",
    );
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
    state.resources.create_glyphset(
        ResourceId(GLYPHSET),
        GlyphSetState {
            client: ClientId(1),
            host_glyphset_xid: GlyphSetHandle::from_raw_for_test(0x4414),
        },
    );
    setup_mapped_window(&mut state, WIN, true);

    type Row = (&'static str, (u8, u8), fn(u32) -> Vec<u8>, bool);
    let rows: Vec<Row> = vec![
        (
            "SHM Attach",
            (SHM_MAJOR, x11shm::ATTACH),
            |id| words(&[id, u32::MAX, 0]),
            false,
        ),
        (
            "SHM AttachFd",
            (SHM_MAJOR, x11shm::ATTACH_FD),
            |id| words(&[id, 0]),
            true,
        ),
        (
            "SHM CreateSegment",
            (SHM_MAJOR, x11shm::CREATE_SEGMENT),
            |id| words(&[id, 4096, 0]),
            false,
        ),
        (
            "DRI3 PixmapFromBuffer",
            (DRI3_MAJOR_OPCODE, x11dri3::PIXMAP_FROM_BUFFER),
            |id| {
                let mut b = words(&[id, ROOT_WINDOW.0, 16, 0x0002_0002]);
                b.extend_from_slice(&[8, 0, 24, 32]);
                b
            },
            true,
        ),
        (
            "DRI3 PixmapFromBuffers",
            (DRI3_MAJOR_OPCODE, x11dri3::PIXMAP_FROM_BUFFERS),
            |id| {
                let mut b = words(&[id, ROOT_WINDOW.0, 1, 0x0002_0002, 8, 0]);
                b.resize(48, 0);
                b.extend_from_slice(&[24, 32, 0, 0]);
                b.extend_from_slice(&0u64.to_le_bytes());
                b
            },
            true,
        ),
        (
            "DAMAGE Create",
            (DAMAGE_MAJOR, x11dmg::CREATE),
            |id| words(&[id, ROOT_WINDOW.0, 0]),
            false,
        ),
        (
            "SYNC CreateCounter",
            (SYNC_MAJOR_OPCODE, x11sync::CREATE_COUNTER),
            |id| words(&[id, 0, 0]),
            false,
        ),
        (
            "SYNC CreateAlarm",
            (SYNC_MAJOR_OPCODE, x11sync::CREATE_ALARM),
            |id| words(&[id, 0]),
            false,
        ),
        (
            "SYNC CreateFence",
            (SYNC_MAJOR_OPCODE, x11sync::CREATE_FENCE),
            |id| words(&[ROOT_WINDOW.0, id, 0]),
            false,
        ),
        (
            "RENDER CreatePicture",
            (RENDER_MAJOR, 4),
            |id| words(&[id, ROOT_WINDOW.0, 0, 0]),
            false,
        ),
        (
            "RENDER CreateGlyphSet",
            (RENDER_MAJOR, 17),
            |id| words(&[id, 0]),
            false,
        ),
        (
            "RENDER ReferenceGlyphSet",
            (RENDER_MAJOR, 18),
            |id| words(&[id, GLYPHSET]),
            false,
        ),
        (
            "RENDER CreateCursor",
            (RENDER_MAJOR, 27),
            |id| words(&[id, PICTURE, 0]),
            false,
        ),
        (
            "RENDER CreateSolidFill",
            (RENDER_MAJOR, 33),
            |id| words(&[id, 0, 0]),
            false,
        ),
        (
            "RENDER CreateLinearGradient",
            (RENDER_MAJOR, 34),
            |id| words(&[id, 0, 0, 0, 0, 0, 0, 0]),
            false,
        ),
        (
            "RENDER CreateRadialGradient",
            (RENDER_MAJOR, 35),
            |id| words(&[id, 0, 0, 0, 0, 0, 0, 0]),
            false,
        ),
        (
            "RENDER CreateConicalGradient",
            (RENDER_MAJOR, 36),
            |id| words(&[id, 0, 0]),
            false,
        ),
        (
            "GLX CreateContext",
            (GLX_MAJOR_OPCODE, x11glx::CREATE_CONTEXT),
            |id| words(&[id, ROOT_VISUAL.0, 0, 0, 1]),
            false,
        ),
        (
            "GLX CreateNewContext",
            (GLX_MAJOR_OPCODE, x11glx::CREATE_NEW_CONTEXT),
            |id| words(&[id, 1, 0, x11glx::GLX_RGBA_TYPE, 0, 1]),
            false,
        ),
        (
            "GLX CreateContextAttribsARB",
            (GLX_MAJOR_OPCODE, x11glx::CREATE_CONTEXT_ATTRIBS_ARB),
            |id| words(&[id, 1, 0, 0, 1, 0]),
            false,
        ),
        (
            "GLX CreateContextWithConfigSGIX",
            (GLX_MAJOR_OPCODE, x11glx::VENDOR_PRIVATE),
            |id| {
                words(&[
                    x11glx::VENDOR_CODE_CREATE_CONTEXT_WITH_CONFIG_SGIX,
                    0,
                    id,
                    1,
                    0,
                    x11glx::GLX_RGBA_TYPE,
                    0,
                    1,
                ])
            },
            false,
        ),
        (
            "GLX CreateWindow",
            (GLX_MAJOR_OPCODE, x11glx::CREATE_WINDOW),
            |id| words(&[0, 1, ROOT_WINDOW.0, id]),
            false,
        ),
        (
            "GLX CreatePixmap",
            (GLX_MAJOR_OPCODE, x11glx::CREATE_PIXMAP),
            |id| words(&[0, 1, PIXMAP, id]),
            false,
        ),
        (
            "GLX CreateGLXPixmapWithConfigSGIX",
            (GLX_MAJOR_OPCODE, x11glx::VENDOR_PRIVATE),
            |id| {
                words(&[
                    x11glx::VENDOR_CODE_CREATE_GLX_PIXMAP_WITH_CONFIG_SGIX,
                    0,
                    0,
                    1,
                    PIXMAP,
                    id,
                ])
            },
            false,
        ),
        (
            "Composite CreateRegionFromBorderClip",
            (COMPOSITE_MAJOR, x11comp::CREATE_REGION_FROM_BORDER_CLIP),
            |id| words(&[id, ROOT_WINDOW.0]),
            false,
        ),
        (
            "Composite NameWindowPixmap",
            (COMPOSITE_MAJOR, x11comp::NAME_WINDOW_PIXMAP),
            |id| words(&[WIN, id]),
            false,
        ),
        (
            "Present SelectInput",
            (PRESENT_MAJOR, x11pres::SELECT_INPUT),
            |id| words(&[id, ROOT_WINDOW.0, 1]),
            false,
        ),
    ];
    let mut seq = 10u16;
    let mut failures = Vec::new();
    for (name, ops, build, needs_fd) in rows {
        for (label, id, is_occ) in [("other", OTHER_ID, false), ("occupied", OCCUPIED, true)] {
            backend.calls.lock().unwrap().clear();
            let fd = needs_fd.then(valid_shm_fd);
            let out = send_fd(
                &mut state,
                &mut backend,
                &mut peer,
                seq,
                ops,
                &build(id),
                fd,
            );
            seq += 1;
            let counter_kept = state.sync_counters.get(&OCCUPIED).map(|c| c.value) == Some(42);
            let clean = if is_occ {
                !other_namespace_occupied(&state, id)
            } else {
                !state.xid_occupied(id)
            };
            let calls = backend.calls();
            if let Some(err) = id_choice_error(&out, id, ops.0, ops.1) {
                failures.push(format!(
                    "{name} [{label}]: {err} (kept={counter_kept}, clean={clean}, calls={})",
                    calls.len()
                ));
            } else if !counter_kept || !clean || !calls.is_empty() {
                failures.push(format!(
                    "{name} [{label}]: kept={counter_kept}, clean={clean}, calls={calls:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn operand_errors_before_the_id() {
    const UNMAPPED: u32 = BASE + 10;
    const UNREDIRECTED: u32 = BASE + 11;
    let (mut state, mut backend, mut peer) = setup_client_and_counter(BASE + 1);
    state.resources.create_window(
        ClientId(1),
        CreateWindowRequest {
            depth: 24,
            window: ResourceId(UNMAPPED),
            parent: ROOT_WINDOW,
            width: 16,
            height: 16,
            class: 1,
            visual: ROOT_VISUAL,
            ..Default::default()
        },
    );
    setup_mapped_window(&mut state, UNREDIRECTED, false);
    let ops = (COMPOSITE_MAJOR, x11comp::NAME_WINDOW_PIXMAP);
    let bad_win = BASE + 0x99;
    let deny = DenyError {
        code: x11::error::BAD_ACCESS,
        value: 0x0BAD_F00D,
    };
    let out = send(
        &mut state,
        &mut backend,
        &mut peer,
        10,
        ops,
        &words(&[bad_win, OTHER_ID]),
    );
    assert_eq!(
        x_error(&out, x11::error::BAD_WINDOW, bad_win, ops.0, ops.1),
        None
    );

    let out = send(
        &mut state,
        &mut backend,
        &mut peer,
        11,
        ops,
        &words(&[UNMAPPED, OTHER_ID]),
    );
    assert_eq!(
        x_error(&out, x11::error::BAD_MATCH, UNMAPPED, ops.0, ops.1),
        None
    );

    let out = send(
        &mut state,
        &mut backend,
        &mut peer,
        12,
        ops,
        &words(&[UNREDIRECTED, OTHER_ID]),
    );
    assert_eq!(id_choice_error(&out, OTHER_ID, ops.0, ops.1), None);

    let calls = Arc::new(Mutex::new(Vec::new()));
    state.install_access_policy(Arc::new(
        extensions::RecordingExtensionPolicy::denying_resource(
            calls,
            ResourceId(UNMAPPED),
            Some(AccessMode::GET_ATTR),
            deny,
        ),
    ));
    let out = send(
        &mut state,
        &mut backend,
        &mut peer,
        13,
        ops,
        &words(&[UNMAPPED, OTHER_ID]),
    );
    assert_eq!(x_error(&out, deny.code, deny.value, ops.0, ops.1), None);
}

#[test]
fn id_before_operands() {
    let (mut state, mut backend, mut peer) = setup_client_and_counter(BASE + 1);
    let missing = BASE + 0x99;
    let glx_ops = (GLX_MAJOR_OPCODE, x11glx::CREATE_PIXMAP);
    let out = send(
        &mut state,
        &mut backend,
        &mut peer,
        10,
        glx_ops,
        &words(&[0, 1, missing, OTHER_ID]),
    );
    assert_eq!(id_choice_error(&out, OTHER_ID, glx_ops.0, glx_ops.1), None);

    let ren_ops = (RENDER_MAJOR, 4);
    let out = send(
        &mut state,
        &mut backend,
        &mut peer,
        11,
        ren_ops,
        &words(&[OTHER_ID, missing, 0, 0]),
    );
    assert_eq!(id_choice_error(&out, OTHER_ID, ren_ops.0, ren_ops.1), None);
}

#[test]
fn refused_request_closes_its_fd() {
    let (mut state, mut backend, mut peer) = setup_client_and_counter(BASE + 1);
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: valid two-element buffer for pipe(2).
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    // SAFETY: fresh pipe descriptors owned here.
    let (r, w) = unsafe {
        let flags = libc::fcntl(fds[0], libc::F_GETFL);
        libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK);
        (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
    };
    let ops = (SHM_MAJOR, x11shm::ATTACH_FD);
    let out = send_fd(
        &mut state,
        &mut backend,
        &mut peer,
        10,
        ops,
        &words(&[OTHER_ID, 0]),
        Some(w),
    );
    assert_eq!(id_choice_error(&out, OTHER_ID, ops.0, ops.1), None);
    let mut buf = [0u8; 1];
    // SAFETY: `r` is a valid nonblocking pipe read end.
    let n = unsafe { libc::read(r.as_raw_fd(), buf.as_mut_ptr().cast(), 1) };
    assert_eq!(n, 0, "expected EOF on pipe read end, got {n}");
}

#[test]
fn present_select_input_mask_zero_frees_the_id() {
    const EID: u32 = BASE + 10;
    const OTHER_WINDOW: u32 = BASE + 11;
    let (mut state, mut backend, mut peer) = setup_client_and_counter(BASE + 1);
    let ops = (PRESENT_MAJOR, x11pres::SELECT_INPUT);
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            10,
            ops,
            &words(&[EID, ROOT_WINDOW.0, 1]),
        ),
        "select",
    );
    setup_mapped_window(&mut state, OTHER_WINDOW, false);
    let out = send(
        &mut state,
        &mut backend,
        &mut peer,
        14,
        ops,
        &words(&[EID, OTHER_WINDOW, 0]),
    );
    assert_eq!(
        x_error(&out, x11::error::BAD_MATCH, EID, ops.0, ops.1),
        None
    );
    assert!(state.present_event_selections.contains_key(&EID));
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            11,
            ops,
            &words(&[EID, ROOT_WINDOW.0, 0]),
        ),
        "unselect",
    );
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            12,
            (53, 24),
            &words(&[EID, ROOT_WINDOW.0, 0x0004_0004]),
        ),
        "CreatePixmap",
    );
    // Mask 0 on an unknown ID asks neither the ID check nor the policy.
    state.install_access_policy(Arc::new(
        extensions::RecordingExtensionPolicy::denying_resource(
            Arc::new(Mutex::new(Vec::new())),
            ResourceId(OTHER_ID),
            Some(AccessMode::CREATE),
            DenyError {
                code: x11::error::BAD_ACCESS,
                value: 0,
            },
        ),
    ));
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            13,
            ops,
            &words(&[OTHER_ID, ROOT_WINDOW.0, 0]),
        ),
        "unknown mask 0",
    );
    assert!(state.present_event_selections.is_empty());
}

#[test]
fn freed_pbuffer_id_is_reusable() {
    const PB: u32 = BASE + 10;
    let (mut state, mut backend, mut peer) = setup_client_and_counter(BASE + 1);
    let body = words(&[
        0,
        0x101,
        PB,
        2,
        x11glx::GLX_PBUFFER_WIDTH,
        8,
        x11glx::GLX_PBUFFER_HEIGHT,
        8,
    ]);
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            10,
            (GLX_MAJOR_OPCODE, x11glx::CREATE_PBUFFER),
            &body,
        ),
        "CreatePbuffer 1",
    );
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            11,
            (GLX_MAJOR_OPCODE, x11glx::DESTROY_PBUFFER),
            &words(&[PB]),
        ),
        "DestroyPbuffer",
    );
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            12,
            (GLX_MAJOR_OPCODE, x11glx::CREATE_PBUFFER),
            &body,
        ),
        "CreatePbuffer 2",
    );
}

#[test]
fn damage_subtract_needs_existing_regions() {
    const DMG: u32 = BASE + 10;
    const REPAIR: u32 = BASE + 11;
    const PARTS: u32 = BASE + 12;
    let (mut state, mut backend, mut peer) = setup_client_and_counter(BASE + 1);
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            10,
            (DAMAGE_MAJOR, x11dmg::CREATE),
            &words(&[DMG, ROOT_WINDOW.0, 0]),
        ),
        "DAMAGE Create",
    );
    let before = state.damage_objects.get(&DMG).unwrap().rects.clone();
    assert!(!before.is_empty());
    let ops = (DAMAGE_MAJOR, x11dmg::SUBTRACT);
    for (i, (repair, parts, expected)) in [
        (0, PARTS, PARTS),
        (REPAIR, 0, REPAIR),
        (REPAIR, PARTS, REPAIR),
    ]
    .into_iter()
    .enumerate()
    {
        let out = send(
            &mut state,
            &mut backend,
            &mut peer,
            11 + i as u16,
            ops,
            &words(&[DMG, repair, parts]),
        );
        assert_eq!(
            x_error(&out, XFIXES_BAD_REGION, expected, ops.0, ops.1),
            None
        );
        assert_eq!(state.damage_objects.get(&DMG).unwrap().rects, before);
        assert!(state.xfixes_regions.is_empty());
    }
}

#[test]
fn xfixes_destination_must_exist() {
    const SRC: u32 = BASE + 10;
    const OTHER_WIN: u32 = OTHER_ID;
    let (mut state, mut backend, mut peer) = setup_client_and_counter(BASE + 1);
    let _peer2 = tight_client(&mut state, 2, 0x0060_0000);
    state.resources.create_window(
        ClientId(2),
        CreateWindowRequest {
            depth: 24,
            window: ResourceId(OTHER_WIN),
            parent: ROOT_WINDOW,
            width: 8,
            height: 8,
            class: 1,
            visual: ROOT_VISUAL,
            ..Default::default()
        },
    );
    let xf = XFIXES_MAJOR_OPCODE;
    assert_no_error(
        &send(
            &mut state,
            &mut backend,
            &mut peer,
            10,
            (xf, xfixes::CREATE_REGION),
            &words(&[SRC, 0, 0x0002_0002]),
        ),
        "CreateRegion",
    );
    let rows = [
        (xfixes::SET_REGION, words(&[OTHER_WIN, 0, 0x0002_0002])),
        (xfixes::COPY_REGION, words(&[SRC, OTHER_WIN])),
        (xfixes::UNION_REGION, words(&[SRC, SRC, OTHER_WIN])),
        (xfixes::INTERSECT_REGION, words(&[SRC, SRC, OTHER_WIN])),
        (xfixes::SUBTRACT_REGION, words(&[SRC, SRC, OTHER_WIN])),
        (
            xfixes::INVERT_REGION,
            words(&[SRC, 0, 0x0004_0004, OTHER_WIN]),
        ),
        (xfixes::REGION_EXTENTS, words(&[SRC, OTHER_WIN])),
    ];
    let mut failures = Vec::new();
    for (i, (minor, body)) in rows.into_iter().enumerate() {
        let out = send(
            &mut state,
            &mut backend,
            &mut peer,
            11 + i as u16,
            (xf, minor),
            &body,
        );
        if let Some(err) = x_error(&out, XFIXES_BAD_REGION, OTHER_WIN, xf, minor) {
            failures.push(format!("minor {minor}: {err}"));
        } else if state.xfixes_regions.contains_key(&OTHER_WIN) {
            failures.push(format!("minor {minor}: created region at OTHER_WIN"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
