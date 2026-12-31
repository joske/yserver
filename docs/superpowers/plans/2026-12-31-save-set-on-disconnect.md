# Save-set on Disconnect Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When a client goes away, the windows in its save-set survive it, as in Xorg `HandleSaveSet`.

**Architecture:** The save-set becomes an ordered list that also keeps the XFIXES target and map options. The parts of `ReparentWindow` and `MapWindow` that run after request validation move into functions the disconnect path can call. `process_disconnect_reporting` applies the save-set immediately before it destroys the client's windows.

**Tech Stack:** Rust, `yserver-core`.

**Spec:** the design section below (approved by the user on 2026-12-31).

## Design

Today `ClientState::save_set` is written by `ChangeSaveSet` (core and XFIXES) and read by nobody. A reparenting window manager that dies therefore takes every client window inside its frames with it.

Reference, Xorg 26.1.0: `HandleSaveSet` (`dix/window.c:2945`), called first in `FreeClientResources` (`dix/resource.c:1129`); `AlterSaveSetForClient` (`dix/dixutils.c:288`); `ProcChangeSaveSet` (`dix/dispatch.c:857`); `ProcXFixesChangeSaveSet` (`xfixes/saveset.c`).

For each entry, in insertion order:

1. The new parent is the root if the entry says Root. Otherwise it is the nearest ancestor the departing client does not own.
2. If that is not already the parent: unmap first when the entry says Unmap or the window or the new parent is not viewable; then reparent, keeping the window's position on the screen.
3. If the entry says Map, map the window (a no-op when it is already mapped).

Under a parent that is not viewable, Xorg reparents, maps, clears `mapped` and maps again, which sends MapNotify twice. Unmapping first through `unmap_window` ends in the same state with one MapNotify, and keeps the backend's map state equal to core's.

The same goes for a mapped window whose frame the manager had hidden: it has to pass through `map_window` to get `VisibilityNotify`, which `reparent_window` does not send and without which GTK3 stops painting.

Core `ChangeSaveSet` inserts with Nearest and Map. Inserting a window already present changes nothing, its options included.

**Approaches considered:** (a) apply the save-set in the disconnect path through the existing request code, chosen; (b) spare the saved windows inside the destroy plan, rejected: it would need its own events, Composite and backend handling; (c) build synthetic request bodies for the existing handlers, rejected: their access checks and error replies belong to a request, and this is not one.

**Non-goals:**
- `RetainPermanent` / `RetainTemporary`: yserver destroys a retained client's windows anyway. That is a separate bug. Until it is fixed the save-set applies at disconnect in those modes too, because the saved windows would otherwise be destroyed.
- The other missing `ReparentWindow` errors and its missing `MapRequest` (xts5 `XReparentWindow`). Only the `InputOnly` check is added, because without it a saved window can end up under a parent with no backend window and stay in the destroyed frame.
- Focus handling when a mapped window is reparented stays as it is.

**Provenance:** behaviour from Xorg 26.1.0 (MIT/X11). No code is copied.

## Global Constraints

- With an empty save-set, a disconnect sends the same events and makes the same backend calls as today.
- `ReparentWindow` and `MapWindow` requests keep their events, errors, access checks and backend calls. Task 2's extraction moves code; it does not change it. The one exception is the `InputOnly` `BadMatch` below.
- No new environment variables. No new unsafe code.
- Tests are at most 3× the production lines of their task, and use existing fixtures.
- Commits signed (`-S`), ending with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>` and no session URL.

## Review Focus

- Two saved windows in one departing client: the one inserted later ends up on top. Task 2, `order`.
- A saved window inside nested frames, all owned by the client: it leaves all of them. Task 2, `nested`.
- A minimized (unmapped) saved window whose frame dies: it becomes visible. Task 2, `unmapped`.
- A saved window destroyed by its owner before the manager dies: nothing happens. Task 1, `destroyed`.
- `KillClient` on the window manager, not only a closed socket: same result. Both go through `process_disconnect`; the direct check in Task 3 covers the socket, xts5 `XKillClient` the request.

---

### Task 1: Ordered save-set with its options, and the missing errors

**Files:**
- Modify: `crates/yserver-core/src/server.rs` (type and field)
- Modify: `crates/yserver-core/src/core_loop/process_request/windows.rs` (`handle_change_save_set`)
- Modify: `crates/yserver-core/src/core_loop/process_request/shape_xfixes.rs` (`CHANGE_SAVE_SET`)
- Modify: `crates/yserver-core/src/core_loop/process_request/window_destroy.rs:181`
- Modify: every `ClientState` literal: `save_set: HashSet::new()` becomes `save_set: Vec::new()`; the assertions in `tests/access_grabs.rs`, `tests/access_cursors.rs`, `tests/access_resources.rs` that call `.contains(&window)`
- Test: `crates/yserver-core/src/core_loop/process_request/tests/window.rs`

**Interfaces:**
- Produces, in `server.rs`:

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SaveSetEntry {
    pub window: ResourceId,
    /// Reparent to the root instead of the nearest surviving ancestor.
    pub to_root: bool,
    /// Map the window afterwards.
    pub map: bool,
}
// ClientState
pub save_set: Vec<SaveSetEntry>;
impl ClientState {
    /// Xorg `AlterSaveSetForClient` (`dix/dixutils.c:288`).
    pub fn insert_in_save_set(&mut self, entry: SaveSetEntry); // duplicate window: no change
    pub fn remove_from_save_set(&mut self, window: ResourceId);
}
```

Errors, in this order in both requests, as Xorg: `BadWindow(window)` when it does not exist; the existing MANAGE check; `BadMatch` when the requesting client owns the window; then `BadValue` with the offending value for mode, target and map (XFIXES). The core request's mode is already validated in `request_lengths.rs`; leave it there. XFIXES errors carry minor `CHANGE_SAVE_SET`, through `emit_x11_error_with_minor`.

| Decision | The one check that pins it |
|---|---|
| Core errors | `change_save_set_errors`, rows: missing window → `BadWindow`; own window → `BadMatch` |
| XFIXES errors | same test, rows: missing → `BadWindow`; own → `BadMatch`; missing with mode 2 → `BadWindow`; own with mode 2 → `BadMatch`; mode 2, target 2, map 2 → `BadValue(2)` |
| Order, options, duplicates | `save_set_keeps_order_and_first_options`: XFIXES insert W1 (Root, Unmap), core insert W2, core insert W1 again → `[{W1,true,false},{W2,false,true}]`; XFIXES delete W1 → `[{W2,..}]` |
| `destroyed` | same test: W2's owner destroys it → `[]` |

- [ ] **Step 1:** Write both tests, driving requests through the core dispatcher.
- [ ] **Step 2:** Run `cargo test -p yserver-core --lib save_set`. Expected: does not compile (`SaveSetEntry` missing).
- [ ] **Step 3:** Add the type and methods, change the field and its literals, and update both handlers and `window_destroy.rs`. Where an existing access test inserted a missing window or the client's own window and expected success, change its window to a foreign one, or its expectation to the error above. Remove the comment in `tests/access_grabs.rs` that says save-sets are not consumed at disconnect when Task 2 lands.
- [ ] **Step 4:** Run `cargo test -p yserver-core --lib`. Expected: 0 failed.
- [ ] **Step 5:** Commit: `fix(core): keep save-set order and options, and report ChangeSaveSet errors`.

### Task 2: Apply the save-set at disconnect

**Files:**
- Modify: `crates/yserver-core/src/core_loop/process_request/windows.rs`
- Modify: `crates/yserver-core/src/core_loop/process_request.rs` (re-export, if needed)
- Modify: `crates/yserver-core/src/core_loop/process_disconnect.rs`
- Modify: `crates/yserver-core/src/resources/tree.rs` (`check_reparent_window`)
- Modify: `crates/yserver-core/src/core_loop/process_request/tests/access_grabs.rs` (the comment)
- Test: `process_disconnect.rs`, module `tests`

**Interfaces:**
- Consumes: `SaveSetEntry`, `ClientState::save_set`.
- Produces, in `windows.rs`:

```rust
/// Xorg `ReparentWindow` (`dix/window.c:2502`) on a request that
/// `check_reparent_window` accepts.
pub(crate) fn reparent_window(
    state: &mut ServerState, backend: &mut dyn Backend, origin: Option<OriginContext>,
    client_id: ClientId, access_request: Option<RequestOpcodes>, request: ReparentWindowRequest,
);
/// Xorg `MapWindow` (`dix/window.c:2650`) on a window that exists.
pub(crate) fn map_window(
    state: &mut ServerState, backend: &mut dyn Backend, origin: Option<OriginContext>,
    client_id: ClientId, access_request: Option<RequestOpcodes>, window: ResourceId,
);
/// Xorg `HandleSaveSet` (`dix/window.c:2945`).
pub(crate) fn apply_save_set(
    state: &mut ServerState, backend: &mut dyn Backend, client_id: ClientId,
);
```

- `reparent_window` keeps the SHOW check that decides whether the window is mapped again. The MANAGE and ADD checks and the error replies stay in `handle_reparent_window`.
- `map_window` keeps the SHOW check, the already-mapped guard and the `MapRequest` redirection. `handle_map_window` keeps the lookup and `BadWindow`.
- The per-request `debug!` lines stay in the handlers, or lose the sequence number.
- `apply_save_set` takes the list out of the client, uses `origin = None`, and passes `None` as the request: this is not one. The two functions ask `state.check_resource` directly, which already takes an `Option`; `validate_resource_access` does not change. New coordinates: `x = abs(window).x - border_width - abs(parent).x`, the same for `y`, with `window_absolute_position`, which returns the inner origin. Cast to `i16` with truncation, as Xorg stores it; never a checked conversion. The ancestor walk stops at the root.
- Unmapping goes through the existing `unmap_window(.., from_configure = false)`.
- `check_reparent_window` (`resources/tree.rs:223`) also answers `BadMatch` for an `InputOutput` window under an `InputOnly` parent (`dix/dispatch.c:896`).
- Skip an entry whose window no longer exists or whose reparent `check_reparent_window` refuses.
- Call it in `process_disconnect_reporting` immediately before `destroy_owned_windows`. The client is still in `state.clients` there with `gone = true`, so its `SubstructureRedirect` on the root does not turn the map into a `MapRequest`, and it receives no events.

| Decision | The one check that pins it |
|---|---|
| Survives, same place, right events | `disconnect_returns_save_set_window_to_root`: frame at (100, 80) border 3, window inside at (5, 20) border 2 → after disconnect, parent is the root, x/y = (108, 103), viewable, frame gone; the owner receives UnmapNotify, ReparentNotify(root, 108, 103), MapNotify, in that order |
| `unmapped`, and Unmap option | `disconnect_save_set_map_option`, the departing client selects `SubstructureRedirect` on the root; rows: unmapped + Map → viewable; mapped + Unmap → unmapped, with UnmapNotify, ReparentNotify and no MapNotify |
| `nested`, Nearest against Root | `disconnect_save_set_target`, rows: window in client frame in client frame in a third client's window, Nearest → third client's window, which has a position and a border, x/y checked; Root → root |
| Parent not viewable | same test, row: the third client's window is unmapped and it selects `SubstructureRedirect` on it → it gets MapRequest; the saved window is unmapped in core and backend |
| Mapped window in a hidden frame | `disconnect_save_set_map_option`, row: frame unmapped, window mapped → viewable, UnmapNotify, ReparentNotify, MapNotify, VisibilityNotify |
| `InputOnly` parent | `reparent_into_input_only_is_bad_match`, in `tests/window.rs` |
| `order` | `disconnect_save_set_keeps_insertion_order`: insert A, then B → B above A among the root's children |
| Already outside the client's windows | same test as `unmapped`, row: unmapped child of the root + Map → viewable, no ReparentNotify |

- [ ] **Step 1:** Write the five tests.
- [ ] **Step 2:** Run `cargo test -p yserver-core --lib disconnect_`. Expected: the new tests fail because the window no longer exists or is still unmapped.
- [ ] **Step 3:** Extract `reparent_window` and `map_window`. Run `cargo test -p yserver-core --lib`. Expected: only the new tests fail.
- [ ] **Step 4:** Add `apply_save_set` and its call. Run the same command. Expected: 0 failed.
- [ ] **Step 5:** Mutations, each must fail a test: call `apply_save_set` after `destroy_owned_windows`; drop `border_width` from the coordinates; iterate in reverse; ignore `to_root`; ignore `map`; drop `abs(parent)` from the coordinates; pass `SERVER_OWNER` instead of the client to `map_window`.
- [ ] **Step 6:** Commit: `fix(core): apply a client's save-set when it disconnects`.

### Task 3: Full gate, real checks and status entry

**Files:**
- Modify: `docs/status.md` (one entry)

- [ ] **Step 1:** Project gate: nightly fmt; `cargo test --workspace --features xdmcp`; the `--ignored` lavapipe suite; `render_acceptance`; clippy, regular and workspace; FreeBSD clippy; `cargo build --bin yserver` alone. Expected: 0 failed, no warnings.
- [ ] **Step 2:** `saveset.py` against the headless release build. Expected: before and after the manager closes, the window is alive; after, its parent is the root.
- [ ] **Step 3:** xts5 headless, all groups, compared with the 2026-12-30 run. Expected: at least 17 more purposes pass (`XAddToSaveSet` 1–8, `XChangeSaveSet` 1, 2, 3, 5, `XRemoveFromSaveSet` 1–3, `XSetCloseDownMode` 2, 3) and none that passed now fails.
- [ ] **Step 4:** Headless with marco, and again with xfwm4: start two programs, minimize one, kill the manager with SIGKILL. Expected: both programs alive, both windows viewable children of the root at their previous screen position; a screenshot shows them painted; a restarted manager frames them again. marco is also the compositor, so this covers the redirect it leaves behind.
- [ ] **Step 5:** Commit the status entry: `docs(status): record the save-set fix`.
