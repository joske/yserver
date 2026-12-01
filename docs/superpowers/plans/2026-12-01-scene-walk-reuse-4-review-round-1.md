# Scene walk reuse (#388), plan 4: PR #394 review round 1

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Address joske's review of #394 (2026-12-01).
1. Only window fields that a reader of `TrackedWindows::generation()` reads may invalidate kept visibility.
2. Drop the pre-split digest test.
3. Halve the new tests, in #389's table shape, without losing a killed mutation.
4. Fix two docs.

**Architecture:**
- `TrackedWindows` keeps its lazy compare (plan 3). Its snapshot holds a projection of each window: the fields the scene walk and the subwindow clip read.
- Changes to the fields no reader reads no longer bump: `viewable`, `bg_pixel`, `bg_pixmap`, `border_pixel`, `border_pixmap`, `cursor`. GTK's `DefineCursor` on hover is the case that matters.
- No new counter, no change at mutation sites, no change to readers.

**Tech Stack:** Rust. `crates/yserver-render` (`window_geometry.rs`, `scene.rs`, `scene/walk.rs`, scene tests), `crates/yserver` (`kms/render/backend.rs`, backend tests on lavapipe).

**Spec:** `/data/Projects/yserver-388-reuse/docs/superpowers/specs/2026-11-28-scene-walk-reuse-design.md`, Part 2 (validation inputs), and plan 3 (`2026-11-30-scene-walk-reuse-3-windows-generation-counts-changes.md`), whose contract this plan narrows. The review is on https://github.com/joske/yserver/pull/394. The user approved this approach on 2026-12-01.

## Global Constraints

- Branch `perf/388-walk-reuse` at `87d1a690`, which is pushed as PR #394. Add commits on top: no rebase, no squash, signed (`-S`). Pushing is the coordinator's job, on the user's word.
- **Contract of `generation()` after this plan.** Equal values at two reads ⇒ every key and every *projected* field is equal at both. Only that direction holds: with a read in between, A→B→A gives different values with equal contents. The docs must say exactly that (joske item 4a).
- **The projection** is a `Copy + Eq` struct built from `WindowGeometry`, holding exactly the fields that some reader of `generation()` reads.
  - The expected set is `x, y, width, height, depth, mapped, parent, stack_rank, border_width`.
  - The implementer confirms it by grepping the readers: the scene walk in `yserver-render/src/kms/render/scene/` (`walk.rs`, `build.rs` and what they call) and `portable/clip.rs` with what `subwindow_mode_clip` calls.
  - The report lists, per field, one `file:line` where a reader reads it. Per excluded field, it gives the grep showing that no reader reads it.
  - A field that is read only inside a `log::` macro counts as read only if the walk's behaviour depends on it; say which case applies.
  - If a reader reads an excluded field, the field goes in the projection and the report says why.
- Reuse first. No new `YSERVER_*` variable. Tests go through production entry points only (`dispatch_raw`, `Backend::maybe_composite`, `on_host_input`, via the existing helpers). Rules A/B/C.
- Mutation rule: apply each mutation by line, `touch` the file after restoring it, and confirm `Compiling <crate>` in the next log. The tree has no mutation at any commit.
- Every gate builds the binary on its own (`cargo build --locked --bin yserver`, plus `--release`).

## Review Focus

1. **A field moved into or out of the projection without a test.** Each excluded field needs a row in Task 1's table that would fail if it were still compared. Each included field that the families table does not already cover needs a row that would fail if it were dropped.
2. **Compaction that silently drops a killed mutation.** Every mutation the removed tests killed must still be killed by a remaining test or table row (Task 2's mapping table).
3. **The clip cache.** It still misses after a real geometry change. The existing `render_clip.rs` / `clip.rs` tests stay green and unchanged.

---

### Task 1: The windows generation compares only fields its readers read

**Files:**
- Modify: `crates/yserver-render/src/kms/render/window_geometry.rs`. Add the projection struct, e.g. `WalkGeometry`, and `WindowGeometry::walk_geometry(&self) -> WalkGeometry`. Remove `PartialEq, Eq` from `WindowGeometry` if nothing else needs it.
- Modify: `crates/yserver/src/kms/render/backend.rs` (`TrackedWindows`).
  - The snapshot becomes `HashMap<u32, WalkGeometry>`.
  - `generation()` compares the live map's projection with it: same key set, and an equal projection per key. It reuses the snapshot's allocation (clear + extend, or update in place) rather than allocating a new map on each change.
  - Fix the struct doc to the one-direction contract.
- Modify: `crates/yserver-render/src/kms/render/scene.rs:135-139` (`SceneInput::windows_generation` doc). Use the same one-direction wording, and name the projection.
- Test: `crates/yserver/src/kms/render/backend/tests/scene_validation.rs`.

**Interfaces:**
- Produces: `WindowGeometry::walk_geometry()` and the `WalkGeometry` type, `pub` in the render crate. `TrackedWindows::generation(&self) -> u64` is unchanged in signature.

- [ ] **Step 1: Replace plan 3's three attribute tests with one table test**
  - The table test is `unread_window_fields_keep_visibility_valid`. On the existing two-output paint fixture, settle; then, per row, change one unread field on L, paint L, tick, and assert output 0 gets `(full, valid) == (0, 1)`. Rows:
    - CWA `CWBackPixel` to a new value;
    - CWA `CWBackPixmap` to a pixmap;
    - CWA `CWBorderPixel` to a new value;
    - `DefineCursor`: CWA `CWCursor`, opcode 2 mask `0x4000`, with a cursor the fixture creates. If the core routes it through `Backend::define_cursor`, that is the path to exercise.
    - `viewable` if a request can change it without changing `mapped` or the tree. If none can, say so and drop the row.
  - Keep `no_op_rewrite_does_not_hide_an_earlier_background_change`'s mechanism as a structural row: a real move, then a no-op CWA, then tick gives `(1, 0)`.
  - Delete `unchanged_attribute_rewrite_keeps_visibility_valid` and `changed_attribute_then_move_walks_in_full`. Their cases are now rows.

- [ ] **Step 2: Run on `87d1a690` and confirm the expected failures**
  - Command: `source /data/Projects/claude-scratch/issue-388/walk/lvp-env.sh && cargo test --locked -p yserver --lib scene_validation -- --ignored --nocapture unread_window_fields no_op_rewrite 2>&1 | tee <log>`
  - Expected: the `CWBackPixel`, `CWBackPixmap`, `CWBorderPixel` and `CWCursor` rows FAIL with `(1, 0)` against `(0, 1)`, or with the `assert_valid_matches_fresh` panic. The structural row passes. No line matches `SKIP|skipping:|skip:`.

- [ ] **Step 3: Implement** as in Files.

- [ ] **Step 4: Run the same command.** Expected: all rows PASS, with no skip line.

- [ ] **Step 5: Mutations**
  - M1: the projection includes `cursor`. Expect the `CWCursor` row to FAIL.
  - M2: the projection includes `bg_pixel`. Expect the `CWBackPixel` row to FAIL.
  - M3: the projection omits `stack_rank`. Expect the restack row of `each_structural_change_walks_in_full` to FAIL. If it does not, trace why and report it; do not weaken the test.
  - M4: the projection omits `border_width`. Expect the border-width row of the families table (`configure_square_border`) to FAIL. Same rule if it does not.
  - M5: plan 3's per-borrow snapshot mutation, re-applied to the projection snapshot. Expect the structural row to FAIL.

- [ ] **Step 6: Commit**
  - Subject: `fix(scene): #388 — only fields the walk reads move the windows generation`.
  - Trailers: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude Haiku 5.5`. No URL.

### Task 2: Drop the digest test and compact the tests (joske items 2 and 3)

**Files:**
- `crates/yserver-render/src/kms/render/scene/tests/projection.rs`: delete `split_emit_matches_full_walk_bit_for_bit`, `PRE_SPLIT_DIGEST_ON/OFF`, and any helper only they use.
- `crates/yserver-render/src/kms/render/scene/tests/tick.rs`: delete `walk_needed_for_each_input_alone_and_not_otherwise`. The exhaustive `walk_needed_reports_the_first_true_input` stays.
- `crates/yserver/src/kms/render/backend/tests/paint_wake.rs`:
  - The 11 `*_wake_is_scheduled_by_its_own_damage` tests become one table test, `each_paint_site_is_scheduled_by_its_own_damage`, with one row per site: masked blit, pixmap-clip runs, CPU ROP, plain copy, PutImage clipped, PutImage ROP, border solid, border tiled, root-scanout copy, root bg pixel, root bg pixmap.
  - `clipped_paint_leaves_the_scene_quiet` becomes a row whose expectation is "nothing pending".
  - Each row names its site (a `&'static str`) so a failure says which site.
  - Keep one per-output routing test: `copy_area_on_one_output_builds_only_that_output`, extended to also assert that the build's cause is `presentation`. That absorbs `paint_build_is_counted_as_presentation`.
  - Delete `put_image_on_one_output_builds_only_that_output`, `border_paint_on_one_output_builds_only_that_output` and `paint_build_is_counted_as_presentation`.
  - Keep `paint_on_a_spanning_window_ticks_both_outputs`, `paint_on_a_window_with_no_pieces_ticks_every_output`, `audit_paint_still_raises_structure` and `paint_during_cursor_commit_is_composed_after_it_retires`.
- `crates/yserver/src/kms/render/backend/tests/scene_validation.rs`:
  - Delete `window_binding_changes_move_topology`, `content_offset_change_moves_topology` and `pixmap_churn_leaves_topology_unchanged`. `pixmap_churn_keeps_visibility_valid` and the `families()` table cover them.
  - Reduce `every_shape_request_moves_shape_generation` to one request per distinct backend entry point, or remove it if the families table's shape row already pins the shape-generation bump. State which, with the reason.

**Target:** the new test code drops from about 2,400 lines to about 1,100. Report `git diff --stat` for the test files, before and after.

- [ ] **Step 1: Write the mapping table first,** in the report, before deleting anything. Columns: each removed test or assertion, the mutation(s) it killed (from its doc comment or the plan 1–3 reports in `/data/Projects/claude-scratch/issue-388/reuse/sdd-plan{1,2,3}/`), and the remaining test or row that kills it. A removed test with no killer left is not removed; say why.
- [ ] **Step 2: Restructure.** No production code changes in this task.
- [ ] **Step 3: Run the touched modules on lavapipe.**
  - Command: `cargo test --locked -p yserver --lib -- --ignored --nocapture paint_wake scene_validation`, plus `cargo test --locked -p yserver-render --lib scene::tests`.
  - Expected: all pass, and no skip line.
- [ ] **Step 4: Re-kill a sample of mutations on the compacted tests.**
  - The plain-copy site reverts to `wake_for_damage`: expect the table row `plain copy` to FAIL.
  - The border-tiled producer skips `store.damage`: expect the `border tiled` row to FAIL.
  - `wake_for_paint` raises `scene_structure_dirty`: expect the quiet row (and the routing test) to FAIL.
  - Restore after each, with touch and a compile check.
- [ ] **Step 5: Commit**
  - Subject: `test(scene): #388 — compact the walk-reuse tests into tables, drop the digest test`.
  - Same trailers as Task 1.

### Task 3: Docs (joske item 4)

**Files:**
- `crates/yserver-render/src/kms/render/scene/walk.rs:143` (`decide_node`): add a short comment.
  - Every store-side input this function reads must move `DrawableStore::topology_generation()` when it changes, or `KeptVisibility::matches` (`scene.rs`) keeps a stale walk.
  - Nothing enforces this mechanically.
- Check that Task 1 left no other doc that still claims the "iff" contract (`grep -rn "iff every key" crates`).

- [ ] **Step 1:** Edit, then run `cargo +nightly fmt --all`, `cargo clippy --all-targets -- -D warnings` and `cargo build --locked --bin yserver`.
- [ ] **Step 2: Commit**
  - Subject: `docs(scene): #388 — the store inputs decide_node reads need a topology bump`.
  - Same trailers.

### Gate (after Task 3)

- Run `bash /data/Projects/claude-scratch/issue-388/reuse/gate/gate.sh`.
- Expected: 17/17 steps OK, the `--ignored` lavapipe suite has no failure, and only the known skips appear.

### Coordinator (not the implementer)

- **PR description:** add that `CursorCommitInFlight` no longer counts as a walk (`TickOutcome::walked()`, commit `ec66a60f`). Update the test list to the compacted shape and add Samueru's numbers.
- **Draft replies** to joske (each item, with commits) and to Samueru-sama, in Markdown for the user to post.
- **Separate investigation, not in this PR:** what admits about 63–72 `structure`-cause builds/s per output at idle on i3 + polybar + fastcompmgr. Reproduce locally with i3 + polybar + picom.
