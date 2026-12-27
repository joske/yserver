# A destroyed window's shape dies with it

## Intent

On the user's desktop (i3, KMS), Discord's main window stopped receiving clicks. Every press inside its i3 frame
was delivered to the frame (`target=0x30080c child=0x0`, core target i3 only). Discord got none, while its tray
icon kept working.

The cause is measured. Discord's window `0x2200005` reported an **empty bounding shape**
(`XShapeGetRectangles(Bounding)` returned 0 rectangles), so the pointer hit test skipped it. A full protocol trace of
a fresh Discord (`x11trace`) shows that Discord never sets a bounding shape; it only sends
`ShapeMask(Input, None)`. Clearing the bounding shape from an outside client (`ShapeMask(Bounding, None)`)
made Discord clickable again at once.

The empty shape came from an earlier window with the same XID. Since 15:15 that day, seven short-lived clients had
each created a hidden 1×1 window `0x2200005` at (0,0) with event mask `0x62c05f`. When Discord later got the same
resource-ID base, its main window got the same XID and found the old shape still stored under it.

## The cause

`ServerState::shape_windows` (`server.rs:1373`) is keyed by window XID. `execute_destroy`
(`core_loop/process_request/window_destroy.rs:53`) is the one routine every window destruction goes through:
`DestroyWindow`, `DestroySubwindows`, children of a destroyed parent, disconnect, KillClient, server reset, and the
rootless paths. On that path the shape entry is removed only for the Composite overlay
(`destroy_cow_input_shape`, `server.rs:3470`, called at `window_destroy.rs:203-205`). That COW-only removal was
added in `dec29c689` (2026-06-09) for this same bug: "Xorg frees them in DeleteWindow, so the next overlay starts
unshaped". Every other window keeps its entry.

The disconnect path removes `shape_windows` entries for the windows destroyed during that disconnect
(`dead_windows`, `process_disconnect.rs:278-295`). A window its client destroys while still connected keeps its
entry for the rest of the server's life. Once the client's resource-ID base is recycled (`id_allocator.release`),
the next window that gets that XID inherits the shape.

## Reference: Xorg 26.1

- **Freeing:** `FreeWindowResources` (`dix/window.c:994`) destroys `wBoundingShape`, `wClipShape` and
  `wInputShape` (`:1005-1010`). The shapes live in the window and cannot outlive it.
- **Order:** `DeleteWindow` completes `UnmapWindow`, including its exposures, before `FreeWindowResources` frees the
  shapes (`dix/window.c:1075, 1086`). The destroy's Expose events are therefore computed with the dying window's
  shape still in place.

## Goals

1. After a window is destroyed by any path, `shape_windows` has no entry for it.
2. A window that reuses a destroyed window's XID starts unshaped: `ShapeGetRectangles` and `ShapeQueryExtents` give
   the defaults, and the pointer hit test finds it.
3. The destroy's exposures stay as they are today. They are computed with the dying window's shape, as in Xorg.

## Non-goals

- **The selection tables, `shape_select_masks` and `randr_select_masks`.** They have the same leak on `DestroyWindow`
  while the client stays connected. A stale entry can send ShapeNotify or RANDR events about a new window to a
  client that never selected them. Nothing observed here is affected by that, so they stay out (user, 2026-12-25).
- **SHAPE requests on a window that no longer exists.** `ShapeRectangles`, `ShapeMask`, `ShapeCombine`,
  `ShapeOffset` and XFIXES `SetWindowShapeRegion` do not return BadWindow for a missing window. They store through
  `set_shape_region` (`nested.rs:1013-1030`) and recreate the entry. Xorg fails them at window lookup
  (`Xext/shape.c:246, 343, 452, 472, 571`; `xfixes/region.c:625-630`).
  - Known remaining hole: a request that arrives after the `DestroyWindow` (for example a WM's in-flight
    `ShapeCombine` naming the dead window) can still leave a stale shape for the next window with that XID.
  - Closing it changes client-visible errors and belongs to a separate change (user, 2026-12-25).
- **The KMS backend's own shape maps** (`core.shape_bounding`, `shape_clip`, `shape_input`) are keyed by host XID.
  They are cleared only by a SHAPE request with no region.
  - Ordinary windows are not affected, because host XIDs only increase (`kms/core.rs:2884-2890`).
  - The Composite overlay always has host XID `0x103`. A compositor that empties the overlay's bounding shape,
    releases it, and is followed by another compositor leaves that compositor's overlay drawn with the stale shape:
    `ShapeGetRectangles` says unshaped, while the scene walk prunes it.
  - This is a pre-existing hole (adversarial review, 2026-12-25), outside this scope; this change fixes the core
    table only.
- **Pre-existing, noted only:**
  - `DamageObject.drawable` holds a window ID with the same lifetime pattern.
  - `background_paint_after_backing` is removed only when the window becomes viewable.
  - yserver destroys a client's windows at disconnect even under RetainPermanent or RetainTemporary
    (`process_disconnect.rs:250`), which Xorg does not.
- Recording which application created the 1×1 window.

## Design

**Approaches considered:**
1. **Remove the entries in `execute_destroy`, right after `apply_destroy`** (chosen). This is the one routine every
   destruction goes through, and this point is after the unmap's exposures (`window_destroy.rs:127-149`), which
   matches Xorg's order (goal 3). It is also the point where the window records leave the tree, so no reader can
   see a record without its shape.
2. **Drop the stale entry when a window is created.** This repairs only the reuse, after the fact, and leaves the
   table answering for a dead window in between. Rejected: it treats the symptom.
3. **Shape plus the two selection tables.** Considered first, then narrowed to the shape by the user (2026-12-25).

**Decided:**
- In `execute_destroy`, directly after `state.resources.apply_destroy(plan)`, remove the `shape_windows` entry of
  every window of the plan. The removal must not run before the exposure computation of steps 2–4. Moving it earlier, for example beside the passive-grab cleanup
  at `window_destroy.rs:87-101`, sends spurious Expose events under a window that had an empty bounding shape.
- Not in the step-5 per-window loop either, though that loop also runs after the exposures. Step 5 can replay a
  frozen press when an XI1 grab is released, for example in a `DestroySubwindows` after the unmap. That replay
  hit-tests from the grab window, and could land on an already-processed dead child that has no shape yet but still
  has a record. The adversarial implementation review (2026-12-25) found this; the placement after
  `apply_destroy` avoids it.
- That removal covers the Composite overlay too. Delete `destroy_cow_input_shape` and its call
  (`window_destroy.rs:203-205`) so one place owns the rule.
- Remove the `shape_windows` cleanup from `process_disconnect.rs:293-295`. It is redundant: `destroy_owned_windows`
  goes through `execute_destroy` before it, in every close-down mode. The other disconnect cleanups are unchanged.

**Left to the builder:** nothing beyond the test harness choice.

## Tests

Each test goes through the real request path (`DestroyWindow`, a disconnect, or `ReleaseOverlayWindow`), not a
direct call. The test-size rule applies: production is +1/−13 lines, and tests add at most 40 lines. The
adversarial complexity review of 2026-12-25 cut the set to one new test and two extensions of existing ones:

| Case | Assertion | Mutations it must catch |
|---|---|---|
| A shaped window P with a shaped child C, mapped above V, is destroyed by `DestroyWindow(P)`; then a window is created with P's XID | No Expose for V; `shape_windows` is empty; the hit test finds the new window | removal deleted; removal applied to the top window only; removal moved before the exposure computation |
| The existing disconnect test, with a shape on the departing client's child and on a survivor's window | Only the survivor's entry remains | removal skipped on the disconnect path |
| The existing overlay final-release test, with a COW shape | No entry for the overlay after the release | the overlay skipped by the removal |

## Provenance

The design follows Xorg 26.1's behavior (MIT/X11 license); the citations point to the source. No code is copied.
