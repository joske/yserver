# Access control PR 5, plan 1a: device checks for core and XI requests (no grabs)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The device hook exists and is asked, with Xorg's mode, by every core, XI1, XI2 and XTEST request that reads, changes, selects, focuses or warps an input device, except grabs, barriers and hierarchy (plan 1b).

**Architecture:** `AccessPolicy` gains `device`; `ServerState::check_device` mirrors `check_resource` (no policy → `Allow` without a call; `SERVER_OWNER` → `Allow`). Each handler asks it for the **effective device** (spec **Device.** first bullet) after its existing validation and before any read, mutation, backend call or reply; a denial is the policy's `DenyError` except at the sites the spec's denial table names. With no policy installed nothing new runs: no lookup, scan, allocation or redaction.

**Tech Stack:** Rust, `yserver-core`; tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` at `a034ffc4`: §"The interface" (modes = the subset of XLibre's `Dix*Access` the sites use), the denial table (l.316–336), **Device.** (l.749 onward) except *Grabs*, *Removing grabs*, *Hierarchy*, *XKB*. Survey: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr5/survey.md` §Plan 1 (per-request Xorg/XLibre sites, yserver file:line). Test-size rule: `/home/ariel_santangelo/Projects/claude-scratch/access-control/test-size-rule.md`.

## Global Constraints

- **Effective device.** Core requests check the master they act on: pointer `2` (`DEVICEID_MASTER_POINTER`), keyboard `3` (`DEVICEID_MASTER_KEYBOARD`). A request that ignores its wire id checks the master it acts on. A request that reads or writes a store shared by a master and its slaves checks the master that owns it: keyboard `3` for the keymap and keyboard feedback/controls, pointer `2` for pointer feedback/controls and motion history. A request that selects per-device state checks that concrete device. Never check a wire id the server ignores. This is a yserver rule; never describe it as Xorg behaviour.
- **One check per effective device per request.** Where Xorg asks twice about the same device (core `WarpPointer` per attached device, `ChangeKeyboardMapping`'s slave pass, the XI focus lookup and its final focus step, the repeated `XISelectEvents` lookup), yserver asks once.
- **Order.** Existing validation (length, `BadDevice`, `BadMatch`/class, `BadValue`, existing resource and window checks) keeps its order and precedence; the device check comes after the device id is validated and before the first effect (state read for the reply, mutation, backend call, notification). Where Xorg's device check precedes a window check of the same request, keep yserver's existing order and say so in the report.
- **Denial outcomes** (spec table): whole request → the policy's `DenyError`, code and value as returned, never rewritten to `BadDevice`/`BadClass` and never turned into a mapping or grab status. Exceptions: `QueryKeymap` and core `QueryPointer` redact only when the error is `BadAccess` (zeroed bitmap; child, coordinates and mask cleared, root and same-screen kept), any other error is returned; `GetModifierMapping` → an empty map; the final focus change of core `SetInputFocus` → `Success`, focus unchanged; XI focus setters ask at their lookup and return the error; wildcard `XIQueryDevice`, `ListInputDevices`, `XIGetSelectedEvents` omit denied devices; `XIQueryDevice` `READ` denial keeps class metadata, clears held buttons, sets each valuator to its advertised minimum.
- **Modes.** Add to `AccessMode`, continuing the existing bit sequence: `GRAB`, `FREEZE`, `FORCE`, `GET_FOCUS`, `SET_FOCUS`, `BELL` (plan 1b uses the first three). Request context: `RequestOpcodes::for_request` of the request being run.
- **No-policy parity:** with no policy, every reply, error, event, frame order and backend call is byte-identical to today; nothing in this plan allocates, scans or looks up on that path (`state.policies_installed()` gate around any per-device loop or redaction).
- **Xorg citation:** each site's doc comment cites Xorg 21.1.24 `file:line` from the survey (XLibre only where Xorg has no site, e.g. `QueryDeviceState`). Out of scope: grabs, ungrab, allow-events, barriers, hierarchy, XKB, client checks, `XISetClientPointer` device stages (spec: stays out).
- **Tests (test-size rule).** Each task has a decision → check table; each check is one table-driven transcript through the dispatcher (`NotifyFixture::request`, `tests/access_input_support.rs::request`/`send_with_reply`), comparing no policy, allow-all and the scripted denial; literals only where that comparison cannot catch the mutation, with a comment naming it. Test lines ≤ 3× the task's production lines, including fixture changes; over budget → reduce before review. Reuse `RecordingExtensionPolicy` (`tests/extensions.rs`) and `access_input_support.rs`; no new parser or fixture where one exists. A reviewer may add a check only by naming a mutation no current check catches.
- Reuse first; no new `YSERVER_*` env vars. Commits signed (`-S`) with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and the implementer's `Implemented-By:` line; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo build --bin yserver` alone, `cargo clippy --all-targets -- -D warnings`, `cargo test -p yserver-core --lib`. Task 4 adds the full workspace `--features xdmcp` suite, the lavapipe `-- --ignored` suite, `-p yserver --test render_acceptance -- --ignored`, FreeBSD clippy and `just man`.

## Review Focus

1. A slave id that authorizes an operation on a shared master store (XI1 `GetDeviceKeyMapping`/`ChangeDeviceKeyMapping` on slave 4 with keyboard 3 denied) → denied.
2. A device check placed after the reply's state was read or after a mutation/notification (any setter: the denied run must leave readback and notification streams equal to before).
3. The `BadAccess`-only redaction applied to every error (a `BadValue` denial on `QueryKeymap` must come back as the error).
4. A wildcard query that errors instead of omitting, or a concrete query that omits instead of erroring (`XIQueryDevice` with id 0 vs id 4).
5. A no-policy path that now allocates or scans (the per-device omission and redaction loops are behind `policies_installed()`).

---

### Task 1: device hook and the eight device-property requests

**Files:** Modify `crates/yserver-core/src/access.rs` (modes, `device` hook), `crates/yserver-core/src/server.rs` (`check_device`), `core_loop/process_request/xi/dispatch/props.rs`, `core_loop/process_request/tests/extensions.rs` (record the device hook). Create `core_loop/process_request/tests/access_device.rs` (registered in `tests/mod.rs`), shared by all tasks of plans 1a/1b.

**Interfaces:**
- Produces: `AccessMode::{GRAB, FREEZE, FORCE, GET_FOCUS, SET_FOCUS, BELL}`; `AccessPolicy::device(&self, ctx: &AccessContext<'_>, client: ClientId, device: u16, mode: AccessMode) -> Decision` (default `Allow`); `ServerState::check_device(&self, client: ClientId, device: u16, mode: AccessMode, request: Option<RequestOpcodes>) -> Decision` (`pub(crate)`, same shortcuts as `check_resource`); `ExtensionHook::Device` and `RecordedExtensionCheck.device: Option<u16>` in the test recorder; in `access_device.rs` a row runner `device_rows(rows: &[DeviceRow])` that, per row, runs the row's requests under no policy, allow-all and the row's denial script, and asserts (a) no-policy bytes == allow-all bytes, (b) the recorded device calls equal the row's expected `(client, device, mode, request)` list, (c) the denied run's reply/error bytes and the row's readback equal the row's expectation. Later tasks add rows only.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Hook asked with request context, skipped with no policy | `device_rows` (a)+(b) on every row | `check_device` not gated by `policies_installed()` is invisible to bytes; pin it by the no-policy run recording zero calls |
| List / get / change / delete modes (XI1 minors 36–39, XI2 56–59) | one row per request on slave 4 and master 3: `LIST_PROP`, `GET_PROP`, `SET_PROP`, `SET_PROP` | delete asking `GET_PROP`; list asking `GET_PROP` |
| Read with delete asks `SET_PROP` alone (`Xi/xiproperty.c:956`) | XI1 and XI2 `GetProperty` with `delete=1` | asking `GET_PROP \| SET_PROP` |
| Denied before data, backend configuration or notification | deny the `ChangeProperty` row on a device property that drives backend configuration (the `xi_config.rs` accel property): error bytes, backend call list and property readback unchanged, no `DevicePropertyNotify` | check after the backend call |
| `BadDevice` precedence | row with an unknown id: `BadDevice`, zero device calls | check before validation |

- [ ] **Step 1 (RED):** the hook, recorder field and runner, then the rows above. Budget: production ≈ 95–155 lines, tests ≤ 3×.
- [ ] **Step 2:** implement the modes, hook, `check_device` and the eight property sites, each citing `Xi/xiproperty.c:862,899,929,956` (XI1) and `:1103,1140,1171,1198` (XI2).
- [ ] **Step 3:** GREEN; per-task gate. Commit `feat(access): device hook and XI device-property checks`.

### Task 2: core and XI1 controls, mappings, device state and modes

**Files:** Modify `core_loop/process_request/input_ctl.rs`, `misc.rs` (`GetMotionEvents`), `xi/dispatch/control.rs`, `xi/dispatch/devices.rs` (Open/Close/SetDeviceMode). Rows in `tests/access_device.rs`.

**Interfaces:** Consumes Task 1's `check_device` and `device_rows`.

Sites (device = effective device; survey §"Core pointer, keyboard and controls" and §"XI1 discovery, device state and selection"):

| Request | Device | Mode |
|---|---|---|
| `QueryKeymap` | 3 | `READ` (BadAccess → zeroed bitmap) |
| `GetPointerMapping`, `GetPointerControl` | 2 | `GET_ATTR` |
| `GetKeyboardMapping`, `GetKeyboardControl` | 3 | `GET_ATTR` |
| `GetModifierMapping` | 3 | `GET_ATTR` (denial → empty map) |
| `SetPointerMapping`, `ChangePointerControl` | 2 | `MANAGE` |
| `SetModifierMapping`, `ChangeKeyboardMapping`, `ChangeKeyboardControl` | 3 | `MANAGE`, once |
| `Bell` | 3 | `BELL` |
| `GetMotionEvents` | 2 | `READ` |
| XI1 `GetDeviceMotionEvents` | 2 (shared motion history) | `READ` |
| XI1 `QueryDeviceState`, `Get/SetDeviceButtonMapping`, `SetDeviceValuators`, `Get/ChangeDeviceControl`, `OpenDevice`, `CloseDevice`, `SetDeviceMode`, `DeviceBell` | the concrete device | `READ`; `GET_ATTR`/`MANAGE`; `SET_ATTR`; `GET_ATTR`/`MANAGE`; `USE`; `USE`; `SET_ATTR`; `BELL` |
| XI1 `GetDeviceKeyMapping`, `ChangeDeviceKeyMapping` | 3 (shared keymap) | `GET_ATTR`, `MANAGE` |
| XI1 `GetFeedbackControl`, `ChangeFeedbackControl` | the master owning each feedback store the request reads or writes (3 keyboard, 2 pointer), once per master | `GET_ATTR`, `MANAGE` |
| XI1 `GetDeviceModifierMapping` | the device whose map it returns: the concrete id when its per-device map exists, else 3 | `GET_ATTR` |
| XI1 `SetDeviceModifierMapping` | `MANAGE` on the device it writes (concrete id on the nested per-device fallback, else 3); when that device is not 3 and the busy test reads keyboard 3, also `READ` on 3, and `GET_ATTR` on 3 when it consults the shared map | as listed |

Ruling for the implementer: where the handler's existing class/`BadMatch` validation runs before the state read, the check goes after it; `DeviceBell`'s existing `BadValue` stays where it is relative to the check as Xorg orders `devbell.c:100`.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Every row's device and mode | one row per table line, slave 4 / master 3 / pointer 2 as listed; expected call list | checking the wire slave id for a shared store |
| Setters deny before effect | each setter row's denial: readback request bytes, MappingNotify/XKB streams and backend calls unchanged | gate after the map mutation |
| `QueryKeymap` BadAccess-only redaction; `GetModifierMapping` empty | two denial scripts on `QueryKeymap` (`BadAccess` → zeroed reply; `BadValue` → error); one on `GetModifierMapping` (empty map, `Success`) | redacting every error; erroring on GetModifierMapping |
| `SetDeviceModifierMapping` extra reads | nested-fallback row on slave 4: calls `MANAGE 4`, `READ 3`; KMS row on 3: one `MANAGE 3` | asking the extra reads on keyboard 3 itself |
| One check per effective device | `ChangeKeyboardMapping` and `GetFeedbackControl` on a two-feedback device: calls listed once per master | a per-slave or per-feedback repeat |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 95–170 lines, tests ≤ 3×.
- [ ] **Step 2:** implement the sites with their Xorg citations (survey).
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on controls, mappings and XI1 device state`.

### Task 3: discovery, selection, XI1 send and XTEST

**Files:** Modify `xi/dispatch/devices.rs` (`XIQueryDevice`, `ListInputDevices`), `xinput/query.rs` callers only as needed for redaction, `xi/dispatch/events.rs` (`XISelectEvents`, `XIGetSelectedEvents`, `SelectExtensionEvent`, `ChangeDeviceDontPropagateList`, `SendExtensionEvent`), `process_request/xtest.rs`. Rows in `tests/access_device.rs`.

**Interfaces:** Consumes Task 1.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Concrete `XIQueryDevice` `GET_ATTR` → error; wildcard 0/1 and `ListInputDevices` omit (`GET_ATTR`) in today's order | one row: deny device 4; query 4 → error; query 0, 1 and `ListInputDevices` → replies equal no-policy minus device 4's record, counts adjusted | omitting on the concrete query; erroring on the wildcard |
| `READ` redaction keeps metadata, clears held buttons, valuator = advertised minimum (`Xi/xiquerydevice.c:282,376,578`) | row with a held button and a nonzero valuator on a pointer whose axis minimum is nonzero: allow `GET_ATTR`, deny `READ`; literal expected classes (comment: no-policy comparison cannot catch minimum vs zero) | redacting to zero; replacing `READ` with `GET_ATTR` |
| `XISelectEvents` `USE` preflight on every concrete id, before any mask change; wildcard masks stored unchecked | one request with masks for 4 and 5, deny 5: error, `XIGetSelectedEvents` readback unchanged, calls `USE 4, USE 5`; a 0/1 mask row asks nothing | committing 4's mask before 5's denial |
| `XIGetSelectedEvents` asks nothing for 0–2, omits denied ids above 2 | selections on 1, 2 and 4, deny 4: reply has 1 and 2 only; calls `GET_ATTR 4` only | checking id 2 |
| `SelectExtensionEvent`, `ChangeDeviceDontPropagateList`: `USE` once per distinct class device before any change | classes for 4 (twice) and 5, deny 5: error, selection unchanged, calls `USE 4, USE 5` | per-class repeat; change before denial |
| `SendExtensionEvent`: `WRITE` on the request device, `USE` per distinct class device, all before sending; existing Send check unchanged | deny `WRITE`: error, no frame to the target, no Send call | send-then-check |
| XTEST: XI `FakeInput` asks `WRITE` on its masked device id before injection; core form asks no device hook | XI form denied: error, no injected input observed; core form: zero device calls | checking the core form; checking after injection |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 95–170 lines, tests ≤ 3×.
- [ ] **Step 2:** implement; omission and redaction only behind `policies_installed()`; the redaction happens in the request handler, not in the shared class encoder (DeviceChanged reuses it).
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on discovery, selection, XI1 send and XTEST`.

### Task 4: focus, pointer query/warp, cursor; plan closure

**Files:** Modify `process_request/focus_pointer.rs`, `xi/mod.rs` (XI focus routing), `xi/dispatch/focus.rs`; `docs/status.md`. Rows in `tests/access_device.rs`.

| Request | Device | Mode, outcome |
|---|---|---|
| core `QueryPointer` | 2 | `READ`; BadAccess → redacted reply (child, coordinates, mask cleared; root, same-screen kept); other errors returned |
| `XIQueryPointer`, `XIChangeCursor` | 2 (wire id ignored) | `READ`, `SET_ATTR`; error |
| core `WarpPointer` | 2, once | `WRITE`; error before warp |
| `XIWarpPointer` | 2 (only id it accepts, after its existing validation) | `WRITE`; error |
| `GetInputFocus` / XI1 `GetDeviceFocus` / `XIGetFocus` | 3 / concrete / concrete | `GET_FOCUS`; error |
| core `SetInputFocus` | 3 | `SET_FOCUS` at the final change, after window/revert validation and before timestamp handling; denial → `Success`, focus unchanged |
| XI1 `SetDeviceFocus`, `XISetFocus` | the concrete device, once at the lookup | `SET_FOCUS`; error |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Core `QueryPointer` redaction BadAccess-only | pointer at nonzero coordinates over a child: `BadAccess` denial → literal redacted reply (comment: comparison cannot pin which fields survive); `BadValue` denial → error | clearing root/same-screen; redacting every error |
| Ignored wire id → master 2 | `XIQueryPointer` and `XIChangeCursor` with device 4, deny 2: error; allow 2 deny 4: success | checking the wire id |
| Warp checked once, before the warp | deny: pointer position readback unchanged; calls `WRITE 2` once | per-device repeat; warp-then-check |
| Core set-focus silent success vs XI error | existing focus on window A, set to B: core denial → `Success`, `GetInputFocus` (no policy) returns A, no FocusIn/Out; `XISetFocus` denial → error | erroring on core; succeeding on XI |
| Getters | one row per getter | asking `GET_ATTR` instead of `GET_FOCUS` |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 75–125 lines, tests ≤ 3×.
- [ ] **Step 2:** implement with citations.
- [ ] **Step 3:** sweep: list every handler in `input_ctl.rs`, `focus_pointer.rs`, `xi/dispatch/{control,devices,events,focus,props}.rs`, `xtest.rs` that reads or changes a device and is not checked by plan 1a; each must be a plan-1b/plan-2/plan-3 site or named non-goal. Put the list in the report.
- [ ] **Step 4:** `docs/status.md`: PR 5 plan 1a entry (hook, modes, effective-device rule, denial outcomes, out-of-scope items) with gate numbers.
- [ ] **Step 5:** full gate. Commit `docs(status): access control PR 5 plan 1a`.
