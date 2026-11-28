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

Neither `SceneCompositor::structure_generation` nor the dirty flag can key a cache.
Only `note_structure_change` bumps the counter, and the ~45 structural callers of
`wake_for_damage` do not. The dirty flag is also raised by software-cursor motion,
which the cache does not depend on. The backend already has a validity key for
tree-derived results. The shared-backing clip cache (`portable/clip.rs:519`) keys on
`TrackedWindows::generation()` (bumped on every mutable access to the window map,
`backend.rs:138`), `shape_generation` and `DrawableStore::topology_generation()`. In
PR #391's measurement, a cache invalidated at that same window-map point was rebuilt 0
times in 22,830 builds on Samueru's idle desktop. Two store writes that the walk reads
bump nothing today: `Storage::adopt_exportable` (`engine/export.rs:258`, DRI3 export
promotion) swaps `sample_view`/`image_view`, and `DrawableStore::set_content_offset`
(`store.rs:1141`) changes `content_offset`.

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

- **1. Split the paint wake from the structural wake, then reuse the walk (chosen by
  the user).** Paint callers move from `wake_for_damage` to a paint wake that does not
  force every output to walk. The walk's structural result is cached per output and
  keyed on the existing tree and store generations. A caller left on
  `wake_for_damage` costs a redundant walk, never a stale frame.
  - Review round 1 changed the key. The first draft keyed on `structure_generation`
    (made structural by bumping it in `wake_for_damage`) plus per-node storage
    revalidation. That draft missed on every software-cursor move, invalidated the
    root-readback cache along with it, and could not see sources absent from the
    previous result.
- 2. Split only, no cache. This is smaller. It removes the redundant walks, but each
  remaining walk costs the same.
- 3. Cache only. Discarded: paints raise the dirty flag on every output, so the
  redundant walks would remain. They would only get cheaper.

## Design

### Part 1 — paint wake and walk-cause telemetry

- New `SceneCompositor::wake_for_paint()`. It keeps the damage-audit event recording
  that `wake_for_damage` does, but it does **not** raise `scene_structure_dirty`.
  - The painted drawable's presentation damage (`DrawableStore::damage`) schedules the
    compose and makes an output walk, through `pending_presentation_for_output`.
  - Engine paints (`engine/fill_copy.rs`, `engine/text.rs`, `engine/glyphs.rs`,
    `engine/traps.rs`) already work this way and never call `wake_for_damage`.
  - The existing dormancy wiring already covers paints: `HiddenDamage` re-arms on
    paint; `NoPieces` waits for a structural wake; retained `last_pieces` protects a
    skipped output; carried damage fans out before the global ack.
- `wake_for_damage` is unchanged.
- **Rule for a caller to move to `wake_for_paint`:** the call reports new pixels that
  were recorded through `DrawableStore::damage` in drawables that already exist, and
  changes no walk input. Walk inputs: window map, stacking, shapes, redirect routing,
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
- Telemetry: the existing scene telemetry line gains a per-cause walk count. For each
  walk it counts the first `walk_needed` input that was true: structure, presentation,
  first frame, owed, pending structure, or audit.

### Part 2 — per-output walk reuse

- **Key.** A cached result is reused only if all of these are equal:
  - `TrackedWindows::generation()`;
  - the backend's `shape_generation`;
  - `DrawableStore::topology_generation()`;
  - the top-level order (compared against a stored copy);
  - this output's `OutputLayout`;
  - `cow_host_xid`.

  `SceneInput` carries the two backend generations. The store bumps
  `topology_generation` at the two writes that bump nothing today: storage adoption
  (the store-level caller of `Storage::adopt_exportable`) and `set_content_offset`.
  This makes the key cover every input of the structural half of the walk. The review
  enumerated the inputs, and the plan restates that list as an invariant. The cache
  never reads `structure_generation` or the dirty flag. The root-readback cache is
  untouched.
- **What is cached** (`OutputSceneState`, `Visibility::On` tick walks only): every
  `emit_node` invocation of the last full walk, in its original **computation order**.
  - That includes the root and the nodes that emitted no pieces: they still add
    sampled ids and can classify damage as hidden or off-output.
  - Per invocation: `source_id`, `dx/dy`, `layout_w/h`, its visible pieces, its draws,
    its presence (`ScenePresence`, signature) and whether it emitted pieces.
  - Also cached: the `suppress_cow` verdict and the structural `WalkStats` (nodes
    visited, region collapses, draws emitted, hidden participants).
- **On a hit**, the tick skips `children_index`, the COW probe and
  `visit_window_subtree`. It replays the cached invocations in computation order
  through the damage half of `emit_node`, unchanged: projection onto the pieces,
  `ContentDamage` classification against the live `elsewhere`, and
  `snapshots`/`carried`/`presented_ids`/`pieces_ids`.
  - `emit_node` is split into a structural half and a damage half, used by both paths
    (reuse, not a copy).
  - The existing selective reversal (`WalkSink::reverse`) runs on the hit path too, so
    every list, `carried` and the insertion order into `projected` match a fresh walk.
  - The content counters of `WalkStats` are recomputed by the replay.
  - The live cursor block runs on both paths.
  - A hit counts as a walk for `last_pieces` and dormancy reconciliation, exactly like
    a fresh walk.
- **On a miss**, the tick walks as today and stores the result.
- `build_scene`, the audit reference (`Visibility::Off`) and the test helpers that
  call `build_scene` never read or write the cache.
- **Audit check.** While the damage audit is active (`YSERVER_DAMAGE_AUDIT=1`, an
  existing flag), every hit is also checked against a fresh `Visibility::On` walk with
  the same live damage and `elsewhere`.
  - A difference in draws, participants or projected damage logs a reuse mismatch and
    the tick uses the fresh result.
  - This is in addition to the audit's pixel comparison, which only runs on eligible
    outputs and cannot attribute a divergence to reuse.
- Telemetry: hits and misses per second in the same line.

## Tests (rules A/B/C: real paths, through the backend's production entry points)

Each test must fail under its named mutation.

1. Two outputs, both settled (no flip pending, nothing owed). A converted backend
   caller (for example `CopyArea` through the backend) paints a window visible on
   output 0 only. The next tick walks output 0 and does not walk output 1.
   **Mutation:** `wake_for_paint` raises `scene_structure_dirty`.
2. A position-only configure through the backend's production entry point moves the
   window on the next compose. Position-only means no storage replacement, so only the
   key can catch it. **Mutation:** drop `TrackedWindows::generation()` from the key.
3. After an unchanged tree, a paint hits the cache. The hit's draws, participants,
   sampled/presented/pieces ids, snapshots, carried and projected damage equal a fresh
   `Visibility::On` build. The fresh build runs at the same pre-repaint stage with the
   same live damage and `elsewhere`, through a test hook on the tick's build path, not
   the uncached draw helper. **Mutation:** the replay skips the damage half for the
   root invocation.
4. DRI3 export (through the DRI3 pixmap entry point) of the named backing of a visible
   **Automatic**-redirected window, after a cached walk. The next compose samples the
   new view. **Mutation:** remove the `topology_generation` bump at storage adoption.
5. A window spans both outputs, and output 1 has a flip pending. A paint confined to
   output 1's side gives `OtherOutput` on output 0 at its hit: no forced compose and
   no carried snapshot there. **Mutation:** the hit path passes an empty `elsewhere`.
6. For every converted caller, the paint is composed by the scheduler's own wake
   (`scene_wants_compose` true after the paint, with no other pending cause).
   **Mutation:** that caller's paint skips `DrawableStore::damage`.
7. A change of `content_offset` through its production caller after a cached walk
   shows on the next compose. **Mutation:** remove the bump in `set_content_offset`.

## Measurement

- Release bench of the tick's cache-aware build path, at the existing window counts:
  hit against miss. `walk_bench` calls the uncached `build_scene` and cannot measure a
  hit; the bench calls the same build path the tick uses.
- Samueru measures each commit the same way as #391: 60 s idle, CPU, flips/s,
  `build_scene_calls/s`, the new walk-cause counts, and cache hits/misses.

## Left to the builder

- The cache's data layout, and whether draws are cloned or rebuilt from pieces.
- The exact telemetry field names.

## Provenance

- yserver's own code (`scene/tick.rs`, `scene/build.rs`, `scene/walk.rs`,
  `scene/damage.rs`, `store.rs`).
- Reference behaviour: Xorg `mi/mivaltree.c` (MIT). `miValidateTree` recomputes a
  window's `clipList` only for windows marked by a structural change
  (`MarkOverlappedWindows`), and paints never trigger it. This is cited as the model
  for keeping structural results across paints; no code is taken from it.
