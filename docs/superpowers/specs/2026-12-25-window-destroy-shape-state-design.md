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
- **Pre-existing, noted only:**
  - `DamageObject.drawable` holds a window ID with the same lifetime pattern.
  - `background_paint_after_backing` is removed only when the window becomes viewable.
  - yserver destroys a client's windows at disconnect even under RetainPermanent or RetainTemporary
    (`process_disconnect.rs:250`), which Xorg does not.
- Recording which application created the 1×1 window.

## Design

**Approaches considered:**
1. **Remove the entry in `execute_destroy` step 5** (chosen). This is the one routine every destruction goes
   through, and step 5 runs once per destroyed window after the unmap's exposures (`window_destroy.rs:127-149`).
   That matches Xorg's order (goal 3).
2. **Drop the stale entry when a window is created.** This repairs only the reuse, after the fact, and leaves the
   table answering for a dead window in between. Rejected: it treats the symptom.
3. **Shape plus the two selection tables.** Considered first, then narrowed to the shape by the user (2026-12-25).

**Decided:**
- In `execute_destroy` step 5, for every destroyed window, remove its `shape_windows` entry. The removal must not
  run before the exposure computation of steps 2–4. Moving it earlier, for example beside the passive-grab cleanup
  at `window_destroy.rs:87-101`, sends spurious Expose events under a window that had an empty bounding shape.
- That removal covers the Composite overlay too. Delete `destroy_cow_input_shape` and its call
  (`window_destroy.rs:203-205`) so one place owns the rule.
- Remove the `shape_windows` cleanup from `process_disconnect.rs:293-295`. It is redundant: `destroy_owned_windows`
  goes through `execute_destroy` before it, in every close-down mode. The other disconnect cleanups are unchanged.

**Left to the builder:** the exact spot inside step 5, and whether the removal is one line there or part of an
existing step-5 helper.

## Tests

Each test goes through the real request path (`DestroyWindow`, a parent's destroy, or a disconnect), not a direct
call. The test-size rule applies: tests are at most 3× the production change.

| Case | Assertion | Mutation it must catch |
|---|---|---|
| A window with an empty bounding shape is destroyed by `DestroyWindow` while its client stays connected; a window with the same XID is created | `ShapeGetRectangles(Bounding)` returns the default rectangle; the hit test returns the new window | Removal deleted |
| A shaped child is destroyed through its parent's `DestroyWindow` | The child has no `shape_windows` entry | Removal applied to the top window only |
| A client with a shaped window disconnects | The window has no `shape_windows` entry (extend the existing disconnect test, `tests/window.rs:4508-4618`) | Removal skipped for the disconnect path |
| Window V selects Exposure; W, mapped above it with an empty bounding shape, is destroyed | V receives no Expose for W's area | Removal moved before the exposure computation |
| The Composite overlay, shaped, is destroyed and created again | The new overlay starts unshaped | COW handling lost when the helper is deleted |

## Provenance

The design follows Xorg 26.1's behavior (MIT/X11 license); the citations point to the source. No code is copied.
