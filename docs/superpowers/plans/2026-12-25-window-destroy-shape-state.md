# A destroyed window's shape dies with it: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** after any window destruction, `ServerState::shape_windows` has no entry for the window, so a later window
with the same XID starts unshaped.

**Architecture:**
- **Removal.** One loop goes in `execute_destroy` (`core_loop/process_request/window_destroy.rs`) directly after
  `state.resources.apply_destroy(plan)` (`:202`), over the plan's `windows`. That point is after the exposure
  computation of steps 2–4 (`:127-149`) and after any grab replay of step 5.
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
  - no new test harness: reuse the fixtures of `tests/xfixes_shape.rs`, `tests/expose_probe.rs` and
    `tests/window.rs`.
- **Real paths:** tests destroy through a `DestroyWindow` request, `process_disconnect`, or `ReleaseOverlayWindow`,
  never by calling the removal directly. The hit test goes through `state.root_pointer_target_at`.
- **Size:** production +1/−13: one added line, and the deletions of the helper, its call and the retain. Tests
  ≤ 40 added lines.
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

1. **Exposure under a shaped window.** Moving the removal earlier silently changes Expose output: the early-removal
   check in Step 3 is the only evidence that the test can catch it.
2. **Subtree destroy.** Every window of the plan loses its entry, not only the top.
3. **The disconnect path.** It bypasses `finish_destroy` (`window_destroy.rs:259-273`, `process_disconnect.rs:646`),
   so a removal placed there would miss it.
4. **The Composite overlay, in core state only.** In the step-6 loop the overlay takes a `continue`
   (`window_destroy.rs:209-215`), so a removal placed after it would skip the overlay.
   The KMS backend's own `0x103` shape maps are a pre-existing hole outside scope (spec, Non-goals).
5. **XID reuse.** A window created with the destroyed window's XID is found by the hit test.

---

### Task 1: Remove a destroyed window's shape in `execute_destroy`

**Files:**
- Modify `core_loop/process_request/window_destroy.rs`: replace the overlay call at `:203-205` with
  `for window in &windows { state.shape_windows.remove(window); }`, directly after `apply_destroy` (`:202`). That
  placement came from the implementation review, which found a grab-replay hit test inside step 5.
- Modify `server.rs`: delete `destroy_cow_input_shape` (`:3467-3472`). The `COMPOSITE_OVERLAY_WINDOW` import stays,
  because `:2143` uses it.
- Modify `core_loop/process_disconnect.rs`: delete the `shape_windows` retain at `:293-295`. Keep the
  `shape_select_masks` retain that follows it, unchanged.
- Tests:
  - (a) one new test in `tests/expose_probe.rs`, using `Probe` (`:24`);
  - (b) an extension of `tests/window.rs:4513`;
  - (c) an extension of `release_overlay_window_destroys_cow_resource_on_final_release` (`tests/composite.rs:680`).

**Interfaces:** none new.

| Test | Setup → assertions, in this order | Mutation it catches |
|---|---|---|
| (a) `destroying_shaped_windows_drops_their_shape_and_exposes_nothing` | **Setup:** V on root; P above it covering it, with child C. Shape P and C with `ShapeRectangles(Bounding, Set, 0 rects)` through `p.request(141, …)` **before mapping**. Map all three and drain with `step()`.<br>**Step 1:** `DestroyWindow(P)`. The next `step()` shows P's unmap and no Expose for V.<br>**Step 2:** `state.shape_windows` is empty.<br>**Step 3:** reset `next_xid` to P's ID, create and map a window, and check that `root_pointer_target_at` inside it returns that window. | removal deleted; removal applied to the top window only; removal moved before the exposure computation |
| (b) extend `disconnect_destroys_a_survivors_child_and_sends_the_departing_client_nothing` | Give `ORDER_C` and `OTHER` a bounding shape in the setup, beside `:4552`. After the disconnect, beside `:4608`, the keys of `shape_windows` are exactly `[OTHER]`. | removal placed in `finish_destroy`, which disconnect bypasses |
| (c) extend `release_overlay_window_destroys_cow_resource_on_final_release` | Set a COW bounding shape before the final release (`:761`). After `:799`, `shape_windows` has no `COMPOSITE_OVERLAY_WINDOW` entry. | removal placed after the overlay's `continue` in step 6 |

- [ ] **Step 1:** delete the helper, its call, and the disconnect retain. Write test (a) and the extensions (b) and
  (c).
  - Run `cargo test -p yserver-core --lib -- destroying_shaped_windows disconnect_destroys_a_survivors_child release_overlay_window_destroys_cow_resource_on_final_release`.
  - Expected: all three FAIL on their `shape_windows` assertion. In (a), the Expose assertion passes and the
    empty-map assertion fails.
- [ ] **Step 2:** add the one line. Run the same command: all three PASS.
- [ ] **Step 3:** run the early-removal check. Temporarily move the line beside the passive-grab cleanup
  (`window_destroy.rs:87-101`), see (a) FAIL on the Expose assertion, and revert. Record both runs in the report.
- [ ] **Step 4:** the gate in Global Constraints, in that order.
- [ ] **Step 5:** commit
  `fix(shape): a destroyed window's shape dies with it, so a reused XID starts unshaped`. The body names the Discord
  symptom and Xorg `FreeWindowResources` (`dix/window.c:1005-1010`).
