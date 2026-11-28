# Scene validation on structural change (#388) — design

## Why

#388: on an idle i3 + fastcompmgr desktop (3 outputs, RX 580, GL wallpaper), yserver
uses 8.75% of a core against Xorg's 6.07%. Samueru's frame-pointer profile
(`/data/Projects/claude-scratch/issue-388/samueru-3/x/yserver-children.txt`) puts
`build_scene_with` at 16.9% of yserver's user samples; `visit_window_subtree` alone
is 8.9% inclusive (4.9% self) and `children_index` 4.75%. His run of the
children-index cache (closed PR #391) counted **22,830 scene builds in 60 s (~380/s)**
against ~50 page flips/s, with the window-map generation unchanged across all of them:
the window tree did not change, yet each build recomputes visibility. (Visibility also
depends on shapes, store topology, output layout and the COW; the run did not record
those.) The counts do not say which wake started each build. Part 1's counters show
which `walk_needed` predicate admitted each build, not which producer woke it.

Two things in the code cause this:

1. **The structural wake is shared with paints.** `SceneCompositor::wake_for_damage`
   (`scene/damage.rs:25`) raises `scene_structure_dirty`, and `walk_needed`
   (`scene/tick.rs:542`) then walks *every* output. The per-output filter that exists
   for paints (`pending_presentation_for_output`) is bypassed. Some callers are paints
   (`portable/draw.rs` copy-area and put-image paths, border paints), one is
   software-cursor motion (`portable/pointer.rs:684`), most are real structural
   changes (map, unmap, configure, reparent, shape, backing realloc, RANDR).
2. **Every walk recomputes the visibility.** `decide_node`, the region algebra,
   `children_index` and the COW suppression probe run on each walk, although their
   inputs only change on structural events. Xorg computes the same clips
   (`miComputeClips`) only in `ValidateTree`, after a structural change; yserver runs
   that computation on every tick and every output.

## Goal

- Paints wake only the outputs they can reach. Structural changes keep waking every
  output.
- Visibility (which nodes emit, their visible pieces, what they occlude) is computed
  when the structure changes and kept per output until the next structural change.
  A tick on unchanged structure builds its draws and damage from the kept visibility,
  reading the sampled storage live.
- The composed pixels, the participants, the damage and the acks stay identical to
  a fresh walk.

## Non-goals

- `drain_pending_requests`, `ClientId` hashing, the fence-trigger flush and
  `flush_before_damage_notify` (other #388 parts).
- Changing dormancy rules (`store::DormantReason`), the `carried_out` re-raise in
  `tick.rs:384-389`, the cursor strategy, or the COW suppression probe's logic.
- **Incremental revalidation.** A structural change revalidates every output in
  full. Xorg's `MarkOverlappedWindows` and wlroots' region-scoped
  `scene_update_region` limit the work to the affected area. That targets the cost of
  each structural change, a case (dragging) that is neither reported nor measured, and
  does not touch the idle walks of #388. A later spec may add it if a drag measurement
  asks for it.
- **Anything client-observable.** Exposures, `ClipNotify`, backing store and the
  client clip lists live in `yserver-core/src/core_loop/clip_list` and are untouched.
  The scene walk only decides what is composed.
- **One global visibility.** wlroots keeps one visibility region per node for the
  whole scene. yserver's `Region` collapses to its bounding box past `MAX_RECTS = 32`,
  so a global result would differ from today's per-output one. Validation stays per
  output.
- `mark_dirty` (`backend/trait_impl.rs`) moving off `wake_for_damage`.
- Caching `Visibility::Off` walks (the audit reference and the tests).
- The removed children-index cache of #391 (`IndexedWindows`).
- New `YSERVER_*` environment variables.

## Approaches

- **Split the paint wake, then validate visibility on structural change (chosen by
  the user).** Xorg's model (`ValidateTree`) with the per-frame split of the wlroots
  scene graph: visibility is computed when the structure changes and kept; each frame
  reads the sampled buffers live and builds its draws from the kept visibility.
- **Rejected: a walk-result cache keyed on input generations.** This was the first
  version of this spec. It cached the whole walk result (draws with their views,
  ids, damage inputs) and reused it while a key of generations was unchanged. Two
  review rounds showed two structural weaknesses:
  - Validity was inferred from counters, so every input the walk reads had to move
    some counter. Each round found another that did not: `adopt_exportable` swaps
    the sampled view without any counter (r1), `set_content_offset` bumps nothing
    (r1), and the key relied on an implicit backing-lifetime invariant (r2).
  - Reuse was a replay of a recorded result, which had to reproduce a fresh walk
    exactly: computation order of `carried` and `projected`, zero-draw nodes, the
    `WalkStats` counters (r1), and a full-result audit (r2).
  The user's rule is to pick the option that removes the cause. The chosen design
  keeps only geometry, so sampling inputs stop being cache inputs, and the per-tick
  pass is the existing emit code running on kept pieces, not a replay.
  - Review round 3 removed `structure_generation` from the invalidation inputs. The
    first draft of this design bumped it in `wake_for_damage`, which would have
    revalidated on cursor motion and deferred Present and invalidated the root-readback
    cache with them. The marks taken at the mutations already cover every geometry
    input.
- Rejected: split only, no validation. Removes the redundant walks, but each
  remaining tick still recomputes unchanged visibility.
- Rejected: validation only. Paints raise the dirty flag on every output, so every
  output would still tick on every paint.

## Design

### Part 1 — paint wake and walk-cause telemetry

- New `SceneCompositor::wake_for_paint()`. It keeps the damage-audit event recording
  that `wake_for_damage` does, but it does **not** raise `scene_structure_dirty`.
  - Exception: while the damage audit is active (`YSERVER_DAMAGE_AUDIT=1`, an existing
    flag) it raises `scene_structure_dirty` as `wake_for_damage` does today. A paint
    that wrote pixels without recording store damage would otherwise never schedule
    a tick, and the audit could not see the very failure this part relies on not
    happening.
  - The painted drawable's presentation damage (`DrawableStore::damage`) schedules the
    compose and makes an output tick, through `pending_presentation_for_output`.
  - Engine paints (`engine/fill_copy.rs`, `engine/text.rs`, `engine/glyphs.rs`,
    `engine/traps.rs`) already work this way and never call `wake_for_damage`.
  - The output filter is drawable-based. A drawable spanning two outputs still ticks
    both for a paint on one side. An armed drawable with no retained pieces ticks
    every eligible output.
  - The existing dormancy wiring already covers paints: `HiddenDamage` re-arms on
    paint; `NoPieces` waits for a structural wake; retained `last_pieces` protects a
    skipped output; carried damage fans out before the global ack.
- **Rule for a caller to move to `wake_for_paint`:** every write the call actually
  makes to a scene-participating destination is recorded through `DrawableStore::damage`,
  and the call changes no walk input. The call may also make no write at all: clipped,
  failed or offscreen-only. Walk inputs: window map, stacking, shapes, redirect routing,
  scene participation, storage handles, extent or content offset, cursor, root
  overlay, output layout. Every caller that does not clearly pass the rule stays on
  `wake_for_damage`. The callers that pass:
  - the four copy-area wakes in `portable/draw.rs` (masked copy, ordinary or COW copy,
    CPU ROP upload), on success;
  - the two put-image wakes in `portable/draw.rs`;
  - the tiled and solid border paints in `paint_window_border_within`
    (`portable/windows.rs`);
  - the root-scanout copy's destination upload in `try_copy_area_root_scanout`
    (`portable/readback.rs`);
  - the root background pixel and pixmap setters
    (`backend_windows_set_container_background_pixel` / `_pixmap`). Their bookkeeping
    is not read by the walk, and the fill or tile itself records store damage.

  `mark_dirty` (`backend/trait_impl.rs`) stays on `wake_for_damage`. It is also
  called after server reset, and Present can reach it after a direct or clipped
  success with no store paint.
- **`CursorCommitInFlight` becomes a pre-walk skip in `TickOutcome::walked()`**, like
  `PendingAcks`/`RetryDeadline`/`NothingPending`. It returns before the walk today, but
  `walked()` counts it as a walk. `dormancy_inputs` then drops that output's retained
  `last_pieces`. A paint visible only on that output can go `HiddenDamage` with no
  wake left to compose it. Today the paint's dirty flag masks this, because it survives
  the skip. Part 1 removes that flag, so this fix is part of Part 1. Dormancy rules are
  unchanged: the output speaks through its retained pieces, as the other skips do.
- Telemetry: the existing scene telemetry line gains per-output build eligibility
  counters. For each output build it counts the first `walk_needed` input that was
  true, in the predicate's order: structure, presentation, first frame, owed,
  pending structure, or audit. The `structure` bucket still mixes every wake that
  raises the dirty flag (structural changes, cursor motion, deferred Present, carried
  damage) and takes precedence over pending presentation damage, so the counters say
  which predicate admitted a build, not which producer woke it or how the build
  ended. They show how many builds paints still cause after the split, and how many
  remain on the dirty flag.

### Part 2 — validate visibility on structural change

The model: what a node *shows* (its geometry and what covers it) changes only on
structural events; what a node *samples* (its storage view and extent) can change at
any time. Xorg keeps a window's `clipList` across paints and recomputes it in
`ValidateTree`; wlroots keeps `wlr_scene_node::visible` and recomputes it in
`scene_node_update`, while a same-size buffer commit only adds damage and the frame
reads the buffer live. yserver does the same split.

- **Validated state, per output** (`OutputSceneState`, `Visibility::On` tick builds
  only). It is produced by the existing walk (`children_index`, the COW suppression
  probe, `visit_window_subtree`, `root_node`) and holds only geometry:
  - every node that reaches `emit_node`, in its original **computation order**,
    including the root and nodes with no visible pieces (they still add sampled ids
    and can classify damage as hidden or off-output). Per node: its `ParticipantId`,
    its `source_id`, `place`, `dx/dy`, `alpha_passthrough`, and its visible pieces
    per place rect, in the order the walk produced them;
  - the walk's structural `WalkStats` counters (nodes visited, region collapses);
  - the inputs it was validated against (below).

  It holds no storage view, no extent, no draw and no damage.
- **`emit_node` is split, not duplicated.** The walk computes a node's pieces
  (`mine.clip_to_rect` per place rect) and then calls the per-tick half with them. A
  tick on valid state calls the same per-tick half with the kept pieces. The per-tick
  half is everything `emit_node` does today after the pieces are known:
  - reads the source drawable **live**: `sample_view` and, for the UV denominators,
    `storage.extent`. For the root, as `root_node` does today;
  - builds the draws from the pieces (`piece_draw`), the signature from the first
    place rect with the live view, `sampled_ids`/`pieces_ids`, and the content
    counters of `WalkStats`;
  - runs the damage half unchanged: projection onto the pieces, `ContentDamage`
    classification against the live `elsewhere`, and
    `snapshots`/`carried`/`presented_ids`;
  - then `push_presence`.

  Because both paths run the same code in the same node order, the ordering rules
  (computation order for `carried` and `projected`, the existing `WalkSink::reverse`,
  the live cursor appended after) hold on both paths without a separate replay.
- **Invalidation.** An output's validated state is recomputed by a full walk when
  any of these differs from what it was validated against. Each is a mark taken at
  the mutation itself, so validity does not depend on which wake scheduled the tick.
  `SceneCompositor::structure_generation` and `scene_structure_dirty` are **not**
  inputs: `wake_for_damage` still serves cursor motion, Present's `mark_dirty` and
  other wakes that change no geometry, and making it invalidate would walk on every
  one of them. `structure_generation` and its only readers (the root-readback cache,
  `root_readback.rs:67`) are unchanged.
  - `TrackedWindows::generation()` (bumped by the map's own `DerefMut` guard,
    `backend.rs:138`, on any mutable access) and the backend's `shape_generation`.
    They cover window membership, map state, parent, stacking rank, position, size,
    border width, depth (the COW probe) and both shapes. PR #391's measurement saw
    the window-map generation stable across 22,830 idle builds.
  - `DrawableStore::topology_generation()`, **narrowed** to what visibility reads from
    the store:
    - Allocate, detach, rebind, decref and destroy bump it only when the xid binding
      involved belongs to a `Window` or `Root` drawable. Pixmap bindings are never
      looked up by the walk: it reaches backings through `redirected_target`, which
      `set_redirected_target` already bumps. The shared-backing clip cache
      (`portable/clip.rs:519`) reads the same window-side state, so the narrowing
      serves both.
    - `set_scene_participating` and `set_redirected_target` keep their bumps.
    - `set_content_offset` (`store.rs:1141`) gains a bump for every drawable kind,
      redirect backing pixmaps included: `content_offset` positions a node and its
      children (`decide_node`) and is read from the sampled drawable, so it is
      geometry.
    - The Root binding also covers the root's host storage extent, which places the
      root (`root_node`): a logical root resize rebinds the Root drawable.
  - The top-level order (compared against a kept copy), this output's
    `OutputLayout`, and `cow_host_xid`. These are passed to the build itself, so they
    are compared directly.
  - Storage adoption (`Storage::adopt_exportable`) and any other change of the
    sampled view or of the sampled extent used for UVs are **not** invalidation
    inputs: the per-tick half reads them live, and they change no piece, emission or
    occlusion.
- **Storage invariants the split relies on** (existing, stated so the plan keeps
  them): a source's existence and attachment `image_view` availability decide
  emission and occlusion, so they are geometry, but they only change together with
  an input above. Production allocation and DRI3 promotion install the attachment
  and sample views together; redirect release clears or replaces the route
  (`set_redirected_target`, which bumps) before dropping the backing. The audit
  check catches a break of either.
- **A kept node whose source does not resolve.** The live lookup returns nothing only
  if one of those invariants broke. The tick then discards the output's validated
  state and walks in full on the same tick; under the audit this counts and logs as a
  validation mismatch. This is the handling of the lookup's empty case, not a
  separate check.
- **Scheduling still needs the wake.** The invalidation inputs decide whether a tick
  walks; they do not schedule it. The scheduler and the pre-walk predicate run first,
  and a change that misses its wake can leave stale `last_pieces` routing a later
  paint to the old output only. The guarantee is that the next build an output makes
  sees the change; the structural wake contract of `walk_needed` stays as it is for
  scheduling.
- The kept counters are the node count and the four collapse counters; the draw,
  hidden-participant and content-classification counters are recomputed each tick.
- **On a valid tick**, the tick skips `children_index`, the COW suppression probe
  (and its `cow_diag` formatting), `root_node`'s geometry and `visit_window_subtree`,
  and runs the per-tick half over the kept nodes. A valid tick counts as a walk for
  `last_pieces` and dormancy reconciliation, exactly like a full walk.
- **On an invalid tick**, the tick walks as today and keeps the result's geometry.
- `build_scene`, the audit reference (`Visibility::Off`) and the test helpers that
  call `build_scene` never read or write the validated state.
- **Audit check.** While the damage audit is active (`YSERVER_DAMAGE_AUDIT=1`, an
  existing flag), every valid tick is also checked against a full `Visibility::On`
  walk with the same live damage and `elsewhere`.
  - The comparison covers the complete pre-repaint `SceneBuild`, before the tick
    updates `last_pieces` or consumes it: draws, participants, sampled/pieces/presented
    ids, snapshots with their ordered regions, carried, projected damage, every
    `WalkStats` counter, and the cursor results (assignment, footprint rectangle,
    record version, software-cursor tail).
  - A difference logs a validation mismatch; the tick uses the full walk's result and
    replaces the output's validated state with that walk's geometry.
  - This is in addition to the audit's pixel comparison, which only runs on eligible
    outputs and cannot attribute a divergence to validation.
- Telemetry: full walks and valid ticks per second in the same line.

## Tests (rules A/B/C: real paths, through the backend's production entry points)

Each test must fail under its named mutation. Where two invalidation inputs cover the
same production path, the mutation removes both and the test says so.

1. Two outputs, both settled (no flip pending, nothing owed). A converted backend
   caller (for example `CopyArea` through the backend) paints a window visible on
   output 0 only. The next tick builds output 0 and does not build output 1.
   **Mutation:** `wake_for_paint` raises `scene_structure_dirty`.
2. Each structural family, through its production entry point, after a valid tick:
   position-only configure, restack, shape change, redirect and unredirect,
   participation change, in-place content-offset change (unchanged-extent
   configure), output layout change, COW materialization. The next tick walks in full
   and its result equals a fresh `Visibility::On` build. **Mutation:** per family,
   remove the invalidation input(s) that carry it. The layout case uses a
   position-only CRTC move that keeps `OutputSceneState` (an output rebuild discards
   it independently). The in-place offset case removes the topology and window
   comparisons together. COW materialization allocates a `Window` drawable and
   inserts its geometry, so its mutation removes the topology, window,
   `cow_host_xid` and top-level-order comparisons together. A top-level restack
   advances the window generation and changes the order, so its mutation removes
   both.
3. After an unchanged tree, a paint ticks on valid state. Its draws, participants,
   sampled/presented/pieces ids, snapshots, carried and projected damage and
   `WalkStats` equal a fresh `Visibility::On` build. The fresh build runs at the same
   pre-repaint stage with the same live damage and `elsewhere`, through a test hook on
   the tick's build path, not the uncached draw helper. **Mutation:** the valid tick
   skips the root node.
4. DRI3 export promotion after a valid tick.
   - Setup: a visible **Automatic**-redirected window. Name its backing with
     `CompositeNameWindowPixmap`, then export that pixmap through the DRI3 pixmap entry
     point on an export-capable ICD (the entry point rejects a window XID). The
     promotion must succeed and must change the view the scene samples for the
     window.
   - Then an ordinary paint schedules the next tick, with no structural change.
   - Assert the next tick is valid (no full walk) and the sampled view in its scene,
     before submission, is the new one.
   - **Mutation:** the validated state keeps the view instead of reading it live.
5. A window spans both outputs, and output 1 has a flip pending. A paint confined to
   output 1's side gives `OtherOutput` on output 0 on a valid tick: no forced compose
   and no carried snapshot there. **Mutation:** the valid tick passes an empty
   `elsewhere`.
6. For every converted caller, isolate the damage producer its mutation names. For
   example, a masked copy into a depth-24 destination, so no alpha stamp records damage
   on its own. Assert the compose is scheduled by the scheduler's own wake
   (`scene_wants_compose`), with no other pending cause. **Mutation:** that producer
   skips `DrawableStore::damage`.
7. A pixmap is created and freed after a valid tick, then a paint lands. The next
   tick is valid. **Mutation:** pixmap allocation bumps `topology_generation` again.
8. Two outputs. Output 1 has a cursor-only commit in flight. A paint visible only on
   output 1, then the production `maybe_composite` path runs before the cursor commit
   retires, with output 0 ready and `scene_structure_dirty` clear. The paint is
   composed on output 1 once the commit retires. **Mutation:** `walked()` counts
   `CursorCommitInFlight` as a walk.
9. After a valid tick, a wake that changes no geometry (software-cursor motion through
   the production input path, and a deferred Present reaching `mark_dirty`). The next
   tick is valid and draws the cursor at its new position. **Mutation:** the
   invalidation also compares `structure_generation`, bumped in `wake_for_damage`.

## Measurement

- Release bench of the tick's build path, at the existing window counts: valid tick
  against full walk. `walk_bench` calls the uncached `build_scene` and cannot measure
  a valid tick; the bench calls the same build path the tick uses.
- Samueru measures each commit the same way as #391: 60 s idle, CPU, flips/s,
  `build_scene_calls/s`, the new per-cause tick counts, and full walks against valid
  ticks.

## Left to the builder

- The validated state's data layout.
- The exact telemetry field names.

## Provenance

- yserver's own code (`scene/tick.rs`, `scene/build.rs`, `scene/walk.rs`,
  `scene/damage.rs`, `store.rs`).
- Reference behaviour, Xorg (MIT): `mi/mivaltree.c`. `miComputeClips` is already the
  model of `visit_window_subtree` (it cites it line by line); what this design takes
  is *when* it runs: `miValidateTree` after a structural change, never for a paint.
  `MarkOverlappedWindows` and the exposure computation are not taken (see Non-goals).
- Reference behaviour, wlroots (MIT), `types/scene/wlr_scene.c` at `bd75ebfe`:
  `wlr_scene_node::visible` recomputed in `scene_node_update` only on structural
  changes; `wlr_scene_buffer_set_buffer_with_damage` adding damage without touching
  visibility for a same-size buffer; `wlr_scene_output_commit` doing nothing without
  `needs_frame`; `construct_render_list_iterator` building each frame from the kept
  visibility and the live buffer. The global per-node region and the region-scoped
  `scene_update_region` are not taken (see Non-goals).
- No code is taken from either.
