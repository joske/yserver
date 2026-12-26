# A destroyed window's shape dies with it: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** after any window destruction, `ServerState::shape_windows` has no entry for the window, so a later window
with the same XID starts unshaped.

**Architecture:**
- **Removal.** One removal goes in step 5 of `execute_destroy` (`core_loop/process_request/window_destroy.rs`), the
  per-window loop that already runs `state.drop_window_subscriptions(&[window])` (`:189`). That step runs after the
  exposure computation of steps 2–4 (`:127-149`).
- **Deleted code.** The Composite-overlay-only removal (`destroy_cow_input_shape`, `server.rs:3470`, called at
  `window_destroy.rs:203-205`) and the disconnect path's `shape_windows` retain (`process_disconnect.rs:293-295`)
  become redundant and are deleted.

**Tech Stack:** Rust, `yserver-core`. Tests go in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-12-25-window-destroy-shape-state-design.md`, approved by the user on
2026-12-25. It was reviewed by Opus 5.6 in round 1 and then narrowed to the shape.
**Test-size rule:** `/home/ariel_santangelo/Projects/claude-scratch/access-control/test-size-rule.md`.

## Global Constraints

- **Scope:** `shape_windows` only. Leave alone:
  - `shape_select_masks` and `randr_select_masks`;
  - BadWindow for SHAPE requests on a missing window;
  - `DamageObject` and `background_paint_after_backing`.
  The spec's Non-goals list all of these.
- **Order:** the removal must not run before the destroy's exposure computation. Xorg runs `UnmapWindow` before
  `FreeWindowResources` (`dix/window.c:1075, 1086`, Xorg 26.1.0 at `/data/Projects/xorg-26.1.0`).
- **Reuse first:**
  - no new helper unless step 5 needs more than one line;
  - no new test harness: reuse the fixtures of `tests/xfixes_shape.rs`, `tests/expose_probe.rs` and
    `tests/window.rs`.
- **Real paths:** tests destroy through a `DestroyWindow` request or `process_disconnect`, never by calling the
  removal directly. They read the shape through a `ShapeGetRectangles` request reply, and the hit test through
  `state.root_pointer_target_at`.
- **Size:** production ≈ 5–15 lines, net of deletions. Tests at most 3× that, plus the one existing disconnect test
  extended.
- **Commits:**
  - signed `-S`;
  - end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: <model>`;
  - never a session URL.
- **Env:** no `YSERVER_*` env vars.
- **Gate:**
  - `cargo +nightly fmt --all` first;
  - `cargo build --bin yserver` alone;
  - `cargo clippy --all-targets -- -D warnings`;
  - `cargo test -p yserver-core --lib`;
  - then the full gate: workspace `--features xdmcp`, lavapipe `-- --ignored` through the CI configuration
    (`.github/workflows/ci.yml`), `render_acceptance -- --ignored`, FreeBSD clippy
    (`source ~/Projects/claude-scratch/freebsd-sysroot/env.sh`), and `just man`.

## Review Focus

1. **A window destroyed while its client stays connected, then reused by a different client.** This is the real
   Discord case: the base is recycled only after a disconnect. Test 1 must cover a reuse through a second client's
   base, not only the same client re-creating the ID.
2. **The Composite overlay.** Once the helper is gone, its shape must still go, and the input shape too, not only
   the bounding shape. The COW is created with an empty input region later in its life (`dec29c689`). Test 5.
3. **Exposure under a shaped window.** Moving the removal earlier silently changes Expose output. Test 4.
4. **Subtree destroy.** Every window of the plan loses its entry, not only the top. Test 2.
5. **Disconnect with windows still alive.** The deleted retain must not leave entries behind. Test 3.

---

### Task 1: Remove a destroyed window's shape in `execute_destroy`

**Files:**
- Modify `core_loop/process_request/window_destroy.rs`: add the removal to step 5, next to `:189`, and delete
  `:203-205`.
- Modify `server.rs`: delete `destroy_cow_input_shape` (`:3467-3472`).
- Modify `core_loop/process_disconnect.rs`: delete the `shape_windows` retain at `:293-295`. Keep the
  `shape_select_masks` retain that follows it, unchanged.
- Tests: `tests/xfixes_shape.rs` (tests 1, 2, 5), `tests/expose_probe.rs` or the file that holds the existing
  destroy-exposure fixtures (test 4), `tests/window.rs:4513` (test 3, extended).

**Interfaces:** none new. The removal is `state.shape_windows.remove(&window)` for each `window` of step 5.

| Test | Setup → assertion | Mutation it must catch |
|---|---|---|
| 1 `shape_of_destroyed_window_is_not_inherited_on_xid_reuse` | Client A creates W, maps it, sets `ShapeRectangles(Bounding, Set, 0 rects)`, and destroys W by a `DestroyWindow` request while staying connected. A disconnects; client B is installed with A's resource-ID base (the allocator's recycled base, or set it in the fixture) and creates and maps a window with W's XID through a `CreateWindow` request. `ShapeGetRectangles(Bounding)` replies with one rectangle, the window's default, and `root_pointer_target_at` at a point inside it returns the new window. | removal deleted |
| 2 `destroying_parent_drops_shaped_childs_shape` | P with child C. C gets a bounding shape. `DestroyWindow(P)` → `shape_windows` has no entry for C, nor for P. | removal applied only to the top window of the plan |
| 3 extend `disconnect_destroys_a_survivors_child_and_sends_the_departing_client_nothing` | Before the disconnect, give `ORDER_C` and `OTHER` a bounding shape each. After it, `ORDER_C` has no entry, while `OTHER` (a survivor's live window) keeps its own. | removal skipped on the disconnect path |
| 4 `destroying_empty_shaped_window_exposes_nothing_beneath` | V is mapped and selects Exposure. W is mapped above V, covers it, and has an empty bounding shape. `DestroyWindow(W)` → V receives no Expose. | removal moved before the exposure computation, e.g. beside the passive-grab cleanup at `window_destroy.rs:87-101` |
| 5 `recreated_overlay_starts_unshaped` | `GetOverlayWindow`, then set the COW's bounding and input shapes. Release it so the COW is destroyed, then `GetOverlayWindow` again → `shape_windows` has no entry for `COMPOSITE_OVERLAY_WINDOW`. | COW handling lost when the helper was deleted |

- [ ] **Step 1 (RED):** write tests 1, 2 and 4, and extend test 3.
  - Run `cargo test -p yserver-core --lib -- shape_of_destroyed_window destroying_parent_drops destroying_empty_shaped disconnect_destroys_a_survivors_child`.
  - Expected: tests 1, 2 and 3 FAIL on the stale entry. Test 4 PASSES today, because today's code is correct there.
  - Then check test 4 against its mutation: put a temporary removal beside `window_destroy.rs:87-101`, see test 4
    FAIL, and revert. Record the result in the report.
- [ ] **Step 2:** write test 5. Expected: it PASSES today, because the COW helper exists.
- [ ] **Step 3 (GREEN):** add the removal in step 5. Delete the helper, its call, and the disconnect retain.
  - Run the five tests: all PASS.
  - Then run the mutation of test 5: drop the removal for the COW only, for example by skipping
    `COMPOSITE_OVERLAY_WINDOW` in step 5. See test 5 FAIL, and revert.
- [ ] **Step 4:** the gate in Global Constraints, in that order.
- [ ] **Step 5:** commit
  `fix(shape): a destroyed window's shape dies with it, so a reused XID starts unshaped`. The body names the Discord
  symptom and Xorg `FreeWindowResources` (`dix/window.c:1005-1010`).
