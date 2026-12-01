# Scene walk reuse (#388), plan 3: the windows generation counts changes, not borrows

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `TrackedWindows::generation()` changes only when the window map's contents changed. As a result, a client that rewrites a window attribute with the value it already has no longer invalidates kept visibility.

**Why (hardware finding, 2026-11-30):**
- Setup: real-KMS smoke on AMD, xfwm4 with two xterms (`yes`, `top`), `YSERVER_LOOP_TELEMETRY=1`.
- Result: about 50 `full_walks/s` against 0–5 `valid_ticks/s`.
- A temporary log on `KeptVisibility::matches` showed `windows_generation` differs on about 97% of ticks; every other input was unchanged.
- A caller-location log on `TrackedWindows::deref_mut` put about 95% of the bumps at `backend_windows_change_subwindow_attributes` (`portable/windows.rs:2402`).
- Trigger: xterm sends `ChangeWindowAttributes(CWBackPixel = 0xffffff)` about 160 times/s, always with the value the window already has.
- `DerefMut` bumps on every mutable borrow, so each paint invalidated the output's kept state.
- Plan 2's tests and bench never send ChangeWindowAttributes, so nothing caught it.

**Architecture:**
- `TrackedWindows` stops counting borrows. `DerefMut` only marks the map *possibly changed*.
- `generation()` resolves that mark on the next read. It compares the map with a snapshot taken at the last resolution, and bumps only if they differ.
- Every reader (the scene's validation, the `subwindow_mode_clip` cache, compose and readback) keeps its current call and gets the more precise meaning. No mutation site changes, and none can bypass the check.
- Review r1 checked every reader and every KMS mutation site (about 13). None relies on per-borrow bumps: each walk-relevant change made next to a `windows` write has its own mark (topology, shape generation) or a direct comparison.

**Tech Stack:** Rust. `crates/yserver-render` (`window_geometry.rs`), `crates/yserver` (`kms/render/backend.rs`, backend tests on live Vulkan/lavapipe).

**Spec:** `/data/Projects/yserver-388-reuse/docs/superpowers/specs/2026-11-28-scene-walk-reuse-design.md`, Part 2. Its validation input `TrackedWindows::generation()` is meant to be a mark of a window-map change; this plan makes it one. The approach (B) was chosen by the user 2026-11-30.

## Global Constraints

- Branch `perf/388-walk-reuse`, on top of `78af10d7`. One task, one commit (plus fix-round commits; no squash).
- **Reuse first.** No new counter, no new field on `KeptVisibility`, and no change to the mutation sites. The change is confined to `TrackedWindows` and a `PartialEq` derive on `WindowGeometry`.
- **Contract of `generation()`:** two reads return the same value iff the map's contents (every key and every `WindowGeometry` field) are equal at both reads. Bumps stay `wrapping_add(1)`.
  - A→B→A between two reads is "equal", so no bump. That is correct for every reader: each keys a cache on what the map *is*.
- `generation(&self)` keeps its `&self` signature. Interior mutability (`Cell`/`RefCell`) is allowed; `clip.rs:522` already reads it under `&self`.
- Cost bound: the compare runs only on the first read after a `DerefMut`. It is O(windows) and allocates nothing when the snapshot is reused (`clone_from`).
- No new `YSERVER_*` variable. Tests go through production entry points (`dispatch_raw` + `Backend::maybe_composite`, via the existing `tick`/`settle` helpers); no hand-set backend state (rules A/B).
- The gate builds the binary on its own: `cargo build --locked --bin yserver` and `cargo build --release --locked --bin yserver`.

## Review Focus

1. **A real change followed by a no-op still bumps.** Move, then no-op CWA, then tick → a full walk. A snapshot refreshed per borrow (in `deref_mut`) would hide an earlier change. Erratum (task review): (b) cannot witness it, because the move's dispatch already resolves the generation; the witness is `no_op_rewrite_does_not_hide_an_earlier_background_change` (real CWA, identical CWA, paint, tick → full).
2. **A read between two mutations.** Already exercised: every `structural_families` row settles (reads) before its change (`scene_validation.rs:743-750`). No new test.
3. **The clip cache.** `subwindow_mode_clip` must still miss after a real geometry change. Its existing tests in `render_clip.rs` and `clip.rs` must pass unchanged.
4. **Real attribute change.** CWA with a *different* `CWBackPixel` → bump → full walk. This is accepted cost; the test pins it so a later narrowing to "geometry fields only" is a deliberate change.

---

### Task 1: `TrackedWindows::generation()` counts content changes

**Files:**
- Modify: `crates/yserver-render/src/kms/render/window_geometry.rs:5` (`#[derive(Debug, Clone, Copy, PartialEq, Eq)]`)
- Modify: `crates/yserver/src/kms/render/backend.rs:108-142` (`TrackedWindows`, its doc comment, `generation`, `DerefMut`)
- Modify: `crates/yserver-render/src/kms/render/scene.rs:135-136` (the `SceneInput::windows_generation` doc says "bumped by every mutable borrow"; state the content contract). The spec's Part 2 wording (lines 202-203) is noted in the commit message.
- Test: `crates/yserver/src/kms/render/backend/tests/scene_validation.rs` (two tests, using the existing `two_output_paint_fixture`, `settle`, `tick`, `build_kinds`, `copy_area_at`, `assert_valid_matches_fresh`; move or re-export `change_window_attributes` and `CW_BACK_PIXEL` from `paint_wake.rs` as `pub(super)`)

**Interfaces:**
- Consumes: nothing new.
- Produces:
  - `TrackedWindows::generation(&self) -> u64`, same signature, contract above.
  - `TrackedWindows` keeps `Deref`, `DerefMut` and `IntoIterator`.
  - The struct gains private state: a dirty flag, a snapshot `WindowsMap`, and the generation in a `Cell`.

- [ ] **Step 1: Write the failing tests** in `scene_validation.rs`, both `#[test] #[ignore = "needs live Vulkan ICD"]`:

```rust
fn unchanged_attribute_rewrite_keeps_visibility_valid() {
    let Some((mut f, ids)) = two_output_paint_fixture() else { return; };
    settle(&mut f);
    // What xterm does before each clear: rewrite the background it already has.
    // `create_and_map` (paint_wake.rs:67) gives L CWBackPixel 0x0000_ff00.
    change_window_attributes(&mut f, ids.l, CW_BACK_PIXEL, &[0x0000_ff00]);
    copy_area_at(&mut f, ids.pixmap, ids.l, ids.gc_l, 0, 0, 64, 64);
    assert_valid_matches_fresh(&mut f);
    let before = build_kinds(&f, 0);
    tick(&mut f);
    let after = build_kinds(&f, 0);
    assert_eq!((after.0 - before.0, after.1 - before.1), (0, 1),
        "rewriting an unchanged attribute leaves the next paint tick valid");
}

fn changed_attribute_then_move_walks_in_full() {
    // (a) settle; CWBackPixel 0x00ff_0000 on L (a real change), a paint, tick:
    //     (1, 0) on output 0.
    // (b) settle; move_window_x(L, 18) (absolute; L is at x = 10), then a no-op
    //     CWA on L with 0x00ff_0000 (the value (a) set), then tick: (1, 0).
    //     Review Focus 1: the later no-op must not hide the earlier move.
}
```

- [ ] **Step 2: Run and confirm the first test fails on `78af10d7`**

Run: `source /data/Projects/claude-scratch/issue-388/walk/lvp-env.sh && cargo test --locked -p yserver --lib scene_validation -- --ignored --nocapture unchanged_attribute_rewrite changed_attribute_then_move 2>&1 | tee <log>`
Expected: `unchanged_attribute_rewrite_keeps_visibility_valid` FAILS at `assert_valid_matches_fresh` with the panic `output 0 has kept visibility matching the live state` (kept state does not match, so the pair accessor returns `None`). `changed_attribute_then_move_walks_in_full` passes. No line matches `SKIP|skipping:|skip:`.

- [ ] **Step 3: Implement**
  - Derive `PartialEq, Eq` on `WindowGeometry`.
  - In `TrackedWindows`:
    - `DerefMut` sets the dirty flag and does not bump.
    - `generation()`: if dirty, compare `self.map` with the snapshot; if they differ, bump and `clone_from` the map into the snapshot; clear dirty either way; return the generation.
  - Update the struct doc. It currently says "counting its mutable borrows"; it should state the content contract.

- [ ] **Step 4: Run and confirm both pass**
Same command. Expected: both PASS, and no skip line.

- [ ] **Step 5: Mutation checks** (restore after each; `touch` the file and confirm `Compiling yserver` in the next log):
  - M1: `generation()` bumps whenever dirty, skipping the compare (the old behaviour). Expect `unchanged_attribute_rewrite_keeps_visibility_valid` to FAIL with the Step 2 panic.
  - M2: the snapshot is refreshed in `deref_mut` (a pre-borrow copy), not in `generation()`. Expect `no_op_rewrite_does_not_hide_an_earlier_background_change` to FAIL with `(0, 1)` (erratum: (b) passes under M2, see Review Focus 1).
  - M3: `DerefMut` does not set dirty. Expect (a), (b) and `structural_families` to FAIL.
  - M4: `generation()` never refreshes the snapshot after a bump. Expect `unchanged_attribute_rewrite_keeps_visibility_valid` to FAIL (over-invalidation: every dirty read compares against the empty initial snapshot).

- [ ] **Step 6: Full gate** — `bash /data/Projects/claude-scratch/issue-388/reuse/gate/gate.sh`.
  - The gate covers fmt, clippy `-D warnings`, the binary built alone in debug and release, and the full lavapipe `--ignored` suite with `--nocapture`.
  - Expected: green, and only the known skips (3 `root_scanout` tests on `prime_fd_to_buffer`, the two-GPU tests, `audit_` with its variable unset).

- [ ] **Step 7: Commit** (signed, `-S`)

```
fix(scene): #388 — the windows generation counts changes, not borrows

<why: the hardware numbers above, in 3-4 lines>

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
Implemented-By: Claude Haiku 5.5
```

### Coordinator step after the task (rule C, hardware)

Re-run the AMD desktop smoke with xfwm4, the two xterms and `YSERVER_LOOP_TELEMETRY=1`.
- Expected: with `yes`/`top` painting and nothing moving, `valid_ticks/s` dominates `full_walks/s` on out0.
- Also drag a window for about 10 s and record `avg_build_scene_ns` and the server's CPU (`top -p`), before and after the fix. The compare and copy now cost O(windows) on the first read after a real change.
- Record the before/after numbers in the ledger for the PR.
