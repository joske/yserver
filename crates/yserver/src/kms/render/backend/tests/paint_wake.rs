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

/// XIDs of the fixture's drawables.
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
/// A window mapped on output 0, later moved entirely off both outputs.
const O: u32 = 0x0140_0204;
const GC_O: u32 = 0x0140_0214;
const ROOT_DEPTH: u8 = 24;

fn u32s(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Create and map an InputOutput window at (`x`,`y`), `w`x`h`, border width 2,
/// with a background and border pixel.
pub(super) fn create_and_map(
    f: &mut RecordingSceneFixture,
    xid: u32,
    x: i16,
    y: i16,
    w: u16,
    h: u16,
) {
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

pub(super) fn create_gc(f: &mut RecordingSceneFixture, gc: u32, drawable: u32) {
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
    let ids = install_paint_windows(&mut f);
    settle(&mut f);
    Some((f, ids))
}

/// The paint-wake windows, GCs and source pixmap on a two-output fixture,
/// created through the request path. Nothing is settled here.
pub(super) fn install_paint_windows(f: &mut RecordingSceneFixture) -> PaintIds {
    install_client_for_render(&mut f.events.state, 14);
    f.events
        .state
        .resources
        .window_mut(ROOT_WINDOW)
        .expect("root")
        .host_xid = yserver_core::backend::WindowHandle::from_raw(f.events.backend.core.window_id);

    create_and_map(f, L, 10, 10, 200, 200); // output 0 only
    create_and_map(f, R, 810, 10, 200, 200); // output 1 only
    create_and_map(f, S, 700, 300, 200, 200); // spans x=800
    create_gc(f, GC_L, L);
    create_gc(f, GC_R, R);
    create_gc(f, GC_S, S);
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

    PaintIds {
        l: L,
        r: R,
        s: S,
        gc_l: GC_L,
        gc_r: GC_R,
        gc_s: GC_S,
        pixmap: PIXMAP,
    }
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
    // The damage audit makes every tick walk both outputs, so a build-free
    // tick never comes; settle on the other conditions instead.
    let audited = std::env::var_os("YSERVER_DAMAGE_AUDIT").is_some();
    for _ in 0..16 {
        let built = builds_per_output(f, |f| {
            Backend::maybe_composite(&mut f.events.backend).expect("settle tick");
            f.events.wait_for_submitted_gpu_work();
        });
        let retired = retire_pending_flips(f, &mut delivered, &mut frame);
        if !retired
            && (audited || built.iter().all(|&n| n == 0))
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

fn copy_area(f: &mut RecordingSceneFixture, src: u32, dst: u32, gc: u32, w: u16, h: u16) {
    let mut body = u32s(&[src, dst, gc]);
    body.extend(0i16.to_le_bytes()); // source x
    body.extend(0i16.to_le_bytes()); // source y
    body.extend(0i16.to_le_bytes()); // destination x
    body.extend(0i16.to_le_bytes()); // destination y
    body.extend(w.to_le_bytes());
    body.extend(h.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 62, 0, &body); // CopyArea
}

/// ZPixmap PutImage of a `w`x`h` depth-24 image at (`x`,`y`).
pub(super) fn put_image(
    f: &mut RecordingSceneFixture,
    drawable: u32,
    gc: u32,
    w: u16,
    h: u16,
    x: i16,
    y: i16,
) {
    let mut body = u32s(&[drawable, gc]);
    body.extend(w.to_le_bytes());
    body.extend(h.to_le_bytes());
    body.extend(x.to_le_bytes());
    body.extend(y.to_le_bytes());
    body.extend([0u8, 24, 0, 0]); // left pad, depth, unused
    body.extend(vec![0u8; usize::from(w) * usize::from(h) * 4]);
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 72, 2, &body); // PutImage
}

/// SetClipRectangles (Unsorted) with one rectangle at (`x`,`y`) `w`x`h`.
fn set_clip(f: &mut RecordingSceneFixture, gc: u32, x: i16, y: i16, w: u16, h: u16) {
    let mut body = u32s(&[gc]);
    body.extend(0i16.to_le_bytes()); // clip origin x
    body.extend(0i16.to_le_bytes()); // clip origin y
    body.extend(x.to_le_bytes());
    body.extend(y.to_le_bytes());
    body.extend(w.to_le_bytes());
    body.extend(h.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 59, 0, &body); // SetClipRectangles
}

/// One scheduled tick, with the GPU work it submitted waited for.
fn tick(f: &mut RecordingSceneFixture) {
    Backend::maybe_composite(&mut f.events.backend).expect("paint tick");
    f.events.wait_for_submitted_gpu_work();
}

fn build_cause(f: &RecordingSceneFixture, output: usize, cause: WalkCause) -> u64 {
    f.events
        .backend
        .telemetry
        .lifetime
        .walk_causes(output, cause)
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn copy_area_on_one_output_builds_only_that_output() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    assert_no_flip_pending(&f);
    copy_area(&mut f, ids.pixmap, ids.l, ids.gc_l, 50, 50);
    let built = builds_per_output(&mut f, tick);
    assert_eq!(built, [1, 0], "a CopyArea into L builds only output 0");
    settle(&mut f);
    assert!(
        !f.events.backend.store.has_pending_presentation_damage(),
        "the paint's presentation damage is acked once the flip retires"
    );
    f.finish();
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn put_image_on_one_output_builds_only_that_output() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    set_clip(&mut f, ids.gc_r, 0, 0, 50, 50);
    assert_no_flip_pending(&f);
    put_image(&mut f, ids.r, ids.gc_r, 50, 50, 0, 0);
    let built = builds_per_output(&mut f, tick);
    assert_eq!(
        built,
        [0, 1],
        "a clipped PutImage into R builds only output 1"
    );
    settle(&mut f);
    assert!(
        !f.events.backend.store.has_pending_presentation_damage(),
        "the PutImage's presentation damage is acked once the flip retires"
    );
    f.finish();
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn paint_build_is_counted_as_presentation() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    let before: Vec<u64> = (0..2)
        .map(|o| CAUSES.iter().map(|&c| build_cause(&f, o, c)).sum())
        .collect();
    let presentation_before = build_cause(&f, 0, WalkCause::Presentation);
    assert_no_flip_pending(&f);
    copy_area(&mut f, ids.pixmap, ids.l, ids.gc_l, 50, 50);
    tick(&mut f);
    assert_eq!(
        build_cause(&f, 0, WalkCause::Presentation),
        presentation_before + 1,
        "the paint's build on output 0 is a presentation build"
    );
    let after1: u64 = CAUSES.iter().map(|&c| build_cause(&f, 1, c)).sum();
    assert_eq!(after1, before[1], "output 1 is not built by a paint into L");
    settle(&mut f);
    f.finish();
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn paint_on_a_spanning_window_ticks_both_outputs() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    // S spans x=800; this paint lands on its output-0 half only.
    assert_no_flip_pending(&f);
    copy_area(&mut f, ids.pixmap, ids.s, ids.gc_s, 50, 50);
    let built = builds_per_output(&mut f, tick);
    assert_eq!(
        built,
        [1, 1],
        "a window with pieces on both outputs ticks both, even for a one-side paint"
    );
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
    f.finish();
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn paint_on_a_window_with_no_pieces_ticks_every_output() {
    let Some((mut f, _ids)) = two_output_paint_fixture() else {
        return;
    };
    // O is mapped partly on output 0 (not covered by L or S), then moved
    // entirely off both outputs, as a helper parked off-screen is.
    create_and_map(&mut f, O, 10, 420, 100, 100);
    create_gc(&mut f, GC_O, O);
    settle(&mut f);
    let mut body = u32s(&[O]);
    body.extend(1u16.to_le_bytes()); // value mask: x
    body.extend(0u16.to_le_bytes());
    body.extend((-200i32).to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 12, 0, &body); // ConfigureWindow
    settle(&mut f);
    let o_id = store_id(&f, O).expect("O in store");
    assert_eq!(
        f.events.backend.store.dormant_for_tests(o_id),
        None,
        "O is not dormant before the paint"
    );
    assert!(
        !f.events.backend.store.has_pending_presentation_damage(),
        "O has no presentation damage before the paint"
    );

    set_clip(&mut f, GC_O, 0, 0, 50, 50);
    put_image(&mut f, O, GC_O, 50, 50, 0, 0);
    let built = builds_per_output(&mut f, tick);
    assert_eq!(
        built,
        [1, 1],
        "a paint with no pieces anywhere ticks every output"
    );
    settle(&mut f);
    assert!(
        matches!(
            f.events.backend.store.dormant_for_tests(o_id),
            Some(crate::kms::render::store::DormantReason::NoPieces)
        ),
        "O goes dormant once its paint is composed nowhere"
    );
    let again = builds_per_output(&mut f, tick);
    assert_eq!(
        again,
        [0, 0],
        "a second tick after the dormant paint builds nothing"
    );
    assert!(!f.events.backend.scene.has_pending_page_flips());
    f.finish();
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn audit_paint_still_raises_structure() {
    if std::env::var_os("YSERVER_DAMAGE_AUDIT").is_none() {
        println!("skipping: run with YSERVER_DAMAGE_AUDIT=1");
        return;
    }
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    assert!(
        !f.events.backend.scene.scene_structure_dirty,
        "the scene is structurally clean before the paint"
    );
    copy_area(&mut f, ids.pixmap, ids.l, ids.gc_l, 50, 50);
    assert!(
        f.events.backend.scene.scene_structure_dirty,
        "with the damage audit on, a paint still raises the structure flag"
    );
    let built = builds_per_output(&mut f, tick);
    assert_eq!(built, [1, 1], "the audited paint walks every output");
    settle(&mut f);
    f.finish();
}

fn set_gc_function(f: &mut RecordingSceneFixture, gc: u32, function: u32) {
    // ChangeGC with GCFunction (bit 0x1) only.
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        56,
        0,
        &u32s(&[gc, 0x1, function]),
    );
}

/// Give `gc` a clip-mask pixmap of all ones (GCClipMask, bit 0x80000), so a
/// paint through it is clipped by a bitmap rather than by rectangles.
fn set_clip_mask_pixmap(f: &mut RecordingSceneFixture, gc: u32) {
    const MASK: u32 = 0x0140_0231;
    const GC_MASK: u32 = 0x0140_0232;
    // CreatePixmap, depth 1, 64x64.
    let mut body = u32s(&[MASK, ROOT_WINDOW.0]);
    body.extend(64u16.to_le_bytes());
    body.extend(64u16.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 53, 1, &body);
    create_gc(f, GC_MASK, MASK);
    // PutImage, ZPixmap, depth 1: 64 rows of 8 scanline bytes, all ones.
    let mut body = u32s(&[MASK, GC_MASK]);
    body.extend(64u16.to_le_bytes());
    body.extend(64u16.to_le_bytes());
    body.extend(0i16.to_le_bytes());
    body.extend(0i16.to_le_bytes());
    body.extend([0u8, 1, 0, 0]);
    body.extend(vec![0xffu8; 8 * 64]);
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 72, 2, &body);
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        56,
        0,
        &u32s(&[gc, 0x0008_0000, MASK]),
    );
}

/// The idle output must have no flip in flight, or a `[0, n]` build count could
/// be an artefact of a deferred tick rather than of the paint.
fn assert_no_flip_pending(f: &RecordingSceneFixture) {
    assert!(
        !f.events.backend.scene.has_pending_page_flips(),
        "no page flip is pending before the paint"
    );
}

/// Settles the fixture, then checks that `paint` alone makes the scene want a
/// compose: the structure flag is clear and nothing else is pending before it,
/// and the paint's own damage is what makes the compose wanted. The paint must
/// then compose and leave no presentation damage stranded.
fn assert_paint_alone_wants_compose(
    f: &mut RecordingSceneFixture,
    paint: impl FnOnce(&mut RecordingSceneFixture),
) {
    settle(f);
    assert!(
        !f.events.backend.scene.scene_structure_dirty,
        "the scene is structurally clean before the paint"
    );
    assert!(
        !f.events.backend.for_tests_scene_wants_compose(),
        "nothing wants a compose before the paint"
    );
    paint(f);
    assert!(
        !f.events.backend.scene.scene_structure_dirty,
        "the paint does not raise the structure flag (audit off)"
    );
    assert!(
        f.events.backend.for_tests_scene_wants_compose(),
        "the paint's own presentation damage wants a compose"
    );
    settle(f);
    assert!(
        !f.events.backend.store.has_pending_presentation_damage(),
        "the paint's damage is composed and acked"
    );
}

/// `:1881`. Producer: `fill_copy.rs` `masked_copy_area`, `store.damage(dst, dst_rect)`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn copy_masked_blit_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    set_clip_mask_pixmap(&mut f, ids.gc_l);
    assert_paint_alone_wants_compose(&mut f, |f| {
        copy_area(f, ids.pixmap, ids.l, ids.gc_l, 50, 50);
    });
    f.finish();
}

/// `:1990`, CPU runs (a non-Copy function is never GPU-fast). Producer:
/// `put_get.rs` engine `put_image` (reached via `copy_area_rop_cpu`),
/// `store.damage(target, dst_rect)`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn copy_pixmap_clip_runs_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    set_clip_mask_pixmap(&mut f, ids.gc_l);
    set_gc_function(&mut f, ids.gc_l, 6); // GXxor: masked blit ineligible
    assert_paint_alone_wants_compose(&mut f, |f| {
        copy_area(f, ids.pixmap, ids.l, ids.gc_l, 50, 50);
    });
    f.finish();
}

/// `:2046`. Producer: `put_get.rs` engine `put_image` via `copy_area_rop_cpu`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn copy_cpu_rop_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    set_gc_function(&mut f, ids.gc_l, 6); // GXxor, no clip
    assert_paint_alone_wants_compose(&mut f, |f| {
        copy_area(f, ids.pixmap, ids.l, ids.gc_l, 50, 50);
    });
    f.finish();
}

/// `:2123`. Producer: `fill_copy.rs` `copy_area`, `store.damage(dst, dst_rect)`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn copy_plain_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    assert_paint_alone_wants_compose(&mut f, |f| {
        copy_area(f, ids.pixmap, ids.l, ids.gc_l, 50, 50);
    });
    f.finish();
}

/// `:2417`. Producer: `put_get.rs` engine `put_image` via `put_image_rop_cpu`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn put_image_clipped_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    set_clip(&mut f, ids.gc_r, 0, 0, 50, 50);
    assert_paint_alone_wants_compose(&mut f, |f| {
        put_image(f, ids.r, ids.gc_r, 50, 50, 0, 0);
    });
    f.finish();
}

/// `:2438`. Producer: `put_get.rs` engine `put_image` via `put_image_rop_cpu`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn put_image_rop_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    set_gc_function(&mut f, ids.gc_r, 6); // GXxor, no clip
    assert_paint_alone_wants_compose(&mut f, |f| {
        put_image(f, ids.r, ids.gc_r, 50, 50, 0, 0);
    });
    f.finish();
}

pub(super) const CW_BACK_PIXMAP: u32 = 0x1;
pub(super) const CW_BACK_PIXEL: u32 = 0x2;
pub(super) const CW_BORDER_PIXMAP: u32 = 0x4;
pub(super) const CW_BORDER_PIXEL: u32 = 0x8;

/// ChangeWindowAttributes with the value mask `mask` and its values in bit order.
pub(super) fn change_window_attributes(
    f: &mut RecordingSceneFixture,
    xid: u32,
    mask: u32,
    values: &[u32],
) {
    let mut body = u32s(&[xid, mask]);
    body.extend(u32s(values));
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 2, 0, &body); // ChangeWindowAttributes
}

/// `windows.rs:1190`, the solid border ring. A border pixel change on L paints
/// only L's ring, which lies on output 0.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn border_paint_on_one_output_builds_only_that_output() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    assert_no_flip_pending(&f);
    change_window_attributes(&mut f, ids.l, CW_BORDER_PIXEL, &[0x0000_00ff]);
    let built = builds_per_output(&mut f, tick);
    assert_eq!(
        built,
        [1, 0],
        "a border pixel change on L builds only output 0"
    );
    settle(&mut f);
    assert!(
        !f.events.backend.store.has_pending_presentation_damage(),
        "the border paint's presentation damage is acked once the flip retires"
    );
    f.finish();
}

/// `windows.rs:1190`. Producer: `fill_copy.rs` `fill_rect_batch`,
/// `store.damage(target, r)`. Mutation: this site calls `wake_for_damage`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn border_solid_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    assert_paint_alone_wants_compose(&mut f, |f| {
        change_window_attributes(f, ids.l, CW_BORDER_PIXEL, &[0x0000_00ff]);
    });
    f.finish();
}

/// `windows.rs:1164`. Producer: `render_composite` (`composite.rs:1091`),
/// `store.damage(dst_id, ..)`. Mutation: this site calls `wake_for_damage`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn border_tiled_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    assert_paint_alone_wants_compose(&mut f, |f| {
        change_window_attributes(f, ids.l, CW_BORDER_PIXMAP, &[ids.pixmap]);
    });
    f.finish();
}

/// `readback.rs:120`, the root-scanout CopyArea (source = root). Producer:
/// `put_get.rs` engine `put_image`, `store.damage(target, dst_rect)`.
/// Mutation: this site calls `wake_for_damage`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn root_scanout_copy_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    // The scanout path needs GCSubwindowMode = IncludeInferiors (0x8000, 1).
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        56,
        0,
        &u32s(&[ids.gc_l, 0x8000, 1]),
    ); // ChangeGC
    assert_paint_alone_wants_compose(&mut f, |f| {
        copy_area(f, ROOT_WINDOW.0, ids.l, ids.gc_l, 50, 50);
    });
    f.finish();
}

/// `windows.rs:2600`, the root background pixel. The setter's root fill is the
/// only write; the background change alone must not raise the structure flag.
/// Producer: `fill_copy.rs` `fill_rect_batch`. Mutation: this site calls
/// `wake_for_damage`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn root_bg_pixel_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, _ids)) = two_output_paint_fixture() else {
        return;
    };
    assert_paint_alone_wants_compose(&mut f, |f| {
        change_window_attributes(f, ROOT_WINDOW.0, CW_BACK_PIXEL, &[0x0000_00ff]);
    });
    f.finish();
}

/// `windows.rs:2612`, the root background pixmap. Producer: `render_composite`
/// (`composite.rs:1091`) tiling the root. Mutation: this site calls
/// `wake_for_damage`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn root_bg_pixmap_wake_is_scheduled_by_its_own_damage() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    assert_paint_alone_wants_compose(&mut f, |f| {
        change_window_attributes(f, ROOT_WINDOW.0, CW_BACK_PIXMAP, &[ids.pixmap]);
    });
    f.finish();
}

/// `:2417` with a clip that misses the destination: the run loop writes
/// nothing, yet the site still wakes. The wake must leave the scene quiet and
/// strand no presentation damage. Mutation: `wake_for_paint` raises
/// `scene_structure_dirty`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn clipped_paint_leaves_the_scene_quiet() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    // L is 200x200 at (10,10); a clip at (500,500) misses it entirely.
    set_clip(&mut f, ids.gc_l, 500, 500, 10, 10);
    assert_no_flip_pending(&f);
    put_image(&mut f, ids.l, ids.gc_l, 50, 50, 0, 0);
    assert!(
        !f.events.backend.scene_wants_scene(),
        "a PutImage that writes nothing leaves the scene asleep"
    );
    assert!(
        !f.events.backend.store.has_pending_presentation_damage(),
        "a PutImage that writes nothing strands no presentation damage"
    );
    let built = builds_per_output(&mut f, tick);
    assert_eq!(built, [0, 0], "a clipped-away paint builds nothing");
    f.finish();
}

/// Tick, then drain every output's accepted flips through the cursor fixture's
/// completion ledger, until a tick builds nothing and nothing is pending.
fn settle_cursor_fixture(
    fixture: &mut super::cursor_sprites::support::AtomicPathFixture,
    delivered: &mut std::collections::HashSet<super::cursor_sprites::support::CompletionKey>,
) {
    use super::cursor_sprites::support as cursor_support;
    for _ in 0..16 {
        let built = builds_per_output(&mut fixture.scene, tick);
        cursor_support::drain_unretired_output_events(fixture, delivered, 0);
        cursor_support::drain_unretired_output_events(fixture, delivered, 1);
        if built == [0, 0]
            && !fixture.scene.events.backend.scene.has_pending_page_flips()
            && !fixture
                .scene
                .events
                .backend
                .store
                .has_pending_presentation_damage()
        {
            return;
        }
    }
    panic!("paint during cursor commit fixture did not settle");
}

#[test]
#[ignore = "needs live Vulkan ICD"]
// Mutation: `TickOutcome::walked()` counts `CursorCommitInFlight` as a walk
// (the code before this task). The reconcile then dormants R on output 1.
fn paint_during_cursor_commit_is_composed_after_it_retires() {
    use super::cursor_sprites::support as cursor_support;
    use crate::drm::atomic::AtomicCommitKind;

    let Some(mut fixture) =
        cursor_support::AtomicPathFixture::with_output_count(cursor_support::PathKind::Physical, 2)
            .expect("two-output cursor fixture construction")
    else {
        return;
    };
    let ids = install_paint_windows(&mut fixture.scene);
    let mut delivered = std::collections::HashSet::new();
    let cursor = cursor_support::create_argb_cursor(
        &mut fixture.scene.events.backend,
        (8, 8),
        [0xff, 0xff, 0xff, 0xff],
        (0, 0),
    );
    let x1 = fixture.scene.events.backend.platform.outputs[1].x + 120;
    cursor_support::establish_hardware_cursor_on_output(
        &mut fixture,
        &mut delivered,
        cursor,
        1,
        (x1, 110),
    );
    settle_cursor_fixture(&mut fixture, &mut delivered);

    // A cursor-only commit on output 1, left in flight.
    Backend::warp_pointer_root(
        &mut fixture.scene.events.backend,
        &mut fixture.scene.events.state,
        x1 + 200,
        150,
    );
    Backend::maybe_composite(&mut fixture.scene.events.backend).expect("cursor motion tick");
    assert!(
        fixture
            .scene
            .events
            .backend
            .platform
            .cursor_commit_in_flight_for_output(1),
        "the cursor motion commit is in flight on output 1"
    );
    let device_fd = fixture.scene.kms_fd(1);
    let crtc1 = fixture.scene.events.backend.platform.outputs[1].output.crtc;
    let start =
        cursor_support::accepted_live_records(&fixture.scene.events.recorders[&device_fd]).len();

    // A clipped PutImage into R, visible only on output 1.
    set_clip(&mut fixture.scene, ids.gc_r, 10, 10, 20, 20);
    put_image(&mut fixture.scene, ids.r, ids.gc_r, 20, 20, 10, 10);
    let r = store_id(&fixture.scene, ids.r).expect("R in store");

    // While the cursor commit is in flight, output 1 cannot walk; R must stay awake.
    let built = builds_per_output(&mut fixture.scene, tick);
    assert_eq!(
        built[1], 0,
        "output 1 cannot build while its cursor commit is in flight"
    );
    assert_eq!(
        fixture.scene.events.backend.store.dormant_for_tests(r),
        None,
        "R is not dormant while output 1's cursor commit is in flight"
    );

    // Retire the cursor commit, then the production tick composes the paint.
    cursor_support::retire_pending_output(&mut fixture.scene.events, &mut delivered, 1, 30);
    let built = builds_per_output(&mut fixture.scene, tick);
    assert!(
        built[1] > 0,
        "output 1 composes the paint once its cursor commit retires"
    );
    let composed =
        cursor_support::accepted_live_records(&fixture.scene.events.recorders[&device_fd])
            .into_iter()
            .skip(start)
            .any(|record| {
                record.kind != AtomicCommitKind::CursorOnly
                    && record.events.iter().any(|event| event.crtc == crtc1)
            });
    assert!(
        composed,
        "a non-cursor commit carries the paint on output 1"
    );

    // Rule A: the paint's presentation damage is acked once its flip retires.
    settle_cursor_fixture(&mut fixture, &mut delivered);
    assert!(
        !fixture
            .scene
            .events
            .backend
            .store
            .has_pending_presentation_damage(),
        "the paint's presentation damage is acked once the flip retires"
    );
    fixture.scene.finish();
}
