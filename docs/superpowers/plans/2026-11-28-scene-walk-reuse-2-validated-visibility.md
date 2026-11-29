# Scene walk reuse (#388), plan 2 of 2: validate visibility on structural change

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On each output, visibility is computed only when its geometry inputs change. A tick on unchanged structure builds its draws and damage from the kept pieces and reads the sampled storage live.

**Architecture:**
- Each `OutputSceneState` keeps the geometry of its last `Visibility::On` tick walk: every node that reached `emit_node` in computation order, with its pieces, plus the inputs that walk was validated against.
- `emit_node` is split. The geometry half computes pieces. The per-tick half (draws, signature, ids, damage, presence) runs on fresh pieces during a walk and on kept pieces during a valid tick. Both paths run the same code in the same order.
- Invalidation is by marks taken at the mutations: window-map and shape generations, a narrowed store `topology_generation`, and a direct comparison of the top-level order, `OutputLayout` and `cow_host_xid`.
- The existing damage audit also checks each valid tick against a fresh walk.
- Plan 1 (paint wake) is done first, and both ship in one PR.

**Tech Stack:** Rust. `crates/yserver-render` (scene `build.rs`, `walk.rs`, `tick.rs`, `damage_audit.rs`, `store.rs`, telemetry), `crates/yserver` (backend scene input, shape sites, backend tests on live Vulkan/lavapipe).

**Spec:** `/data/Projects/yserver-388-reuse/docs/superpowers/specs/2026-11-28-scene-walk-reuse-design.md`, "Part 2 — validate visibility on structural change", Tests 2–9 and Measurement (approved by the user 2026-11-28, commit `95fadaee`).

## Global Constraints

- Branch `perf/388-walk-reuse`, after plan 1's four commits.
- **Kept state is geometry only.** Per output, it holds:
  - every node that reaches `emit_node`, in original computation order, including the root and nodes with no visible pieces. Per node: `ParticipantId`, `source_id`, `place`, `dx`/`dy`, `alpha_passthrough`, and its visible pieces per place rect, in walk order;
  - the walk's node count and its four collapse counters;
  - the validation inputs.

  It holds no storage view, no extent, no draw and no damage.
- **Read live on every tick:** the source's `sample_view`, and its `storage.extent` as the UV denominator. This applies to the root too. Draws (`piece_draw`), the signature from the first place rect, `sampled_ids`/`pieces_ids`, and the draw, hidden-participant and content counters of `WalkStats` are recomputed every tick. So is the damage half: projection, `ContentDamage` against the live `elsewhere`, `snapshots`/`carried`/`presented_ids`. `push_presence` runs after.
- **Validation inputs (exactly these):**
  - `TrackedWindows::generation()`;
  - the backend's `shape_generation`;
  - `DrawableStore::topology_generation()`, narrowed;
  - the top-level order (a kept copy);
  - this output's `OutputLayout`;
  - `cow_host_xid`.

  `SceneCompositor::structure_generation` and `scene_structure_dirty` are **not** inputs. `structure_generation` and the root-readback cache (`root_readback.rs:67`) are unchanged.
- **Narrowed `topology_generation`:**
  - allocate, detach, rebind, decref and destroy bump it only when the xid binding involved belongs to a `Window` or `Root` drawable;
  - `set_scene_participating` and `set_redirected_target` keep their bumps;
  - `set_content_offset` (`store.rs:1141`) gains a bump for every drawable kind, backing pixmaps included.
- **Storage invariants:** production allocation and DRI3 promotion install the attachment view and the sample view together. Redirect release clears or replaces the route (`set_redirected_target`) before dropping the backing. Both stay as they are.
- **A kept node whose source does not resolve** (no drawable, or a null `image_view`) discards the output's kept state, and the same tick walks in full. Under the audit, this counts and logs as a validation mismatch.
- **A valid tick** skips `children_index`, the COW suppression probe and its `cow_diag` formatting, `root_node`'s geometry and `visit_window_subtree`. It counts as a walk for `last_pieces` and dormancy reconciliation, exactly like a full walk.
- `build_scene`, the audit reference (`Visibility::Off`), `scene_draw_rects`, `scene_participant_places` and the other test helpers that call `build_scene` never read or write the kept state.
- **Audit check:** while `damage_audit_active()`, every valid tick is also compared against a full `Visibility::On` walk, with the same live damage and `elsewhere`, before `last_pieces` is updated or consumed. The comparison covers the complete pre-repaint `SceneBuild`: draws, participants, sampled/pieces/presented ids, snapshots with their ordered regions, carried, projected damage, every `WalkStats` counter, and the cursor results (assignment, footprint rectangle, record version, software-cursor tail). On a difference the tick logs a validation mismatch, uses the full walk's result, and replaces the kept state with that walk's geometry.
- Telemetry: full walks and valid ticks per second, added to the existing scene telemetry line.
- Data layout of the kept state and the exact telemetry names are left to the builder (spec).
- Nothing client-visible changes. No new `YSERVER_*` variable. No `cfg(test)` / `cfg(not(test))` fork on a production path; test accessors follow the existing `#[cfg(any(test, feature = "test-support"))]` pattern of `scene/for_tests.rs` and never change what production computes. No new crate dependency. Reuse first.
- **Test rules A, B, C, F, the mutation procedure, the audit-test convention (`audit_*`, `YSERVER_DAMAGE_AUDIT=1` in its own process, skip when unset), fmt/clippy before commits, `pipefail`, `lvp-env.sh` and the commit trailers:** exactly as plan 1's Global Constraints (`docs/superpowers/plans/2026-11-28-scene-walk-reuse-1-paint-wake.md`). The implementer reads that section.
- **Tests observe validity through telemetry:** per-output lifetime counts of full walks and valid ticks (Task 3). They never read the kept state's internals, except through the Task 3 test accessor where a step says so.

## Review Focus

1. **A paint into a window fully covered by another, on a valid tick,** classifies `Hidden`, goes dormant (`HiddenDamage`), and re-arms and composes when the cover moves away. This shows a valid tick feeds dormancy like a walk. Pinned in Task 3 (`covered_paint_on_a_valid_tick_goes_dormant_and_heals`).
2. **Map, unmap and destroy of a window** after a valid tick: the next tick walks in full and equals a fresh build. Pinned in Task 4 (added to the families test).
3. **A resize of an Automatic-redirected window** reallocates its backing (new `source_id` through `set_redirected_target`). The next tick walks in full, and the old source is never sampled. Pinned in Task 4.
4. **A logical root resize** (RANDR screen size change) rebinds the Root drawable. The next tick walks in full with the new root extent. Pinned in Task 4.
5. **An output rebuild** (`rebuild_outputs`, RANDR output disable/enable) drops the kept state. The first tick after it walks in full. Pinned in Task 4.

---

### Task 1: Geometry marks — narrowed topology, offset bump, scene input generations

**Files:**
- Modify: `crates/yserver-render/src/kms/render/store.rs`. Covers the bumps at :1129 (allocate), :1237 (detach), :1259 (rebind), :1332 (decref), :1357 (destroy), `set_content_offset` :1141, and the `topology_generation` doc at :936.
- Modify: `crates/yserver-render/src/kms/render/scene.rs`. `SceneInput` (:119) gains `pub windows_generation: u64` and `pub shape_generation: u64`.
- Modify: `crates/yserver/src/kms/render/backend.rs`. `scene_input` (:146) takes and fills both. Every caller passes `self.windows.generation()` and `self.shape_generation`.
- Modify: every other `SceneInput { .. }` literal, in test helpers and benches, to fill the two fields.
- Test: create `crates/yserver/src/kms/render/backend/tests/scene_validation.rs` (`mod scene_validation;` in `tests/mod.rs`).

**Interfaces:**
- Produces: `SceneInput::windows_generation`, `SceneInput::shape_generation` (both `u64`).
- Produces: the narrowed bump rule (Global Constraints). `topology_generation()` keeps its signature.

- [ ] **Step 1: Write the failing tests** in `scene_validation.rs`. They do not need Vulkan, and use `KmsBackend::for_tests()`.
  - `pixmap_churn_leaves_topology_unchanged`: `Backend::create_pixmap`, a `PutImage` into it, then `free_pixmap`. Assert `store.topology_generation()` is unchanged across all three. **Mutation:** the allocate bump ignores the kind.
  - `window_binding_changes_move_topology`: `CreateWindow`, a resize that reallocates storage (`ConfigureWindow` width), then `DestroyWindow`, through `dispatch_raw`. Assert each request advances `topology_generation()`. **Mutation:** the detach or rebind bump is removed. Name which one in the report, and check both.
  - `content_offset_change_moves_topology`: through the production path that calls `set_content_offset` on a redirect backing pixmap. The implementer finds that path with `grep -rn set_content_offset crates/` and drives it through its request. Assert `topology_generation()` advanced. **Mutation:** `set_content_offset` does not bump.
  - `every_shape_request_moves_shape_generation`: for each production writer of `core.shape_bounding` / `core.shape_clip`, issue its request through `dispatch_raw` and assert `shape_generation` advanced. The writers are SHAPE Rectangles, Mask, Combine and Offset on both kinds, and XFixes `SetWindowShapeRegion`. The implementer lists them with `grep -rn "shape_bounding\|shape_clip" crates/yserver/src` and names each in the test. **Mutation:** the bump at `portable/windows.rs:2657` is removed. If a writer does not go through that bump, the task adds the bump at that writer and says so in the report.

- [ ] **Step 2: Run the tests to verify they fail**

  Run: `set -o pipefail; cargo test -p yserver --lib scene_validation 2>&1 | tail -20`
  Expected: `pixmap_churn_leaves_topology_unchanged` and `content_offset_change_moves_topology` FAIL. The others pass, or fail on a writer that needs a bump; record which.

- [ ] **Step 3: Implement the narrowing, the offset bump and the `SceneInput` fields.** Update the `topology_generation` doc to say what it now covers, and that the shared-backing clip cache (`portable/clip.rs:519`) reads only window-side state.

- [ ] **Step 4: Run the tests to verify they pass, then apply the mutations**

  Run: the Step 2 command, then `set -o pipefail; cargo test -p yserver --lib clip 2>&1 | tail -5` and `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib render_clip -- --ignored 2>&1 | tail -5`
  Expected: all pass. The shared-backing clip cache tests are unchanged.

- [ ] **Step 5: Gate and commit.** fmt, clippy, rule F (5 loaded runs of `render_clip`).

  ```bash
  git commit -S -am "perf(store): topology generation covers what visibility reads (#388)"
  ```

### Task 2: Split `emit_node` into geometry and per-tick halves (behaviour unchanged)

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene/build.rs` (`emit_node` :745, the root call :458, `push_presence` :961)
- Modify: `crates/yserver-render/src/kms/render/scene/walk.rs` (the call :1057 and `push_presence` :1167)
- Modify: `crates/yserver-render/src/kms/render/scene.rs` (`WalkSink` :808 if it needs a field for the per-place piece split)

**Interfaces:**
- Produces: `pub(super) fn node_pieces(mode: Visibility, mine: &Region, place: &[vk::Rect2D], out: &mut Vec<Vec<vk::Rect2D>>)`. It returns the visible pieces per place rect, in the order `emit_node` produces them today (place iterated in reverse, then `mine.clip_to_rect(r).rects()` order). Under `Off`, each place rect yields itself.
- Produces: `pub(super) fn emit_with_pieces(sink: &mut WalkSink<'_>, mode: Visibility, pieces: &[Vec<vk::Rect2D>], place: &[vk::Rect2D], dx: i32, dy: i32, alpha_passthrough: bool, source_id: DrawableId, store: &DrawableStore, layout_w: u32, layout_h: u32) -> Option<Emitted>`.
  - It is everything `emit_node` does after the pieces are known.
  - It looks up `source_id` in `store` and reads `sample_view` and `storage.extent` itself. Under `On` the extent is the denominator for every node, root included, as `root_node` and `decide_node` do today. Under `Off` the caller's denominators are kept: pass them through an `Off`-only path, or keep `emit_node` as a thin wrapper for `Off`. The builder picks; `Off` output must not change.
  - It returns `None` when the source does not resolve or its `image_view` is null (Task 3's fallback).
- Keep `emit_node` as the composition `node_pieces` + `emit_with_pieces` if that is the smallest change. The walk calls exactly one of them per node.

- [ ] **Step 1: Pin today's output.** Run the existing scene suites and save their pass list:
  - `set -o pipefail; cargo test -p yserver-render --lib scene 2>&1 | tail -5`
  - `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib -- --ignored stacking window_tree render_clip window_border root_scanout 2>&1 | tail -5`

  Add one test, `split_emit_matches_full_walk_bit_for_bit`, in `scene/tests/projection.rs`. On the existing `walk_bench` scene, and on the shaped and redirected scenes that `projection.rs` already builds, it asserts that `build_scene(.., Visibility::On)` and `build_scene(.., Visibility::Off)` equal the values recorded before the change. Record them as a stable digest of draws, participants, ids and `WalkStats` from the pre-change code: compute it once, write it into the test, and commit it. **Mutation:** `node_pieces` iterates place forward.

- [ ] **Step 2: Refactor.** `emit_node`'s per-node arithmetic is unchanged. The only differences are where the pieces are computed and where the view and extent are read.

- [ ] **Step 3: Run Step 1's commands.** Expected: the same pass list, and the digest test passes. Apply the mutation; it fails.

- [ ] **Step 4: Gate and commit.** fmt, clippy, rule F (5 loaded runs of the lavapipe suites above).

  ```bash
  git commit -S -am "refactor(scene): split emit_node into pieces and per-tick emission (#388)"
  ```

### Task 3: Kept visibility and the valid tick

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene.rs` (`OutputSceneState` :334 gains the kept state; new private types for it)
- Modify: `crates/yserver-render/src/kms/render/scene/build.rs` (`build_scene_with` :223 gains the kept-state parameter; it records during a walk and replays during a valid tick)
- Modify: `crates/yserver-render/src/kms/render/scene/walk.rs` (record each node's pieces into the kept state while walking)
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (`tick_one_output` :768 passes the output's kept state)
- Modify: `crates/yserver-render/src/kms/render/scene/lifecycle.rs` (a new `OutputSceneState` starts with no kept state; `rebuild_outputs` :250 drops it)
- Modify: `crates/yserver-render/src/kms/render/telemetry.rs` (`record_scene_build_kind(output_idx, BuildKind)`, plus lifetime per-output counts of `Full` and `Valid` and the per-second fields on the scene line)
- Modify: `crates/yserver-render/src/kms/render/scene/for_tests.rs` (the accessor below)
- Test: `crates/yserver/src/kms/render/backend/tests/scene_validation.rs`

**Interfaces:**
- Consumes: Task 1's `SceneInput` generations and Task 2's `node_pieces` / `emit_with_pieces`.
- Produces:
  - `pub(super) enum BuildKind { Full, Valid }`.
  - `build_scene_with(.., kept: Option<&mut KeptVisibility>) -> (SceneBuild, BuildKind)`. `None` means today's behaviour, used by `build_scene` and every test helper. `Some` is used only by `tick_one_output` with `Visibility::On`.
  - `KeptVisibility` (private; layout left to the builder) with `fn matches(&self, input: &SceneInput, layout: &OutputLayout, cow_host_xid: Option<u32>, topology: u64) -> bool`.
  - Test accessor `SceneCompositor::scene_build_pair_for_tests(&mut self, input: &SceneInput, store: &mut DrawableStore, sink: &dyn OutputSink, output_idx: usize, cow_host_xid: Option<u32>, elsewhere: &HashSet<DrawableId>) -> Option<(SceneBuild, SceneBuild)>`. It returns `(valid-path build, fresh On build)` from the tick's own build function. It does not change the kept state, and returns `None` when the output has no matching kept state.
  - Test accessor `SceneCompositor::build_kind_counts_for_tests(&self, output_idx) -> (u64, u64)`, giving `(full, valid)`.
  - `pub(super) fn scene_build_diff(a: &SceneBuild, b: &SceneBuild) -> Option<String>`. It returns the first differing field, named, or `None`. It covers every field the audit check lists (Global Constraints), and Task 5 reuses it.
- In `tick_one_output`, the kept state is taken before the build and put back after it, so the per-tick code never holds two borrows of `inner`.

- [ ] **Step 1: Write the failing tests** in `scene_validation.rs`, all `#[ignore = "needs live Vulkan ICD"]`. They run on plan 1's `two_output_paint_fixture`; move it to a shared `tests/scene_fixture.rs` if both files need it.
  - `paint_ticks_on_kept_visibility` (spec test 3): settle, then a `CopyArea` into L. Run one `before_block`. Assert output 0 counted one `Valid` and no `Full` build. Before that tick, `scene_build_pair_for_tests` for output 0 with the tick's own `elsewhere` returns a pair with `scene_build_diff == None`. **Mutation:** the valid path skips the root node.
  - `dri3_promotion_is_read_live_on_a_valid_tick` (spec test 4), on an export-capable ICD (skip with `skipping:` otherwise, as `tests/dri3.rs` does):
    - Setup: a visible Automatic-redirected window. Name its backing with `CompositeNameWindowPixmap`, then export that pixmap through the DRI3 pixmap request path, as `tests/dri3.rs` does. Assert the promotion succeeded and changed the backing's `sample_view`.
    - Then a `PutImage` into the window, and one `before_block`.
    - Assert that tick was `Valid`, and that its draw for the window samples the new view. Read the draw from `scene_build_pair_for_tests().0`, taken just before the tick, and assert the tick's telemetry counted `Valid`.
    - **Mutation:** the kept node stores the view, and the valid path uses it.
  - `pixmap_churn_keeps_visibility_valid` (spec test 7): after a valid tick, create and free a pixmap, then paint L. The next tick is `Valid`. **Mutation:** Task 1's narrowing is reverted for allocate.
  - `cursor_motion_and_present_keep_visibility_valid` (spec test 9): after a valid tick:
    - a software-cursor motion through `Backend::on_host_input(PointerMotion)`, on a fixture whose cursor is SW (`hw_cursor_suppressed` or a cursor too big for the plane: the builder picks whichever the fixture supports);
    - then a deferred Present that reaches `mark_dirty`. The implementer finds the Present path to `trait_impl.rs:186` and drives it through its request.

    Each next tick is `Valid`, and the SW cursor tail is drawn at the new position (`software_cursor_tail` rect). **Mutation:** `KeptVisibility::matches` also compares `structure_generation`, which `wake_for_damage` bumps under the mutation.
  - `covered_paint_on_a_valid_tick_goes_dormant_and_heals` (Review Focus 1):
    - Window C fully covers window U on output 0. Paint U. The tick is `Valid`, U classifies `Hidden`, and `store` reports U dormant with `HiddenDamage`.
    - Then move C away with `ConfigureWindow`. The tick is `Full`, and U's damage composes. Nothing is pending after (rule A).
    - **Mutation:** a valid tick does not refresh `last_pieces`.

- [ ] **Step 2: Run them to verify they fail**

  Run: `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib scene_validation -- --ignored 2>&1 | tail -30`
  Expected: compile error on the missing accessors, then FAIL with `valid == 0` once they are stubbed.

- [ ] **Step 3: Implement.**
  - Kept state in `OutputSceneState`.
  - Recording during the `On` tick walk. Every node reaching `emit_node`, including zero-piece nodes and the root, gets its geometry and pieces pushed in computation order, along with the kept counters.
  - The valid path:
    - check `matches`;
    - for each kept node in order, run `emit_with_pieces` and then `push_presence` with the node's `place`, `ParticipantId` and the returned `Emitted`;
    - restore the kept counters into `WalkStats`;
    - run `WalkSink::reverse` and the cursor finalization exactly as after a walk.
  - The fallback: any `emit_with_pieces` returning `None` discards the kept state and walks in full on the same tick.
  - Telemetry.
  - The accessors.

  Update the doc comments of `walk_needed`, `pending_presentation_for_output` and `last_pieces` where they say a structural change "forces the walk". They now say it forces a tick that validates and walks if any input moved.

- [ ] **Step 4: Run them to verify they pass, then apply each mutation.**

  Run: the Step 2 command, plan 1's `paint_wake`, and `set -o pipefail; cargo test -p yserver-render --lib scene 2>&1 | tail -5`
  Expected: all pass.

- [ ] **Step 5: Gate and commit.** fmt, clippy, rule F (20 loaded runs of `scene_validation`, 5 of `paint_wake`, `stacking` and `dri3`).

  ```bash
  git commit -S -am "perf(scene): keep per-output visibility across ticks on unchanged structure (#388)"
  ```

### Task 4: Every structural family invalidates

**Files:**
- Test: `crates/yserver/src/kms/render/backend/tests/scene_validation.rs`
- Modify only if a test finds an input that escapes: the mutation site in question. In that case the fix adds a bump of one of the existing inputs at that site, never a new input. Report it as a finding.

**Interfaces:**
- Consumes: Task 3's accessors, plan 1's fixture.

- [ ] **Step 1: Write the tests** (all `#[ignore = "needs live Vulkan ICD"]`).

  `each_structural_change_walks_in_full` (spec test 2) is table-driven. For each family:
  1. a valid tick;
  2. the change, through its production request;
  3. one `before_block`.

  Then assert that the affected output counted one `Full` and no `Valid` build, and that a following `scene_build_pair_for_tests` on the same unchanged state gives `scene_build_diff == None`.

  | Family | Production request | Mutation (remove these inputs from `matches`) |
  |---|---|---|
  | position-only configure | `ConfigureWindow` x/y | window generation |
  | restack | `ConfigureWindow` stack-mode Above | window generation + top-level order |
  | shape | SHAPE Rectangles | shape generation |
  | redirect / unredirect | Composite `RedirectWindow` Automatic, then `UnredirectWindow` | topology (route) |
  | participation | Composite `RedirectSubwindows` Manual on the root (the window stops participating) | topology (participation) |
  | in-place content offset | unchanged-extent configure that moves the offset (Task 1's path) | topology + window generation |
  | output layout | a position-only CRTC move through RANDR that keeps `OutputSceneState` | `OutputLayout` |
  | COW materialization | Composite `GetOverlayWindow` | topology + window generation + `cow_host_xid` + top-level order |
  | map / unmap / destroy (Review Focus 2) | `MapWindow`, `UnmapWindow`, `DestroyWindow` | window generation |
  | redirected resize (Review Focus 3) | `ConfigureWindow` width on an Automatic-redirected window | topology |
  | root resize (Review Focus 4) | RANDR `SetScreenSize` | topology (Root rebind) |

  For the redirected-resize row, also assert that the tick's draws never sample the old backing's view.

  `output_rebuild_drops_kept_visibility` (Review Focus 5): RANDR disables then re-enables output 1 through the fixture's RANDR path. The first tick of output 1 after it is `Full`. **Mutation:** `rebuild_outputs` keeps the kept state of a surviving output index.

  `other_output_damage_on_a_valid_tick` (spec test 5):
  - S spans both outputs, and output 1 has a flip pending (do not retire it).
  - A `PutImage` confined to S's output-1 side.
  - One `before_block`: output 0 runs a `Valid` tick and classifies the damage `OtherOutput`. Check that with `content_other_output` in that tick's `WalkStats`, read through `scene_build_pair_for_tests` before the tick. Output 0 has no forced compose and no carried snapshot.
  - Retire the flip, and output 1 composes it (rule A).
  - **Mutation:** the valid path passes an empty `elsewhere`.

- [ ] **Step 2: Run and verify.**

  Run: `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; cargo test -p yserver --lib scene_validation -- --ignored 2>&1 | tail -30`
  Expected: PASS. Apply each row's mutation and the two named mutations; each fails its case. A row that passes under its mutation means the mutation does not remove the input that carries it. Find which input does, correct the table row in the test's comment, and report it.

- [ ] **Step 3: Gate and commit.** fmt, clippy, rule F (20 loaded runs).

  ```bash
  git commit -S -am "test(scene): every structural family invalidates kept visibility (#388)"
  ```

### Task 5: Audit check, unresolved-source fallback, bench

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (the audit comparison after the valid build and before `last_pieces` is written)
- Modify: `crates/yserver-render/src/kms/render/scene/damage_audit.rs` (mismatch counter + log line, next to the existing audit report)
- Modify: `crates/yserver-render/src/kms/render/scene/for_tests.rs` (`corrupt_kept_visibility_for_tests(&mut self, output_idx: usize, how: KeptCorruption)` with `KeptCorruption::{DropRootNode, DeadSource}`; `validation_mismatches_for_tests(&self) -> u64`)
- Modify: `crates/yserver-render/src/kms/render/scene/tests/projection.rs` (bench)
- Test: `crates/yserver/src/kms/render/backend/tests/scene_validation.rs`

**Interfaces:**
- Consumes: Task 3's `scene_build_diff`, the fallback, and `BuildKind`.

- [ ] **Step 1: Write the failing tests.**
  - `audit_repairs_a_wrong_kept_state` (audit convention, plan 1): settle, then `corrupt_kept_visibility_for_tests(0, DropRootNode)`, paint L, and run one `before_block`. Assert:
    - `validation_mismatches_for_tests() == 1`;
    - the composed frame equals a fresh build's: the tick used the full result. Check with `scene_build_diff` against a fresh build recorded in the tick, or through the audit's own pixel verdict, whichever the existing audit exposes;
    - a second paint ticks `Valid` with no new mismatch, because the kept state was replaced.

    **Mutation:** on a mismatch the tick keeps the valid result.
  - `scene_build_diff_compares_cursor_results`: not an audit test. Take `scene_build_pair_for_tests` for output 0, move the SW cursor across L through `on_host_input`, then take it again. Assert `scene_build_diff(first.0, second.0)` names a cursor field (`software_cursor_tail` or `new_cursor_rect`), and that the two `.1` (fresh) builds give the same named difference. **Mutation:** `scene_build_diff` skips the cursor fields.
  - `dead_source_walks_in_full_on_the_same_tick`: not an audit test. `corrupt_kept_visibility_for_tests(0, DeadSource)`, then paint L. The tick is `Full`, the frame is correct, and nothing is pending (rule A). **Mutation:** the fallback returns an empty build instead of walking.
  - `tick_build_bench`, `#[ignore]`, release only. In the shape of `walk_bench` (`projection.rs:992`), at the same window counts, it measures the tick's own build function with matching kept state (`Valid`) against no kept state (`Full`). It prints the best of 5 runs for each, and asserts nothing.

- [ ] **Step 2: Run them to verify they fail**

  Run: `set -o pipefail; source /data/Projects/claude-scratch/lvp-env.sh; YSERVER_DAMAGE_AUDIT=1 cargo test -p yserver --lib audit_ -- --ignored 2>&1 | tail -20`, and the same without the variable for `dead_source_walks_in_full_on_the_same_tick`.
  Expected: FAIL. The mismatch counter does not exist yet.

- [ ] **Step 3: Implement** the audit comparison and the mismatch handling, under Global Constraints, plus the accessors and the bench.

- [ ] **Step 4: Run them to verify they pass, then apply the mutations.** Also run `cargo test --release -p yserver-render --lib -- --ignored tick_build_bench --nocapture` and put the numbers in the report.

- [ ] **Step 5: Full gate and commit.**
  - Run the full gate as in plan 1 Task 4, including the `YSERVER_DAMAGE_AUDIT=1 … audit_` run with no `skipping:` line.
  - Rule F: 20 loaded runs of `scene_validation` and the `audit_` tests, 5 of `paint_wake`, `stacking`, `render_clip`, `dri3` and `root_scanout`.

  ```bash
  git commit -S -am "feat(scene): damage audit checks kept visibility against a fresh walk (#388)"
  ```
