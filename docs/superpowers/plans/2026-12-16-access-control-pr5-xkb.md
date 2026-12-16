# Access control PR 5, plan 2: XKB device checks and XI2 grab existence errors

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- Every XKB request that names a device asks the device hook once, on master keyboard 3, with Xorg's mode.
- `XIGrabDevice` and `XIPassiveGrabDevice` answer `BadWindow`/`BadCursor` for a nonexistent grab window or cursor, as Xorg does.

**Architecture:**
- **XKB.** One check sits in `handle_xkb_request`, after the existing BadLength and BadAccess (no UseExtension) tests and before the first effect, reply or forward. Its mode comes from a per-minor table. The local `PerClientFlags` path has its own check, after its selector validation. Both use plan 1b's `check_device_access`.
- **XI2 grabs.** Existence errors join the existing window/cursor resource-check step of the two handlers, in Xorg's order for each request. With no policy, the XKB checks do nothing; the existence errors are a protocol fix that applies with or without one.

**Tech Stack:** Rust, `yserver-core`. Tests go in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` (as on master f0895fe5b), **Device.** bullet *XKB* (l.897–912) and *Grabs* (l.829–870).
- **Plan 1b** (format, harness, helper): `docs/superpowers/plans/2026-12-14-access-control-pr5-device-b.md`.
- **Survey:** `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr5/survey.md`, §"Plan 2 — XKB device checks" (Xorg lines; its yserver line numbers are older).
- **Test-size rule:** `/home/ariel_santangelo/Projects/claude-scratch/access-control/test-size-rule.md`.
- **The XI2 existence fix** is the pre-existing gap the user moved into this PR on 2026-12-16, as announced to joske on #416.

## Global Constraints

- **Plan 1a/1b constraints hold unchanged:**
  - no-policy parity for every access addition;
  - denial returns the policy's `DenyError` with the request's opcodes;
  - Xorg 21.1.24 citations;
  - reuse first;
  - signed commits with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By:`;
  - no `YSERVER_*` env vars.
- **Per-task gate:**
  - `cargo +nightly fmt --all`;
  - `cargo build --bin yserver` alone;
  - `cargo clippy --all-targets -- -D warnings`;
  - `cargo test -p yserver-core --lib`.
- **Last task's full gate:** plan 1b's: workspace `--features xdmcp`, lavapipe `-- --ignored`, `render_acceptance -- --ignored`, FreeBSD clippy, `just man`.
- **XKB device.** Every XKB device operand checks master keyboard 3 (`crate::xinput::DEVICEID_MASTER_KEYBOARD`), whatever the selector:
  - `XkbUseCoreKbd` `0x0100`, `XkbUseCorePtr` `0x0200` and `XkbDfltXIId` `0x0400`;
  - XKB id 1;
  - concrete ids, slaves included;
  - LED requests too.
  XKB id 1 is never XI's `XIAllMasterDevices`. Nested mode uses the same device and the same placement, before the forward (spec: proxy admission rule).
- **XKB modes,** by minor (Xorg `xkb/xkb.c`, the `CHK_*_DEVICE` lines):

  | Minor | Request | Mode | Xorg |
  |---|---|---|---|
  | 1 | SelectEvents | `USE` | :231 |
  | 3 | Bell | `BELL` | :504 |
  | 4 | GetState | `GET_ATTR` | :592 |
  | 5 | LatchLockState | `SET_ATTR` | :637 |
  | 6 | GetControls | `GET_ATTR` | :704 |
  | 7 | SetControls | `MANAGE` | :783 |
  | 8 | GetMap | `GET_ATTR` | :1474 |
  | 9 | SetMap | `MANAGE` | :2795 |
  | 10 | GetCompatMap | `GET_ATTR` | :2984 |
  | 11 | SetCompatMap | `MANAGE` | :3183 |
  | 12 | GetIndicatorState | `READ` | :3248 |
  | 13 | GetIndicatorMap | `GET_ATTR` | :3365 |
  | 14 | SetIndicatorMap | `SET_ATTR` | :3442 |
  | 15 | GetNamedIndicator | `READ` | :3509 |
  | 16 | SetNamedIndicator | `SET_ATTR` | :3730 |
  | 17 | GetNames | `GET_ATTR` | :4106 |
  | 18 | SetNames | `MANAGE` | :4541 |
  | 19 | GetGeometry | `GET_ATTR` | :5187 |
  | 20 | SetGeometry | `MANAGE` | :5770 |
  | 21 | PerClientFlags | `GET_ATTR \| SET_ATTR` | :5810 |
  | 22 | ListComponents | `GET_ATTR` | :5950 |
  | 23 | GetKbdByName | `GET_ATTR \| MANAGE`, also query-only | :6026 |
  | 24 | GetDeviceInfo | `GET_ATTR` | :6568 |
  | 25 | SetDeviceInfo | `MANAGE` | :6981 |

  Minor 0 (UseExtension) and minor 2 (undefined) ask nothing. Minors above 25 keep their existing BadRequest.
- **Where the XKB check goes:**
  - **Shared path:** in `handle_xkb_request` (`core_loop/process_request/xkb.rs:31`), right after the `xkb_initialized` BadAccess test (`:87-99`). That puts it:
    - before the Bell window `GET_ATTR` check (`:100`; Xorg asks `BELL` at `:504`, before `dixLookupWindow`);
    - before `select_events`, `set_controls`, `xkb_set`, the LatchLockState validation and apply, `xkb_get_kbd_by_name` and `xkb_proxy`.
    Xorg's `REQUEST_SIZE` and `_XkbClientInitialized` tests precede `CHK_*` in every handler, so the existing minimum-length BadLength (`:66-86`) and the BadAccess stay ahead of the hook. The exact-length tests that run later, inside `check_latch_lock_state` (`xkb_layout.rs:612`) and `set_controls` (`xkb_controls.rs:80`), stay where they are: under a denying policy an oversized LatchLockState or SetControls body gets the denial, where Xorg's `REQUEST_SIZE_MATCH` would answer BadLength first. This is a yserver rule, recorded in the spec's *XKB* bullet in Task 2.
  - **Empty-policy path:** both sites test `state.policies_installed()` before looking up the mode or building the call, so nothing new runs without a policy.
  - **Local `PerClientFlags` path:** in `handle_per_client_flags` (`:382`), between the `device_error_reason` selector error (ends `:479`) and the `change` mask BadValue (`:480`), so before every value and mask check (Xorg: `CHK_KBD_DEVICE` at `:5810`, before `CHK_MASK_LEGAL`). The XKB `BadDevice`/`BadClass` that path already answers keeps precedence over a denial.
- **No secondary checks** on slaves, and no checks on internal XKB paths (spec).
- **XI2 grab existence errors** use the core pattern (`grabs.rs:836-885`): `state.resources.window(id).is_none()` → `BadWindow`, and a cursor ≠ 0 with `!state.resources.cursor_exists(id)` → `BadCursor`. The error value is the XID. The error carries the request's minor (51 or 54) and `XI2_MAJOR_OPCODE`, via `emit_x11_error_with_minor`.
  - **`XIGrabDevice`** (`xi/dispatch/grabs.rs:61`): window, then cursor (Xorg `dix/events.c:5256,5272`). Each existence test sits just before that resource's existing policy check in the loop at `:130-152`. The device check and the grab status stay after both.
  - **`XIPassiveGrabDevice`** (`:872`): cursor, then window (Xorg `Xi/xipassivegrab.c:174,184`). The loop at `:950-976` is reordered so the cursor's existence and `USE` come before the window's existence and `SET_ATTR`. This applies to every grab type, Enter/FocusIn/TouchBegin included, because Xorg checks before dispatching on the type. The device role check before it and the device check after it keep their places.
  - The XI dispatcher already answers BadLength for passive bodies under 28 bytes (`xi/mod.rs:607`), so the handler's short-body fallback is unreachable from the wire and stays as is.

## Review Focus

1. An XKB effect before the check:
   - a SelectEvents interest stored;
   - SetControls repeat changed;
   - a LatchLockState group or mods change;
   - a GetKbdByName keymap load with its `MappingNotify`/`NewKeyboardNotify`;
   - a nested forward (`XkbProxy` call) on denial.
2. The raw selector checked instead of keyboard 3:
   - XKB id 1 checked as device 1;
   - a slave keyboard checked as itself;
   - `XkbDfltXIId` on GetNamedIndicator checked as the pointer.
3. The check moved ahead of BadAccess (no UseExtension) or ahead of the local PerClientFlags selector error: zero device calls there.
4. An existence error that changes no-policy behaviour beyond the two XIDs: a valid window with cursor `None` must still succeed in both XI2 grabs.
5. A passive XI2 grab with a valid cursor `None` and a valid window on a no-op grab type (FocusIn = 3) must still succeed with no error.

---

### Task 1: XKB device checks

**Files:**
- Modify `core_loop/process_request/xkb.rs`: `handle_xkb_request` and `handle_per_client_flags`.
- Modify `backend/recording.rs` (test-only module; its lines count against the test budget):
  - a recorded call for `xkb_set` and for `xkb_get_kbd_by_name`, so a denied row shows they were not reached;
  - a locked-group field with `set_locked_group`/`current_group` overrides (today both inherit the no-op defaults, `trait_def.rs:764-768`), so a group lock is visible;
  - a `with_per_client_flags_in_core()` switch, returned by `xkb_per_client_flags_in_core`, so a fixture can reach the local path. Default stays `false`.
- Modify `tests/access_device.rs`: `effects()` also captures `state.xkb_interests` and `state.xkb_clients` (sorted), the keyboard/repeat control state `set_controls` writes, and the recording backend's `xkb_mods` and locked group.
- Create `tests/access_device_xkb.rs`, registered in `tests/mod.rs`, using plan 1b's `row`/`device_rows`.

**Interfaces:**
- Consumes `check_device_access(state, (client, seq, RequestOpcodes), device_id: u16, mode: AccessMode) -> io::Result<Option<RequestOutcome>>`, at `xi/dispatch/grabs.rs:1254`, reached as `super::xi::check_device_access`.
- Produces `fn xkb_device_access_mode(minor: u8) -> Option<AccessMode>` in `xkb.rs`. It is the table above; `None` for 0, 2 and anything else.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Mode per minor | a table-driven row per minor 1, 3–25, selector `0x0100` unless noted. The setup does UseExtension and, where the handler needs it, the backend result (`xkb_set_outcome`, `kbd_by_name_result`, `xkb_info_result`). Each row expects exactly `Device(3, mode)`; denied rows expect the policy error and unchanged `effects()`. Rows whose handler has an effect carry a body that changes state: SelectEvents with nonzero `affectWhich`/`selectAll`; a 96-byte SetControls that changes repeat from the defaults; a LatchLockState that sets both a group lock and a modifier lock; GetKbdByName twice with a scripted `kbd_by_name_result = Some((reply, Some(notify)))` (the recording backend ignores the body): query-only (`load = 0`) and loading (`load = 1`), both expecting `GET_ATTR \| MANAGE`; Bell with selector `0x0200` and `ROOT_WINDOW`. | any one minor's mode changed (e.g. GetKbdByName query-only asking `GET_ATTR`, GetIndicatorState asking `GET_ATTR` instead of `READ`); check after `select_events`/`set_controls`/`xkb_set`/latch apply/`xkb_get_kbd_by_name`/`xkb_proxy`, including a late check only when `load != 0`; Bell's `0x0200` mapped to pointer 2 |
| Device is 3 | selector variants on GetState: XKB id 1 and a slave keyboard id; `0x0400` on GetNamedIndicator. All expect `Device(3, …)`. | checking the wire selector |
| Precedence | (a) a client without UseExtension, denying policy: `BadAccess`, zero device calls. (b) an initialized client, LatchLockState shorter than its 12-byte minimum, denying policy: `BadLength`, zero calls. (c) the local PerClientFlags path (recording switch on): selector `0x0200` gives its existing `BadClass`-reason error with zero calls; a slave keyboard with a state-changing `change`/`value` gives `Device(3, GET_ATTR \| SET_ATTR)`, and on denial the per-client flags are unchanged; an illegal `change` bit (`0x20`) under a denying policy gives the policy error with that call, not BadValue. (d) Bell's allow-all trace has `Device(3, BELL)` before the window `Resource` `GET_ATTR` call. | check before BadAccess or the minimum-length gate; check before the selector error; check after the PerClientFlags mask checks or its flag write; check after the Bell window check |
| Nothing asked | UseExtension, and minor 2 from a client that did UseExtension: zero device calls | a check on every minor |

- [ ] **Step 1 (RED):** the harness changes and the rows; run them and see them fail on the missing `Device` calls. Budget: production ≈ 50–70 lines in `xkb.rs` (the doc-commented mode table and two guarded call sites). New test lines, including the recording-backend and `effects()` edits, ≤ 3× that.
- [ ] **Step 2:** implement. Cite the `xkb/xkb.c` line of each mode in the table's doc comment, and `xkb/xkb.c:504` before `dixLookupWindow` at the Bell placement.
- [ ] **Step 3:** GREEN, then the per-task gate. Commit `feat(access): XKB device checks on master keyboard 3 with Xorg's modes`.

### Task 2: XI2 grab existence errors, docs, full gate

**Files:**
- Modify `core_loop/process_request/xi/dispatch/grabs.rs`: `handle_xi_grab_device` and `handle_xi_passive_grab_device`.
- Add rows to `tests/access_device_grabs.rs`. Rows with no device expectation (`device = u16::MAX`) also run with every device call denied, so they cover precedence over the device hook too; no separate plain tests.
- Existing tests that the new errors or the new order break:
  - `tests/access_input.rs:36,479`: `R_XI2_PGRAB` expects window before cursor; split its expectation to cursor `USE` then window `SET_ATTR`. That table already checks the allow-all order and the denial at each resource, so it is the passive order check.
  - Fixtures that send grabs on XIDs never created: `tests/xi2_grabs.rs:13` (window and cursor), `:818`; `tests/xi2_allow.rs:9`, `:212`; `tests/xi2.rs:1021`, and the big-endian passive ungrab test `tests/xi2.rs:1066` (both byte-order runs grab on `0x0010_0062`). Create the resources, or use `ROOT_WINDOW` where the window's identity does not matter.
- Spec *Grabs*: the sentence "Existing resource checks keep their order." becomes "Existing resource checks keep their order, except `XIPassiveGrabDevice`, which asks the cursor's `USE` before the window's `SET_ATTR`, as Xorg does (`Xi/xipassivegrab.c:174,184`)."
- `docs/status.md`: a plan 2 entry at the top, in the style of the plan 1b entry. It covers the XKB checks, the selector rule, PerClientFlags, the nested admission rule, and the two existence errors with their Xorg order.

**Interfaces:** none new.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| `XIGrabDevice` existence | a row with both window and cursor nonexistent gives `BadWindow(window)`; a valid window with a nonexistent cursor gives `BadCursor(cursor)`. Each row asserts the whole error frame (type 0, code, value, minor 51, `XI2_MAJOR_OPCODE`) through `xi2.rs:138`'s `assert_xi_error` (made `pub(super)`) in an `expected_denial` callback, and that `effects()` equals the run's pre-request baseline, so a grab stored before the error fails. | cursor tested before window; a wrong minor; a grab stored before the error; existence skipped without a policy; device check moved ahead of the resource step |
| `XIPassiveGrabDevice` existence | both nonexistent gives `BadCursor(cursor)`, minor 54; a valid cursor with a nonexistent window gives `BadWindow`; the same `BadWindow` row with grab type 2 (Enter, `detail = 0`, since Xorg rejects a nonzero Enter detail at `Xi/xipassivegrab.c:125` before any lookup). Same frame and effects assertions. The order under a policy is the `R_XI2_PGRAB` edit above. The existing no-op grab-type table (`access_device_grabs.rs:439`) gains a FocusIn (3) row with a valid window and cursor `None` that asserts a success reply. | window before cursor; errors only on grab types 0/1; existence after the device check; an error (e.g. `BadCursor(0)`) on a valid no-op grab |

- [ ] **Step 1 (RED):** the rows and the `R_XI2_PGRAB` edit; see the rows answer success today. Budget: production ≈ 25–40 lines; tests, fixture repairs included, ≤ 3× that.
- [ ] **Step 2:** implement as above. Edit the spec: the *Grabs* sentence above, and in the *XKB* bullet one sentence for the length rule in Global Constraints: "In the shared XKB handler only the minimum-length and initialization errors precede the check; the exact-length tests of `LatchLockState` and `SetControls` follow it, a yserver rule. The local `PerClientFlags` path keeps its length, initialization and selector errors first." Then `docs/status.md`.
- [ ] **Step 3:** GREEN, then the per-task gate and the **full gate** (lavapipe through the CI configuration, `.github/workflows/ci.yml:161`). Commit `fix(xi): XIGrabDevice and XIPassiveGrabDevice answer BadWindow/BadCursor in Xorg's order`.
