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
  - `set_content_offset` (`store.rs:1141`) gains a bump for every drawable kind, backing pixmaps included, when the stored offset changes (an unchanged offset changes no walk input).
- **Storage invariants:** production allocation and DRI3 promotion install the attachment view and the sample view together. Redirect release clears or replaces the route (`set_redirected_target`) before dropping the backing. Both stay as they are.
- **A kept node whose source does not resolve** (no drawable, or a null `image_view`) discards the output's kept state, and the same tick walks in full. Under the audit, this counts and logs as a validation mismatch.
- **A valid tick** skips `children_index`, the COW suppression probe and its `cow_diag` formatting, `root_node`'s geometry and `visit_window_subtree`. It counts as a walk for `last_pieces` and dormancy reconciliation, exactly like a full walk.
- `build_scene`, the audit reference (`Visibility::Off`), `scene_draw_rects`, `scene_participant_places` and the other test helpers that call `build_scene` never read or write the kept state.
- **Audit check:** while `damage_audit_active()`, every valid tick is also compared against a full `Visibility::On` walk, with the same live damage and `elsewhere`, before `last_pieces` is updated or consumed. The comparison covers the complete pre-repaint `SceneBuild`: draws, participants, sampled/pieces/presented ids, snapshots with their ordered regions, carried, projected damage, every `WalkStats` counter, and the cursor results (assignment, footprint rectangle, record version, software-cursor tail). On a difference the tick logs a validation mismatch, uses the full walk's result, and replaces the kept state with that walk's geometry.
- Telemetry: full walks and valid ticks per second, added to the existing scene telemetry line.
- Data layout of the kept state and the exact telemetry names are left to the builder (spec).
- Nothing client-visible changes. No new `YSERVER_*` variable. No `cfg(test)` / `cfg(not(test))` fork on a production path; test accessors follow the existing `#[cfg(any(test, feature = "test-support"))]` pattern of `scene/for_tests.rs` and never change what production computes. The one test-support write on the tick path (Task 3's `last_tick_build`) only records, like `test_compose_descriptor_sets` (`scene.rs:338`, `tick.rs:1317`). No new crate dependency. Reuse first.
- **Test rules A, B, C, F, the mutation procedure, the lavapipe command `LVP(..)` with its `SKIP recording_scene` check, the per-task gate, the audit-test convention (`audit_*`, `YSERVER_DAMAGE_AUDIT=1` in its own process, skip when unset, no `skipping:` line), fmt/clippy before commits and the commit trailers:** exactly as plan 1's Global Constraints (`docs/superpowers/plans/2026-11-28-scene-walk-reuse-1-paint-wake.md`). The implementer reads that section. The tick is always `Backend::maybe_composite`.
- **Tests observe the scene only through test-only observations built inside yserver-render** (Task 3): per-output lifetime counts of full walks and valid ticks, `SceneBuildObservation` / `SceneBuildProbe`, and `DrawableStore::dormant_for_tests` (plan 1). `SceneBuild`, `WalkStats`, `KeptVisibility` and `scene_build_diff` stay crate-private.

## Review Focus

1. **A paint into the covered part of a partially covered window, on a valid tick,** classifies `Hidden`, goes dormant (`HiddenDamage`), and composes when the cover moves away. This shows a valid tick feeds dormancy like a walk. Pinned in Task 3 (`covered_paint_on_a_valid_tick_goes_dormant_and_heals`).
2. **Map, unmap and destroy of a window** after a valid tick: the next tick walks in full and equals a fresh build. Pinned in Task 4 (added to the families test).
3. **A resize of an Automatic-redirected window** reallocates its backing (new `source_id` through `set_redirected_target`). The next tick walks in full, and the old source is never sampled. Pinned in Task 4.
4. **A logical root resize** (RANDR screen size change) rebinds the Root drawable. The next tick walks in full with the new root extent. Pinned in Task 4.
5. **An output rebuild** (`rebuild_outputs`, a RANDR CRTC change) drops the kept state. The first tick after it walks in full. Pinned in Task 4.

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

- [ ] **Step 1: Write the failing tests** in `scene_validation.rs`, all `#[ignore = "needs live Vulkan ICD"]` on plan 1's `two_output_paint_fixture`, requests through `dispatch_raw`. Without Vulkan, pixmaps and windows get no store entry (`portable/redirect.rs:1209-1219`, `portable/windows.rs:1732-1738`), so `KmsBackend::for_tests()` cannot observe these bumps.
  - `pixmap_churn_leaves_topology_unchanged`: `CreatePixmap`, a `PutImage` into it, then `FreePixmap`. Assert `store.topology_generation()` is unchanged across all three. **Mutation:** the allocate bump ignores the kind.
  - `window_binding_changes_move_topology`: a new window with border width 0: `MapWindow` (window storage is allocated at map, `windows.rs:2033`), a `ConfigureWindow` width change that reallocates storage, then `DestroyWindow`. Assert each request advances `topology_generation()`. **Mutation:** the kind predicate also excludes `Window`, removing every Window-kind bump these requests reach (the resize re-allocates the same xid, so removing one bump alone is masked by the others, `windows.rs:495-515`).
  - `content_offset_change_moves_topology`: a mapped window at width 100, border 2, then `ConfigureWindow` to width 98, border 3. The outer extent stays 104, so `sync_window_leaf_storage_to_geometry` keeps the storage and `relocate_leaf_content_in_place` (`windows.rs:707`) moves the offset with no other topology bump. Assert `topology_generation()` advanced. **Mutation:** `set_content_offset` does not bump.
  - `every_shape_request_moves_shape_generation`: for each production writer of `core.shape_bounding` / `core.shape_clip`, issue its request and assert `shape_generation` advanced. The writers are SHAPE Rectangles, Mask, Combine and Offset on both kinds, and XFixes `SetWindowShapeRegion`. The implementer lists them with `grep -rn "shape_bounding\|shape_clip" crates/yserver/src` and names each in the test. **Mutation:** the bump at `portable/windows.rs:2657` is removed. If a writer does not go through that bump, the task adds the bump at that writer and says so in the report.

- [ ] **Step 2: Run the tests to verify they fail**

  Run: `LVP(scene_validation)`
  Expected: `pixmap_churn_leaves_topology_unchanged` and `content_offset_change_moves_topology` FAIL. The others pass, or fail on a writer that needs a bump; record which.

- [ ] **Step 3: Implement the narrowing, the offset bump and the `SceneInput` fields.** Update the `topology_generation` doc to say what it now covers, and that the shared-backing clip cache (`portable/clip.rs:519`) reads only window-side state.

- [ ] **Step 4: Run the tests to verify they pass, then apply the mutations**

  Run: `LVP(scene_validation render_clip)` and `set -o pipefail; cargo test -p yserver --lib clip 2>&1 | tail -5`
  Expected: all pass. The shared-backing clip cache tests are unchanged.

- [ ] **Step 5: Gate and commit.** Per-task gate; rule F: 20 loaded runs of `scene_validation`, 5 of `render_clip`.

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
  - `LVP(stacking window_tree render_clip window_border root_scanout)`

  Add one test, `split_emit_matches_full_walk_bit_for_bit`, in `scene/tests/projection.rs`. On the existing `walk_bench` scene and the shaped `e16_like_fixture` (`projection.rs:883`), it asserts that `build_scene(.., Visibility::On)` and `build_scene(.., Visibility::Off)` equal the values recorded before the change. Record them as a stable digest of draws, participants, ids and `WalkStats` from the pre-change code: compute it once, write it into the test, and commit it. Redirected scenes are covered by the `LVP` suites above, which run through the backend. **Mutation:** `node_pieces` iterates place forward.

- [ ] **Step 2: Refactor.** `emit_node`'s per-node arithmetic is unchanged. The only differences are where the pieces are computed and where the view and extent are read.

- [ ] **Step 3: Run Step 1's commands.** Expected: the same pass list, and the digest test passes. Apply the mutation; it fails.

- [ ] **Step 4: Gate and commit.** Per-task gate; rule F: 5 loaded runs of the lavapipe suites above.

  ```bash
  git commit -S -am "refactor(scene): split emit_node into pieces and per-tick emission (#388)"
  ```

### Task 3: Kept visibility and the valid tick

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene.rs` (`OutputSceneState` :334 gains the kept state and the test-support `last_tick_build` field; new private types for it)
- Modify: `crates/yserver-render/src/kms/render/scene/build.rs` (`build_scene_with` :223 gains the kept-state parameter; it records during a walk and replays during a valid tick)
- Modify: `crates/yserver-render/src/kms/render/scene/walk.rs` (record each node's pieces into the kept state while walking)
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (`tick_one_output` :630; its `build_scene_with` call :767 passes the output's kept state)
- Modify: `crates/yserver-render/src/kms/render/scene/lifecycle.rs` (a new `OutputSceneState` starts with no kept state; `rebuild_outputs` :250 drops it)
- Modify: `crates/yserver-render/src/kms/render/telemetry.rs` (`BuildKind`, its record method, per-output counts and the per-second fields on the scene line)
- Modify: `crates/yserver-render/src/kms/render/scene/for_tests.rs` (the observation types and accessors below)
- Test: `crates/yserver/src/kms/render/backend/tests/scene_validation.rs`

**Interfaces:**
- Consumes: Task 1's `SceneInput` generations, Task 2's `node_pieces` / `emit_with_pieces`, plan 1's fixture, `TELEMETRY_OUTPUTS` and `dormant_for_tests`.
- Produces, in `telemetry.rs` beside `WalkCause`: `pub(crate) enum BuildKind { Full, Valid }`, the smallest visibility that both `scene::build` (returns it) and `telemetry` (takes it) can name; `yserver` tests never name it. `pub(crate) fn Telemetry::record_scene_build_kind(&mut self, output_idx: usize, kind: BuildKind)`, stored as `[[u64; 2]; TELEMETRY_OUTPUTS]` in `Bucket`, and `pub fn Bucket::build_kinds(&self, output_idx: usize) -> (u64, u64)` giving `(full, valid)`.
- Produces: `build_scene_with(.., kept: Option<&mut KeptVisibility>) -> (SceneBuild, BuildKind)`. `None` means today's behaviour, used by `build_scene` and every test helper. `Some` is used only by `tick_one_output` with `Visibility::On`.
- Produces: `KeptVisibility` (private; layout left to the builder) with `fn matches(&self, input: &SceneInput, layout: &OutputLayout, cow_host_xid: Option<u32>, topology: u64) -> bool`.
- Produces: `pub(super) fn scene_build_diff(a: &SceneBuild, b: &SceneBuild) -> Option<String>`. It returns the first differing field, named, or `None`. It covers every field the audit check lists (Global Constraints) and compares the cursor results first, then the draws and the rest. In this task it is `#[cfg(any(test, feature = "test-support"))]`, because only the probe below calls it; Task 5 drops the cfg when the audit calls it, so neither task trips `dead_code` under `clippy --all-targets -D warnings`.
- Produces, in `for_tests.rs`, all `#[cfg(any(test, feature = "test-support"))]` and `pub`:
  - `struct SceneBuildObservation` (`Clone, Debug`) with public fields `participants: Vec<ParticipantId>`, `draw_views: Vec<vk::ImageView>` (in draw order), `content_hidden`, `content_off_output`, `content_other_output: u64`, `software_cursor_rect: Option<vk::Rect2D>` (the tail draw's destination) and `new_cursor_rect: Option<vk::Rect2D>`. The builder may add fields a test needs.
  - `struct SceneBuildProbe`, opaque, owning a crate-private `SceneBuild`: `fn observe(&self) -> SceneBuildObservation` and `fn diff(&self, other: &SceneBuildProbe) -> Option<String>`, which calls `scene_build_diff`.
  - `SceneCompositor::scene_build_pair_for_tests(&mut self, input: &SceneInput, store: &mut DrawableStore, sink: &dyn OutputSink, output_idx: usize, cow_host_xid: Option<u32>) -> Option<(SceneBuildProbe, SceneBuildProbe)>`: `(valid-path build, fresh On build)` from the tick's own build function, with the same live damage and with `elsewhere` computed as `tick` computes it (`tick.rs:298-303`). It does not change the kept state, and returns `None` when the output has no matching kept state. A `KmsBackend` wrapper in the tests may assemble the arguments.
  - `SceneCompositor::last_tick_build_for_tests(&self, output_idx: usize) -> Option<SceneBuildObservation>`: the build the output's last tick actually used, after any fallback (and, from Task 5, any audit replacement), before submission. `tick_one_output` writes it into a test-support field of `OutputSceneState`.
- In `tick_one_output`, the kept state is taken before the build and put back after it, so the per-tick code never holds two borrows of `inner`.

- [ ] **Step 1: Write the failing tests** in `scene_validation.rs`, all `#[ignore = "needs live Vulkan ICD"]` unless stated. They run on plan 1's `two_output_paint_fixture`; move it to a shared `tests/scene_fixture.rs` if both files need it. "Valid" and "Full" are read from `telemetry.lifetime.build_kinds`.
  - `paint_ticks_on_kept_visibility` (spec test 3): settle, then a `CopyArea` into L. Before the tick, `scene_build_pair_for_tests` for output 0 gives `valid.diff(&fresh) == None`. Then one tick: output 0 counted one `Valid` and no `Full`. Retire the flip; nothing pending (rule A). **Mutation:** the valid path skips the root node.
  - `dri3_promotion_is_read_live_on_a_valid_tick` (spec test 4), `#[ignore = "needs a Vulkan ICD that can export dma-bufs (not lavapipe)"]`. Lavapipe cannot export, so under `LVP` this test always skips; it runs on hardware only (below).
    - Order: map a visible window W; Composite `RedirectWindow` Automatic; `CompositeNameWindowPixmap`; one tick, which is `Full` and records the kept state with the old view; retire it. Then export the named pixmap through the DRI3 pixmap entry point, as `tests/dri3.rs` does, and assert the promotion succeeded and changed the backing's `sample_view`. Then a `PutImage` into W and one tick.
    - Skip only on the narrow match `tests/dri3.rs:159-163` uses (`ERROR_FORMAT_NOT_SUPPORTED`, printing `skip:`); every other error panics.
    - Assert that tick counted `Valid`, and that `last_tick_build_for_tests` for W's output has the new view in `draw_views` and not the old one. Rule A: retire, nothing pending.
    - **Mutation:** the kept node stores the view, and the valid path uses it.
    - **Hardware run (rule C):** codex only compiles it and confirms the `LVP` run prints its `skip:` line. The coordinator runs the passing run and the mutation run on an export-capable ICD, without `lvp-env.sh`, after asking the user first — the request says the mutation run binds an already-destroyed `VkImageView` (undefined behaviour on the GPU, not just a failing assertion) and runs it on a GPU that is not driving the desktop or a game — and checks that neither run printed `skip:` or `SKIP recording_scene`.
  - `pixmap_churn_keeps_visibility_valid` (spec test 7): after a valid tick, create and free a pixmap, then paint L. The next tick is `Valid`. **Mutation:** Task 1's narrowing is reverted for allocate.
  - `cursor_motion_and_present_keep_visibility_valid` (spec test 9): after a valid tick:
    - a software-cursor motion through `Backend::on_host_input(PointerMotion)`, on a fixture whose cursor is SW (`hw_cursor_suppressed` or a cursor too big for the plane: the builder picks whichever the fixture supports);
    - then a deferred Present that reaches `mark_dirty`. The implementer finds the Present path to `trait_impl.rs:186` and drives it through its request.

    Each next tick is `Valid`, and `last_tick_build_for_tests(..).software_cursor_rect` is at the new position. **Mutation:** `KeptVisibility::matches` also compares `structure_generation`, which `wake_for_damage` bumps under the mutation.
  - `covered_paint_on_a_valid_tick_goes_dormant_and_heals` (Review Focus 1):
    - Window C covers part of window U on output 0; U keeps visible pieces, and U is on no other output. Settle. Paint only the covered part of U. The tick is `Valid`, its `last_tick_build` shows `content_hidden` > 0, and `dormant_for_tests(U)` is `HiddenDamage` (a fully covered U would be `NoPieces`, `store.rs:1488-1492`).
    - Then move C away with `ConfigureWindow`. The tick is `Full`, and U's damage composes. Nothing is pending after (rule A).
    - **Mutation:** the tick leaves a `Valid` build out of `walked_outputs`, so a valid tick does not reach dormancy reconciliation (U stays undormant).

- [ ] **Step 2: Run them to verify they fail**

  Run: `LVP(scene_validation)`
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
  - Telemetry, the observation types and the accessors.

  Update the doc comments of `walk_needed`, `pending_presentation_for_output` and `last_pieces` where they say a structural change "forces the walk". They now say it forces a tick that validates and walks if any input moved.

- [ ] **Step 4: Run them to verify they pass, then apply each mutation** (the DRI3 mutation is the coordinator's).

  Run: `LVP(scene_validation paint_wake)` and `set -o pipefail; cargo test -p yserver-render --lib scene 2>&1 | tail -5`
  Expected: all pass; the DRI3 test prints its `skip:` line.

- [ ] **Step 5: Gate and commit.** Per-task gate; rule F: 20 loaded runs of `scene_validation`, 5 of `paint_wake stacking dri3`.

  ```bash
  git commit -S -am "perf(scene): keep per-output visibility across ticks on unchanged structure (#388)"
  ```

### Task 4: Every structural family invalidates

**Files:**
- Test: `crates/yserver/src/kms/render/backend/tests/scene_validation.rs`
- Modify only if a test finds an input that escapes: the mutation site in question. In that case the fix adds a bump of one of the existing inputs at that site, never a new input. Report it as a finding.

**Interfaces:**
- Consumes: Task 3's accessors and counts, plan 1's fixture.

- [ ] **Step 1: Write the tests** (all `#[ignore = "needs live Vulkan ICD"]`).

  `each_structural_change_walks_in_full` (spec test 2) is table-driven. For each family:
  1. a valid tick;
  2. the change, through its production request;
  3. one tick.

  Then assert that the affected output counted one `Full` and no `Valid` build, and that a following `scene_build_pair_for_tests` on the same unchanged state gives `valid.diff(&fresh) == None`.

  | Family | Production request | Mutation (remove these inputs from `matches`) |
  |---|---|---|
  | position-only configure | `ConfigureWindow` x/y | window generation |
  | restack | `ConfigureWindow` stack-mode Above | window generation + top-level order |
  | shape | SHAPE Rectangles | shape generation |
  | redirect / unredirect | Composite `RedirectWindow` Automatic, then `UnredirectWindow` | topology (route) |
  | participation | Composite `RedirectSubwindows` Manual on the root (the window stops participating) | topology (participation) |
  | in-place content offset | Task 1's width 100/border 2 → width 98/border 3 configure | topology + window generation |
  | output layout | a position-only CRTC move through RANDR that keeps `OutputSceneState` | `OutputLayout` |
  | COW materialization | Composite `GetOverlayWindow` | topology + window generation + `cow_host_xid` + top-level order |
  | map / unmap / destroy (Review Focus 2) | `MapWindow`, `UnmapWindow`, `DestroyWindow` | window generation |
  | redirected resize (Review Focus 3) | `ConfigureWindow` width on an Automatic-redirected window | topology + window generation (`configure_subwindow_geometry` always takes `windows.get_mut`) |
  | root resize (Review Focus 4) | RANDR `SetScreenSize` | topology (Root rebind) |

  For the redirected-resize row, also assert that `last_tick_build_for_tests(..).draw_views` never holds the old backing's view.

  `output_rebuild_drops_kept_visibility` (Review Focus 5): a RANDR CRTC change on output 0 that reaches `rebuild_outputs` and leaves output 1's `OutputLayout` and the screen size unchanged (for example a mode of the same size at another refresh). Output 1's first tick after it is `Full`. **Mutation:** `rebuild_outputs` keeps the kept state of a surviving output index. If the fixture cannot reach `rebuild_outputs` without changing output 1's layout or the screen size, the test stays as a smoke check with no mutation, and the report says so.

  `other_output_damage_on_a_valid_tick` (spec test 5):
  - S spans both outputs, and output 1 has a flip pending (do not retire it).
  - A `PutImage` confined to S's output-1 side.
  - One tick: output 0 runs a `Valid` tick and classifies the damage `OtherOutput` (`last_tick_build_for_tests(0).content_other_output` > 0). Output 0 has no forced compose and no carried snapshot.
  - Retire the flip, and output 1 composes it (rule A).
  - **Mutation:** the valid path passes an empty `elsewhere`.

- [ ] **Step 2: Run and verify.**

  Run: `LVP(scene_validation)`
  Expected: PASS. Apply each row's mutation and the named mutations; each fails its case. A row that passes under its mutation means the mutation does not remove the input that carries it. Find which input does, correct the table row in the test's comment, and report it.

- [ ] **Step 3: Gate and commit.** Per-task gate; rule F: 20 loaded runs of `scene_validation`.

  ```bash
  git commit -S -am "test(scene): every structural family invalidates kept visibility (#388)"
  ```

### Task 5: Audit check, unresolved-source fallback, bench

**Files:**
- Modify: `crates/yserver-render/src/kms/render/scene/tick.rs` (the audit comparison after the valid build and before `last_pieces` is written)
- Modify: `crates/yserver-render/src/kms/render/scene/damage_audit.rs` (mismatch counter + log line, next to the existing audit report)
- Modify: `crates/yserver-render/src/kms/render/scene/for_tests.rs` (`corrupt_kept_visibility_for_tests(&mut self, output_idx: usize, how: KeptCorruption)` with `pub enum KeptCorruption { DropRootNode, DeadSource }`; `validation_mismatches_for_tests(&self) -> u64`; and in `scene.rs`, `#[cfg(any(test, feature = "test-support"))] pub use for_tests::{KeptCorruption, SceneBuildObservation, SceneBuildProbe};` so the yserver-crate tests can name them — `mod for_tests` is private)
- Modify: `crates/yserver-render/src/kms/render/scene/tests/projection.rs` (bench)
- Test: `crates/yserver/src/kms/render/backend/tests/scene_validation.rs`

**Interfaces:**
- Consumes: Task 3's `scene_build_diff` (its cfg gate is dropped here), the fallback, `BuildKind`, the probes and `last_tick_build_for_tests`.

- [ ] **Step 1: Write the failing tests.**
  - `audit_repairs_a_wrong_kept_state` (audit convention, plan 1): settle, then `corrupt_kept_visibility_for_tests(0, DropRootNode)`, paint L, and run one tick. Assert:
    - `validation_mismatches_for_tests() == 1`;
    - the tick used the full result: `last_tick_build_for_tests(0).participants` holds the root and L;
    - a second paint ticks `Valid` with no new mismatch, because the kept state was replaced.

    **Mutation:** on a mismatch the tick keeps the valid result (the root is then missing from the used build).
  - `scene_build_diff_compares_cursor_results`: not an audit test. On the SW-cursor setup of `cursor_motion_and_present_keep_visibility_valid`, take `scene_build_pair_for_tests` for output 0, move the SW cursor across L through `on_host_input`, then take it again. Assert `first.0.diff(&second.0)` names a cursor field (`software_cursor_tail` or `new_cursor_rect`), and that the two fresh builds give the same named difference. **Mutation:** `scene_build_diff` skips the cursor fields.
  - `dead_source_walks_in_full_on_the_same_tick`: not an audit test. `corrupt_kept_visibility_for_tests(0, DeadSource)`, then paint L. The tick is `Full`, `last_tick_build_for_tests(0).participants` holds the root and L, and after the retire nothing is pending (rule A). **Mutation:** the fallback returns an empty build instead of walking.
  - `tick_build_bench`, `#[ignore]`, release only. In the shape of `walk_bench` (`projection.rs:992`), at the same window counts, it measures the tick's own build function with matching kept state (`Valid`) against no kept state (`Full`). It prints the best of 5 runs for each, and asserts nothing.

- [ ] **Step 2: Run them to verify they fail**

  Run: `YSERVER_DAMAGE_AUDIT=1` + `LVP(audit_)`, and `LVP(scene_build_diff_compares dead_source_walks)`.
  Expected: FAIL. The mismatch counter does not exist yet.

- [ ] **Step 3: Implement** the audit comparison and the mismatch handling, under Global Constraints, plus the accessors and the bench.

- [ ] **Step 4: Run them to verify they pass, then apply the mutations.** Also run `cargo test --release -p yserver-render --lib -- --ignored tick_build_bench --nocapture` and put the numbers in the report.

- [ ] **Step 5: Full gate and commit.**
  - Run the full gate as in plan 1 Task 4, including `YSERVER_DAMAGE_AUDIT=1` + `LVP(audit_)` with no `skipping:` line.
  - Rule F: 20 loaded runs of `scene_validation` and the `audit_` tests, 5 of `paint_wake`, `stacking`, `render_clip`, `dri3` and `root_scanout`.
  - Hand the DRI3 test to the coordinator for its hardware runs (Task 3).

  ```bash
  git commit -S -am "feat(scene): damage audit checks kept visibility against a fresh walk (#388)"
  ```
