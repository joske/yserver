# Scene walk reuse (#388) — design

## Why

#388: on an idle i3 + fastcompmgr desktop (3 outputs, RX 580, GL wallpaper), yserver
uses 8.75% of a core against Xorg's 6.07%. Samueru's frame-pointer profile
(`/data/Projects/claude-scratch/issue-388/samueru-3/x/yserver-children.txt`) puts
`build_scene_with` at 16.9% of yserver's user samples; `visit_window_subtree` alone
is 8.9% and `children_index` 4.75%. His run of the children-index cache (closed
PR #391) counted **22,830 scene builds in 60 s (~380/s)** against ~50 page flips/s:
most walks end in nothing to compose, and each recomputes the same visibility for a
tree that did not change.

Two things in the code cause this:

1. **The structural wake is shared with paints.** `SceneCompositor::wake_for_damage`
   (`scene/damage.rs:25`) raises `scene_structure_dirty`, and `walk_needed`
   (`scene/tick.rs:542`) then walks *every* output. The per-output filter that exists
   for paints (`pending_presentation_for_output`) is bypassed. Some callers are paints
   (`portable/draw.rs` copy-area and put-image paths, border paints), most are real
   structural changes (map, unmap, configure, reparent, shape, backing realloc,
   RANDR).
2. **Every walk recomputes the structural result.** `decide_node`, the region
   algebra and `children_index` run on each walk although their inputs only change
   on structural events.

`SceneCompositor::structure_generation` (`scene.rs:606`) cannot key a cache today:
only `note_structure_change` (via `mark_scene_structure_dirty*`) bumps it, while the
~45 structural callers of `wake_for_damage` do not. `Storage::adopt_exportable`
(`store.rs:374`, DRI3 export promotion) swaps a drawable's `sample_view` without
bumping any counter.

## Goal

- Paints wake only the outputs they can reach. Structural changes keep waking every
  output.
- Each output reuses its last walk's structural result while nothing structural has
  changed, and redoes only the per-tick damage part.
- The composed pixels, the participants, the damage and the acks stay identical to
  a fresh walk.

## Non-goals

- `drain_pending_requests`, `ClientId` hashing, the fence-trigger flush and
  `flush_before_damage_notify` (other #388 parts).
- Changing dormancy rules (`store::DormantReason`), the `carried_out` re-raise in
  `tick.rs:384-389`, the cursor strategy, or the COW suppression probe's logic.
- Per-node or partial invalidation. A structural change invalidates the whole
  output's cached result.
- Caching `Visibility::Off` walks (the audit reference and the tests).
- The removed children-index cache of #391 (`IndexedWindows`). It is not part of this
  design.
- New `YSERVER_*` environment variables.

## Approaches

- **1. Split the paint wake from the structural wake, then cache the walk (chosen by
  the user).** `wake_for_damage` becomes structural and bumps `structure_generation`.
  The paint callers move to a paint wake that does not. The walk result is cached per
  output, keyed on the counters. A caller left on the structural wake costs a
  redundant walk, never a stale frame.
- 2. Split only, no cache. This is smaller. It removes the redundant walks, but each
  remaining walk costs the same.
- 3. Cache only. This was discarded: with paints bumping the key, the cache would
  almost never hit.

## Design

### Part 1 — paint wake and walk-cause telemetry

- `wake_for_damage` gets the structural meaning: it does what it does today and bumps
  `structure_generation` (reuse `note_structure_change`).
- New `SceneCompositor::wake_for_paint()`. It does **not** raise
  `scene_structure_dirty` or bump `structure_generation`. It keeps the damage-audit
  event recording that `wake_for_damage` does. The painted drawable's presentation
  damage (`DrawableStore::damage`) is what schedules the compose and makes an output
  walk, through `pending_presentation_for_output`. Engine paints (`engine/fill_copy.rs`,
  `engine/text.rs`, `engine/glyphs.rs`, `engine/traps.rs`) already rely on this today
  and never call `wake_for_damage`. If a converted caller's paint depends on the dirty
  flag to be scheduled (for example a write that has no `DrawableStore::damage`), it
  does not pass the rule below and stays on `wake_for_damage`.
- **Rule for a caller to move to `wake_for_paint`:** the call only reports new pixels
  in drawables that already exist. No walk input changes: the window map, stacking,
  shapes, redirect routing, scene participation, storage handles or extent, cursor,
  root overlay, and output layout all stay the same. Every caller that does not
  clearly pass the rule stays on `wake_for_damage`. Candidates found while writing
  this spec:
  - the copy-area and put-image wakes in `portable/draw.rs`;
  - `paint_window_border_within` in `portable/windows.rs`;
  - `try_copy_area_root_scanout` in `portable/readback.rs`;
  - `mark_dirty` in `backend/trait_impl.rs` (Present completion).

  The plan justifies each conversion against the rule, and the spec review checks
  this list.
- Telemetry: the existing scene telemetry line gains a per-cause walk count. For each
  walk it counts the first `walk_needed` input that was true: structure, presentation,
  first frame, owed, pending structure, or audit. This tells us what still walks after
  the split.

### Part 2 — per-output walk reuse

- **Cached per output** (`OutputSceneState`, `Visibility::On` walks only): the
  structural outcome of the last full walk, in painter's order. That is:
  - per emitted node: `source_id`, `dx/dy`, its visible pieces, its draws, its
    `ScenePresence` and signature, and whether it emitted pieces;
  - plus the root node and the `suppress_cow` verdict.
- **Key**, all must be equal for a hit:
  - `structure_generation`;
  - `DrawableStore::topology_generation()`;
  - this output's `OutputLayout`;
  - `cow_host_xid`.

  On a hit, each cached node is revalidated against the store. Its source must still
  exist, with the same `sample_view`, `extent` and a non-null `image_view`. Any
  difference counts as a miss, which covers `adopt_exportable` and any storage swap
  that bumps no counter.
- **On a hit**, the tick skips `children_index`, the COW probe and
  `visit_window_subtree`. It rebuilds the per-tick outputs from the cached nodes by
  running the damage half of `emit_node`, unchanged: projection onto the node's
  pieces, `ContentDamage` classification against `elsewhere`, and the
  `snapshots`/`carried`/`presented_ids` lists.
  - `emit_node` is split into a structural half and a damage half, used by both paths
    (reuse, not a copy).
  - The cursor block after the walk runs as today, on both paths.
  - The per-tick lists come out in the same order a fresh walk produces.
- **On a miss**, the tick walks as today and stores the result.
- `build_scene` and the audit reference (`Visibility::Off`) never read the cache.
- Telemetry: hits and misses per second in the same line.

### Safety net

A walk input that changes without a structural wake now stays stale until the next
structural change, not until the next walk. Today the doc of `walk_needed` already
requires every such mutation to wake. The existing damage audit
(`YSERVER_DAMAGE_AUDIT=1`) composes a fresh `Visibility::Off` reference and compares
pixels, so a stale cached result shows up as an audit mismatch with no new mechanism.

## Tests (rules A/B/C: real paths, through the backend's production entry points)

Each test must fail under its named mutation.

1. A paint into a window visible on output 0 only, on a two-output layout, walks
   output 0 and not output 1. **Mutation:** `wake_for_paint` raises
   `scene_structure_dirty`.
2. A configure through the backend's production entry point (a `wake_for_damage`
   caller) moves the window on the next compose. **Mutation:** `wake_for_damage` does
   not bump `structure_generation`.
3. A paint after an unchanged tree reuses the cache, and the composed draws,
   participants and projected damage equal a fresh walk's. **Mutation:** the hit path
   drops the damage half for one node.
4. DRI3 export promotion of a visible window (`adopt_exportable`) after a cached walk:
   the next compose samples the new view. **Mutation:** remove the per-node view
   revalidation.
5. Multi-output ack race: a paint on a window spanning both outputs, composed while
   the other output's flip is pending, is presented on both. This is the
   `OtherOutput` classification on the hit path. **Mutation:** the hit path passes an
   empty `elsewhere`.
6. Every converted `wake_for_paint` caller: the paint reaches the screen on the next
   compose.

## Measurement

- Release walk bench (`walk_bench`), before and after: hit-path cost against the
  full walk at the existing window counts.
- Samueru measures each commit the same way as #391: 60 s idle, CPU, flips/s,
  `build_scene_calls/s`, the new walk-cause counts, and cache hits/misses.

## Left to the builder

- The cache's data layout, and whether draws are cloned or rebuilt from pieces.
- The `wake_for_paint` mechanism for scheduling the tick.
- The exact telemetry field names.

## Provenance

- yserver's own code (`scene/tick.rs`, `scene/build.rs`, `scene/walk.rs`,
  `scene/damage.rs`, `store.rs`).
- Reference behaviour: Xorg `mi/mivaltree.c` (MIT). `miValidateTree` recomputes a
  window's `clipList` only for windows marked by a structural change
  (`MarkOverlappedWindows`), and paints never trigger it. This is cited as the model
  for keeping structural results across paints; no code is taken from it.
