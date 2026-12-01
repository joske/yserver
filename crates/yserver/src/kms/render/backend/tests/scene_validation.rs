//! Scene validation (#388 plan 2): the generations that the kept visibility
//! state is validated against. Driven only through the production request
//! path; nothing here sets a generation by hand.

use super::{
    commit_identity::recording_scene::RecordingSceneFixture,
    paint_wake::{
        CW_BACK_PIXEL, CW_BACK_PIXMAP, CW_BORDER_PIXEL, CW_BORDER_PIXMAP, PaintIds,
        change_window_attributes, create_and_map, create_gc, put_image, settle, store_id,
        two_output_paint_fixture,
    },
    *,
};
use crate::kms::render::{
    scene::KeptCorruption,
    store::{DormantReason, DrawableId},
};
use yserver_core::resources::ROOT_WINDOW;
use yserver_protocol::x11::ResourceId;
use yserver_render::kms::render::scene_diff::SceneRole;

const PIXMAP: u32 = 0x0140_0241;
const GC_PIXMAP: u32 = 0x0140_0242;
const WINDOW: u32 = 0x0140_0243;
const WINDOW_PLAIN: u32 = 0x0140_0244;
const WINDOW_SHAPED: u32 = 0x0140_0245;
const CURSOR: u32 = 0x0140_0246;
const CURSOR_SOURCE: u32 = 0x0140_0247;
const CHILD_1: u32 = 0x0140_0248;
const CHILD_2: u32 = 0x0140_0249;
const CW_CURSOR: u32 = 0x4000;

fn u32s(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Create an InputOutput window of border width `border`, with no background
/// and no value list, and map it. Storage is allocated at map. With no
/// background, a size change migrates the content in place (`Migrate`).
fn create_plain_and_map(f: &mut RecordingSceneFixture, xid: u32, w: u16, h: u16, border: u16) {
    create_plain(f, xid, w, h, border);
    map_window(f, xid);
}

/// Create the window of [`create_plain_and_map`] without mapping it, at (10, 10).
fn create_plain(f: &mut RecordingSceneFixture, xid: u32, w: u16, h: u16, border: u16) {
    let mut body = u32s(&[xid, ROOT_WINDOW.0]);
    body.extend(10i16.to_le_bytes());
    body.extend(10i16.to_le_bytes());
    for v in [w, h, border, 1] {
        body.extend(v.to_le_bytes()); // width, height, border width, InputOutput
    }
    body.extend(u32s(&[0, 0])); // CopyFromParent, no value mask
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 1, 0, &body); // CreateWindow
}

/// MapWindow of `xid`.
fn map_window(f: &mut RecordingSceneFixture, xid: u32) {
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        8,
        0,
        &xid.to_le_bytes(),
    ); // MapWindow
}

/// UnmapWindow of `xid`.
fn unmap_window(f: &mut RecordingSceneFixture, xid: u32) {
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        10,
        0,
        &xid.to_le_bytes(),
    ); // UnmapWindow
}

/// ConfigureWindow of `xid` to a square `side` by `side`, border width
/// `border`, leaving the position as it is.
fn configure_square_border(f: &mut RecordingSceneFixture, xid: u32, side: u32, border: u32) {
    // Value mask 0x4 (width), 0x8 (height) and 0x10 (border width), in
    // mask-bit order.
    let mut body = u32s(&[xid]);
    body.extend(0x001cu16.to_le_bytes());
    body.extend(0u16.to_le_bytes());
    body.extend(side.to_le_bytes());
    body.extend(side.to_le_bytes());
    body.extend(border.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 12, 0, &body); // ConfigureWindow
}

fn configure_width(f: &mut RecordingSceneFixture, xid: u32, width: u32) {
    // Value mask 0x4 (width).
    let mut body = u32s(&[xid]);
    body.extend(0x0004u16.to_le_bytes());
    body.extend(0u16.to_le_bytes());
    body.extend(width.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 12, 0, &body); // ConfigureWindow
}

fn destroy_window(f: &mut RecordingSceneFixture, xid: u32) {
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        4,
        0,
        &xid.to_le_bytes(),
    ); // DestroyWindow
}

fn create_pixmap(f: &mut RecordingSceneFixture, pid: u32, depth: u8, w: u16, h: u16) {
    let mut body = u32s(&[pid, ROOT_WINDOW.0]);
    body.extend(w.to_le_bytes());
    body.extend(h.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 53, depth, &body); // CreatePixmap
}

fn free_pixmap(f: &mut RecordingSceneFixture, pid: u32) {
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        54,
        0,
        &pid.to_le_bytes(),
    ); // FreePixmap
}

/// SHAPE Rectangles (minor 1): one rectangle `(0, 0, w, h)`.
fn shape_rectangles(f: &mut RecordingSceneFixture, xid: u32, kind: u8, op: u8, w: u16, h: u16) {
    let mut body = vec![op, kind, 0, 0];
    body.extend(xid.to_le_bytes());
    body.extend([0u8; 4]); // x offset, y offset
    body.extend(0i16.to_le_bytes());
    body.extend(0i16.to_le_bytes());
    body.extend(0i16.to_le_bytes());
    body.extend(0i16.to_le_bytes());
    body.extend(w.to_le_bytes());
    body.extend(h.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 141, 1, &body);
}

/// SHAPE Mask (minor 2) with `pixmap` as the mask; 0 is None.
fn shape_mask(f: &mut RecordingSceneFixture, xid: u32, kind: u8, op: u8, pixmap: u32) {
    let mut body = vec![op, kind, 0, 0];
    body.extend(xid.to_le_bytes());
    body.extend([0u8; 4]); // x offset, y offset
    body.extend(pixmap.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 141, 2, &body);
}

/// SHAPE Combine (minor 3): `src` of `src_kind` combined into `xid`.
fn shape_combine(
    f: &mut RecordingSceneFixture,
    xid: u32,
    kind: u8,
    op: u8,
    src: u32,
    src_kind: u8,
) {
    let mut body = vec![op, kind, src_kind, 0];
    body.extend(xid.to_le_bytes());
    body.extend([0u8; 4]); // x offset, y offset
    body.extend(src.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 141, 3, &body);
}

/// SHAPE Offset (minor 4).
fn shape_offset(f: &mut RecordingSceneFixture, xid: u32, kind: u8, x: i16, y: i16) {
    let mut body = vec![kind, 0, 0, 0];
    body.extend(xid.to_le_bytes());
    body.extend(x.to_le_bytes());
    body.extend(y.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 141, 4, &body);
}

/// XFixes SetWindowShapeRegion (minor 21). Region 0 clears the shape.
fn xfixes_set_window_shape_region(f: &mut RecordingSceneFixture, xid: u32, kind: u8, region: u32) {
    let mut body = xid.to_le_bytes().to_vec();
    body.extend([kind, 0, 0, 0]);
    body.extend(0i16.to_le_bytes());
    body.extend(0i16.to_le_bytes());
    body.extend(region.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 140, 21, &body);
}

/// Pixmap churn (create, paint, free) is not a topology change: nothing
/// visibility reads is bound to a pixmap.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn pixmap_churn_leaves_topology_unchanged() {
    let Some((mut f, _)) = two_output_paint_fixture() else {
        return;
    };
    let t0 = f.events.backend.store.topology_generation();
    create_pixmap(&mut f, PIXMAP, 24, 64, 64);
    let t1 = f.events.backend.store.topology_generation();
    create_gc(&mut f, GC_PIXMAP, PIXMAP);
    put_image(&mut f, PIXMAP, GC_PIXMAP, 16, 16, 0, 0);
    let t2 = f.events.backend.store.topology_generation();
    free_pixmap(&mut f, PIXMAP);
    let t3 = f.events.backend.store.topology_generation();
    assert_eq!(t0, t1, "CreatePixmap moves no topology");
    assert_eq!(t1, t2, "PutImage into a pixmap moves no topology");
    assert_eq!(t2, t3, "FreePixmap moves no topology");
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

/// Window binding changes (storage allocated at map, reallocated by a size
/// change, released by destroy) each move the topology.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn window_binding_changes_move_topology() {
    let Some((mut f, _)) = two_output_paint_fixture() else {
        return;
    };
    let t0 = f.events.backend.store.topology_generation();
    create_plain_and_map(&mut f, WINDOW_PLAIN, 100, 100, 0);
    let t1 = f.events.backend.store.topology_generation();
    assert_ne!(t0, t1, "MapWindow allocates the window's storage");
    configure_width(&mut f, WINDOW_PLAIN, 120);
    let t2 = f.events.backend.store.topology_generation();
    assert_ne!(t1, t2, "a resize reallocates the window's storage");
    destroy_window(&mut f, WINDOW_PLAIN);
    let t3 = f.events.backend.store.topology_generation();
    assert_ne!(t2, t3, "DestroyWindow releases the window's binding");
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

/// A border width change that keeps the outer extent moves the content
/// offset, which visibility reads, with no other topology bump.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn content_offset_change_moves_topology() {
    let Some((mut f, _)) = two_output_paint_fixture() else {
        return;
    };
    create_plain_and_map(&mut f, WINDOW, 100, 100, 2);
    settle(&mut f);
    let t0 = f.events.backend.store.topology_generation();
    // Outer extent 100 + 2*2 = 104 stays 98 + 2*3 = 104, both ways.
    configure_square_border(&mut f, WINDOW, 98, 3);
    let t1 = f.events.backend.store.topology_generation();
    assert_ne!(t0, t1, "the content offset changed");
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

/// Every production writer of the bounding and clip shapes moves
/// `shape_generation`: SHAPE Rectangles, Mask, Combine and Offset on both
/// kinds, and XFixes SetWindowShapeRegion clearing a region (region 0). All of them reach
/// `set_shape_rectangles` (`portable/windows.rs`), which holds the bump.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn every_shape_request_moves_shape_generation() {
    let Some((mut f, _)) = two_output_paint_fixture() else {
        return;
    };
    create_plain_and_map(&mut f, WINDOW_SHAPED, 100, 100, 0);
    settle(&mut f);
    // Each step names the request and the kind it writes.
    type Step = fn(&mut RecordingSceneFixture);
    let steps: [(&str, Step); 8] = [
        ("Rectangles bounding", |f| {
            shape_rectangles(f, WINDOW_SHAPED, 0, 0, 50, 50)
        }),
        ("Mask bounding none", |f| {
            shape_mask(f, WINDOW_SHAPED, 0, 0, 0)
        }),
        ("Combine bounding", |f| {
            shape_combine(f, WINDOW_SHAPED, 0, 0, WINDOW_SHAPED, 0)
        }),
        ("Offset bounding", |f| {
            shape_offset(f, WINDOW_SHAPED, 0, 1, 1)
        }),
        ("Rectangles clip", |f| {
            shape_rectangles(f, WINDOW_SHAPED, 1, 0, 40, 40)
        }),
        ("Mask clip none", |f| shape_mask(f, WINDOW_SHAPED, 1, 0, 0)),
        ("Combine clip", |f| {
            shape_combine(f, WINDOW_SHAPED, 1, 0, WINDOW_SHAPED, 1)
        }),
        ("Offset clip", |f| shape_offset(f, WINDOW_SHAPED, 1, 2, 2)),
    ];
    for (name, step) in steps {
        let before = f.events.backend.shape_generation;
        step(&mut f);
        let after = f.events.backend.shape_generation;
        assert_ne!(before, after, "{name} must move shape_generation");
    }
    // XFixes requests are refused until the client's QueryVersion (major 5).
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        140,
        0,
        &u32s(&[5, 0]),
    ); // XFixes QueryVersion
    // SetWindowShapeRegion with region 0 clears a shape that is set, so each
    // kind is set first (unmeasured) and the clear is measured alone.
    for (kind, name) in [
        (0u8, "XFixes region clear bounding"),
        (1, "XFixes region clear clip"),
    ] {
        shape_rectangles(&mut f, WINDOW_SHAPED, kind, 0, 30, 30);
        let before = f.events.backend.shape_generation;
        xfixes_set_window_shape_region(&mut f, WINDOW_SHAPED, kind, 0);
        let after = f.events.backend.shape_generation;
        assert_ne!(before, after, "{name} must move shape_generation");
    }
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

// ── Kept visibility (#388 plan 2, Task 3) ────────────────────────────

const U: u32 = 0x0140_0250;
const C: u32 = 0x0140_0251;
const GC_U: u32 = 0x0140_0252;
const W_DRI3: u32 = 0x0140_0253;
const GC_W_DRI3: u32 = 0x0140_0254;
const NAMED_PIXMAP: u32 = 0x0140_0255;
/// Composite request minors (major 144).
const COMPOSITE_REDIRECT_WINDOW: u8 = 1;
const COMPOSITE_NAME_WINDOW_PIXMAP: u8 = 6;
const COMPOSITE_MAJOR: u8 = 144;

/// One scheduled tick, with the GPU work it submitted waited for.
fn tick(f: &mut RecordingSceneFixture) {
    Backend::maybe_composite(&mut f.events.backend).expect("tick");
    f.events.wait_for_submitted_gpu_work();
}

/// Lifetime `(full, valid)` scene builds on `output`.
fn build_kinds(f: &RecordingSceneFixture, output: usize) -> (u64, u64) {
    f.events.backend.telemetry.lifetime.build_kinds(output)
}

/// CopyArea of the fixture's root-depth source pixmap into `dst` at (`dst_x`, `dst_y`).
fn copy_area_at(
    f: &mut RecordingSceneFixture,
    src: u32,
    dst: u32,
    gc: u32,
    dst_x: i16,
    dst_y: i16,
    w: u16,
    h: u16,
) {
    let mut body = u32s(&[src, dst, gc]);
    body.extend(0i16.to_le_bytes()); // source x
    body.extend(0i16.to_le_bytes()); // source y
    body.extend(dst_x.to_le_bytes());
    body.extend(dst_y.to_le_bytes());
    body.extend(w.to_le_bytes());
    body.extend(h.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 62, 0, &body); // CopyArea
}

/// ConfigureWindow moving `xid` to x = `x`.
fn move_window_x(f: &mut RecordingSceneFixture, xid: u32, x: i32) {
    let mut body = u32s(&[xid]);
    body.extend(1u16.to_le_bytes()); // value mask: x
    body.extend(0u16.to_le_bytes());
    body.extend(x.to_le_bytes());
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 12, 0, &body); // ConfigureWindow
}

/// Composite RedirectWindow of `xid` (Automatic when `manual` is false).
fn redirect_window(f: &mut RecordingSceneFixture, xid: u32, manual: bool) {
    let mut body = xid.to_le_bytes().to_vec();
    body.extend_from_slice(&[u8::from(manual), 0, 0, 0]);
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        COMPOSITE_MAJOR,
        COMPOSITE_REDIRECT_WINDOW,
        &body,
    );
}

/// Composite NameWindowPixmap of `window` as `pixmap`.
fn name_window_pixmap(f: &mut RecordingSceneFixture, window: u32, pixmap: u32) {
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        COMPOSITE_MAJOR,
        COMPOSITE_NAME_WINDOW_PIXMAP,
        &u32s(&[window, pixmap]),
    );
}

/// The kept geometry of output 0 reproduces a fresh `On` walk over the live
/// state: the pair's valid-path build equals the fresh build.
fn assert_valid_matches_fresh(f: &mut RecordingSceneFixture) {
    let (valid, fresh) = f
        .events
        .backend
        .scene_build_pair_for_tests(0)
        .expect("output 0 has kept visibility matching the live state");
    assert_eq!(
        valid.diff(&fresh),
        None,
        "the valid-path build must equal a fresh walk"
    );
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn paint_ticks_on_kept_visibility() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    assert_valid_matches_fresh(&mut f);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (0, 1),
        "a paint on kept visibility is one valid build and no full walk"
    );
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn pixmap_churn_keeps_visibility_valid() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    // Allocating and freeing a pixmap changes no window-side walk input.
    create_pixmap(&mut f, PIXMAP, 24, 16, 16);
    free_pixmap(&mut f, PIXMAP);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (0, 1),
        "pixmap churn leaves the next tick valid"
    );
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn covered_paint_on_a_valid_tick_goes_dormant_and_heals() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    // U sits on output 0 only; C is raised above its right part.
    create_and_map(&mut f, U, 400, 400, 100, 100);
    create_gc(&mut f, GC_U, U);
    create_and_map(&mut f, C, 450, 400, 100, 100);
    settle(&mut f);
    let u_id = store_id(&f, U).expect("U in store");
    // Paint only the covered part of U: absolute x 450..470.
    let before = build_kinds(&f, 0);
    copy_area_at(&mut f, ids.pixmap, U, GC_U, 50, 0, 20, 20);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (0, 1),
        "valid tick"
    );
    let observed = f
        .events
        .backend
        .last_tick_build_for_tests(0)
        .expect("the tick built output 0");
    assert!(
        observed.content_hidden > 0,
        "the covered paint classifies Hidden on the valid tick"
    );
    assert_eq!(
        f.events.backend.store.dormant_for_tests(u_id),
        Some(DormantReason::HiddenDamage),
        "a valid tick feeds dormancy like a walk"
    );
    // Move C away: the mover's structure walks in full and U's damage composes.
    let before = build_kinds(&f, 0);
    move_window_x(&mut f, C, -200);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (1, 0),
        "full walk"
    );
    settle(&mut f);
    // U heals: once its damage composed, it is no longer dormant and nothing of
    // its damage is left behind (a dormant drawable is hidden from the
    // pending check, so this is checked directly).
    assert_eq!(
        f.events.backend.store.dormant_for_tests(u_id),
        None,
        "U is undormant after its cover moved away"
    );
    assert!(
        f.events
            .backend
            .store
            .peek_presentation_damage(u_id)
            .is_none_or(|snap| snap.region.is_empty()),
        "U's damage composed and nothing of it is left"
    );
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

#[test]
#[ignore = "needs a live Vulkan ICD with dma-buf export"]
fn dri3_promotion_is_read_live_on_a_valid_tick() {
    let Some((mut f, _ids)) = two_output_paint_fixture() else {
        return;
    };
    create_and_map(&mut f, W_DRI3, 20, 300, 120, 120);
    create_gc(&mut f, GC_W_DRI3, W_DRI3);
    settle(&mut f);
    let full_before_redirect = build_kinds(&f, 0).0;
    redirect_window(&mut f, W_DRI3, false);
    name_window_pixmap(&mut f, W_DRI3, NAMED_PIXMAP);
    settle(&mut f);
    assert!(
        build_kinds(&f, 0).0 > full_before_redirect,
        "the redirect and naming are structure changes: a full walk"
    );
    let w_id = store_id(&f, W_DRI3).expect("W in store");
    let backing = f
        .events
        .backend
        .store
        .redirected_target(w_id)
        .expect("W redirects to a backing");
    let old_view = f
        .events
        .backend
        .store
        .get(backing)
        .expect("backing")
        .storage
        .sample_view;
    // Export the named pixmap through the DRI3 entry point, as tests/dri3.rs does.
    let named_host = f
        .events
        .state
        .resources
        .pixmap(ResourceId(NAMED_PIXMAP))
        .and_then(|p| p.host_xid.map(|h| h.as_raw()))
        .expect("named pixmap has a host handle");
    match Backend::dri3_export_pixmap_buffers(&mut f.events.backend, named_host) {
        Ok(_) => {}
        Err(e) if e.to_string().contains("ERROR_FORMAT_NOT_SUPPORTED") => {
            eprintln!("skip: ICD cannot export dma-bufs (lavapipe on CI): {e}");
            return;
        }
        Err(e) => panic!("export the named pixmap: {e}"),
    }
    let new_view = f
        .events
        .backend
        .store
        .get(backing)
        .expect("backing")
        .storage
        .sample_view;
    assert_ne!(old_view, new_view, "the promotion changed the sample view");
    let before = build_kinds(&f, 0);
    put_image(&mut f, W_DRI3, GC_W_DRI3, 20, 20, 0, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (0, 1),
        "valid tick"
    );
    let observed = f
        .events
        .backend
        .last_tick_build_for_tests(0)
        .expect("the tick built output 0");
    assert!(
        observed.draw_views.contains(&new_view) && !observed.draw_views.contains(&old_view),
        "the valid tick samples the promoted view, read live"
    );
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

/// A pointer motion to (`x`, `y`) through the backend's host-input entry point.
fn pointer_motion(f: &mut RecordingSceneFixture, x: i32, y: i32) {
    Backend::on_host_input(
        &mut f.events.backend,
        &mut f.events.state,
        yserver_core::core_loop::message::HostInputEvent::PointerMotion {
            origin: yserver_core::core_loop::InputOrigin::NestedHost,
            motion_delta: None,
            device_axes: None,
            x,
            y,
            time: 0,
            relative: false,
            dx: 0,
            dy: 0,
        },
    );
}

/// A 16x16 ARGB root cursor defined through the Backend trait, as the cursor
/// tests do: the scene then draws it in software on output 0.
fn define_root_argb_cursor(f: &mut RecordingSceneFixture) {
    let root = f.events.backend.core.window_id;
    let source = Backend::create_pixmap(&mut f.events.backend, None, 32, 16, 16)
        .expect("cursor source pixmap");
    Backend::put_image(
        &mut f.events.backend,
        None,
        source.as_raw(),
        32,
        16,
        16,
        0,
        0,
        &[0x12, 0x34, 0x56, 0xff].repeat(16 * 16),
    )
    .expect("cursor pixels");
    let picture = Backend::render_create_picture(
        &mut f.events.backend,
        None,
        yserver_core::backend::AnyHandle::Pixmap(source),
        0,
        0,
        &[],
    )
    .expect("cursor picture")
    .expect("picture handle");
    let cursor = Backend::render_create_cursor(&mut f.events.backend, None, picture, 2, 1)
        .expect("cursor")
        .expect("cursor handle");
    Backend::render_free_picture(&mut f.events.backend, None, picture.as_raw())
        .expect("free cursor picture");
    Backend::free_pixmap(&mut f.events.backend, None, source.as_raw()).expect("free source");
    Backend::define_cursor(&mut f.events.backend, None, root, cursor.as_raw())
        .expect("define root cursor");
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn cursor_motion_and_present_keep_visibility_valid() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    define_root_argb_cursor(&mut f);
    settle(&mut f);
    // Software-cursor motion changes the cursor's position, not any walk input.
    pointer_motion(&mut f, 300, 200);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (0, 1),
        "valid tick"
    );
    let first = f
        .events
        .backend
        .last_tick_build_for_tests(0)
        .and_then(|b| b.software_cursor_rect)
        .expect("the fixture draws a software cursor on output 0");
    // Retire the first tick's flip before the next round.
    settle(&mut f);
    // Stands in for a deferred Present: its copy (the paint above) and then
    // `mark_dirty` (`present_ext.rs:786`). The Present request path itself is
    // not set up here; see the Task 3 report.
    Backend::mark_dirty(&mut f.events.backend);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    pointer_motion(&mut f, 340, 260);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (0, 1),
        "valid tick"
    );
    let second = f
        .events
        .backend
        .last_tick_build_for_tests(0)
        .and_then(|b| b.software_cursor_rect)
        .expect("the software cursor is still drawn");
    assert_ne!(first, second, "the cursor moved");
    assert_eq!(
        (
            second.offset.x - first.offset.x,
            second.offset.y - first.offset.y
        ),
        (40, 60),
        "the software cursor draw moved with the pointer"
    );
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

// ── Structural families (#388 plan 2, Task 4) ────────────────────────

/// The fixture's window L (`paint_wake`), on output 0.
const LEFT: u32 = 0x0140_0201;
const W_MAP: u32 = 0x0140_0246;
const W_UNMAP: u32 = 0x0140_0247;
const W_DESTROY: u32 = 0x0140_0248;
const COMPOSITE_REDIRECT_SUBWINDOWS: u8 = 2;
const COMPOSITE_UNREDIRECT_WINDOW: u8 = 3;
const COMPOSITE_GET_OVERLAY_WINDOW: u8 = 7;
/// ConfigureWindow value-mask bit for stack mode.
const CONFIGURE_STACK_MODE: u16 = 0x0040;

type Step = fn(&mut RecordingSceneFixture, &PaintIds);

/// One structural family (spec test 2). `setup` runs before the first settle
/// and builds the structure the change needs. `change` is the production
/// request under test. `output` is the output whose build is measured; its
/// valid-tick paint lands on a window of that output.
struct Family {
    name: &'static str,
    output: usize,
    setup: Step,
    change: Step,
    /// What the row's mutation removes from `KeptVisibility::matches`.
    mutation: &'static str,
    /// A window whose store id must survive the change (the in-place path).
    keep_id: Option<u32>,
    /// A redirected window whose pre-change backing view must leave the draw list.
    old_backing: Option<u32>,
}

fn nothing(_: &mut RecordingSceneFixture, _: &PaintIds) {}

/// The eleven structural families of the plan, with the map, unmap and
/// destroy requests split so each assertion is independent.
fn families() -> Vec<Family> {
    vec![
        Family {
            name: "position-only configure",
            output: 0,
            setup: nothing,
            change: |f, ids| move_window_x(f, ids.l, 30),
            mutation: "windows_generation",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "restack",
            output: 0,
            setup: nothing,
            change: |f, ids| restack_above(f, ids.l),
            mutation: "windows_generation + top_level_order",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "shape",
            output: 0,
            setup: nothing,
            change: |f, ids| shape_rectangles(f, ids.l, 0, 0, 50, 50),
            mutation: "shape_generation",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "redirect",
            output: 0,
            setup: nothing,
            change: |f, ids| redirect_window(f, ids.l, false),
            mutation: "topology",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "unredirect",
            output: 0,
            setup: |f, ids| redirect_window(f, ids.l, false),
            change: |f, ids| unredirect_window(f, ids.l),
            mutation: "topology",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "participation",
            output: 0,
            setup: nothing,
            change: |f, _| redirect_subwindows_manual(f, ROOT_WINDOW.0),
            mutation: "topology",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "in-place content offset",
            output: 0,
            setup: |f, _| {
                create_plain_and_map(f, WINDOW, 100, 100, 2);
                move_window_x(f, WINDOW, 400);
            },
            change: |f, _| configure_square_border(f, WINDOW, 98, 3),
            mutation: "topology + windows_generation",
            keep_id: Some(WINDOW),
            old_backing: None,
        },
        Family {
            name: "map",
            output: 0,
            setup: |f, _| {
                create_plain(f, W_MAP, 100, 100, 0);
                move_window_x(f, W_MAP, 400);
            },
            change: |f, _| map_window(f, W_MAP),
            mutation: "topology + windows_generation",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "unmap",
            output: 0,
            setup: |f, _| {
                create_plain_and_map(f, W_UNMAP, 100, 100, 0);
                move_window_x(f, W_UNMAP, 400);
            },
            change: |f, _| unmap_window(f, W_UNMAP),
            mutation: "topology + windows_generation + top_level_order",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "destroy",
            output: 0,
            setup: |f, _| {
                create_plain_and_map(f, W_DESTROY, 100, 100, 0);
                move_window_x(f, W_DESTROY, 400);
            },
            change: |f, _| destroy_window(f, W_DESTROY),
            mutation: "topology + windows_generation + top_level_order",
            keep_id: None,
            old_backing: None,
        },
        // The count check pins the draw_views assertion: a count failure returns
        // first, so under a mutation that also breaks the view this row reports
        // the count, not the view.
        Family {
            name: "redirected resize",
            output: 0,
            setup: |f, ids| redirect_window(f, ids.l, false),
            change: |f, ids| configure_width(f, ids.l, 150),
            mutation: "topology + windows_generation",
            keep_id: None,
            old_backing: Some(LEFT),
        },
        Family {
            name: "COW materialization",
            output: 0,
            setup: nothing,
            change: |f, _| get_overlay_window(f, ROOT_WINDOW.0),
            mutation: "topology + windows_generation + cow_host_xid + top_level_order",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "root resize",
            output: 0,
            setup: nothing,
            change: |f, _| set_root_width(f, 1700),
            // The Root rebind (topology) carries a root resize. `replay_kept`
            // returning false for an unresolved kept source is the guard for a
            // broken invariant, not a carrier: the root's drawable id changes, so
            // the kept root node no longer resolves. The mutation removes both
            // guards, as spec test 2 requires where two inputs cover one path.
            mutation: "topology + replay_kept skips an unresolved source",
            keep_id: None,
            old_backing: None,
        },
        Family {
            name: "output layout",
            output: 1,
            // The per-CRTC tests attach the outputs to one render route first.
            setup: |f, _| {
                super::per_crtc_config::use_same_device_route(&mut f.events.backend);
            },
            change: |f, _| move_output_origin(f, 1, 820),
            mutation: "OutputLayout",
            keep_id: None,
            old_backing: None,
        },
    ]
}

/// Lifetime build delta `(full, valid)` on `output` for one tick.
fn ticked(f: &mut RecordingSceneFixture, output: usize) -> (u64, u64) {
    let before = build_kinds(f, output);
    tick(f);
    let after = build_kinds(f, output);
    (after.0 - before.0, after.1 - before.1)
}

/// The sample view of the backing that `xid` redirects to, if any.
fn backing_view(f: &RecordingSceneFixture, xid: u32) -> Option<ash::vk::ImageView> {
    let window = store_id(f, xid)?;
    let backing = f.events.backend.store.redirected_target(window)?;
    Some(f.events.backend.store.get(backing)?.storage.sample_view)
}

/// Run one family on a fresh fixture: a valid tick, the change, one tick that
/// must walk in full, then the rebuilt state checked against a fresh walk and
/// the next unchanged tick checked valid.
fn check_family(
    f: &mut RecordingSceneFixture,
    ids: &PaintIds,
    family: &Family,
) -> Result<(), String> {
    (family.setup)(f, ids);
    settle(f);
    let out = family.output;
    let (paint, gc) = if out == 0 {
        (ids.l, ids.gc_l)
    } else {
        (ids.r, ids.gc_r)
    };
    let kept_id = family.keep_id.and_then(|xid| store_id(f, xid));
    let old_view = family.old_backing.and_then(|xid| backing_view(f, xid));

    copy_area_at(f, ids.pixmap, paint, gc, 0, 0, 64, 64);
    let pre = ticked(f, out);
    if pre != (0, 1) {
        return Err(format!(
            "before the change the tick was full {} / valid {}, expected a valid tick",
            pre.0, pre.1
        ));
    }
    settle(f);

    (family.change)(f, ids);
    let post = ticked(f, out);
    if post != (1, 0) {
        return Err(format!(
            "the change's tick was full {} / valid {}, expected one full walk",
            post.0, post.1
        ));
    }
    let observed = f
        .events
        .backend
        .last_tick_build_for_tests(out)
        .ok_or("the change's tick left no observation")?;
    if let Some(view) = old_view
        && observed.draw_views.contains(&view)
    {
        return Err("the old backing's view is still drawn after the resize".into());
    }
    if let Some(kept) = kept_id
        && store_id(f, family.keep_id.unwrap_or_default()) != Some(kept)
    {
        return Err("the window's storage was reallocated instead of updated in place".into());
    }

    let (valid, fresh) = f
        .events
        .backend
        .scene_build_pair_for_tests(out)
        .ok_or("no kept visibility matches the live state after the full walk")?;
    if let Some(diff) = valid.diff(&fresh) {
        return Err(format!(
            "the kept build differs from a fresh walk: {diff:?}"
        ));
    }

    settle(f);
    copy_area_at(f, ids.pixmap, paint, gc, 0, 0, 64, 64);
    let next = ticked(f, out);
    if next != (0, 1) {
        return Err(format!(
            "the next unchanged tick was full {} / valid {}, expected a valid tick",
            next.0, next.1
        ));
    }
    settle(f);
    if f.events.backend.store.has_pending_presentation_damage() {
        return Err("presentation damage is stranded after settle".into());
    }
    Ok(())
}

/// Every structural family invalidates the kept visibility of its output: the
/// first tick after the request walks in full, and the next unchanged tick is
/// valid. Each row runs on a fresh fixture, so one failing row cannot hide the
/// others, and all failing rows are reported together. Each row names what its
/// mutation removes from `KeptVisibility::matches`. A removal that leaves a row
/// passing names a carrier elsewhere instead (see the root and layout rows).
#[test]
#[ignore = "needs live Vulkan ICD"]
fn each_structural_change_walks_in_full() {
    let mut failures = Vec::new();
    for family in families() {
        let Some((mut f, ids)) = two_output_paint_fixture() else {
            return;
        };
        if let Err(e) = check_family(&mut f, &ids, &family) {
            failures.push(format!(
                "[{} | mutation: {}] {e}",
                family.name, family.mutation
            ));
        }
        f.finish();
    }
    assert!(
        failures.is_empty(),
        "structural families that did not invalidate:\n{}",
        failures.join("\n")
    );
}

/// ConfigureWindow of `xid` to stack mode Above (the top of its siblings).
fn restack_above(f: &mut RecordingSceneFixture, xid: u32) {
    let mut body = u32s(&[xid]);
    body.extend(CONFIGURE_STACK_MODE.to_le_bytes());
    body.extend(0u16.to_le_bytes());
    body.extend(0u32.to_le_bytes()); // Above
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 12, 0, &body); // ConfigureWindow
}

/// Composite UnredirectWindow of `xid`: window, then the update byte (unused)
/// and padding, the same eight bytes as RedirectWindow.
fn unredirect_window(f: &mut RecordingSceneFixture, xid: u32) {
    let mut body = xid.to_le_bytes().to_vec();
    body.extend_from_slice(&[0, 0, 0, 0]);
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        COMPOSITE_MAJOR,
        COMPOSITE_UNREDIRECT_WINDOW,
        &body,
    );
}

/// Composite RedirectSubwindows of `window` in Manual mode.
fn redirect_subwindows_manual(f: &mut RecordingSceneFixture, window: u32) {
    let mut body = window.to_le_bytes().to_vec();
    body.extend_from_slice(&[1, 0, 0, 0]); // update mode: Manual
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        COMPOSITE_MAJOR,
        COMPOSITE_REDIRECT_SUBWINDOWS,
        &body,
    );
}

/// Composite GetOverlayWindow of `window`: materializes the COW.
fn get_overlay_window(f: &mut RecordingSceneFixture, window: u32) {
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        COMPOSITE_MAJOR,
        COMPOSITE_GET_OVERLAY_WINDOW,
        &window.to_le_bytes(),
    );
}

/// RANDR SetScreenSize: the logical screen becomes `width` by 600.
fn set_root_width(f: &mut RecordingSceneFixture, width: u16) {
    Backend::set_logical_screen_size(&mut f.events.backend, width, 600)
        .expect("logical screen resize");
}

/// A position-only RANDR CRTC move of output `idx` to x = `x`: the same
/// 800x600 mode at 60 Hz as the fixture's outputs. The caller attaches the
/// outputs to one render route first (the output layout row's setup).
fn move_output_origin(f: &mut RecordingSceneFixture, idx: usize, x: i32) {
    let backend = &mut f.events.backend;
    let name = backend.platform.outputs[idx].key.connector_name.clone();
    let output_id = Backend::randr_outputs_and_modes(backend)
        .0
        .into_iter()
        .find(|o| o.name == name)
        .expect("output in the RandR projection")
        .output_id;
    let mode = yserver_core::backend::ModeSpec {
        width: 800,
        height: 600,
        vrefresh: 60,
        user_timing: None,
    };
    Backend::apply_crtc_config(backend, output_id, &name, Some(mode), x, 0)
        .expect("CRTC origin move");
}

/// Power executor that accepts every modeset and disable: the per-CRTC tests'
/// `PowerLog` without the log.
struct PowerAccept;

impl crate::kms::render::platform::OutputPowerExecutor for PowerAccept {
    fn disable(
        &self,
        _device: &crate::drm::Device,
        _output: &crate::platform::drm::Output,
    ) -> std::io::Result<()> {
        Ok(())
    }

    fn enable(
        &self,
        _device: &crate::drm::Device,
        _output: &crate::platform::drm::Output,
        _framebuffer: ::drm::control::framebuffer::Handle,
    ) -> std::io::Result<()> {
        Ok(())
    }

    fn disable_device(&self, _device: &crate::drm::Device) -> std::io::Result<()> {
        Ok(())
    }
}

/// Review Focus 5 (rebuild): a same-size per-CRTC modeset of output 0 to
/// 800x600 at 240 Hz, the path the per-CRTC tests drive on the two-output
/// fixture. It rebuilds output 0 (`rebuild_output`), replacing its state, so
/// output 0's next tick walks in full. Mutation: `rebuild_output` carries the
/// old kept state across.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn output_rebuild_drops_kept_visibility() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    let pre = ticked(&mut f, 0);
    assert_eq!(pre, (0, 1), "output 0 is valid before the modeset");
    settle(&mut f);

    let backend = &mut f.events.backend;
    super::per_crtc_config::use_same_device_route(backend);
    backend
        .platform
        .for_tests_set_output_power_executor(std::rc::Rc::new(PowerAccept));
    let name = backend.platform.outputs[0].key.connector_name.clone();
    let timing = crate::platform::drm::Mode {
        name: "800x600".into(),
        width: 800,
        height: 600,
        vrefresh: 240,
        ..Default::default()
    };
    let mut discovered = super::randr::clone_test_drm_output(&backend.platform.outputs[0].output);
    discovered.picked = timing.clone();
    discovered.modes.push(timing);
    backend.pstate.crtc_config_discovery_override = Some(discovered);
    let output_id = Backend::randr_outputs_and_modes(backend)
        .0
        .into_iter()
        .find(|o| o.name == name)
        .expect("output 0 in the RandR projection")
        .output_id;
    let mode = yserver_core::backend::ModeSpec {
        width: 800,
        height: 600,
        vrefresh: 240,
        user_timing: None,
    };
    assert!(
        Backend::apply_crtc_config(backend, output_id, &name, Some(mode), 0, 0)
            .expect("same-size 240 Hz modeset"),
        "the modeset applied"
    );

    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    let post = ticked(&mut f, 0);
    assert_eq!(
        post,
        (1, 0),
        "output 0's first tick after the rebuild walks in full"
    );
    assert_valid_matches_fresh_on(&mut f, 0);
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

/// `assert_valid_matches_fresh` for an output other than 0.
fn assert_valid_matches_fresh_on(f: &mut RecordingSceneFixture, output: usize) {
    let (valid, fresh) = f
        .events
        .backend
        .scene_build_pair_for_tests(output)
        .expect("the output has kept visibility matching the live state");
    assert_eq!(
        valid.diff(&fresh),
        None,
        "the valid-path build must equal a fresh walk"
    );
}

/// Spec test 5. S spans both outputs. Output 1 has a flip pending, so its
/// damage waits. A PutImage confined to S's output-1 side is damage on output
/// 1 only, and output 0's valid tick classifies it as other-output content:
/// output 0 composes nothing from it. Retiring the flip composes it on output 1.
/// Mutation: the valid path passes an empty `elsewhere`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn other_output_damage_on_a_valid_tick() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    // Output 0 gets a valid kept state from a paint of its own window.
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    tick(&mut f);
    settle(&mut f);
    assert_valid_matches_fresh_on(&mut f, 0);
    // Output 1 composes a frame and its flip stays pending.
    copy_area_at(&mut f, ids.pixmap, ids.r, ids.gc_r, 0, 0, 64, 64);
    tick(&mut f);
    assert!(
        f.events.backend.scene.has_pending_page_flip(1),
        "output 1's flip is pending for this scenario"
    );
    assert!(
        !f.events.backend.scene.has_pending_page_flip(0),
        "output 0 has no flip pending before the damage tick"
    );
    // S's output-1 side: S is at x 700..900, so local x 100..200 is output 1.
    put_image(&mut f, ids.s, ids.gc_s, 50, 50, 100, 0);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (0, 1),
        "output 0 runs a valid tick for output 1's damage"
    );
    let observed = f
        .events
        .backend
        .last_tick_build_for_tests(0)
        .expect("output 0 built");
    assert!(
        observed.content_other_output > 0,
        "the damage classifies OtherOutput on output 0"
    );
    assert!(
        !f.events.backend.scene.has_pending_page_flip(0),
        "output 0 queued no flip on the damage tick"
    );
    assert_eq!(
        observed.carried, 0,
        "output 0 carried none of output 1's damage"
    );
    // Retire the flip: output 1 composes its damage.
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

// ── Damage audit and the unresolved-source fallback (#388 plan 2, Task 5) ──

/// Whether `build` drew the root and the window whose store id is `l_id`.
fn draws_root_and_l(
    build: &crate::kms::render::scene::SceneBuildObservation,
    l_id: DrawableId,
) -> bool {
    build.participants.iter().any(|p| p.role == SceneRole::Root)
        && build
            .participants
            .iter()
            .any(|p| p.generation == l_id.as_u64())
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn audit_repairs_a_wrong_kept_state() {
    if std::env::var_os("YSERVER_DAMAGE_AUDIT").is_none() {
        println!("skipping: run with YSERVER_DAMAGE_AUDIT=1");
        return;
    }
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    let l_id = store_id(&f, ids.l).expect("L has a store id");
    f.events
        .backend
        .scene
        .corrupt_kept_visibility_for_tests(0, KeptCorruption::DropRootNode);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    tick(&mut f);
    assert_eq!(
        f.events.backend.scene.validation_mismatches_for_tests(),
        1,
        "the audit counts the wrong kept state once"
    );
    let built = f
        .events
        .backend
        .last_tick_build_for_tests(0)
        .expect("the tick built output 0");
    assert!(
        draws_root_and_l(&built, l_id),
        "the tick used the full walk's result, not the wrong kept state"
    );
    settle(&mut f);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (0, 1),
        "the second paint is a valid tick: the kept state was replaced"
    );
    assert_eq!(
        f.events.backend.scene.validation_mismatches_for_tests(),
        1,
        "the valid tick after the repair finds no new mismatch"
    );
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

/// The cursor fields `scene_build_diff` reports, by name.
const CURSOR_FIELDS: [&str; 4] = [
    "cursor_assignment",
    "new_cursor_rect",
    "cursor_record_version",
    "software_cursor_tail",
];

#[test]
#[ignore = "needs live Vulkan ICD"]
fn scene_build_diff_compares_cursor_results() {
    let Some((mut f, _ids)) = two_output_paint_fixture() else {
        return;
    };
    define_root_argb_cursor(&mut f);
    settle(&mut f);
    let (first_valid, first_fresh) = f
        .events
        .backend
        .scene_build_pair_for_tests(0)
        .expect("output 0 has kept visibility matching the live state");
    // Software-cursor motion changes the cursor's footprint, no walk input.
    pointer_motion(&mut f, 340, 260);
    let (second_valid, second_fresh) = f
        .events
        .backend
        .scene_build_pair_for_tests(0)
        .expect("cursor motion leaves the kept visibility valid");
    let named = first_valid
        .diff(&second_valid)
        .expect("the two valid builds differ: the cursor moved");
    assert!(
        CURSOR_FIELDS.contains(&named.as_str()),
        "the difference is named as a cursor result, got {named}"
    );
    assert_eq!(
        first_fresh.diff(&second_fresh).as_deref(),
        Some(named.as_str()),
        "the two fresh builds name the same difference"
    );
    settle(&mut f);
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn dead_source_walks_in_full_on_the_same_tick() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    let l_id = store_id(&f, ids.l).expect("L has a store id");
    f.events
        .backend
        .scene
        .corrupt_kept_visibility_for_tests(0, KeptCorruption::DeadSource);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (1, 0),
        "an unresolved kept source walks in full on the same tick"
    );
    let built = f
        .events
        .backend
        .last_tick_build_for_tests(0)
        .expect("the tick built output 0");
    assert!(
        draws_root_and_l(&built, l_id),
        "the fallback walk draws the root and L"
    );
    settle(&mut f);
    assert!(!f.events.backend.store.has_pending_presentation_damage());
}

/// Create an InputOutput child of `parent` at (`x`, `y`), border width 0, and
/// map it. The same request shape as [`create_plain_and_map`].
fn create_child_and_map(
    f: &mut RecordingSceneFixture,
    xid: u32,
    parent: u32,
    x: i16,
    y: i16,
    w: u16,
    h: u16,
) {
    let mut body = u32s(&[xid, parent]);
    body.extend(x.to_le_bytes());
    body.extend(y.to_le_bytes());
    for v in [w, h, 0, 1] {
        body.extend(v.to_le_bytes()); // width, height, border width, InputOutput
    }
    body.extend(u32s(&[0, 0])); // CopyFromParent, no value mask
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 1, 0, &body); // CreateWindow
    map_window(f, xid);
}

/// CreateCursor of `CURSOR` from the depth-1 source `CURSOR_SOURCE`, with no
/// mask and no colours. A cursor no window uses yet, so creating it moves no
/// window state.
fn create_cursor(f: &mut RecordingSceneFixture) {
    create_pixmap(f, CURSOR_SOURCE, 1, 16, 16);
    let mut body = u32s(&[CURSOR, CURSOR_SOURCE, 0]);
    body.extend([0u8; 16]); // fore and back RGB, then the hotspot
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 93, 0, &body); // CreateCursor
}

/// DefineCursor on L: ChangeWindowAttributes with CWCursor (core windows.rs:1764).
fn define_cursor_on_l(f: &mut RecordingSceneFixture, ids: &PaintIds) {
    change_window_attributes(f, ids.l, CW_CURSOR, &[CURSOR]);
}

/// Plan 4, Task 1: a change to a window field that no reader of the windows
/// generation reads (background, border colour or tile, cursor) leaves the next
/// paint tick valid. Each row changes one such field on L, paints L, and ticks.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn unread_window_fields_keep_visibility_valid() {
    type Change = fn(&mut RecordingSceneFixture, &PaintIds);
    let rows: [(&str, Change); 5] = [
        ("CWBackPixel", |f, ids| {
            change_window_attributes(f, ids.l, CW_BACK_PIXEL, &[0x00ff_0000]);
        }),
        ("CWBackPixmap", |f, ids| {
            change_window_attributes(f, ids.l, CW_BACK_PIXMAP, &[ids.pixmap]);
        }),
        ("CWBorderPixel", |f, ids| {
            change_window_attributes(f, ids.l, CW_BORDER_PIXEL, &[0x0000_00ff]);
        }),
        ("CWBorderPixmap", |f, ids| {
            change_window_attributes(f, ids.l, CW_BORDER_PIXMAP, &[ids.pixmap]);
        }),
        ("DefineCursor", define_cursor_on_l),
    ];
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    // The cursor is created and settled before the first measured tick, so no
    // cursor work lands in one.
    create_cursor(&mut f);
    settle(&mut f);
    let mut failures = Vec::new();
    for (name, change) in rows {
        // Retire the previous row's flip, so this row's tick is the first to build.
        settle(&mut f);
        change(&mut f, &ids);
        copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
        assert_valid_matches_fresh(&mut f);
        let before = build_kinds(&f, 0);
        tick(&mut f);
        let after = build_kinds(&f, 0);
        let delta = (after.0 - before.0, after.1 - before.1);
        if delta != (0, 1) {
            failures.push(format!(
                "{name}: (full, valid) delta {delta:?}, expected (0, 1)"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "unread fields invalidated visibility: {failures:?}"
    );
}

/// Plan 4, review focus 1 witness: a change to a projected field (the stack
/// rank of a child of L), followed by a later borrow that changes nothing
/// (a no-op rewrite of L's background), must still walk in full. A snapshot
/// refreshed on every mutable borrow hides the restack.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn projected_change_survives_a_later_borrow() {
    let Some((mut f, ids)) = two_output_paint_fixture() else {
        return;
    };
    create_child_and_map(&mut f, CHILD_1, ids.l, 0, 0, 40, 40);
    create_child_and_map(&mut f, CHILD_2, ids.l, 60, 0, 40, 40);
    settle(&mut f);
    restack_above(&mut f, CHILD_1); // stack_rank of CHILD_1 changes; nothing else
    // L already has CWBackPixel 0x0000_ff00 (create_and_map): a no-op borrow.
    change_window_attributes(&mut f, ids.l, CW_BACK_PIXEL, &[0x0000_ff00]);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!(
        (after.0 - before.0, after.1 - before.1),
        (1, 0),
        "a restack followed by a no-op borrow still walks in full"
    );
}
