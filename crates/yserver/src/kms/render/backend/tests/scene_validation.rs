//! Scene validation (#388 plan 2): the generations that the kept visibility
//! state is validated against. Driven only through the production request
//! path; nothing here sets a generation by hand.

use super::{
    commit_identity::recording_scene::RecordingSceneFixture,
    cursor_sprites::support as cursor_support,
    paint_wake::*,
    per_crtc_config::{MODE_800, install_power_log, output_id, use_same_device_route},
    *,
};
use crate::kms::render::{
    scene::{KeptCorruption, SceneBuildObservation},
    store::{DormantReason, DrawableId},
};
use yserver_core::resources::ROOT_WINDOW;
use yserver_protocol::x11::ResourceId;
use yserver_render::kms::render::scene_diff::SceneRole;

/// The churn pixmap of the pixmap rows (the fixture's source is `PIXMAP`).
const CHURN_PIXMAP: u32 = 0x0140_0241;
const WINDOW: u32 = 0x0140_0243;
const CURSOR: u32 = 0x0140_0246;
const CURSOR_SOURCE: u32 = 0x0140_0247;
const CHILD_1: u32 = 0x0140_0248;
const CHILD_2: u32 = 0x0140_0249;
const CW_CURSOR: u32 = 0x4000;
const CONFIGURE_STACK_MODE: u16 = 0x0040;
const U: u32 = 0x0140_0250;
const C: u32 = 0x0140_0251;
const GC_U: u32 = 0x0140_0252;
const W_DRI3: u32 = 0x0140_0253;
const GC_W_DRI3: u32 = 0x0140_0254;
const NAMED_PIXMAP: u32 = 0x0140_0255;
const W_MAP: u32 = 0x0140_0246;
const W_UNMAP: u32 = 0x0140_0247;
const W_DESTROY: u32 = 0x0140_0248;
/// Composite request minors (major 144).
const COMPOSITE_MAJOR: u8 = 144;
const COMPOSITE_REDIRECT_WINDOW: u8 = 1;
const COMPOSITE_REDIRECT_SUBWINDOWS: u8 = 2;
const COMPOSITE_UNREDIRECT_WINDOW: u8 = 3;
const COMPOSITE_NAME_WINDOW_PIXMAP: u8 = 6;
const COMPOSITE_GET_OVERLAY_WINDOW: u8 = 7;

fn nothing(_: &mut RecordingSceneFixture) {}

/// Create the window at (10, 10) and map it (storage is allocated at map).
fn create_plain_and_map(f: &mut RecordingSceneFixture, xid: u32, w: u16, h: u16, border: u16) {
    create_window(f, xid, ROOT_WINDOW.0, (10, 10), (w, h), border);
    map_window(f, xid);
}

/// Shape bounding, SHAPE Rectangles (minor 1): one rectangle `(0, 0, w, h)`.
fn shape_rectangles(f: &mut RecordingSceneFixture, xid: u32, w: u16, h: u16) {
    let body = Le::default()
        .bytes(&[0, 0, 0, 0]) // Set, bounding, unused
        .u32(xid)
        .zeros(4) // x and y offset
        .i16(0)
        .i16(0)
        .i16(0)
        .i16(0)
        .u16(w)
        .u16(h);
    req(f, 141, 1, body);
}

/// Composite request `minor` with the 32-bit words `words` as its body.
fn composite(f: &mut RecordingSceneFixture, minor: u8, words: &[u32]) {
    let mut body = Le::default();
    for &w in words {
        body = body.u32(w);
    }
    req(f, COMPOSITE_MAJOR, minor, body);
}

/// Lifetime `(full, valid)` scene builds on `output`.
fn build_kinds(f: &RecordingSceneFixture, output: usize) -> (u64, u64) {
    f.events.backend.telemetry.lifetime.build_kinds(output)
}

/// One scheduled tick; returns the `(full, valid)` builds it caused on `output`.
fn ticked(f: &mut RecordingSceneFixture, output: usize) -> (u64, u64) {
    let before = build_kinds(f, output);
    tick(f);
    let after = build_kinds(f, output);
    (after.0 - before.0, after.1 - before.1)
}

/// The build observation of the last tick on `output`.
fn observed(f: &RecordingSceneFixture, output: usize) -> SceneBuildObservation {
    f.events
        .backend
        .last_tick_build_for_tests(output)
        .expect("the tick built the output")
}

/// The kept visibility of `output` reproduces a fresh walk over the live state.
fn assert_kept_matches_fresh(f: &mut RecordingSceneFixture, output: usize, label: &str) {
    let (valid, fresh) = f
        .events
        .backend
        .scene_build_pair_for_tests(output)
        .unwrap_or_else(|| {
            panic!("{label}: output {output} has no kept visibility matching the live state")
        });
    assert_eq!(
        valid.diff(&fresh),
        None,
        "{label}: the valid-path build must equal a fresh walk"
    );
}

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
            dx: 0.0,
            dy: 0.0,
        },
    );
}

/// A 16x16 ARGB root cursor, as the cursor tests make one: the scene then draws
/// it in software on output 0.
fn define_root_argb_cursor(f: &mut RecordingSceneFixture) {
    let root = f.events.backend.core.window_id;
    let cursor = cursor_support::create_argb_cursor(
        &mut f.events.backend,
        (16, 16),
        [0x12, 0x34, 0x56, 0xff],
        (2, 1),
    );
    Backend::define_cursor(&mut f.events.backend, None, root, cursor.as_raw())
        .expect("define root cursor");
}

/// CreateCursor of `CURSOR` from the depth-1 source `CURSOR_SOURCE`, with no
/// mask and no colours. A cursor no window uses yet, so creating it moves no
/// window state.
fn create_cursor(f: &mut RecordingSceneFixture) {
    create_pixmap(f, CURSOR_SOURCE, 1, 16, 16);
    let body = Le::default()
        .u32(CURSOR)
        .u32(CURSOR_SOURCE)
        .u32(0)
        .bytes(&[0; 16]); // fore and back RGB, then the hotspot
    req(f, 93, 0, body);
}

/// DefineCursor on L: ChangeWindowAttributes with CWCursor (core windows.rs:1764).
fn define_cursor_on_l(f: &mut RecordingSceneFixture) {
    change_window_attributes(f, L, CW_CURSOR, &[CURSOR]);
}

fn restack_above(f: &mut RecordingSceneFixture, xid: u32) {
    configure(f, xid, CONFIGURE_STACK_MODE, &[0]); // Above
}

/// Kept visibility survives each change that moves no structural generation
/// (#388 plan 2, Task 3; plan 4, Tasks 1 and 2). Each row is one change, then a
/// paint of L, then one tick that must be a valid build (no full walk) matching
/// a fresh walk. Rows: a paint alone, pixmap churn, the background, border and
/// cursor fields no reader of the windows generation reads, a root cursor,
/// pointer motion and a present stand-in. Each row settles first, so its tick
/// is the first to build.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn each_non_structural_change_keeps_visibility_valid() {
    type Change = fn(&mut RecordingSceneFixture);
    let rows: [(&str, Change); 10] = [
        ("paint only", nothing),
        ("CreatePixmap + FreePixmap", |f| {
            create_pixmap(f, CHURN_PIXMAP, 24, 16, 16);
            free_pixmap(f, CHURN_PIXMAP);
        }),
        ("CWBackPixel", |f| {
            change_window_attributes(f, L, CW_BACK_PIXEL, &[0x00ff_0000]);
        }),
        ("CWBackPixmap", |f| {
            change_window_attributes(f, L, CW_BACK_PIXMAP, &[PIXMAP]);
        }),
        ("CWBorderPixel", |f| {
            change_window_attributes(f, L, CW_BORDER_PIXEL, &[0x0000_00ff]);
        }),
        ("CWBorderPixmap", |f| {
            change_window_attributes(f, L, CW_BORDER_PIXMAP, &[PIXMAP]);
        }),
        // The cursor pixmap is created in the change, so its allocation is
        // measured per row. The pointer starts at screen centre, off L, so no
        // cursor work lands in the tick.
        ("DefineCursor on L", |f| {
            create_cursor(f);
            define_cursor_on_l(f);
        }),
        ("DefineCursor on root (ARGB)", define_root_argb_cursor),
        ("PointerMotion", |f| pointer_motion(f, 300, 200)),
        ("Present stand-in (mark_dirty)", |f| {
            Backend::mark_dirty(&mut f.events.backend);
        }),
    ];
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    for (row, change) in rows {
        // Retire the previous row's flip, so this row's tick is the first to build.
        settle(&mut f);
        change(&mut f);
        copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 64, 64);
        assert_kept_matches_fresh(&mut f, 0, row);
        assert_eq!(
            ticked(&mut f, 0),
            (0, 1),
            "{row}: a paint on kept visibility is one valid build and no full walk"
        );
    }
    settle_clean(&mut f);
}

/// A covered paint on a valid tick classifies Hidden and feeds dormancy; once
/// its cover moves away, the drawable heals and its damage composes.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn covered_paint_on_a_valid_tick_goes_dormant_and_heals() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    // U sits on output 0 only; C is raised above its right part.
    create_and_map(&mut f, U, 400, 400, 100, 100);
    create_gc(&mut f, GC_U, U);
    create_and_map(&mut f, C, 450, 400, 100, 100);
    settle(&mut f);
    let u_id = store_id(&f, U).expect("U in store");
    // Paint only the covered part of U: absolute x 450..470.
    copy_area_at(&mut f, PIXMAP, U, GC_U, 50, 0, 20, 20);
    assert_eq!(ticked(&mut f, 0), (0, 1), "valid tick");
    assert!(
        observed(&f, 0).content_hidden > 0,
        "the covered paint classifies Hidden on the valid tick"
    );
    assert_eq!(
        f.events.backend.store.dormant_for_tests(u_id),
        Some(DormantReason::HiddenDamage),
        "a valid tick feeds dormancy like a walk"
    );
    // Move C away: the mover's structure walks in full and U's damage composes.
    configure(&mut f, C, 0x1, &[(-200i32) as u32]);
    assert_eq!(ticked(&mut f, 0), (1, 0), "full walk");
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
    settle_clean(&mut f);
}

#[test]
#[ignore = "needs a live Vulkan ICD with dma-buf export"]
fn dri3_promotion_is_read_live_on_a_valid_tick() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    create_and_map(&mut f, W_DRI3, 20, 300, 120, 120);
    create_gc(&mut f, GC_W_DRI3, W_DRI3);
    settle(&mut f);
    let full_before_redirect = build_kinds(&f, 0).0;
    composite(&mut f, COMPOSITE_REDIRECT_WINDOW, &[W_DRI3, 0]);
    composite(
        &mut f,
        COMPOSITE_NAME_WINDOW_PIXMAP,
        &[W_DRI3, NAMED_PIXMAP],
    );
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
    put_image(&mut f, W_DRI3, GC_W_DRI3, 20, 20, 0, 0);
    assert_eq!(ticked(&mut f, 0), (0, 1), "valid tick");
    let built = observed(&f, 0);
    assert!(
        built.draw_views.contains(&new_view) && !built.draw_views.contains(&old_view),
        "the valid tick samples the promoted view, read live"
    );
    settle_clean(&mut f);
}

type Step = fn(&mut RecordingSceneFixture);

/// One structural family (spec test 2). `setup` runs before the first settle
/// and builds the structure the change needs. `change` is the production
/// request under test. `output` is the output whose build is measured; its
/// valid-tick paint lands on a window of that output. `mutation` names what
/// the row's mutation removes from `KeptVisibility::matches`; a row whose
/// mutation names `topology` also checks that the topology generation moved.
struct Family {
    name: &'static str,
    output: usize,
    setup: Step,
    change: Step,
    mutation: &'static str,
    /// A window whose store id must survive the change (the in-place path).
    keep_id: Option<u32>,
    /// A redirected window whose pre-change backing view must leave the draw list.
    old_backing: Option<u32>,
}

const NO_FAMILY: Family = Family {
    name: "",
    output: 0,
    setup: nothing,
    change: nothing,
    mutation: "",
    keep_id: None,
    old_backing: None,
};

/// The structural families of the plan, one row each.
fn families() -> Vec<Family> {
    vec![
        Family {
            name: "position-only configure",
            change: |f| configure(f, L, 0x1, &[30]),
            mutation: "windows_generation",
            ..NO_FAMILY
        },
        Family {
            name: "restack",
            change: |f| restack_above(f, L),
            mutation: "windows_generation + top_level_order",
            ..NO_FAMILY
        },
        Family {
            name: "shape",
            change: |f| shape_rectangles(f, L, 50, 50),
            mutation: "shape_generation",
            ..NO_FAMILY
        },
        Family {
            name: "redirect",
            change: |f| composite(f, COMPOSITE_REDIRECT_WINDOW, &[L, 0]),
            mutation: "topology",
            ..NO_FAMILY
        },
        Family {
            name: "unredirect",
            setup: |f| composite(f, COMPOSITE_REDIRECT_WINDOW, &[L, 0]),
            change: |f| composite(f, COMPOSITE_UNREDIRECT_WINDOW, &[L, 0]),
            mutation: "topology",
            ..NO_FAMILY
        },
        Family {
            name: "participation",
            change: |f| composite(f, COMPOSITE_REDIRECT_SUBWINDOWS, &[ROOT_WINDOW.0, 1]),
            mutation: "topology",
            ..NO_FAMILY
        },
        Family {
            name: "in-place content offset",
            setup: |f| {
                create_plain_and_map(f, WINDOW, 100, 100, 2);
                configure(f, WINDOW, 0x1, &[400]);
            },
            change: |f| configure(f, WINDOW, 0x1c, &[98, 98, 3]),
            mutation: "topology + windows_generation",
            keep_id: Some(WINDOW),
            ..NO_FAMILY
        },
        Family {
            name: "map",
            setup: |f| {
                create_window(f, W_MAP, ROOT_WINDOW.0, (400, 10), (100, 100), 0);
            },
            change: |f| map_window(f, W_MAP),
            mutation: "topology + windows_generation",
            ..NO_FAMILY
        },
        Family {
            name: "unmap",
            setup: |f| {
                create_plain_and_map(f, W_UNMAP, 100, 100, 0);
                configure(f, W_UNMAP, 0x1, &[400]);
            },
            change: |f| unmap_window(f, W_UNMAP),
            mutation: "topology + windows_generation + top_level_order",
            ..NO_FAMILY
        },
        Family {
            name: "destroy",
            setup: |f| {
                create_plain_and_map(f, W_DESTROY, 100, 100, 0);
                configure(f, W_DESTROY, 0x1, &[400]);
            },
            change: |f| destroy_window(f, W_DESTROY),
            mutation: "topology + windows_generation + top_level_order",
            ..NO_FAMILY
        },
        // The count check pins the draw_views assertion: a count failure returns
        // first, so under a mutation that also breaks the view this row reports
        // the count, not the view.
        Family {
            name: "redirected resize",
            setup: |f| composite(f, COMPOSITE_REDIRECT_WINDOW, &[L, 0]),
            change: |f| configure(f, L, 0x4, &[150]),
            mutation: "topology + windows_generation",
            old_backing: Some(L),
            ..NO_FAMILY
        },
        Family {
            name: "COW materialization",
            change: |f| composite(f, COMPOSITE_GET_OVERLAY_WINDOW, &[ROOT_WINDOW.0]),
            mutation: "topology + windows_generation + cow_host_xid + top_level_order",
            ..NO_FAMILY
        },
        Family {
            name: "root resize",
            // The Root rebind (topology) carries a root resize. `replay_kept`
            // returning false for an unresolved kept source is the guard for a
            // broken invariant, not a carrier: the root's drawable id changes, so
            // the kept root node no longer resolves. The mutation removes both
            // guards, as spec test 2 requires where two inputs cover one path.
            change: |f| {
                Backend::set_logical_screen_size(&mut f.events.backend, 1700, 600)
                    .expect("logical screen resize");
            },
            mutation: "topology + replay_kept skips an unresolved source",
            ..NO_FAMILY
        },
        Family {
            name: "output layout",
            output: 1,
            // The per-CRTC tests attach the outputs to one render route first.
            setup: |f| {
                use_same_device_route(&mut f.events.backend);
            },
            change: |f| move_output_origin(f, 1, 820),
            mutation: "OutputLayout",
            ..NO_FAMILY
        },
        // A pending restack and a no-op borrow must still walk in full: a
        // snapshot refreshed on every mutable borrow hides the restack (plan 3
        // M5, the projected-change witness).
        Family {
            name: "restack then a no-op borrow",
            setup: |f| {
                create_window(f, CHILD_1, L, (0, 0), (40, 40), 0);
                map_window(f, CHILD_1);
                create_window(f, CHILD_2, L, (60, 0), (40, 40), 0);
                map_window(f, CHILD_2);
            },
            change: |f| {
                restack_above(f, CHILD_1); // CHILD_1's stack_rank changes; nothing else
                // L already has CWBackPixel 0x0000_ff00: a no-op borrow.
                change_window_attributes(f, L, CW_BACK_PIXEL, &[0x0000_ff00]);
            },
            mutation: "windows snapshot refreshed on every borrow (plan 3 M5)",
            ..NO_FAMILY
        },
    ]
}

fn ensure(ok: bool, msg: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(msg()) }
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
fn check_family(f: &mut RecordingSceneFixture, family: &Family) -> Result<(), String> {
    (family.setup)(f);
    settle(f);
    let out = family.output;
    let (paint, gc) = if out == 0 { (L, GC_L) } else { (R, GC_R) };
    let kept_id = family.keep_id.and_then(|xid| store_id(f, xid));
    let old_view = family.old_backing.and_then(|xid| backing_view(f, xid));

    copy_area_at(f, PIXMAP, paint, gc, 0, 0, 64, 64);
    let pre = ticked(f, out);
    ensure(pre == (0, 1), || {
        format!(
            "before the change the tick was full {} / valid {}, expected a valid tick",
            pre.0, pre.1
        )
    })?;
    settle(f);

    let topology = f.events.backend.store.topology_generation();
    (family.change)(f);
    if family.mutation.contains("topology") {
        ensure(
            f.events.backend.store.topology_generation() != topology,
            || "the topology generation did not move".into(),
        )?;
    }
    let post = ticked(f, out);
    ensure(post == (1, 0), || {
        format!(
            "the change's tick was full {} / valid {}, expected one full walk",
            post.0, post.1
        )
    })?;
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
    copy_area_at(f, PIXMAP, paint, gc, 0, 0, 64, 64);
    let next = ticked(f, out);
    ensure(next == (0, 1), || {
        format!(
            "the next unchanged tick was full {} / valid {}, expected a valid tick",
            next.0, next.1
        )
    })?;
    settle(f);
    ensure(
        !f.events.backend.store.has_pending_presentation_damage(),
        || "presentation damage is stranded after settle".into(),
    )
}

/// Every structural family invalidates the kept visibility of its output: the
/// first tick after the request walks in full, and the next unchanged tick is
/// valid. Each row runs on a fresh fixture, and all failing rows are reported
/// together. Each row names what its mutation removes from
/// `KeptVisibility::matches`. A removal that leaves a row passing names a
/// carrier elsewhere instead (see the root and layout rows).
#[test]
#[ignore = "needs live Vulkan ICD"]
fn each_structural_change_walks_in_full() {
    let mut failures = Vec::new();
    for family in families() {
        let Some(mut f) = two_output_paint_fixture() else {
            return;
        };
        if let Err(e) = check_family(&mut f, &family) {
            failures.push(format!(
                "[{} | mutation: {}] {e}",
                family.name, family.mutation
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "structural families that did not invalidate:\n{}",
        failures.join("\n")
    );
}

/// RANDR CRTC move of output `idx` to x = `x`: the same 800x600 mode at 60 Hz as
/// the fixture's outputs. The caller attaches the outputs to one render route
/// first (the output layout row's setup).
fn move_output_origin(f: &mut RecordingSceneFixture, idx: usize, x: i32) {
    let backend = &mut f.events.backend;
    let name = backend.platform.outputs[idx].key.connector_name.clone();
    let id = output_id(backend, &name);
    Backend::apply_crtc_config(backend, id, &name, Some(MODE_800), x, 0).expect("CRTC origin move");
}

/// Review Focus 5 (rebuild): a same-size per-CRTC modeset of output 0 to
/// 800x600 at 240 Hz, the path the per-CRTC tests drive on the two-output
/// fixture. It rebuilds output 0 (`rebuild_output`), replacing its state, so
/// output 0's next tick walks in full. Mutation: `rebuild_output` carries the
/// old kept state across.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn output_rebuild_drops_kept_visibility() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 64, 64);
    assert_eq!(
        ticked(&mut f, 0),
        (0, 1),
        "output 0 is valid before the modeset"
    );
    settle(&mut f);

    let backend = &mut f.events.backend;
    use_same_device_route(backend);
    install_power_log(backend);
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
    let id = output_id(backend, &name);
    let mode = yserver_core::backend::ModeSpec {
        width: 800,
        height: 600,
        vrefresh: 240,
        user_timing: None,
    };
    assert!(
        Backend::apply_crtc_config(backend, id, &name, Some(mode), 0, 0)
            .expect("same-size 240 Hz modeset"),
        "the modeset applied"
    );

    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 64, 64);
    assert_eq!(
        ticked(&mut f, 0),
        (1, 0),
        "output 0's first tick after the rebuild walks in full"
    );
    assert_kept_matches_fresh(&mut f, 0, "output 0 after the rebuild");
    settle_clean(&mut f);
}

/// Spec test 5. S spans both outputs. Output 1 has a flip pending, so its
/// damage waits. A PutImage confined to S's output-1 side is damage on output
/// 1 only, and output 0's valid tick classifies it as other-output content:
/// output 0 composes nothing from it. Retiring the flip composes it on output 1.
/// Mutation: the valid path passes an empty `elsewhere`.
#[test]
#[ignore = "needs live Vulkan ICD"]
fn other_output_damage_on_a_valid_tick() {
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    // Output 0 gets a valid kept state from a paint of its own window.
    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 64, 64);
    tick(&mut f);
    settle(&mut f);
    assert_kept_matches_fresh(&mut f, 0, "output 0 before output 1's damage");
    // Output 1 composes a frame and its flip stays pending.
    copy_area_at(&mut f, PIXMAP, R, GC_R, 0, 0, 64, 64);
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
    put_image(&mut f, S, GC_S, 50, 50, 100, 0);
    assert_eq!(
        ticked(&mut f, 0),
        (0, 1),
        "output 0 runs a valid tick for output 1's damage"
    );
    let built = observed(&f, 0);
    assert!(
        built.content_other_output > 0,
        "the damage classifies OtherOutput on output 0"
    );
    assert!(
        !f.events.backend.scene.has_pending_page_flip(0),
        "output 0 queued no flip on the damage tick"
    );
    assert_eq!(
        built.carried, 0,
        "output 0 carried none of output 1's damage"
    );
    // Retire the flip: output 1 composes its damage.
    settle_clean(&mut f);
}

/// Whether `build` drew the root and the window whose store id is `l_id`.
fn draws_root_and_l(build: &SceneBuildObservation, l_id: DrawableId) -> bool {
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
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    let l_id = store_id(&f, L).expect("L has a store id");
    f.events
        .backend
        .scene
        .corrupt_kept_visibility_for_tests(0, KeptCorruption::DropRootNode);
    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 64, 64);
    tick(&mut f);
    assert_eq!(
        f.events.backend.scene.validation_mismatches_for_tests(),
        1,
        "the audit counts the wrong kept state once"
    );
    assert!(
        draws_root_and_l(&observed(&f, 0), l_id),
        "the tick used the full walk's result, not the wrong kept state"
    );
    settle(&mut f);
    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 64, 64);
    assert_eq!(
        ticked(&mut f, 0),
        (0, 1),
        "the second paint is a valid tick: the kept state was replaced"
    );
    assert_eq!(
        f.events.backend.scene.validation_mismatches_for_tests(),
        1,
        "the valid tick after the repair finds no new mismatch"
    );
    settle_clean(&mut f);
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
    let Some(mut f) = two_output_paint_fixture() else {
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
    let Some(mut f) = two_output_paint_fixture() else {
        return;
    };
    settle(&mut f);
    let l_id = store_id(&f, L).expect("L has a store id");
    f.events
        .backend
        .scene
        .corrupt_kept_visibility_for_tests(0, KeptCorruption::DeadSource);
    copy_area_at(&mut f, PIXMAP, L, GC_L, 0, 0, 64, 64);
    assert_eq!(
        ticked(&mut f, 0),
        (1, 0),
        "an unresolved kept source walks in full on the same tick"
    );
    assert!(
        draws_root_and_l(&observed(&f, 0), l_id),
        "the fallback walk draws the root and L"
    );
    settle_clean(&mut f);
}
