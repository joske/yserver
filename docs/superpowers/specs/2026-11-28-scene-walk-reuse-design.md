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
Only `note_structure_change` and the per-output structure-damage setter bump the
counter. The ~45 structural callers of `wake_for_damage` do not. The dirty flag is also raised by software-cursor motion,
which the cache does not depend on. The backend already has a validity key for
tree-derived results. The shared-backing clip cache (`portable/clip.rs:519`) keys on
`TrackedWindows::generation()` (bumped on every mutable access to the window map,
`backend.rs:138`), `shape_generation` and `DrawableStore::topology_generation()`. In
PR #391's measurement, a cache invalidated at that same window-map point was rebuilt 0
times in 22,830 builds on Samueru's idle desktop. That result covers the window-map
generation only. `topology_generation` also moves on every pixmap allocation and free
(`DrawableStore::allocate`, `decref`), and his profile shows `CreatePixmap`/`FreePixmap`
traffic at idle. As a key it would miss on pixmap churn the walk never reads. Two store writes that the walk reads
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
  - The output filter is drawable-based. A drawable spanning two outputs still walks both
  for a paint on one side. An armed drawable with no retained pieces walks every
  eligible output.
- The existing dormancy wiring already covers paints: `HiddenDamage` re-arms on
    paint; `NoPieces` waits for a structural wake; retained `last_pieces` protects a
    skipped output; carried damage fans out before the global ack.
- `wake_for_damage` is unchanged.
- **`CursorCommitInFlight` becomes a pre-walk skip in `TickOutcome::walked()`**, like
  `PendingAcks`/`RetryDeadline`/`NothingPending`. It returns before the walk today, but
  `walked()` counts it as a walk. `dormancy_inputs` then drops that output's retained
  `last_pieces`. A paint visible only on that output can go `HiddenDamage` with no
  wake left to compose it. Today the paint's dirty flag masks this, because it survives
  the skip. Part 1 removes that flag, so this fix is part of Part 1. Dormancy rules are
  unchanged: the output speaks through its retained pieces, as the other skips do.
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
- Telemetry: the existing scene telemetry line gains a per-cause walk count. For each
  walk it counts the first `walk_needed` input that was true: structure, presentation,
  first frame, owed, pending structure, or audit. The 380 builds/s against ~50 flips/s
  show that most walks compose nothing, but not which wake caused them. These counts
  answer that.

### Part 2 — per-output walk reuse

- **Key.** A cached result is reused only if all of these are equal:
  - `TrackedWindows::generation()`;
  - the backend's `shape_generation`;
  - `DrawableStore::topology_generation()`;
  - the top-level order (compared against a stored copy);
  - this output's `OutputLayout`;
  - `cow_host_xid`.

  `SceneInput` carries the two backend generations.
- **`topology_generation` is narrowed to what the walk and the clip cache read.**
  - Allocate, detach, rebind, decref and destroy bump it only when the xid binding
    involved belongs to a `Window` or `Root` drawable. Pixmap bindings are never looked
    up by the walk: it reaches backings through `redirected_target` ids, which
    `set_redirected_target` already bumps. The clip cache reads the same window-side
    state, so the narrowing serves both.
  - It is also bumped at the two writes that bump nothing today: storage adoption (the
    store-level caller of `Storage::adopt_exportable`) and `set_content_offset`.
  - **Backing-lifetime invariant**, which the key relies on: an active redirect keeps
    its backing alive, and the route is cleared or replaced (`set_redirected_target`,
    which bumps) before that ownership is released. The final removal of an
    already-detached entry may leave the generation unchanged.
  This makes the key cover every input of the structural half of the walk. Review round 2
  enumerated the inputs (window tree and geometry → window generation and top-level
  order; shapes → shape generation; store bindings, participation, routing, source
  views, extent and content offset → topology plus the invariant; output bounds and COW
  → keyed directly; damage, `elsewhere` and cursor → read live). The plan restates that
  list as an invariant. The cache
  never reads `structure_generation` or the dirty flag. The root-readback cache is
  untouched.
- **What is cached** (`OutputSceneState`, `Visibility::On` tick walks only): every
  `emit_node` invocation of the last full walk, in its original **computation order**.
  - That includes the root and the nodes that emitted no pieces: they still add
    sampled ids and can classify damage as hidden or off-output.
  - Per invocation: only the damage inputs (`source_id`, `dx/dy`, its visible pieces).
    The output dimensions are common to every invocation, and the selected invocations
    already encode the COW verdict.
  - Reused as produced by `WalkSink`: the structural vectors (draws, participants,
    sampled ids, pieces ids), plus the structural `WalkStats` (nodes visited, region
    collapses, draws emitted, hidden participants).
- **On a hit**, the tick skips `children_index`, the COW probe and
  `visit_window_subtree`. It replays the cached invocations in computation order
  through the damage half of `emit_node`, unchanged: projection onto the pieces,
  `ContentDamage` classification against the live `elsewhere`, and
  `snapshots`/`carried`/`presented_ids`/`pieces_ids`.
  - `emit_node` is split into a structural half and a damage half, used by both paths
    (reuse, not a copy).
  - Ordering is the same as a fresh walk. `carried`, the piece intersections and the
    insertion order into `projected` stay in computation order. The existing reversal
    applies to draws, participants, sampled/pieces/presented ids and snapshots. The
    live cursor is appended after.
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
  - The comparison covers the full pre-repaint result, before the tick updates
    `last_pieces` or consumes it: draws, participants, sampled/pieces/presented ids,
    snapshots, carried, projected damage and every `WalkStats` counter.
  - A difference logs a reuse mismatch, and the tick uses the fresh result.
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
4. DRI3 export promotion after a cached walk.
   - Setup: a visible **Automatic**-redirected window, exported through the DRI3
     pixmap entry point on an export-capable ICD. The promotion must succeed.
   - Then an ordinary paint schedules the next tick, without changing any other key
     field.
   - Assert the sampled view in the built scene, before submission, is the new one.
   - **Mutation:** remove the `topology_generation` bump at storage adoption.
5. A window spans both outputs, and output 1 has a flip pending. A paint confined to
   output 1's side gives `OtherOutput` on output 0 at its hit: no forced compose and
   no carried snapshot there. **Mutation:** the hit path passes an empty `elsewhere`.
6. For every converted caller, isolate the damage producer its mutation names. For
   example, a masked copy into a depth-24 destination, so no alpha stamp records damage
   on its own. Assert the compose is scheduled by the scheduler's own wake
   (`scene_wants_compose`), with no other pending cause. **Mutation:** that producer
   skips `DrawableStore::damage`.
7. An unchanged-extent configure that relocates content in place (the in-place
   `set_content_offset` path). Assert the store's `topology_generation` advances, and
   that the next compose shows the new placement. **Mutation:** remove the bump in
   `set_content_offset`.
8. A pixmap is created and freed after a cached walk, then a paint lands. The next
   tick is a cache hit. **Mutation:** pixmap allocation bumps `topology_generation`
   again.
9. Two outputs. Output 1 has a cursor-only commit in flight. A paint visible only on
   output 1 is composed on output 1 once the commit retires. **Mutation:**
   `walked()` counts `CursorCommitInFlight` as a walk.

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
