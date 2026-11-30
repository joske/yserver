//! Scene validation (#388 plan 2): the generations that the kept visibility
//! state is validated against. Driven only through the production request
//! path; nothing here sets a generation by hand.

use super::{
    commit_identity::recording_scene::RecordingSceneFixture,
    paint_wake::{create_gc, put_image, settle, two_output_paint_fixture},
    *,
};
use yserver_core::resources::ROOT_WINDOW;

const PIXMAP: u32 = 0x0140_0241;
const GC_PIXMAP: u32 = 0x0140_0242;
const WINDOW: u32 = 0x0140_0243;
const WINDOW_PLAIN: u32 = 0x0140_0244;
const WINDOW_SHAPED: u32 = 0x0140_0245;

fn u32s(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Create an InputOutput window of border width `border`, with no background
/// and no value list, and map it. Storage is allocated at map. With no
/// background, a size change migrates the content in place (`Migrate`).
fn create_plain_and_map(f: &mut RecordingSceneFixture, xid: u32, w: u16, h: u16, border: u16) {
    let mut body = u32s(&[xid, ROOT_WINDOW.0]);
    body.extend(10i16.to_le_bytes());
    body.extend(10i16.to_le_bytes());
    for v in [w, h, border, 1] {
        body.extend(v.to_le_bytes()); // width, height, border width, InputOutput
    }
    body.extend(u32s(&[0, 0])); // CopyFromParent, no value mask
    dispatch_raw(&mut f.events.state, &mut f.events.backend, 1, 0, &body); // CreateWindow
    dispatch_raw(
        &mut f.events.state,
        &mut f.events.backend,
        8,
        0,
        &xid.to_le_bytes(),
    ); // MapWindow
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
