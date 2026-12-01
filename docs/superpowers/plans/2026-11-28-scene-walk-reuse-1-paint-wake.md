# Scene walk reuse (#388), plan 1 of 2: paint wake and eligibility counters

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A paint wakes only the outputs it can reach. Structural changes keep waking every output.

**Architecture:** The scene telemetry gains per-output counters of which `walk_needed` predicate admitted each build; the tests measure builds with them. A new `SceneCompositor::wake_for_paint()` schedules the compose and does not raise `scene_structure_dirty`. The output filter that already exists for paints, `pending_presentation_for_output`, then picks the outputs. The 11 backend paint sites that pass the spec's rule move to it. `TickOutcome::walked()` stops counting `CursorCommitInFlight` as a walk; without this, removing the dirty flag from paints loses a paint. Plan 2 (validated visibility) builds on this plan and ships in the same PR.

**Tech Stack:** Rust. `crates/yserver-render` (scene tick, damage, telemetry) and `crates/yserver` (KMS backend `portable/` paint sites, backend tests on `RecordingSceneFixture` with live Vulkan/lavapipe).

**Spec:** `/data/Projects/yserver-388-reuse/docs/superpowers/specs/2026-11-28-scene-walk-reuse-design.md`, "Part 1 — paint wake and walk-cause telemetry" (approved by the user 2026-11-28, commit `95fadaee`).

## Global Constraints

- Branch `perf/388-walk-reuse` in `/data/Projects/yserver-388-reuse`, from upstream master `d45fdcff` (rebase onto `8c71d65e` breaks no anchor below).
- **Rule for moving a caller to `wake_for_paint`** (spec, verbatim): every write the call actually makes to a scene-participating destination is recorded through `DrawableStore::damage`, and the call changes no walk input. The call may also make no write at all: clipped, failed or offscreen-only. Walk inputs: window map, stacking, shapes, redirect routing, scene participation, storage handles, extent or content offset, cursor, root overlay, output layout. Every caller that does not clearly pass the rule stays on `wake_for_damage`.
- **Exactly these 11 sites move** (line numbers at `d45fdcff`; the function names are the anchor):
  - `portable/draw.rs`, `backend_draw_copy_area`: `:1881` masked blit (on success); `:1990` pixmap-clip run path, GPU fast runs or CPU ROP runs, COW-routed or not (unconditional); `:2046` non-mask CPU ROP (on success); `:2123` ordinary or COW copy, also the Present Copy fallback (on `all_ok`).
  - `portable/draw.rs`, `backend_draw_put_image`: `:2417` clipped or children-clipped CPU runs; `:2438` non-Copy function or partial plane mask. The default-GC fast path (`:2441-2461`) calls no wake and is not a site.
  - `portable/windows.rs`: `paint_window_border_within` (`:1164`, `:1190`), `backend_windows_set_container_background_pixel` (`:2600`), `backend_windows_set_container_background_pixmap` (`:2612`).
  - `portable/readback.rs`: `try_copy_area_root_scanout` (`:120`).
- **These stay on `wake_for_damage`:** `mark_dirty` (`backend/trait_impl.rs:186`), software-cursor motion (`portable/pointer.rs:684`), and every other caller.
- `wake_for_paint` keeps the damage-audit event recording that `wake_for_damage` does. While the damage audit is active (`damage_audit_active()`), it also raises `scene_structure_dirty`, exactly as `wake_for_damage` does today. Otherwise it does not raise it. It always clears `cursor_only_wake`, as `wake_for_damage` does.
- Dormancy rules (`store::DormantReason`, `dormancy_inputs`, `reconcile_offscreen_no_draw`), the `carried_out` re-raise (`tick.rs:384-389`), the cursor strategy, and the COW suppression probe do not change.
- Nothing client-visible changes: `yserver-core/src/core_loop/clip_list`, exposures and `ClipNotify` are untouched.
- No new `YSERVER_*` environment variable. No `cfg(test)` / `cfg(not(test))` fork in production code. No new crate dependency.
- Reuse first: new code only where the goal needs it.
- **Test rules.**
  - **A:** every scenario test ends with an end-state check: no stranded presentation damage, i.e. `store.has_pending_presentation_damage()` is false, or each damaged drawable is accounted for.
  - **B:** tests drive the backend only through its production entry points: `dispatch_raw` / `Backend` trait requests, `Backend::maybe_composite` for the tick (`before_block` does not compose on KMS, `platform_hooks.rs:479-489`), `Backend::warp_pointer_root` / `on_host_input`, and fake DRM flip completion through `RecordingSceneFixture`. They never set `scene_structure_dirty`, `last_pieces`, dormancy or tick outcomes by hand, and never ack damage by hand.
  - **C:** hardware tests are run by the coordinator, never by codex.
  - **F:** every gate that runs the `--ignored` lavapipe suites runs them under reproducible CPU load (nproc busy loops), 20 consecutive loaded runs for the new tests and 5 for the neighbouring suites, with zero failures.
- **Lavapipe command** (every `--ignored` run, loaded or not; `<filters>` are test-name filters, `<name>` a log name):

  ```bash
  set -o pipefail; L=/data/Projects/claude-scratch/issue-388/reuse/logs; mkdir -p $L && source /data/Projects/claude-scratch/issue-388/walk/lvp-env.sh && cargo test -p yserver --lib -- --ignored --nocapture <filters> 2>&1 | tee $L/<name>.log | tail -30 && ! grep -q "SKIP recording_scene" $L/<name>.log
  ```

  `--nocapture` is required: libtest hides what a passing test prints, so without it a skipped test shows as `ok` and the `SKIP`/`skipping:` greps can never fail (found in plan 1 Task 4 review).

  A `SKIP recording_scene` line fails the run: a skipped fixture test reports success. Below, `LVP(<filters>)` means this command.
- **Per-task gate:** fmt and clippy (below), `LVP()` with no filter once (the whole lib `--ignored` suite, unloaded), then the task's rule F runs. `:2123` is the Present Copy fallback, so Tasks 2 and 3 add 5 loaded runs of `present_scanout tearing cursor_sprites commit_identity`.
- Every test names the mutation that must make it fail. The implementer applies each mutation once, by line, confirms the build compiled and the test failed, then reverts it. The mutation results go in the task report.
- Before every commit: `cargo +nightly fmt`, then `cargo clippy --all-targets -- -D warnings` (AGENTS.md).
- Commits are signed (`-S`) and end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: codex (gpt-6-luna xhigh)`.

## Review Focus

1. **A paint into a window that spans both outputs** ticks both outputs, not only the painted side. The filter is per drawable: a paint confined to one side ticks every output where the drawable has pieces. Pinned in Task 2 (`paint_on_a_spanning_window_ticks_both_outputs`).
2. **A paint into a window with pieces on no output** (off-screen helper, or not walked yet) ticks every eligible output, then goes dormant. Pinned in Task 2 (`paint_on_a_window_with_no_pieces_ticks_every_output`).
3. **A paint that writes nothing** (a converted site reached with a clip that leaves no runs) does not leave the scene awake and strands nothing. Pinned in Task 3 (`clipped_paint_leaves_the_scene_quiet`).
4. **The damage audit on (`YSERVER_DAMAGE_AUDIT=1`)** still walks on every paint. Pinned in Task 2 (`audit_paint_still_raises_structure`). The flag is read once per process (`damage_audit_enabled`, a `OnceLock`, `pub(super)` in yserver-render), so audit tests are named `audit_*` and are `#[ignore = "needs live Vulkan ICD"]` like the rest. They read `std::env::var_os("YSERVER_DAMAGE_AUDIT")` themselves: when it is unset they print `skipping: run with YSERVER_DAMAGE_AUDIT=1` and return, so CI's plain `--ignored` run stays green. The gate runs them in their own process as `YSERVER_DAMAGE_AUDIT=1` + `LVP(audit_)`, and also checks the log has no `skipping:` line. No test sets the variable from inside the process.
5. **A paint while the only output that shows it has a cursor commit in flight** is composed after the commit retires. Pinned in Task 4 (test 8 of the spec).

---

### Task 1: Per-output build eligibility counters and the test fixture

**Files:**
- Modify: `crates/yserver-render/src/kms/render/telemetry.rs` (`WalkCause`, `Bucket` storage, the record method, the scene telemetry line at :616)
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (`walk_needed` :542 and its call in `tick_one_output` :712)
- Modify: `crates/yserver-render/src/kms/render/store.rs` (the dormancy test accessor)
- Test: `crates/yserver-render/src/kms/render/scene/tests/tick.rs`; create `crates/yserver/src/kms/render/backend/tests/paint_wake.rs` (`mod paint_wake;` in `tests/mod.rs`)

**Interfaces:**
- Produces, in `telemetry.rs`: `pub enum WalkCause { Structure, Presentation, FirstFrame, Owed, PendingStructure, Audit }` (`Debug, Clone, Copy, PartialEq, Eq`), in the predicate's order. It is `pub` because a `yserver`-crate test names it; `telemetry` is a `pub mod`, and `tick.rs` imports it from there.
- Produces: `walk_needed(..) -> Option<WalkCause>`, replacing the `bool`. It returns the first true input in that order and keeps the same six parameters.
- Produces: `pub fn Telemetry::record_walk_cause(&mut self, output_idx: usize, cause: WalkCause)`, adding to `bucket` and `lifetime`. `tick_one_output` calls it immediately before `build_scene_with`, after the `NoIntermediate` return, so one count is one build. Storage is fixed-size so `Bucket` stays `Copy` and resettable by `mem::take`: `[[u64; 6]; TELEMETRY_OUTPUTS]` with `pub const TELEMETRY_OUTPUTS: usize = 8`; an output index at or above the cap is not counted. The counts reach the scene telemetry line; field names are the builder's (spec).
- Produces: `pub fn Bucket::walk_causes(&self, output_idx: usize, cause: WalkCause) -> u64`.
- Produces, in `store.rs`: `#[cfg(any(test, feature = "test-support"))] pub fn DrawableStore::dormant_for_tests(&self, id: DrawableId) -> Option<DormantReason>`, beside the existing test-support accessors (`store.rs:1205`). `Drawable::dormant` is `pub(crate)`, so `yserver` tests read dormancy only through it.
- Produces (test helpers, in `paint_wake.rs`; Tasks 2–4 and plan 2 reuse them):
  - `fn two_output_paint_fixture() -> Option<(RecordingSceneFixture, PaintIds)>`, `None` on the fixture's own skip. Two outputs side by side (`RecordingSceneFixture::with_output_geometry`). Through `dispatch_raw(&mut f.events.state, &mut f.events.backend, ..)` (the fixture already owns the `ServerState`) it maps window L entirely on output 0 with border width 2, window R entirely on output 1, and window S spanning both, creates a GC per window and a root-depth source pixmap, then settles. `PaintIds` names the XIDs of L, R, S, the GCs and the pixmap. Settling is `Backend::maybe_composite` plus retiring every flip through the fixture until nothing is pending: `last_pieces` is fresh, no flip is pending, nothing is owed.
  - `fn builds_per_output(f: &mut RecordingSceneFixture, run: impl FnOnce(&mut RecordingSceneFixture)) -> [u64; 2]`: per output, the rise of `f.events.backend.telemetry.lifetime.walk_causes(idx, c)` summed over every cause, across `run`. This is its only definition.

- [ ] **Step 1: Write the failing tests**
  - In `scene/tests/tick.rs`: `walk_needed_reports_the_first_true_input`, a table over all 64 combinations of the six inputs. Each returns `None` when all are false, else the first true input in order. **Mutation:** swap `Presentation` and `Structure` in the order.
  - The existing `walk_needed` tests (`scene/tests/tick.rs:196-219`, `:252`, `:284`, `:295`) move from `bool` to `.is_some()` / `.is_none()`; their assertions are otherwise unchanged.
  - In `paint_wake.rs` (`#[ignore = "needs live Vulkan ICD"]`): `fixture_settles_with_nothing_pending`: after `two_output_paint_fixture`, `builds_per_output` over one `Backend::maybe_composite` is `[0, 0]`, `store.has_pending_presentation_damage()` is false, and `dormant_for_tests` is `None` for L, R and S. **Mutation:** settling skips the last flip retirement.

- [ ] **Step 2: Run them to verify they fail**

  Run: `set -o pipefail; cargo test -p yserver-render --lib walk_needed 2>&1 | tail -10`
  Expected: compile error, `WalkCause` is undefined.

- [ ] **Step 3: Implement `WalkCause`, the new `walk_needed` return, the telemetry record and the helpers.**

- [ ] **Step 4: Run them to verify they pass, then apply the mutations**

  Run: the Step 2 command, `set -o pipefail; cargo test -p yserver-render --lib tick 2>&1 | tail -5`, then `LVP(paint_wake)`.
  Expected: PASS.

- [ ] **Step 5: Gate and commit.** Per-task gate; rule F: 20 loaded runs of `paint_wake`.

  ```bash
  git add -A crates/
  git commit -S -m "feat(telemetry): per-output build eligibility counters (#388)"
  ```

### Task 2: `wake_for_paint` and the `CopyArea` / `PutImage` sites

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene/damage.rs` (new method next to `wake_for_damage`, :25)
- Modify: `crates/yserver/src/kms/render/backend/portable/draw.rs` (the six `draw.rs` sites)
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (only the `walk_needed` doc comment at :517-541, to say paints wake through `pending_presentation`, not `structure_dirty`)
- Test: `crates/yserver/src/kms/render/backend/tests/paint_wake.rs`

**Interfaces:**
- Consumes: Task 1's fixture, `builds_per_output` and `WalkCause`.
- Produces: `#[track_caller] pub fn wake_for_paint(&mut self)` on `SceneCompositor`.

- [ ] **Step 1: Write the failing tests** in `paint_wake.rs` (all `#[ignore = "needs live Vulkan ICD"]`). The tick is always `Backend::maybe_composite`.
  - `copy_area_on_one_output_builds_only_that_output` (spec test 1): a default-GC `CopyArea` from the pixmap into L (reaches `:2123`). `builds_per_output` over one tick is `[1, 0]`. End state: after the flip retires, nothing pending. **Mutation:** `wake_for_paint` sets `scene_structure_dirty = true`.
  - `put_image_on_one_output_builds_only_that_output`: `PutImage` into R with a GC clip rectangle inside R (reaches `:2417`). Expected `[0, 1]`. **Mutation:** the `:2417` site calls `wake_for_damage`.
  - `paint_build_is_counted_as_presentation`: the `CopyArea` into L raises output 0's `WalkCause::Presentation` count by one and leaves output 1's counts unchanged. **Mutation:** `record_walk_cause` is called with `Structure`.
  - `paint_on_a_spanning_window_ticks_both_outputs` (Review Focus 1): `CopyArea` into the output-0 half of S gives `[1, 1]`. **Mutation:** in `pending_presentation_for_output`, a drawable held by more than one set of `all` no longer counts through `mine` (S is then pending on no output: `[0, 0]`).
  - `paint_on_a_window_with_no_pieces_ticks_every_output` (Review Focus 2): mapping O with no background still records damage on it (the parent's pixels are copied in), so a window mapped off-output goes `NoPieces` at the first settle and never re-arms on a paint. Route: map O on output 0, at least partly visible (not fully covered by L or S), settle (O now has pieces), move O entirely outside both outputs with `ConfigureWindow` (for example to x = −200, as muffin parks helpers), settle again. Before the paint, assert O is not dormant and has no presentation damage. A `PutImage` into O with a clip rectangle inside O (`:2417`) gives `[1, 1]`. O then goes dormant (`NoPieces`), and a second tick builds nothing (rule A). **Mutation:** `pending_presentation_for_output` drops the `!all.iter().any(..)` clause.
  - `audit_paint_still_raises_structure` (Review Focus 4): with the audit active, a `CopyArea` into L sets `scene_structure_dirty` right after the request, and the tick gives `[1, 1]`. **Mutation:** `wake_for_paint` ignores `damage_audit_active()`.
  - `<site>_wake_is_scheduled_by_its_own_damage` (spec test 6), one per line anchor: `copy_masked_blit` (`:1881`, clip-mask pixmap, depth-24 destination so no alpha stamp records damage on its own), `copy_pixmap_clip_runs` (`:1990`, clip-mask pixmap with the masked blit ineligible, e.g. a non-Copy function), `copy_cpu_rop` (`:2046`, non-Copy function without a clip mask), `copy_plain` (`:2123`, default GC), `put_image_clipped` (`:2417`), `put_image_rop` (`:2438`, non-Copy function, no clip). Each asserts that `for_tests_scene_wants_compose()` (the test wrapper, `scanout.rs:3983`) turns true from that site's producer alone, with no other pending cause. The implementer names the producer (the `DrawableStore::damage` call the site relies on) in the doc comment and confirms the inputs reach that branch. **Mutation, per test:** that producer's `store.damage(..)` call is skipped.

- [ ] **Step 2: Run the tests to verify they fail**

  Run: `LVP(paint_wake)`
  Expected: FAIL. The two `*_builds_only_that_output` tests and `paint_build_is_counted_as_presentation` see both outputs admitted by `Structure` (`[1, 1]`). The others may already pass; record which.

- [ ] **Step 3: Implement `wake_for_paint`** in `damage.rs`, under the constraints above. Change the six `draw.rs` sites. Update the `walk_needed` doc so its `structure_dirty` bullet no longer lists paints.

- [ ] **Step 4: Run the tests to verify they pass, then apply the mutations**

  Run: `LVP(paint_wake scene_wake)`, then `YSERVER_DAMAGE_AUDIT=1` + `LVP(audit_)` with no `skipping:` line.
  Expected: all pass. The existing `drawing_into_a_mapped_window_wakes_the_scene` still passes, because `scene_wants_scene` sees the presentation damage. Each named mutation fails its test.

- [ ] **Step 5: Gate and commit.** Per-task gate; rule F: 20 loaded runs of `paint_wake`, 5 of `scene_wake`.

  ```bash
  git commit -S -am "perf(scene): paint wake for CopyArea and PutImage (#388)"
  ```

### Task 3: Border, root-scanout and root-background sites

**Files:**
- Modify: `crates/yserver/src/kms/render/backend/portable/windows.rs` (`paint_window_border_within` :1164, :1190; `backend_windows_set_container_background_pixel` :2600; `backend_windows_set_container_background_pixmap` :2612)
- Modify: `crates/yserver/src/kms/render/backend/portable/readback.rs` (`try_copy_area_root_scanout` :120)
- Test: `crates/yserver/src/kms/render/backend/tests/paint_wake.rs`

**Interfaces:**
- Consumes: `wake_for_paint` (Task 2), the fixture and `builds_per_output` (Task 1). The fixture is not edited.

- [ ] **Step 1: Write the failing tests** (all `#[ignore = "needs live Vulkan ICD"]`)
  - `border_paint_on_one_output_builds_only_that_output`: `ChangeWindowAttributes(CWBorderPixel)` on L gives `[1, 0]`. **Mutation:** the solid-border site calls `wake_for_damage`.
  - `<site>_wake_is_scheduled_by_its_own_damage` for `border_solid`, `border_tiled`, `root_scanout_copy`, `root_bg_pixel` and `root_bg_pixmap`. Same shape and mutation as Task 2's site tests.
    - `root_scanout_copy` reaches `try_copy_area_root_scanout` through a `CopyArea` whose source is the root, as `tests/root_scanout.rs` does.
    - For the root background setters, the background change alone must not schedule a compose; only the fill or tile that follows does, through store damage. The test asserts that `scene_structure_dirty` stays clear and that `for_tests_scene_wants_compose()` (the test wrapper, `scanout.rs:3983`) turns true.
  - `clipped_paint_leaves_the_scene_quiet` (Review Focus 3): a `PutImage` into L with a GC clip rectangle that misses the destination. It reaches `:2417`, which wakes after writing nothing. Assert `!scene_wants_scene()` after the request, and nothing pending (rule A). **Mutation:** `wake_for_paint` raises `scene_structure_dirty`.

- [ ] **Step 2: Run the tests to verify they fail**

  Run: `LVP(paint_wake)`
  Expected: FAIL, the border test gives `[1, 1]`.

- [ ] **Step 3: Change the five sites** to `wake_for_paint`. For each site, the implementer re-reads the function, confirms in the report that it passes the rule (Global Constraints), and leaves the site on `wake_for_damage` if it does not, saying why.

- [ ] **Step 4: Run the tests to verify they pass, then apply the mutations**

  Run: `LVP(paint_wake window_border root_scanout scene_wake)`
  Expected: all pass. Each mutation fails its test.

- [ ] **Step 5: Gate and commit.** Per-task gate; rule F: 20 loaded runs of `paint_wake`, 5 of `window_border root_scanout scene_wake`.

  ```bash
  git commit -S -am "perf(scene): paint wake for borders, root scanout copy and root background (#388)"
  ```

### Task 4: `CursorCommitInFlight` is a pre-walk skip

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (`TickOutcome::walked`, :61-68, and its doc comment)
- Test: `crates/yserver/src/kms/render/backend/tests/paint_wake.rs`

**Interfaces:**
- Consumes: the Task 1 fixture and `builds_per_output`.

- [ ] **Step 1: Write the failing test** `paint_during_cursor_commit_is_composed_after_it_retires` (spec test 8, `#[ignore = "needs live Vulkan ICD"]`):
  - Two outputs, hardware cursor. Output 1 gets a cursor-only commit in flight through `Backend::warp_pointer_root` onto output 1 and `Backend::maybe_composite`, as `commit_identity/vrr_per_output.rs` and `tearing.rs` (`task5_cursor_only_motion_recomposes_at_most_once_per_refresh`) do: the recorder holds an `AtomicCommitKind::CursorOnly` record on output 1's CRTC, not yet retired. If the paint fixture cannot take a hardware cursor, use the two-output `cursor_sprites::support::AtomicPathFixture` with the same windows.
  - A `PutImage` into R with a clip rectangle inside R (`:2417`), visible only on output 1.
  - `Backend::maybe_composite` before the cursor commit retires. Output 0 is ready and `scene_structure_dirty` is clear.
  - Retire the cursor commit through the fixture, then `Backend::maybe_composite` again.
  - Assert: R is not dormant before the second tick; output 1 built on that tick (`builds_per_output`); the recorder holds a non-`CursorOnly` commit on output 1's CRTC after it; once that flip retires, nothing is pending (rule A).
  - **Mutation:** `walked()` counts `CursorCommitInFlight` as a walk, which is the current code.

- [ ] **Step 2: Run it to verify it fails**

  Run: `LVP(paint_during_cursor_commit)`
  Expected: FAIL. R went dormant (`HiddenDamage` or `NoPieces`) and output 1 never composed it.

- [ ] **Step 3: Add `Self::Skipped(TickSkipReason::CursorCommitInFlight)`** to the `walked()` exclusion list, and list it in the doc comment.

- [ ] **Step 4: Run it to verify it passes**

  Run: `LVP(paint_during_cursor_commit atomic_cursor)`, then `set -o pipefail; cargo test -p yserver-render --lib tick 2>&1 | tail -5`
  Expected: PASS. The `scene/tests/tick.rs` tests pass as Task 1 left them.

- [ ] **Step 5: Full gate and commit**

  Run: the full gate, `/data/Projects/claude-scratch/access-control/pr4c-v2/gate/gate.sh` adapted to this worktree and to the lvp-env file above. It covers:
  - fmt;
  - clippy ×3;
  - the Windows check of `yserver-core`;
  - FreeBSD clippy;
  - the workspace tests;
  - the lavapipe `--ignored` suite, preceded by the CI capability checks (`vulkaninfo` must show `SYNC_FD` export and DRM format modifiers), with no `SKIP recording_scene` line;
  - `tools/check-layout.sh`;
  - `just man`.

  Then `YSERVER_DAMAGE_AUDIT=1` + `LVP(audit_)` with no `skipping:` line, and rule F: 20 loaded runs of the new test and `paint_wake`, 5 of `atomic_cursor`.

  ```bash
  git commit -S -am "fix(scene): CursorCommitInFlight does not count as a walk (#388)"
  ```
