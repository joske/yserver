//! Paint wake: which outputs a paint builds. The fixture here is shared by the
//! paint-wake tests: two outputs side by side, a window on each and one that
//! spans both, driven only through the production request and tick paths.

use super::{commit_identity::recording_scene::RecordingSceneFixture, *};
use crate::kms::render::{store::DrawableId, telemetry::WalkCause};
use yserver_core::{backend::Backend, resources::ROOT_WINDOW};
use yserver_protocol::x11::ResourceId;

const CAUSES: [WalkCause; 6] = [
    WalkCause::Structure,
    WalkCause::Presentation,
    WalkCause::FirstFrame,
    WalkCause::Owed,
    WalkCause::PendingStructure,
    WalkCause::Audit,
];

/// XIDs of the fixture's drawables. Tasks 2-4 read every field; this task reads
/// only the window and pixmap ones.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(super) struct PaintIds {
    /// Window entirely on output 0, border width 2.
    pub(super) l: u32,
    /// Window entirely on output 1, border width 2.
    pub(super) r: u32,
    /// Window spanning the boundary between the two outputs.
    pub(super) s: u32,
    pub(super) gc_l: u32,
    pub(super) gc_r: u32,
    pub(super) gc_s: u32,
    /// Root-depth source pixmap.
    pub(super) pixmap: u32,
}

const L: u32 = 0x0140_0201;
const R: u32 = 0x0140_0202;
const S: u32 = 0x0140_0203;
const GC_L: u32 = 0x0140_0211;
const GC_R: u32 = 0x0140_0212;
const GC_S: u32 = 0x0140_0213;
const PIXMAP: u32 = 0x0140_0221;
const ROOT_DEPTH: u8 = 24;

fn u32s(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Create and map an InputOutput window at (`x`,`y`), `w`x`h`, border width 2,
/// with a background and border pixel.
fn create_and_map(f: &mut RecordingSceneFixture, xid: u32, x: i16, y: i16, w: u16, h: u16) {
    let mut body = u32s(&[xid, ROOT_WINDOW.0]);
    body.extend(x.to_le_bytes());
    body.extend(y.to_le_bytes());
    for v in [w, h, 2, 1] {
        body.extend(v.to_le_bytes()); // width, height, border width, InputOutput
    }
    body.extend(u32s(&[0, 0xa, 0x0000_ff00, 0x00ff_0000])); // CopyFromParent, CWBackPixel + CWBorderPixel
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 1, 0, &body); // CreateWindow
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        8,
        0,
        &xid.to_le_bytes(),
    ); // MapWindow
}

fn create_gc(f: &mut RecordingSceneFixture, gc: u32, drawable: u32) {
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        55,
        0,
        &u32s(&[gc, drawable, 0x4, 0x00ff_0000]),
    ); // CreateGC, foreground
}

/// The store id of client drawable `xid` (a window or pixmap), through the
/// host handle the request path recorded for it.
pub(super) fn store_id(f: &RecordingSceneFixture, xid: u32) -> Option<DrawableId> {
    let state = &f.events.state.resources;
    let id = ResourceId(xid);
    let host = state
        .window(id)
        .and_then(|w| w.host_xid.map(|h| h.as_raw()))
        .or_else(|| {
            state
                .pixmap(id)
                .and_then(|p| p.host_xid.map(|h| h.as_raw()))
        })?;
    f.events.backend.store.lookup(host)
}

/// Two outputs side by side, 800x600 each, on a 1600x600 root. Returns `None`
/// when the fixture cannot build (its own skip line has already printed).
pub(super) fn two_output_paint_fixture() -> Option<(RecordingSceneFixture, PaintIds)> {
    let mut f = match RecordingSceneFixture::with_output_geometry(
        (1600, 600),
        &[(0, 0, 800, 600, 60), (800, 0, 800, 600, 60)],
    ) {
        Ok(Some(f)) => f,
        Ok(None) => return None,
        Err(error) => panic!("paint wake fixture construction failed: {error}"),
    };
    install_client_for_render(&mut f.events.state, 14);
    f.events
        .state
        .resources
        .window_mut(ROOT_WINDOW)
        .expect("root")
        .host_xid = yserver_core::backend::WindowHandle::from_raw(f.events.backend.core.window_id);

    create_and_map(&mut f, L, 10, 10, 200, 200); // output 0 only
    create_and_map(&mut f, R, 810, 10, 200, 200); // output 1 only
    create_and_map(&mut f, S, 700, 300, 200, 200); // spans x=800
    create_gc(&mut f, GC_L, L);
    create_gc(&mut f, GC_R, R);
    create_gc(&mut f, GC_S, S);
    // CreatePixmap: depth in the detail byte, then pid, drawable, width, height.
    let mut body = u32s(&[PIXMAP, ROOT_WINDOW.0]);
    body.extend(64u16.to_le_bytes());
    body.extend(64u16.to_le_bytes());
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        53,
        ROOT_DEPTH,
        &body,
    );

    settle(&mut f);
    Some((
        f,
        PaintIds {
            l: L,
            r: R,
            s: S,
            gc_l: GC_L,
            gc_r: GC_R,
            gc_s: GC_S,
            pixmap: PIXMAP,
        },
    ))
}

/// Deliver every accepted-but-unretired flip on each output through the
/// fixture, then run the backend's flip handler. Returns whether any flip was
/// delivered. Commits recorded before this call are not touched.
fn retire_pending_flips(
    f: &mut RecordingSceneFixture,
    delivered: &mut std::collections::HashSet<u64>,
    frame: &mut u32,
) -> bool {
    let mut any = false;
    for idx in 0..f.events.backend.platform.outputs.len() {
        let device_fd = f.kms_fd(idx);
        let crtc = f.events.backend.platform.outputs[idx].output.crtc;
        loop {
            let next = f.events.recorders[&device_fd]
                .records()
                .into_iter()
                .filter_map(|record| {
                    let id = super::commit_identity::support::accepted_event_id(&record)?;
                    (record.device_fd == device_fd
                        && record.events.iter().any(|event| event.crtc == crtc)
                        && !delivered.contains(&id))
                    .then_some(id)
                })
                .next();
            let Some(id) = next else {
                break;
            };
            *frame += 1;
            f.events.queue_commit_completion(
                device_fd,
                crtc,
                id,
                *frame,
                std::time::Duration::from_micros(u64::from(*frame)),
            );
            Backend::on_page_flip_ready(&mut f.events.backend, &mut f.events.state, device_fd);
            delivered.insert(id);
            any = true;
        }
    }
    any
}

/// Tick and retire flips until a tick builds nothing, no flip is pending and no
/// presentation damage is armed.
pub(super) fn settle(f: &mut RecordingSceneFixture) {
    let mut delivered = std::collections::HashSet::new();
    let mut frame = 1u32;
    for _ in 0..16 {
        let built = builds_per_output(f, |f| {
            Backend::maybe_composite(&mut f.events.backend).expect("settle tick");
            f.events.wait_for_submitted_gpu_work();
        });
        let retired = retire_pending_flips(f, &mut delivered, &mut frame);
        if !retired
            && built.iter().all(|&n| n == 0)
            && !f.events.backend.scene.has_pending_page_flips()
            && !f.events.backend.store.has_pending_presentation_damage()
        {
            return;
        }
    }
    panic!("paint wake fixture did not settle");
}

/// Per output, the number of scene builds `run` caused, summed over every
/// walk cause.
pub(super) fn builds_per_output(
    f: &mut RecordingSceneFixture,
    run: impl FnOnce(&mut RecordingSceneFixture),
) -> [u64; 2] {
    let before = build_counts(f);
    run(f);
    let after = build_counts(f);
    [after[0] - before[0], after[1] - before[1]]
}

fn build_counts(f: &RecordingSceneFixture) -> [u64; 2] {
    let lifetime = &f.events.backend.telemetry.lifetime;
    [0, 1].map(|idx| {
        CAUSES
            .iter()
            .map(|&cause| lifetime.walk_causes(idx, cause))
            .sum()
    })
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn fixture_settles_with_nothing_pending() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    let built = builds_per_output(&mut f, |f| {
        Backend::maybe_composite(&mut f.events.backend).expect("idle tick");
    });
    assert_eq!(built, [0, 0], "a settled fixture builds nothing");
    assert!(
        !f.events.backend.store.has_pending_presentation_damage(),
        "a settled fixture has no armed presentation damage"
    );
    assert!(
        store_id(&f, ids.pixmap).is_some(),
        "the source pixmap is in the store"
    );
    for xid in [ids.l, ids.r, ids.s] {
        let id = store_id(&f, xid).expect("window drawable in store");
        assert_eq!(
            f.events.backend.store.dormant_for_tests(id),
            None,
            "window {xid:#x} is not dormant after settling"
        );
    }
    f.finish();
}
