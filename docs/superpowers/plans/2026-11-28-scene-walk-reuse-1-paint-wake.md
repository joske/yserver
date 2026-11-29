# Scene walk reuse (#388), plan 1 of 2: paint wake and eligibility counters

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A paint wakes only the outputs it can reach. Structural changes keep waking every output.

**Architecture:** A new `SceneCompositor::wake_for_paint()` schedules the compose and does not raise `scene_structure_dirty`. The output filter that already exists for paints, `pending_presentation_for_output`, then picks the outputs. The 11 backend paint sites that pass the spec's rule move to it. `TickOutcome::walked()` stops counting `CursorCommitInFlight` as a walk; without this, removing the dirty flag from paints loses a paint. The scene telemetry line gains per-output counters of which `walk_needed` predicate admitted each build. Plan 2 (validated visibility) builds on this plan and ships in the same PR.

**Tech Stack:** Rust. `crates/yserver-render` (scene tick, damage, telemetry) and `crates/yserver` (KMS backend `portable/` paint sites, backend tests on `RecordingSceneFixture` with live Vulkan/lavapipe).

**Spec:** `/data/Projects/yserver-388-reuse/docs/superpowers/specs/2026-11-28-scene-walk-reuse-design.md`, "Part 1 — paint wake and walk-cause telemetry" (approved by the user 2026-11-28, commit `95fadaee`).

## Global Constraints

- Branch `perf/388-walk-reuse` in `/data/Projects/yserver-388-reuse`, from upstream master `d45fdcff`.
- **Rule for moving a caller to `wake_for_paint`** (spec, verbatim): every write the call actually makes to a scene-participating destination is recorded through `DrawableStore::damage`, and the call changes no walk input. The call may also make no write at all: clipped, failed or offscreen-only. Walk inputs: window map, stacking, shapes, redirect routing, scene participation, storage handles, extent or content offset, cursor, root overlay, output layout. Every caller that does not clearly pass the rule stays on `wake_for_damage`.
- **Exactly these 11 sites move:** `portable/draw.rs` in `backend_draw_copy_area` (:1881, :1990, :2046, :2123; masked copy, ordinary or COW copy, CPU ROP upload, on success) and in `backend_draw_put_image` (:2417, :2438); `portable/windows.rs` in `paint_window_border_within` (:1164, :1190); `portable/readback.rs` in `try_copy_area_root_scanout` (:120); `portable/windows.rs` in `backend_windows_set_container_background_pixel` (:2600) and `backend_windows_set_container_background_pixmap` (:2612). Line numbers are at `d45fdcff`; the function names are the anchor.
- **These stay on `wake_for_damage`:** `mark_dirty` (`backend/trait_impl.rs:186`), software-cursor motion (`portable/pointer.rs:684`), and every other caller.
- `wake_for_paint` keeps the damage-audit event recording that `wake_for_damage` does. While the damage audit is active (`damage_audit_active()`), it also raises `scene_structure_dirty`, exactly as `wake_for_damage` does today. Otherwise it does not raise it. It always clears `cursor_only_wake`, as `wake_for_damage` does.
- Dormancy rules (`store::DormantReason`, `dormancy_inputs`, `reconcile_offscreen_no_draw`), the `carried_out` re-raise (`tick.rs:384-389`), the cursor strategy, and the COW suppression probe do not change.
- Nothing client-visible changes: `yserver-core/src/core_loop/clip_list`, exposures and `ClipNotify` are untouched.
- No new `YSERVER_*` environment variable. No `cfg(test)` / `cfg(not(test))` fork in production code. No new crate dependency.
- Reuse first: new code only where the goal needs it.
- **Test rules.**
  - **A:** every scenario test ends with an end-state check: no stranded presentation damage, i.e. `store.has_pending_presentation_damage()` is false, or each damaged drawable is accounted for.
  - **B:** tests drive the backend only through its production entry points (`Backend` trait requests, `dispatch_raw`, `before_block` / the backend's `maybe_composite`, fake DRM flip completion through `RecordingSceneFixture`). They never set `scene_structure_dirty`, `last_pieces` or tick outcomes by hand, except the existing `settle`-style helper that forgets wakes already composed.
  - **C:** hardware tests are run by the coordinator, never by codex.
  - **F:** every gate that runs the `--ignored` lavapipe suites runs them under reproducible CPU load (nproc busy loops), 20 consecutive loaded runs for the new tests and 5 for the neighbouring suites, with zero failures.
- Every test names the mutation that must make it fail. The implementer applies each mutation once, by line, confirms the build compiled and the test failed, then reverts it. The mutation results go in the task report.
- Before every commit: `cargo +nightly fmt`, then `cargo clippy --all-targets -- -D warnings` (AGENTS.md). Every `cargo test … | tail` command runs under `set -o pipefail`.
- Lavapipe tests run with `source /data/Projects/claude-scratch/lvp-env.sh` in the same shell.
- Commits are signed (`-S`) and end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: codex (gpt-6-luna xhigh)`.

## Review Focus

1. **A paint into a window that spans both outputs** ticks both outputs, not only the painted side. The filter is drawable-based. Pinned in Task 1 (`paint_on_a_spanning_window_ticks_both_outputs`).
2. **A paint into a window with pieces on no output** (off-screen helper, or not walked yet) ticks every eligible output, then goes dormant. Pinned in Task 1 (`paint_on_a_window_with_no_pieces_ticks_every_output`).
3. **A paint that writes nothing** (fully clipped `CopyArea`, failed upload) does not leave the scene awake forever and strands nothing. Pinned in Task 2 (`clipped_copy_area_leaves_the_scene_quiet`).
4. **The damage audit on (`YSERVER_DAMAGE_AUDIT=1`)** still walks on every paint. Pinned in Task 1 (`audit_paint_still_raises_structure`). The flag is read once per process (`damage_audit_enabled`, a `OnceLock`), so audit tests are named `audit_*` and are `#[ignore = "needs live Vulkan ICD"]` like the rest. When the variable is unset in the environment they print `skipping: run with YSERVER_DAMAGE_AUDIT=1` and return, the way the suite already skips without Vulkan, so CI's plain `--ignored` run stays green. When it is set, they assert `damage_audit_enabled()` at entry. The gate runs them in their own process with `YSERVER_DAMAGE_AUDIT=1 cargo test -p yserver --lib audit_ -- --ignored` and checks the output contains no `skipping:` line. No test sets the variable from inside the process.
5. **A paint while the only output that shows it has a cursor commit in flight** is composed after the commit retires. Pinned in Task 3 (test 8 of the spec).

---

### Task 1: `wake_for_paint` and the `CopyArea` / `PutImage` sites

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene/damage.rs` (new method next to `wake_for_damage`, :25)
- Modify: `crates/yserver/src/kms/render/backend/portable/draw.rs` (the 6 sites in `backend_draw_copy_area` and `backend_draw_put_image`)
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (only the `walk_needed` doc comment at :517-541, to say paints wake through `pending_presentation`, not `structure_dirty`)
- Test: create `crates/yserver/src/kms/render/backend/tests/paint_wake.rs` (`mod paint_wake;` in `tests/mod.rs`)

**Interfaces:**
- Produces: `#[track_caller] pub fn wake_for_paint(&mut self)` on `SceneCompositor`.
- Produces (test helper, in `paint_wake.rs`): `fn two_output_paint_fixture() -> Option<RecordingSceneFixture>`. It builds two outputs side by side (`RecordingSceneFixture::with_output_geometry`), maps three windows, and settles. Window L lies entirely on output 0, window R entirely on output 1, and window S spans both. Each window has a GC, and the root has a pixmap source. Settling means one full tick on both outputs with every flip retired, so `last_pieces` is fresh and nothing is pending. Task 2 and plan 2 reuse it.
- Produces (test helper): `fn builds_per_output(f: &mut RecordingSceneFixture, run: impl FnOnce(&mut RecordingSceneFixture)) -> [u64; 2]`. It returns how many times each output reached `build_scene_with` during `run`, read from the plan's Task 4 counters once they exist. Until then it reads `TickSkipReason` records: an output built if its outcome was not `PendingAcks`, `RetryDeadline`, `NothingPending` or `CursorCommitInFlight`. Task 4 switches it to the counters.

- [ ] **Step 1: Write the failing tests** in `tests/paint_wake.rs` (all `#[ignore = "needs live Vulkan ICD"]`)
  - `copy_area_on_one_output_builds_only_that_output` (spec test 1): `CopyArea` from the pixmap into L through `dispatch_raw`. Then one `before_block` tick. Assert `builds_per_output == [1, 0]`. End state (rule A): after the flip retires, nothing pending. **Mutation:** `wake_for_paint` sets `scene_structure_dirty = true`.
  - `put_image_on_one_output_builds_only_that_output`: the same with `PutImage` into R. Expected `[0, 1]`. **Mutation:** the `PutImage` site calls `wake_for_damage`.
  - `paint_on_a_spanning_window_ticks_both_outputs` (Review Focus 1): `CopyArea` into the output-0 half of S gives `[1, 1]`. **Mutation:** `pending_presentation_for_output` checks only `mine`.
  - `paint_on_a_window_with_no_pieces_ticks_every_output` (Review Focus 2): a mapped window O placed entirely outside both outputs (for example at x = −200, as muffin parks helpers), settled, so O is armed and in no output's `last_pieces`. A `PutImage` into O gives `[1, 1]`, and O then goes dormant (`NoPieces`) so a second `before_block` builds nothing (rule A). **Mutation:** `pending_presentation_for_output` drops the `!all.iter().any(..)` clause.
  - `audit_paint_still_raises_structure` (Review Focus 4, run as described there): with the damage audit active, a `CopyArea` into L gives `[1, 1]`, and `scene_structure_dirty` is set right after the request. **Mutation:** `wake_for_paint` ignores `damage_audit_active()`.
  - For each of the four `CopyArea` wakes and the two `PutImage` wakes, a test named `<site>_wake_is_scheduled_by_its_own_damage` (spec test 6). The six site names are `copy_masked`, `copy_ordinary`, `copy_cow`, `copy_cpu_rop`, `put_image_upload` and `put_image_cpu`. Each isolates that site's damage producer and asserts that `scene_wants_compose()` turns true from that producer alone, with no other pending cause. For `copy_masked`, use a depth-24 destination, so no alpha stamp records damage on its own. The implementer reads each site, names its producer (the `DrawableStore::damage` call it relies on) in the test's doc comment, and chooses inputs that reach exactly that branch. **Mutation, per test:** that producer's `store.damage(..)` call is skipped.

- [ ] **Step 2: Run the tests to verify they fail**

  Run: `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib paint_wake -- --ignored 2>&1 | tail -30`
  Expected:
  - FAIL: the `*_builds_only_that_output` tests fail with `[1, 1]` against the expected `[1, 0]` or `[0, 1]`.
  - The others may already pass; record which ones in the report.

- [ ] **Step 3: Implement `wake_for_paint`** in `damage.rs`, under the constraints above. Then change the six `draw.rs` sites. Update the `walk_needed` doc so its `structure_dirty` bullet no longer lists paints.

- [ ] **Step 4: Run the tests to verify they pass, then apply the mutations**

  Run: the Step 2 command, then `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib scene_wake -- --ignored 2>&1 | tail -5`
  Expected:
  - All pass. The existing `drawing_into_a_mapped_window_wakes_the_scene` still passes, because `scene_wants_scene` sees the presentation damage.
  - Each named mutation makes its test fail.

- [ ] **Step 5: Gate and commit**

  Run: `cargo +nightly fmt && cargo clippy --all-targets -- -D warnings`, then the rule F loaded runs of `paint_wake` (20) and `scene_wake` (5).

  ```bash
  git add -A crates/
  git commit -S -m "perf(scene): paint wake for CopyArea and PutImage (#388)"
  ```

### Task 2: Border, root-scanout and root-background sites

**Files:**
- Modify: `crates/yserver/src/kms/render/backend/portable/windows.rs` (`paint_window_border_within` :1164, :1190; `backend_windows_set_container_background_pixel` :2600; `backend_windows_set_container_background_pixmap` :2612)
- Modify: `crates/yserver/src/kms/render/backend/portable/readback.rs` (`try_copy_area_root_scanout` :120)
- Test: `crates/yserver/src/kms/render/backend/tests/paint_wake.rs`

**Interfaces:**
- Consumes: `wake_for_paint` and `two_output_paint_fixture` / `builds_per_output` from Task 1.

- [ ] **Step 1: Write the failing tests** (all `#[ignore = "needs live Vulkan ICD"]`)
  - `border_paint_on_one_output_builds_only_that_output`: `ChangeWindowAttributes(CWBorderPixel)` on a bordered window on output 0 gives `[1, 0]`. Rebuild L with border width 2 in the fixture if it needs one. **Mutation:** the solid-border site calls `wake_for_damage`.
  - `<site>_wake_is_scheduled_by_its_own_damage` for `border_solid`, `border_tiled`, `root_scanout_copy`, `root_bg_pixel` and `root_bg_pixmap`. Each has the same shape as Task 1's site tests and the same mutation.
    - `root_scanout_copy` reaches `try_copy_area_root_scanout` through a `CopyArea` whose source is the root, as `tests/root_scanout.rs` does.
    - For the root background setters, the background change alone must not schedule a compose. Only the fill or tile that follows does, through store damage. The test asserts that `scene_structure_dirty` stays clear and that `scene_wants_compose()` turns true.
  - `clipped_copy_area_leaves_the_scene_quiet` (Review Focus 3): a `CopyArea` whose destination rectangle lies entirely outside L. Assert `!b.scene_wants_scene()` after the request, and nothing pending (rule A). **Mutation:** the `CopyArea` path calls `store.damage` with an empty clip result before checking it.

- [ ] **Step 2: Run the tests to verify they fail**

  Run: `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib paint_wake -- --ignored 2>&1 | tail -30`
  Expected: FAIL, the border test returns `[1, 1]`.

- [ ] **Step 3: Change the five sites** to `wake_for_paint`. For each site, the implementer re-reads the function, confirms in the report that it passes the rule (Global Constraints), and leaves the site on `wake_for_damage` if it does not. If a site is left, the report says why.

- [ ] **Step 4: Run the tests to verify they pass, then apply the mutations**

  Run: the Step 2 command, then `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib -- --ignored window_border root_scanout scene_wake 2>&1 | tail -5`
  Expected: all pass. Each mutation fails its test.

- [ ] **Step 5: Gate and commit**

  Run: fmt and clippy, then rule F (20 loaded runs of `paint_wake`, 5 of `window_border`, `root_scanout` and `scene_wake`).

  ```bash
  git commit -S -am "perf(scene): paint wake for borders, root scanout copy and root background (#388)"
  ```

### Task 3: `CursorCommitInFlight` is a pre-walk skip

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (`TickOutcome::walked`, :61-68, and its doc comment)
- Test: `crates/yserver/src/kms/render/backend/tests/paint_wake.rs`

**Interfaces:**
- Consumes: `two_output_paint_fixture` from Task 1.

- [ ] **Step 1: Write the failing test** `paint_during_cursor_commit_is_composed_after_it_retires` (spec test 8, `#[ignore = "needs live Vulkan ICD"]`):
  - Two outputs. Output 1 has a cursor-only commit in flight. Reach this through the production hardware-cursor move path that `tests/atomic_cursor.rs` uses, so `sink.output_commit_in_flight(1)` is true.
  - A `PutImage` into R, visible only on output 1.
  - Then the production `maybe_composite` path, through `before_block`, runs before the cursor commit retires. Output 0 is ready and `scene_structure_dirty` is clear.
  - Retire the cursor commit through the fixture, then run `before_block` again.
  - Assert output 1 composed a frame whose projected damage covers R's painted rect, and nothing is pending (rule A).
  - **Mutation:** `walked()` counts `CursorCommitInFlight` as a walk, which is the current code.

- [ ] **Step 2: Run it to verify it fails**

  Run: `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib paint_during_cursor_commit -- --ignored 2>&1 | tail -20`
  Expected: FAIL. R went dormant (`HiddenDamage` or `NoPieces`) and output 1 never composed it.

- [ ] **Step 3: Add `Self::Skipped(TickSkipReason::CursorCommitInFlight)`** to the `walked()` exclusion list, and list it in the doc comment.

- [ ] **Step 4: Run it to verify it passes**

  Run: the Step 2 command, then `set -o pipefail; cargo test -p yserver-render --lib tick 2>&1 | tail -5`
  Expected: PASS. The existing `scene/tests/tick.rs` tests pass unchanged.

- [ ] **Step 5: Gate and commit**

  Run: fmt and clippy, then rule F (20 loaded runs of the new test, 5 of `atomic_cursor`).

  ```bash
  git commit -S -am "fix(scene): CursorCommitInFlight does not count as a walk (#388)"
  ```

### Task 4: Per-output build eligibility counters

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (`walk_needed` :542 and its call in `tick_one_output` :706)
- Modify: `crates/yserver-render/src/kms/render/telemetry.rs` (bucket fields, the record method, and the scene telemetry line at :616)
- Test: `crates/yserver-render/src/kms/render/scene/tests/tick.rs`; `crates/yserver/src/kms/render/backend/tests/paint_wake.rs` (switch `builds_per_output` to the counters)

**Interfaces:**
- Produces: `pub(super) enum WalkCause { Structure, Presentation, FirstFrame, Owed, PendingStructure, Audit }`. The variants follow the predicate's order.
- Produces: `walk_needed(..) -> Option<WalkCause>`, which replaces the `bool` return. It returns the first true input in that order and keeps the same six parameters.
- Produces: `Telemetry::record_walk_cause(&mut self, output_idx: usize, cause: WalkCause)`. Its per-output counts reach the existing scene telemetry line and `lifetime`, named `walk_cause_<variant>_out<idx>` or similar; the builder picks the exact field names (spec: "Left to the builder"). Telemetry keeps counts for at most the outputs it is told about. It does not allocate per call.

- [ ] **Step 1: Write the failing tests**
  - In `scene/tests/tick.rs`: `walk_needed_reports_the_first_true_input`. Use a table over all 64 combinations of the six inputs. Each combination returns `None` when all are false, or else the first true input in order. **Mutation:** swap `Presentation` and `Structure` in the order.
  - In `paint_wake.rs`: `paint_build_is_counted_as_presentation`. After Task 1's `CopyArea` into L, output 0's `Presentation` count rose by one and output 1's counts are unchanged. **Mutation:** `record_walk_cause` is called with `Structure`.

- [ ] **Step 2: Run them to verify they fail**

  Run: `set -o pipefail; cargo test -p yserver-render --lib walk_needed 2>&1 | tail -10`
  Expected: compile error, because `WalkCause` is undefined.

- [ ] **Step 3: Implement `WalkCause`, the new `walk_needed` return and the telemetry record.** Then change `builds_per_output` to read the counters, summing every cause per output.

- [ ] **Step 4: Run them to verify they pass**

  Run: the Step 2 command, then `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib paint_wake -- --ignored 2>&1 | tail -5`
  Expected: PASS. All Task 1–3 tests still pass on the counters.

- [ ] **Step 5: Full gate and commit**

  Run: the full gate, `/data/Projects/claude-scratch/access-control/pr4c-v2/gate/gate.sh` adapted to this worktree. It covers:
  - fmt;
  - clippy ×3;
  - the Windows check of `yserver-core`;
  - FreeBSD clippy;
  - the workspace tests;
  - the lavapipe `--ignored` suite, preceded by the CI capability checks (`vulkaninfo` must show `SYNC_FD` export and DRM format modifiers);
  - `tools/check-layout.sh`;
  - `just man`.

  Then `YSERVER_DAMAGE_AUDIT=1` for the `audit_` tests (Review Focus 4), and rule F on `paint_wake`.

  ```bash
  git commit -S -am "feat(telemetry): per-output build eligibility counters (#388)"
  ```
