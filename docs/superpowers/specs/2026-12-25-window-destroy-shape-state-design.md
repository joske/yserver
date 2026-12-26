# A destroyed window's SHAPE and RANDR state dies with it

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

`ServerState::shape_windows` (`server.rs:1373`) is keyed by window XID. Nothing on the destroy path removes the
entry. `execute_destroy` (`core_loop/process_request/window_destroy.rs:53`) is the one routine every window
destruction goes through: `DestroyWindow`, `DestroySubwindows`, a parent's destroy, and a client's disconnect
(`destroy_owned_windows`, `process_disconnect.rs:615`). Its step 5 drops the window's event, XI, XFIXES and Present
state, but not its shape.

The disconnect path removes `shape_windows` entries only for windows destroyed during that disconnect
(`dead_windows`, `process_disconnect.rs:278-295`). A window destroyed while its client is still connected keeps its
entry for the rest of the server's life. Once the client's resource-ID base is recycled (`id_allocator.release`),
the next window that gets that XID inherits the shape.

Two more window-keyed tables share the defect. They are cleaned on disconnect only, and only for windows that die
in that disconnect:
- `shape_select_masks` (`server.rs:1377`, key `(client, window)`): `ShapeSelectInput`. i3 selects it on every
  managed client window.
- `randr_select_masks` (`server.rs:1183`, key `(client, window)`): `RRSelectInput`.

A stale selection makes the server send ShapeNotify or RANDR events about the new window to a client that never
selected them on it.

## Reference: Xorg 26.1

- **Shapes:** `FreeWindowResources` (`dix/window.c:994`) destroys `wBoundingShape`, `wClipShape` and
  `wInputShape` (`:1005-1010`). The shapes live in the window, so they cannot outlive it.
- **ShapeSelectInput:** `ProcShapeSelectInput` stores the selection list as a resource of type `ShapeEventType`
  under the window's own ID (`Xext/shape.c:784`). `CrushTree` frees every resource with the window's ID
  (`FreeResource(pChild->drawable.id, X11_RESTYPE_WINDOW)`, `dix/window.c:1043`), which runs `ShapeFreeEvents`
  (`Xext/shape.c:716`).
- **RRSelectInput:** the same pattern. The list is an `RREventType` resource under the window's ID
  (`randr/rrdispatch.c:136`), freed by `RRFreeEvents` (`randr/randr.c:398`).

Removing this state sends nothing on the wire, so the ordering inside the destroy sequence is not
client-observable.

## Goals

1. After a window is destroyed by any path, `shape_windows` has no entry for it, and `shape_select_masks` and
   `randr_select_masks` have no entry naming it, whoever the selecting client is.
2. A new window that reuses a destroyed window's XID starts unshaped:
   - `ShapeGetRectangles` and `ShapeQueryExtents` give the defaults;
   - the pointer hit test finds it;
   - no client receives ShapeNotify or RANDR events for it without selecting them again.

## Non-goals

- Other window-keyed tables. Every other `ResourceId`-keyed field of `ServerState` was checked. Most are already
  dropped in `execute_destroy` step 5 (`drop_window_subscriptions`, the XFIXES selection inputs, Present, save
  sets, selections). The one left unclear is `background_paint_after_backing` (`server.rs:1413`): it is removed
  only when the window becomes viewable. That is noted here and not changed; it changes no client-visible output.
- Recording which application created the 1×1 window. It does not change the fix.
- Any change to how shapes are combined, mirrored to the host, or hit-tested.

## Design

**Approaches considered:**
1. **Remove the three tables' entries in `execute_destroy`** (chosen). This is the one routine every destruction goes
   through, next to where step 5 already drops the window's other per-window state. Xorg frees the same state in
   the same phase (`FreeWindowResources` and `CrushTree`). One site covers `DestroyWindow`, subwindows, parents and
   disconnect.
2. **Drop the stale entry when a window is created.** This repairs only the reuse, after the fact. Between the
   destroy and the reuse, the table still answers for a window that no longer exists. Rejected: it treats the
   symptom.
3. **Shape only.** The smallest change, but it leaves the two selection tables with the same defect. Rejected by
   the user (2026-12-25).

**Decided:**
- In `execute_destroy`, for every destroyed window: remove its `shape_windows` entry, and remove every
  `shape_select_masks` and `randr_select_masks` entry whose window is that window, for any client. Reuse the
  window list the routine already builds.
- The window term of the disconnect cleanup (`!dead_windows.contains(window)`) for these three tables becomes
  redundant, since `destroy_owned_windows` goes through `execute_destroy`. Remove it so one place owns the rule.
  Keep the owner term (`*owner != client_id.0`): a disconnecting client's selections on other clients' windows
  must still go.

**Left to the builder:** where in `execute_destroy` the removal sits, as long as it runs for every window of the
plan, including the COW; whether it is a helper next to `drop_window_subscriptions`; and the test harness.

## Tests

Each test goes through the real request path (`DestroyWindow` or a disconnect), not a direct call to the helper.
The test-size rule applies: tests are at most 3× the production change.

| Case | Assertion | Mutation it must catch |
|---|---|---|
| Window with an empty bounding shape is destroyed; a new window gets the same XID | `ShapeGetRectangles(Bounding)` returns the default rectangle; the hit test returns the new window | Shape removal deleted |
| Client B `ShapeSelectInput`s on client A's window; A destroys it (A stays connected) | No `shape_select_masks` entry names the window | Select-mask removal deleted |
| Same as above with `RRSelectInput` | No `randr_select_masks` entry names the window | RANDR removal deleted |
| A child with a shape is destroyed through its parent's `DestroyWindow` | The child's entry is gone | Removal applied to the top window only |
| A client disconnects while selecting shape events on another client's live window | Its selection is gone; the other client's window keeps its own shape | Owner term of the disconnect cleanup dropped |

## Provenance

The design follows Xorg 26.1's behavior (MIT/X11 license); the citations point to the source. No code is copied.
