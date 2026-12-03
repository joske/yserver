//! Paint wake: which outputs a paint builds. Two outputs side by side, a window
//! on each and one spanning both, driven only through the production request
//! and tick paths. The request helpers here are shared with scene_validation.

use super::{
    commit_identity::recording_scene::{RecordingSceneFixture, RecordingSceneFixtureGuard},
    *,
};
use crate::kms::render::{store::DrawableId, telemetry::WalkCause};
use yserver_core::{backend::Backend, resources::ROOT_WINDOW};
use yserver_protocol::x11::ResourceId;

pub(super) const CW_BACK_PIXMAP: u32 = 0x1;
pub(super) const CW_BACK_PIXEL: u32 = 0x2;
pub(super) const CW_BORDER_PIXMAP: u32 = 0x4;
pub(super) const CW_BORDER_PIXEL: u32 = 0x8;

pub(super) const L: u32 = 0x0140_0201;
pub(super) const R: u32 = 0x0140_0202;
pub(super) const S: u32 = 0x0140_0203;
pub(super) const GC_L: u32 = 0x0140_0211;
pub(super) const GC_R: u32 = 0x0140_0212;
pub(super) const GC_S: u32 = 0x0140_0213;
/// Root-depth source pixmap.
pub(super) const PIXMAP: u32 = 0x0140_0221;
/// A window mapped on output 0, later moved entirely off both outputs.
const O: u32 = 0x0140_0204;
const GC_O: u32 = 0x0140_0214;
const ROOT_DEPTH: u8 = 24;

const CAUSES: [WalkCause; 6] = [
    WalkCause::Structure,
    WalkCause::Presentation,
    WalkCause::FirstFrame,
    WalkCause::Owed,
    WalkCause::PendingStructure,
    WalkCause::Audit,
];

/// A little-endian request body, built field by field.
#[derive(Default)]
pub(super) struct Le(Vec<u8>);

impl Le {
    pub(super) fn u16(mut self, v: u16) -> Self {
        self.0.extend(v.to_le_bytes());
        self
    }
    pub(super) fn i16(mut self, v: i16) -> Self {
        self.0.extend(v.to_le_bytes());
        self
    }
    pub(super) fn u32(mut self, v: u32) -> Self {
        self.0.extend(v.to_le_bytes());
        self
    }
    pub(super) fn bytes(mut self, b: &[u8]) -> Self {
        self.0.extend_from_slice(b);
        self
    }
    pub(super) fn zeros(mut self, n: usize) -> Self {
        self.0.resize(self.0.len() + n, 0);
        self
    }
}

/// One X request through the production dispatch.
pub(super) fn req(f: &mut RecordingSceneFixture, major: u8, detail: u8, body: Le) {
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        major,
        detail,
        &body.0,
    );
}

/// CreateWindow: an InputOutput window of border `border`, no background, no
/// value list. Not mapped.
pub(super) fn create_window(
    f: &mut RecordingSceneFixture,
    xid: u32,
    parent: u32,
    (x, y): (i16, i16),
    (w, h): (u16, u16),
    border: u16,
) {
    let body = Le::default()
        .u32(xid)
        .u32(parent)
        .i16(x)
        .i16(y)
        .u16(w)
        .u16(h)
        .u16(border)
        .u16(1) // InputOutput
        .u32(0) // CopyFromParent
        .u32(0); // no value mask
    req(f, 1, 0, body);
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
    let body = Le::default()
        .u32(xid)
        .u32(ROOT_WINDOW.0)
        .i16(x)
        .i16(y)
        .u16(w)
        .u16(h)
        .u16(2)
        .u16(1)
        .u32(0)
        .u32(0xa) // CWBackPixel and CWBorderPixel
        .u32(0x0000_ff00)
        .u32(0x00ff_0000);
    req(f, 1, 0, body);
    map_window(f, xid);
}

pub(super) fn map_window(f: &mut RecordingSceneFixture, xid: u32) {
    req(f, 8, 0, Le::default().u32(xid));
}

pub(super) fn unmap_window(f: &mut RecordingSceneFixture, xid: u32) {
    req(f, 10, 0, Le::default().u32(xid));
}

pub(super) fn destroy_window(f: &mut RecordingSceneFixture, xid: u32) {
    req(f, 4, 0, Le::default().u32(xid));
}

/// ConfigureWindow of `xid` with value mask `mask`; `values` in mask-bit order.
pub(super) fn configure(f: &mut RecordingSceneFixture, xid: u32, mask: u16, values: &[u32]) {
    let mut body = Le::default().u32(xid).u16(mask).u16(0);
    for &v in values {
        body = body.u32(v);
    }
    req(f, 12, 0, body);
}

pub(super) fn create_gc(f: &mut RecordingSceneFixture, gc: u32, drawable: u32) {
    // CreateGC, foreground.
    let body = Le::default()
        .u32(gc)
        .u32(drawable)
        .u32(0x4)
        .u32(0x00ff_0000);
    req(f, 55, 0, body);
}

/// ChangeGC with the value mask `mask`; `values` in mask-bit order.
pub(super) fn change_gc(f: &mut RecordingSceneFixture, gc: u32, mask: u32, values: &[u32]) {
    let mut body = Le::default().u32(gc).u32(mask);
    for &v in values {
        body = body.u32(v);
    }
    req(f, 56, 0, body);
}

/// CreatePixmap of `pid`, `depth`, `w`x`h`, on the root.
pub(super) fn create_pixmap(f: &mut RecordingSceneFixture, pid: u32, depth: u8, w: u16, h: u16) {
    let body = Le::default().u32(pid).u32(ROOT_WINDOW.0).u16(w).u16(h);
    req(f, 53, depth, body);
}

pub(super) fn free_pixmap(f: &mut RecordingSceneFixture, pid: u32) {
    req(f, 54, 0, Le::default().u32(pid));
}

/// ChangeWindowAttributes with the value mask `mask` and its values in bit order.
pub(super) fn change_window_attributes(
    f: &mut RecordingSceneFixture,
    xid: u32,
    mask: u32,
    values: &[u32],
) {
    let mut body = Le::default().u32(xid).u32(mask);
    for &v in values {
        body = body.u32(v);
    }
    req(f, 2, 0, body);
}

/// CopyArea of `src` (from its origin) into `dst` at (`dst_x`, `dst_y`), `w`x`h`.
pub(super) fn copy_area_at(
    f: &mut RecordingSceneFixture,
    src: u32,
    dst: u32,
    gc: u32,
    dst_x: i16,
    dst_y: i16,
    w: u16,
    h: u16,
) {
    let body = Le::default()
        .u32(src)
        .u32(dst)
        .u32(gc)
        .i16(0)
        .i16(0)
        .i16(dst_x)
        .i16(dst_y)
        .u16(w)
        .u16(h);
    req(f, 62, 0, body);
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
    let body = Le::default()
        .u32(drawable)
        .u32(gc)
        .u16(w)
        .u16(h)
        .i16(x)
        .i16(y)
        .bytes(&[0, 24, 0, 0]) // left pad, depth, unused
        .zeros(usize::from(w) * usize::from(h) * 4);
    req(f, 72, 2, body);
}

/// SetClipRectangles (Unsorted) with one rectangle at (`x`,`y`) `w`x`h`.
pub(super) fn set_clip(f: &mut RecordingSceneFixture, gc: u32, x: i16, y: i16, w: u16, h: u16) {
    let body = Le::default()
        .u32(gc)
        .i16(0) // clip origin x
        .i16(0) // clip origin y
        .i16(x)
        .i16(y)
        .u16(w)
        .u16(h);
    req(f, 59, 0, body);
}

/// Give `gc` a clip-mask pixmap of all ones (GCClipMask, bit 0x80000), so a
/// paint through it is clipped by a bitmap rather than by rectangles.
fn set_clip_mask_pixmap(f: &mut RecordingSceneFixture, gc: u32) {
    const MASK: u32 = 0x0140_0231;
    const GC_MASK: u32 = 0x0140_0232;
    create_pixmap(f, MASK, 1, 64, 64);
    create_gc(f, GC_MASK, MASK);
    // PutImage, ZPixmap, depth 1: 64 rows of 8 scanline bytes, all ones.
    let body = Le::default()
        .u32(MASK)
        .u32(GC_MASK)
        .u16(64)
        .u16(64)
        .i16(0)
        .i16(0)
        .bytes(&[0, 1, 0, 0])
        .bytes(&[0xff; 8 * 64]);
    req(f, 72, 2, body);
    change_gc(f, gc, 0x0008_0000, &[MASK]);
}

/// One scheduled tick, with the GPU work it submitted waited for.
pub(super) fn tick(f: &mut RecordingSceneFixture) {
    Backend::maybe_composite(&mut f.events.backend).expect("paint tick");
    f.events.wait_for_submitted_gpu_work();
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

/// Two outputs side by side, 800x600 each, on a 1600x600 root, with the paint
/// windows installed and settled. `None` when the fixture cannot build (its
/// own skip line has already printed). The guard finishes the fixture on drop.
pub(super) fn two_output_paint_fixture() -> Option<RecordingSceneFixtureGuard> {
    let mut f = match RecordingSceneFixture::with_output_geometry(
        (1600, 600),
        &[(0, 0, 800, 600, 60), (800, 0, 800, 600, 60)],
    ) {
        Ok(Some(f)) => f,
        Ok(None) => return None,
        Err(error) => panic!("paint wake fixture construction failed: {error}"),
    };
    install_paint_windows(&mut f);
    settle(&mut f);
    Some(f.cleanup_guard())
}

/// The paint-wake windows, GCs and source pixmap, created through the request
/// path. Nothing is settled here.
pub(super) fn install_paint_windows(f: &mut RecordingSceneFixture) {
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
    create_pixmap(f, PIXMAP, ROOT_DEPTH, 64, 64);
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
        any |= retire_output_flips(f, idx, delivered, frame);
    }
    any
}

/// `retire_pending_flips` for output `idx` only.
fn retire_output_flips(
    f: &mut RecordingSceneFixture,
    idx: usize,
    delivered: &mut std::collections::HashSet<u64>,
    frame: &mut u32,
) -> bool {
    let device_fd = f.kms_fd(idx);
    let crtc = f.events.backend.platform.outputs[idx].output.crtc;
    let mut any = false;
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
            return any;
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

/// Tick and retire flips until a tick builds nothing, no flip is pending and no
/// presentation damage is armed.
pub(super) fn settle(f: &mut RecordingSceneFixture) {
    let mut delivered = std::collections::HashSet::new();
    let mut frame = 1u32;
    // The damage audit makes every tick walk both outputs, so a build-free
    // tick never comes; settle on the other conditions instead.
    let audited = std::env::var_os("YSERVER_DAMAGE_AUDIT").is_some();
    for _ in 0..16 {
        let built = builds_per_output(f, tick);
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

/// `settle`, then nothing may be left armed: the presentation damage is acked.
pub(super) fn settle_clean(f: &mut RecordingSceneFixture) {
    settle(f);
    assert!(
        !f.events.backend.store.has_pending_presentation_damage(),
        "presentation damage is stranded after settle"
    );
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

fn build_cause(f: &RecordingSceneFixture, output: usize, cause: WalkCause) -> u64 {
    f.events
        .backend
        .telemetry
        .lifetime
        .walk_causes(output, cause)
}

/// The idle output must have no flip in flight, or a `[0, n]` build count could
/// be an artefact of a deferred tick rather than of the paint.
fn assert_no_flip_pending(f: &RecordingSceneFixture) {
    assert!(
        !f.events.backend.scene.has_pending_page_flips(),
        "no page flip is pending before the paint"
    );
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn copy_area_on_one_output_builds_only_that_output() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    assert_no_flip_pending(&f);
    let presentation_before = build_cause(&f, 0, WalkCause::Presentation);
    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 50, 50);
    let built = builds_per_output(&mut f, tick);
    assert_eq!(built, [1, 0], "a CopyArea into L builds only output 0");
    assert_eq!(
        build_cause(&f, 0, WalkCause::Presentation),
        presentation_before + 1,
        "the paint's build on output 0 is a presentation build"
    );
    settle_clean(&mut f);
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn paint_on_a_spanning_window_ticks_both_outputs() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    // S spans x=800; this paint lands on its output-0 half only.
    assert_no_flip_pending(&f);
    copy_area_at(&mut f, PIXMAP, S, GC_S, 0, 0, 50, 50);
    let built = builds_per_output(&mut f, tick);
    assert_eq!(
        built,
        [1, 1],
        "a window with pieces on both outputs ticks both, even for a one-side paint"
    );
    settle_clean(&mut f);
}

/// O is mapped partly on output 0, then moved entirely off both outputs, as a
/// helper parked off-screen is. A paint into it ticks every output and then
/// goes dormant (`NoPieces`).
#[test]
#[ignore = "needs live Vulkan ICD"]
fn paint_on_a_window_with_no_pieces_ticks_every_output() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    create_and_map(&mut f, O, 10, 420, 100, 100);
    create_gc(&mut f, GC_O, O);
    settle(&mut f);
    configure(&mut f, O, 0x1, &[(-200i32) as u32]);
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
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn audit_paint_still_raises_structure() {
    if std::env::var_os("YSERVER_DAMAGE_AUDIT").is_none() {
        println!("skipping: run with YSERVER_DAMAGE_AUDIT=1");
        return;
    }
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    assert!(
        !f.events.backend.scene.scene_structure_dirty,
        "the scene is structurally clean before the paint"
    );
    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 50, 50);
    assert!(
        f.events.backend.scene.scene_structure_dirty,
        "with the damage audit on, a paint still raises the structure flag"
    );
    let built = builds_per_output(&mut f, tick);
    assert_eq!(built, [1, 1], "the audited paint walks every output");
    settle(&mut f);
}

fn noop(_: &mut RecordingSceneFixture) {}

/// One paint site (#388 plan 1). `setup` runs on a fresh fixture, before the
/// first settle; `paint` is the request under test; `builds` is what the tick
/// after the paint must build, per output. A paint that builds nothing must
/// leave the scene asleep.
struct PaintSite {
    site: &'static str,
    setup: fn(&mut RecordingSceneFixture),
    paint: fn(&mut RecordingSceneFixture),
    builds: [u64; 2],
}

const NO_SITE: PaintSite = PaintSite {
    site: "",
    setup: noop,
    paint: noop,
    builds: [0, 0],
};

/// One row per paint site. Each row runs on a fresh fixture, because the setups
/// change GC state. The paint must wake the scene by its own damage alone (the
/// structure flag stays clear), the tick after it must build exactly `builds`,
/// and the presentation damage is acked once the flip retires.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn each_paint_site_is_scheduled_by_its_own_damage() {
    let sites = [
        PaintSite {
            site: "masked blit (:1881)",
            setup: |f| set_clip_mask_pixmap(f, GC_L),
            paint: |f| copy_area_at(f, PIXMAP, L, GC_L, 0, 0, 50, 50),
            builds: [1, 0],
        },
        PaintSite {
            site: "pixmap clip runs (:1990)",
            setup: |f| {
                set_clip_mask_pixmap(f, GC_L);
                change_gc(f, GC_L, 0x1, &[6]); // GXxor: masked blit ineligible
            },
            paint: |f| copy_area_at(f, PIXMAP, L, GC_L, 0, 0, 50, 50),
            builds: [1, 0],
        },
        PaintSite {
            site: "CPU ROP (:2046)",
            setup: |f| change_gc(f, GC_L, 0x1, &[6]),
            paint: |f| copy_area_at(f, PIXMAP, L, GC_L, 0, 0, 50, 50),
            builds: [1, 0],
        },
        PaintSite {
            site: "plain copy (:2123)",
            paint: |f| copy_area_at(f, PIXMAP, L, GC_L, 0, 0, 50, 50),
            builds: [1, 0],
            ..NO_SITE
        },
        PaintSite {
            site: "PutImage clipped (:2417)",
            setup: |f| set_clip(f, GC_R, 0, 0, 50, 50),
            paint: |f| put_image(f, R, GC_R, 50, 50, 0, 0),
            builds: [0, 1],
        },
        PaintSite {
            site: "PutImage ROP (:2438)",
            setup: |f| change_gc(f, GC_R, 0x1, &[6]),
            paint: |f| put_image(f, R, GC_R, 50, 50, 0, 0),
            builds: [0, 1],
        },
        PaintSite {
            site: "border solid (windows.rs:1190)",
            paint: |f| change_window_attributes(f, L, CW_BORDER_PIXEL, &[0x0000_00ff]),
            builds: [1, 0],
            ..NO_SITE
        },
        PaintSite {
            site: "border tiled (windows.rs:1164)",
            paint: |f| change_window_attributes(f, L, CW_BORDER_PIXMAP, &[PIXMAP]),
            builds: [1, 0],
            ..NO_SITE
        },
        PaintSite {
            site: "root scanout copy (readback.rs:120)",
            // IncludeInferiors (0x8000) makes the copy take the scanout path.
            setup: |f| change_gc(f, GC_L, 0x8000, &[1]),
            paint: |f| copy_area_at(f, ROOT_WINDOW.0, L, GC_L, 0, 0, 50, 50),
            builds: [1, 0],
        },
        PaintSite {
            site: "root bg pixel (windows.rs:2600)",
            paint: |f| change_window_attributes(f, ROOT_WINDOW.0, CW_BACK_PIXEL, &[0x0000_00ff]),
            builds: [1, 1],
            ..NO_SITE
        },
        PaintSite {
            site: "root bg pixmap (windows.rs:2612)",
            paint: |f| change_window_attributes(f, ROOT_WINDOW.0, CW_BACK_PIXMAP, &[PIXMAP]),
            builds: [1, 1],
            ..NO_SITE
        },
        // A clip that misses L: the run loop writes nothing, yet the site still
        // wakes. The scene must stay asleep and strand no damage.
        PaintSite {
            site: "clipped PutImage writes nothing (:2417)",
            setup: |f| set_clip(f, GC_L, 500, 500, 10, 10),
            paint: |f| put_image(f, L, GC_L, 50, 50, 0, 0),
            builds: [0, 0],
        },
    ];
    for site in sites {
        let name = site.site;
        let Some(mut f) = two_output_paint_fixture() else {
            return;
        };
        (site.setup)(&mut f);
        settle(&mut f);
        assert!(
            !f.events.backend.scene.scene_structure_dirty,
            "{name}: the scene is structurally clean before the paint"
        );
        assert!(
            !f.events.backend.for_tests_scene_wants_compose(),
            "{name}: nothing wants a compose before the paint"
        );
        (site.paint)(&mut f);
        assert!(
            !f.events.backend.scene.scene_structure_dirty,
            "{name}: the paint does not raise the structure flag (audit off)"
        );
        if site.builds != [0, 0] {
            assert!(
                f.events.backend.for_tests_scene_wants_compose(),
                "{name}: the paint's own presentation damage wants a compose"
            );
        } else {
            assert!(
                !f.events.backend.scene_wants_scene(),
                "{name}: the paint leaves the scene asleep"
            );
            assert!(
                !f.events.backend.store.has_pending_presentation_damage(),
                "{name}: the paint strands no presentation damage"
            );
        }
        let built = builds_per_output(&mut f, tick);
        assert_eq!(built, site.builds, "{name}: build routing per output");
        settle_clean(&mut f);
    }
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
    install_paint_windows(&mut fixture.scene);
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
    set_clip(&mut fixture.scene, GC_R, 10, 10, 20, 20);
    put_image(&mut fixture.scene, R, GC_R, 20, 20, 10, 10);
    let r = store_id(&fixture.scene, R).expect("R in store");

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

/// A structure change while output 0 waits for its flip (#388 follow-up). Each
/// output holds its own structure wake: output 1 builds once per change, and
/// output 0 keeps its wake until the flip retires.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn structure_wake_is_consumed_per_output() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    let flips =
        |f: &RecordingSceneFixture| [0, 1].map(|i| f.events.backend.scene.has_pending_page_flip(i));
    // Raising L (on output 0 only, overlapping nothing) is a structure change
    // that damages no drawable.
    let restack = |f: &mut RecordingSceneFixture| configure(f, L, 0x40, &[0]);
    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 50, 50);
    assert_eq!(builds_per_output(&mut f, tick), [1, 0]);
    assert_eq!(flips(&f), [true, false], "output 0 waits for its flip");

    restack(&mut f);
    assert_eq!(
        builds_per_output(&mut f, tick),
        [0, 1],
        "output 1 builds once"
    );
    assert_eq!(
        flips(&f),
        [true, false],
        "output 1 found nothing to compose"
    );
    for _ in 0..3 {
        assert_eq!(
            builds_per_output(&mut f, tick),
            [0, 0],
            "output 1 stays quiet"
        );
    }

    let mut delivered = std::collections::HashSet::new();
    assert!(retire_pending_flips(&mut f, &mut delivered, &mut 1_000));
    assert_eq!(
        builds_per_output(&mut f, tick),
        [1, 0],
        "output 0 kept its wake through the flip"
    );

    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 50, 50);
    builds_per_output(&mut f, tick);
    assert_eq!(
        flips(&f),
        [true, false],
        "output 0 waits for its flip again"
    );
    restack(&mut f);
    assert_eq!(
        builds_per_output(&mut f, tick),
        [0, 1],
        "a new change wakes output 1 again"
    );
    settle_clean(&mut f);
}

/// A paint into S that lands on both outputs, as a desktop-wide compositor
/// overlay or wallpaper does. Both outputs compose it in one tick, so neither
/// owes the other anything: no structure wake survives the tick and nothing
/// builds after the flips retire (#388: every presentation tick used to wake
/// every output for a second, empty build).
#[test]
#[ignore = "needs live Vulkan ICD"]
fn carried_damage_composed_everywhere_leaves_no_wake() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    assert_no_flip_pending(&f);
    // S is at x=700..900; 70..134 in S is 770..834 on root, across x=800.
    copy_area_at(&mut f, PIXMAP, S, GC_S, 70, 0, 64, 64);
    assert_eq!(builds_per_output(&mut f, tick), [1, 1]);
    assert_eq!(
        [0, 1].map(|i| f.events.backend.scene.has_pending_page_flip(i)),
        [true, true],
        "both outputs composed the paint"
    );
    assert!(
        !f.events.backend.scene.scene_structure_dirty,
        "no output owes the other a structure build"
    );
    let mut delivered = std::collections::HashSet::new();
    assert!(retire_pending_flips(&mut f, &mut delivered, &mut 1_000));
    assert_eq!(
        builds_per_output(&mut f, tick),
        [0, 0],
        "nothing builds after the flips retire"
    );
    settle_clean(&mut f);
}

/// The case the fan-out exists for: output 1 is waiting for its flip while
/// output 0 composes a paint that also lands on output 1, and output 0's
/// retire acks that paint in the store. Output 1 still composes it once its
/// own flip retires.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn carried_damage_reaches_an_output_that_was_flip_pending() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    let flips =
        |f: &RecordingSceneFixture| [0, 1].map(|i| f.events.backend.scene.has_pending_page_flip(i));
    let mut delivered = std::collections::HashSet::new();
    let mut frame = 1_000;
    copy_area_at(&mut f, PIXMAP, R, GC_R, 0, 0, 50, 50);
    assert_eq!(builds_per_output(&mut f, tick), [0, 1]);
    assert_eq!(flips(&f), [false, true], "output 1 waits for its flip");

    copy_area_at(&mut f, PIXMAP, S, GC_S, 70, 0, 64, 64);
    assert_eq!(builds_per_output(&mut f, tick), [1, 0]);
    assert_eq!(flips(&f), [true, true]);
    assert!(retire_output_flips(&mut f, 0, &mut delivered, &mut frame));
    assert_eq!(
        builds_per_output(&mut f, tick),
        [0, 0],
        "output 0 has nothing left; output 1 still waits"
    );

    assert!(retire_output_flips(&mut f, 1, &mut delivered, &mut frame));
    let pending_structure = build_cause(&f, 1, WalkCause::PendingStructure);
    assert_eq!(
        builds_per_output(&mut f, tick),
        [0, 1],
        "output 1 builds for the damage it missed"
    );
    assert_eq!(
        build_cause(&f, 1, WalkCause::PendingStructure),
        pending_structure + 1,
        "the store no longer holds the paint; only the fanned-out damage brings it"
    );
    assert_eq!(flips(&f), [false, true], "and composes it");
    settle_clean(&mut f);
}
