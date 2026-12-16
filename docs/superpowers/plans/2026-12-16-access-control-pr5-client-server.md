# Access control PR 5, plan 3a: #418 follow-ups, client checks, remaining server sites

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- Close joske's four #418 follow-ups: XKB core-pointer selectors are checked on pointer 2, XKB fixed-size requests answer `BadLength` for a wrong length before anything else, the spec states the XI2 grab device-check order, and the duplicated XI2 existence block becomes one helper.
- Every request the spec's **Client.** paragraph names asks the new client hook about the client that owns its operand.
- `GrabServer`, `ListFonts`, `ListFontsWithInfo`, `GetFontPath` and `SetFontPath` ask the server hook.

**Architecture:**
- **Client hook.** `AccessPolicy` gains `client(ctx, client, target, mode)`, defaulting to allow, and `ServerState` gains `check_client`, built like `check_device`. `KillClient` and `SetCloseDownMode` call it directly. The four arbitrary-operand requests (`XISetClientPointer`, `XIGetClientPointer`, SYNC `SetPriority`, `GetPriority`) share one helper next to `validate_arbitrary_resource_if_present` that resolves the owner with the same resolver.
- **Server hook.** The five sites call the existing `check_server` at Xorg's placement.
- **XKB.** The shared handler's length table becomes exact for Xorg's `REQUEST_SIZE_MATCH` requests, with or without a policy. The device the check asks about comes from a new resolver instead of the constant 3.
- With no policy, the only client-visible change is the new XKB `BadLength` for wrong-length requests (user decision 2026-12-16, a pre-existing gap fix like #418's XI2 errors).

**Tech Stack:** Rust, `yserver-core`. Tests go in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` (as on master 071ecdd44): **Device.** bullets *XKB* (l.899–918) and *Grabs* (l.829–872); **Client.** (l.923–938); **Remaining server sites** (l.957–963); the no-policy paragraph after it (l.965–968).
- **Plan 2** (format, harness): `docs/superpowers/plans/2026-12-16-access-control-pr5-xkb.md`.
- **Survey:** `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr5/survey.md`, §"Plan 3" (Xorg lines; its yserver line numbers are older).
- **joske's #418 review** (2026-12-16) is the source of Task 0; the user chose option (a1) for the length rule.
- **Plan 3b** (later): X-Resource, RECORD, and the HLD access-control section with the design-with-hooks rule.

## Global Constraints

- **Plan 1a/1b/2 constraints hold unchanged:**
  - no-policy parity for every access addition (Task 0's length errors are the one stated exception);
  - a denial returns the policy's `DenyError` with the request's opcodes;
  - Xorg 21.1.24 citations; yserver rules are named as such, never attributed to Xorg;
  - reuse first;
  - signed commits with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By:`;
  - no new `YSERVER_*` env vars (the lavapipe gate's existing `YSERVER_ALLOW_SOFTWARE_VULKAN` stays).
- **Per-task gate:** `cargo +nightly fmt --all`; `cargo build --bin yserver` alone; `cargo clippy --all-targets -- -D warnings`; `cargo test -p yserver-core --lib` (lavapipe env); `tools/check-layout.sh`.
- **Last task's full gate:** workspace `--features xdmcp`, lavapipe `-- --ignored`, `render_acceptance -- --ignored`, workspace clippy with `xdmcp`, FreeBSD clippy, `just man`.
- **Test-size rule:** each decision gets the one check in its task's table; test lines (including test-only backend and harness edits) ≤ 3× the task's production lines; a reviewer adds a check only by naming a mutation no current check catches.
- **XKB exact lengths** (Xorg `REQUEST_SIZE_MATCH`; body bytes = `sz_xkb*Req` − 4):

  | Minor | Request | Body | Xorg |
  |---|---|---:|---|
  | 0 | UseExtension | 4 | `xkb/xkb.c:177` |
  | 3 | Bell | 24 | `:499` |
  | 4 | GetState | 4 | `:587` |
  | 5 | LatchLockState | 12 | `:632` |
  | 6 | GetControls | 4 | `:699` |
  | 7 | SetControls | 96 | `:778` |
  | 8 | GetMap | 24 | `:1469` |
  | 10 | GetCompatMap | 8 | `:2979` |
  | 12 | GetIndicatorState | 4 | `:3243` |
  | 13 | GetIndicatorMap | 8 | `:3360` |
  | 15 | GetNamedIndicator | 12 | `:3504` |
  | 16 | SetNamedIndicator | 28 | `:3725` |
  | 17 | GetNames | 8 | `:4101` |
  | 19 | GetGeometry | 8 | `:5182` |
  | 24 | GetDeviceInfo | 12 | `:6561` |

  | 21 | PerClientFlags, forwarded path | 24 | `:5805` |

  The local PerClientFlags path keeps its own exact test. The other minors keep the shared table's existing minimum: Xorg's `REQUEST_AT_LEAST_SIZE` for 1, 9, 11, 14, 18, 20; and 0 for ListComponents (22), GetKbdByName (23) and SetDeviceInfo (25), whose Xorg minimums (4, 8, 8 bytes) yserver does not enforce today and this plan does not add (existing tests send empty GetKbdByName bodies, `tests/access_notify_exemptions.rs:1041`).
- **XKB device** (Xorg `_XkbLookupAnyDevice`, `xkb/xkbUtils.c:82`, and `_XkbLookupLedDevice`, `:143`):
  - `XkbUseCorePtr` `0x0200` → pointer 2, on every minor that has a mode;
  - `XkbDfltXIId` `0x0400` → pointer 2 on GetNamedIndicator (15) and SetNamedIndicator (16) (`_XkbLookupLedDevice`), keyboard 3 on the keyboard minors (`_XkbLookupKeyboard`, `xkbUtils.c:99`); on SelectEvents, Bell, GetDeviceInfo and SetDeviceInfo Xorg leaves `0x0400` unmapped (`BadDevice`), and checking keyboard 3 there is a yserver rule;
  - the shared path reads the selector with a bounded read inside the `policies_installed()` guard; a body shorter than 2 bytes (possible on 22, 23, 25) checks keyboard 3;
  - `XkbUseCoreKbd` `0x0100`, XKB id 1 and concrete keyboard ids → keyboard 3 (yserver rule, unchanged: one XKB description);
  - on the local PerClientFlags path, a selector that names an existing device of the wrong class (`0x0200`, a concrete non-keyboard id) is checked on that device (2, or the id itself) **before** its `BadClass` error, because Xorg checks access in the lookup and the class after it; a nonexistent id keeps `BadDevice` with no check.
- **Client hook:** `fn client(&self, ctx: &AccessContext<'_>, client: ClientId, target: ClientId, mode: AccessMode) -> Decision`, default `Allow`. `check_client` returns `Allow` with no policies or for a `SERVER_OWNER` actor. A `SERVER_OWNER` target is never asked (the caller skips it). Modes and placements are the spec's **Client.** paragraph: resource check first, then the client hook.
- **Server sites** (`check_server`, existing): `GrabServer` `GRAB` (`os/connection.c:872`), `ListFonts`/`ListFontsWithInfo` `GET_ATTR` (`dix/dixfonts.c:811,1064`), `GetFontPath` `GET_ATTR` (`:1776`), `SetFontPath` `MANAGE` (`:1687`).

## Review Focus

1. A teardown or state change before a denied client check: a `KillClient` victim disconnected or a zombie's resources freed; a close-down mode stored; a grab owner set; a font path changed.
2. The wrong client asked: the requester instead of the operand's owner on `KillClient` and the four arbitrary operands; a zombie owner skipped; `None` (0) or `AllTemporary` asking a hook; a `SERVER_OWNER` operand asking the client hook.
3. A new XKB `BadLength` on a correct length: every minor's exact body from the table must still succeed, minors not in the table must keep accepting longer bodies, and an empty GetKbdByName must not panic on the selector read.
4. The XKB device for a selector other than the four named: XKB id 1 and a slave keyboard still ask 3; `0x0400` outside 15/16 still asks 3.
5. A server-site check that runs only on the first call: the owner's second `GrabServer` must ask again.

---


### Task 0: #418 follow-ups

**Files:**
- Modify `core_loop/process_request/xkb.rs`: the length table and its comment in `handle_xkb_request` (`:105-128`, the `match` at `:108-117`); the shared check's device (`:142-155`); `handle_per_client_flags`'s selector handling and check order (`:505-546`).
- Modify `core_loop/process_request/xi/dispatch/grabs.rs`: the two existence blocks (`:138-158` active, `:1015-1035` passive).
- Modify `tests/access_device_xkb.rs`: every body to its exact length from the table (the `uninitialized` row's GetState body becomes 4 bytes so it still tests `BadAccess`); selector rows; length rows.
- Spec: *XKB* and *Grabs* bullets (Step 3).

**Interfaces:**
- Produces `fn xkb_access_device(minor: u8, selector: u16) -> u16` in `xkb.rs`: the **XKB device** rule (shared path).
- Produces `fn xi2_grab_operand_error(state: &ServerState, kind: ResourceKind, id: ResourceId) -> Option<u8>` in `grabs.rs`: `BadWindow` for a missing window, `BadCursor` for a nonzero missing cursor, else `None`. Both handlers call it; the error emission and each handler's operand order stay at the call sites.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Exact lengths | through `device_rows` (no-policy, allow-all, denied runs), with zero expected device calls and `expected_wire_error = BadLength(0)`: one row per table minor (forwarded 21 included) from an initialized client with body = exact + 4; plus GetState with a 0-byte body (short) and GetState with 8 bytes from an **uninitialized** client (`BadLength`, not `BadAccess`). One of the rows asserts the whole frame (code 16, value 0, minor, XKB major) in an `expected_denial` callback. A SetMap (9) row with a body longer than its 32-byte minimum keeps its non-`BadLength` outcome. | a minor missing from the table (5 and 7 included: their inner guards answer `BadLength` only without a policy, so the denied run catches the omission); `>` instead of `!=`; exact check applied to an `AT_LEAST` minor; check only with a policy; length check after BadAccess or after the device check |
| Pointer selectors | allow-all calls: SelectEvents, Bell, GetDeviceInfo and SetDeviceInfo with `0x0200` → `Device(2, mode)`; GetState with `0x0200` → `Device(2, GET_ATTR)`; the existing SetNamedIndicator (16) row changed to `0x0400` → `Device(2, SET_ATTR)` and the existing "NamedIndicator default XI id" row (15, `access_device_xkb.rs:128`) flipped from 3 to `Device(2, READ)`; GetState with `0x0400` → `Device(3, GET_ATTR)`; the existing GetDeviceInfo (24) mode row changed to `0x0400` → `Device(3, GET_ATTR)` (yserver's fallback on an any-device minor), next to its new `0x0200` row; an empty-body GetKbdByName (23) → `Device(3, GET_ATTR \| MANAGE)`, no panic. Plan 2's XKB id 1 and slave keyboard rows stay at 3. | `0x0200` kept at 3; `0x0400` mapped to 2 outside 15/16 or only on 15; an unbounded selector read |
| PerClientFlags class order | local path (recording switch on): `0x0200` → allow-all `Device(2, GET_ATTR \| SET_ATTR)` then the existing `BadClass`-reason error; the XTEST pointer id (`DEVICEID_XTEST_POINTER`) → `Device(that id, …)` then `BadClass`; denied → the policy error in both. A nonexistent id (200) keeps `BadDevice` with zero calls. These replace plan 2's "PCF selector" row. | check after the class error; check on a nonexistent id; a non-keyboard id checked as 3 |
| Existence helper | the #418 rows pass unchanged | (refactor: no new check) |

- [ ] **Step 1 (RED):** resize bodies, add the rows; see the length rows answer a reply today and the selector rows ask 3. Budget: production ≈ 40–60 lines; tests ≤ 3×.
- [ ] **Step 2:** implement. The length table's comment names `REQUEST_SIZE_MATCH` and `REQUEST_AT_LEAST_SIZE` per group with the Xorg lines, says that 22, 23 and 25 keep 0, and replaces the inaccurate "REQUEST_AT_LEAST_SIZE, for the handlers ported so far". The inner exact checks in `check_latch_lock_state` (`xkb_layout.rs:612`) and `set_controls` (`xkb_controls.rs:80`) stay as the functions' own guards. The selector-mapping comment names each yserver rule as one.
- [ ] **Step 3:** spec edits.
  - *XKB* bullet: replace the selector sentences ("every selector … checks keyboard 3 … the local LED reads check keyboard 3") with the **XKB device** rule above, naming which mappings are Xorg's and which are yserver's. Nested mode asks about the same resolved device. Replace the length sentence ("In the shared XKB handler only the minimum-length …") with: "Each XKB request's length is checked first: an exact length for Xorg's `REQUEST_SIZE_MATCH` requests, with or without a policy, and the existing minimum for the others (none for ListComponents, GetKbdByName and SetDeviceInfo, a yserver gap left as is). Then initialization, then the device. On the local `PerClientFlags` path a missing device answers `BadDevice` before the check and a device of the wrong class answers `BadClass` after it."
  - The no-policy paragraph after **Remaining server sites**: add "XKB's exact-length `BadLength` is the exception: it applies with no policy, as a protocol fix."
  - *Grabs* bullet, after the `XIPassiveGrabDevice` resource-order sentence: "With a policy installed, the XI2 grab device check comes after the window and cursor checks and their `BadWindow`/`BadCursor`; Xorg checks a concrete device in its lookup, first (`Xi/xigrabdev.c:81`, `Xi/xipassivegrab.c:107`). This follows the single-check rule above; the plan 2 rows pin the order."
- [ ] **Step 4:** GREEN, per-task gate. Commit `fix(xkb): exact request lengths and core-pointer selectors on pointer 2, as Xorg`.

### Task 1: client hook, `KillClient`, `SetCloseDownMode`, runner support

**Files:**
- Modify `access.rs`: the `client` hook.
- Modify `server.rs`: `check_client`, next to `check_device` (`:1893`).
- Modify `core_loop/process_request/misc.rs`: `handle_kill_client` (`:530`), `handle_set_close_down_mode` (`:495`).
- Modify `tests/extensions.rs`: `ExtensionHook::Client`; `RecordingExtensionPolicy::client` records the target in the existing `owner` field (no new field, so the 13 `RecordedExtensionCheck` literals stay as they are).
- Modify `tests/mod.rs`: `read_all_or_buffered` (`:272`) drains a removed client's stream without panicking (a killed victim is gone from `state.clients`); register `mod access_client_server;`.
- Modify `tests/access_device.rs` (plan 1a's runner; no second runner):
  - `DenialScript` gains the hook it matches (default `Device`), and the call projection maps `Client` to the target id (from `owner`) and `Server` to 0. `u16::MAX` stays the "no call" marker;
  - the run records the client ids of `RequestOutcome::Disconnect` results (a `Vec<ClientId>` in the effects string; `RequestOutcome` itself is not `Eq` and `PendingXiConfig` is consumed), so a self-kill is visible;
  - `effects()` also captures the connected client ids, `zombie_clients`, `close_down_modes` and `server_grab_owner` (sorted);
  - one `pub(super)` constructor for a row whose request carries a header data byte, so sibling files can send `SetCloseDownMode` modes.
- Create `tests/access_client_server.rs`, shared with Tasks 2–3.
- Modify `tests/access_resources.rs`: one assertion in `server_owner_is_never_checked` (`:600`): `check_client` with `SERVER_OWNER` as the actor records no call.

**Interfaces:**
- Produces `AccessPolicy::client(&self, ctx: &AccessContext<'_>, client: ClientId, target: ClientId, mode: AccessMode) -> Decision`.
- Produces `ServerState::check_client(&self, client: ClientId, target: ClientId, mode: AccessMode, request: Option<RequestOpcodes>) -> Decision` (`pub(crate)`).
- Produces the runner extension above and `tests/access_client_server.rs`, used by Tasks 2 and 3.

Placement:
- **`KillClient`** (Xorg `dix/dispatch.c:3353`, `dixLookupClient` `dix/dixutils.c:270,274`): after the existing `resource_owner` `BadValue` and the existing resource `GET_ATTR` check, and before the zombie, self and live branches: for an owner ≠ `SERVER_OWNER` (live, zombie or the requester itself) `check_client(client, owner, DESTROY)`. A denial emits the policy error with major 113 and nothing is torn down. The `SERVER_OWNER` no-op and `AllTemporary` (0) ask nothing.
- **`SetCloseDownMode`** (Xorg `dix/dispatch.c:3430`): `check_client(client, client, MANAGE)` before the mode `BadValue` and before the store, as Xorg orders it. A denial leaves `close_down_modes` unchanged.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| KillClient target | rows, each with an `expected_denial` callback that asserts `Resource(GET_ATTR)` before `Client` in the allow-all raw trace (the `bell_order` pattern, `access_device_xkb.rs:76`): a live foreign victim, a zombie's retained pixmap (created with `CreatePixmap`, so a premature teardown shows a `FreePixmap` backend call in `effects()`), and the requester's own resource. Allow-all: `Client(owner, DESTROY)`; denied: the policy error, and `effects()` / outcomes show the victim still connected, the zombie and its pixmap present, and no `Disconnect` for the requester. A root (`SERVER_OWNER`) row: raw trace `Resource` only. An `AllTemporary` row whose setup seeds a `RetainTemporary` zombie: zero client calls, zombie destroyed in all three runs. | the requester asked instead of the owner; zombie skipped; teardown before the check; client check before the resource check; a check inside the `AllTemporary` loop; `SERVER_OWNER` asking |
| SetCloseDownMode | mode 1: allow-all `Client(self, MANAGE)`; denied: policy error, `close_down_modes` unchanged. Mode 3 under a denying policy: the policy error, not `BadValue`. | mode stored before the check; check after the `BadValue` |
| Server actor | the `server_owner_is_never_checked` assertion | `check_client` without the `SERVER_OWNER` early return |

- [ ] **Step 1 (RED):** hook, runner extension, rows; see no `Client` calls. Budget: production ≈ 40–60 lines; tests, harness edits included, ≤ 3×.
- [ ] **Step 2:** implement. Spec **Client.** paragraph: after "`SetCloseDownMode` asks `MANAGE` on the requesting client itself (`dix/dispatch.c:3430`)" add ", before its mode `BadValue`, as Xorg does".
- [ ] **Step 3:** GREEN, per-task gate. Commit `feat(access): client hook for KillClient and SetCloseDownMode`.

### Task 2: arbitrary-operand client checks (XI client pointer, SYNC priority)

**Files:**
- Modify `core_loop/process_request.rs`: one helper next to `validate_arbitrary_resource_if_present` (`:1460`).
- Modify `xi/dispatch/devices.rs` (`handle_xi_set_client_pointer` `:65`, `handle_xi_get_client_pointer` `:92`) and `sync_ext.rs` (`SET_PRIORITY` `:843`, `GET_PRIORITY` `:850`; extend the local `check_arbitrary_resource!` macro at `:132` or add a sibling, so each arm stays one line).
- Rows in `tests/access_client_server.rs`.

**Interfaces:**
- Consumes `check_client` and the runner extension (Task 1).
- Produces `pub(super) fn validate_arbitrary_client_if_present(state: &ServerState, client: ClientId, id: ResourceId, mode: AccessMode, request: RequestOpcodes) -> Result<(), (u8, u32)>`: no policy or `id == 0` → `Ok`; resolve the kind with `arbitrary_resource_kind_for_access` and the owner with `access_resource_owner`; unresolved or `SERVER_OWNER` owner → `Ok`; else `check_client(client, owner, mode)`, a denial as `(code, value)`. Each site calls it right after its existing resource check, through `return_on_access_denial!` (the emitter both files already use).

Modes: `XISetClientPointer` `MANAGE`, `XIGetClientPointer` `GET_ATTR` (Xorg `Xi/xisetclientpointer.c:86`, `Xi/xigetclientpointer.c:71`); SYNC `SetPriority` `SET_ATTR`, `GetPriority` `GET_ATTR` (`Xext/sync.c:1383,1418`). The policy's full error, where Xorg turns XI denials into `BadWindow`, is the spec's yserver rule.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Owner and mode per site | for each of the four requests, a foreign client's window (on `XISetClientPointer`, a retained pixmap of a zombie client instead, so an owner filter on live clients fails): an `expected_denial` callback asserts that the allow-all trace's `Resource` and `Client` calls, in order, are `Resource` (today's mode) then `Client(owner, mode)` (the extension `Dispatch` call precedes both and is not part of the assertion); denied → the policy error, and `GetClientPointer`/`GetPriority` send no reply. One SYNC counter of the foreign client on `GetPriority` resolves its owner too. | the requester asked; `SET_ATTR`/`GET_ATTR` swapped; a core-only resolver; retained owners skipped; client check before the resource check |
| Nothing asked | `None` (0) on all four, an unresolved XID, and a root-window operand: no `Client` call, bytes unchanged | `None`, unresolved or `SERVER_OWNER` asking |
| Resource denial stops | the existing XI and SYNC resource-denial rows (`tests/access_input.rs:820`, `tests/access_sync.rs:451`) also assert zero `Client` calls (Xorg returns from the failed lookup first, `dix/dixutils.c:270`) | the client hook called after a denied resource check |

- [ ] **Step 1 (RED)**, budget: production ≈ 35–55 lines; tests ≤ 3×.
- [ ] **Step 2:** implement.
- [ ] **Step 3:** GREEN, per-task gate. Commit `feat(access): client checks on the XI client pointer and SYNC priority operands`.

### Task 3: remaining server sites, docs, full gate

**Files:**
- Modify `core_loop/process_request/misc.rs` (`handle_grab_server` `:294`) and `fonts.rs` (`handle_get_font_path` `:23`, `handle_set_font_path` `:68`, `handle_list_fonts` `:133`, `handle_list_fonts_with_info` `:169`).
- Modify `backend/recording.rs` (test-only): record `set_font_path`, `font_path`, `list_fonts_proxy` and `list_fonts_with_info_proxy` calls (`record(&self, …)` at `:1051` works from `font_path(&self)`), so a denied row shows the backend was not reached.
- Rows in `tests/access_client_server.rs`; the runner's hook match covers `Server`.
- `docs/status.md`: a plan 3a entry at the top, in the style of the plan 2 entry.

**Interfaces:** consumes `check_server` (existing) and the runner extension. Opcodes: `GrabServer` 36, `ListFonts` 49, `ListFontsWithInfo` 50, `SetFontPath` 51, `GetFontPath` 52, minor 0.

Placement:
- **`GrabServer`**: before setting `server_grab_owner`, on every call including the owner's re-grab (Xorg `OnlyListenToOneClient`, `os/connection.c:872`, runs per request). A denial leaves the owner unchanged.
- **`ListFonts`, `ListFontsWithInfo`**: inside the parsed-request branch, before the backend proxy call. This follows yserver's existing framing; Xorg also caps the pattern length before its hook (`dix/dixfonts.c:808`), which yserver's framing does not do and this plan does not add.
- **`GetFontPath`**: before `backend.font_path()`.
- **`SetFontPath`**: after the string framing and its `BadLength`s, before `backend.set_font_path`.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Five sites | one row per opcode: allow-all `Server(mode)` with the request's opcodes and bytes equal to no-policy; denied: the policy error and no recorded font call. `GrabServer` rows: a fresh grab (denied: `server_grab_owner` stays `None`); and a re-grab whose setup makes the client the owner without a policy, expecting `Server(GRAB)` for the re-grab. A `SetFontPath` body `[1, 0, 0, 0, 4, b'a', b'b', b'c']` (one path whose length byte claims 4 bytes but carries 3; the dispatcher's `AtLeast(2)` admits it, `request_lengths.rs:76`) under a denying policy answers the handler's `BadLength` with zero calls. | backend reached before the check; only the first grab checked; check before or inside the framing loop; wrong mode |

- [ ] **Step 1 (RED)**, budget: production ≈ 30–45 lines; tests ≤ 3×.
- [ ] **Step 2:** implement; `docs/status.md`.
- [ ] **Step 3:** GREEN, per-task gate and the **full gate**. Commit `feat(access): server checks on GrabServer and the font requests`.
