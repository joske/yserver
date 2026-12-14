# Access control PR 5, plan 1a: device checks for core and XI requests (no grabs)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The device hook exists and is asked, with Xorg's mode, by every core, XI1, XI2 and XTEST request that reads, changes, selects, focuses or warps an input device, except grabs, barriers and hierarchy (plan 1b).

**Architecture:** `AccessPolicy` gains `device`; `ServerState::check_device` mirrors `check_resource` (no policy → `Allow` without a call; `SERVER_OWNER` → `Allow`). Each handler asks it for the **effective device** (spec **Device.** first bullet) at the point Global Constraints §Order names, before any read, mutation, backend call or reply; a denial is the policy's `DenyError` except at the sites the spec's denial table names. With no policy installed nothing new runs: no lookup, scan, allocation or redaction.

**Tech Stack:** Rust, `yserver-core`; tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` at `a034ffc4`: §"The interface" (modes = the subset of XLibre's `Dix*Access` the sites use), the denial table (l.316–341), **Device.** (l.748 onward) except *Grabs*, *Removing grabs*, *Hierarchy*, *XKB*. Survey: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr5/survey.md` §Plan 1 (per-request Xorg/XLibre sites, yserver file:line). Test-size rule: `/home/ariel_santangelo/Projects/claude-scratch/access-control/test-size-rule.md`.

## Global Constraints

- **Effective device.** Core requests check the master they act on: pointer `2` (`DEVICEID_MASTER_POINTER`), keyboard `3` (`DEVICEID_MASTER_KEYBOARD`). A request that ignores its wire id checks the master it acts on. A request that reads or writes a store shared by a master and its slaves checks the master that owns it: keyboard `3` for the keymap and keyboard feedback/controls, pointer `2` for pointer feedback/controls and motion history. A request that selects per-device state checks that concrete device. Never check a wire id the server ignores. This is a yserver rule; never describe it as Xorg behaviour.
- **One check per effective device and purpose.** Where Xorg asks again for the same purpose on the same device (core `WarpPointer` per attached device, `ChangeKeyboardMapping`'s slave pass, the XI focus lookup and its final focus step, the repeated `XISelectEvents` lookup), yserver asks once. Checks for different purposes on the same device stay separate: `XIQueryDevice` `GET_ATTR` and `READ`; `SendExtensionEvent` `WRITE` and `USE`; `SetDeviceModifierMapping` `MANAGE` and the busy-test reads.
- **Order.** Never reorder existing validation: every error yserver returns today keeps its place (`BadLength`, `BadAtom`, `BadWindow`, the role-rejecting `BadDevice` of `XIWarpPointer`/`XISetFocus`/`OpenDevice`, class/`BadMatch`). The check goes in at one of three points, cited at the site. (a) **Concrete device** (XI requests that act on the device they name): right after yserver's existing device lookup succeeds, before the request's remaining parameter, window and value checks, as Xorg's `dixLookupDevice` does (`DeviceBell` before percent/feedback, `Xi/devbell.c:100`; XI focus setters before their window checks, `Xi/xisetdevfocus.c:78`; device properties before mode/format/payload validation, `Xi/xiproperty.c:896,1136`). (b) **Shared store** (XI1 requests that act on master 2's or 3's store): after the handler's existing class/`BadMatch` gate, so a wrong-class device never authorizes an unrelated master. `SetDeviceModifierMapping` asks `MANAGE` on its target right after its existing device/class/length checks, before duplicate-keycode validation, as Xorg's lookup does (`Xi/setmmap.c:108`); core `SetModifierMapping` asks it after duplicate validation (`dix/inpututils.c:263`). The target is computed by the same side-effect-free function in both (Task 2). (c) **Core requests:** at Xorg's `XaceHook` position relative to the existing validation (`WarpPointer` before its window lookups, `dix/events.c:3714`; `SetInputFocus` after window/revert validation, `dix/events.c:4971`). In every case it comes before the first effect: a state read for the reply, a mutation, an atom intern, a subscription change, a backend call, a pending config request, a notification. Validation that itself reads device state (the modifier-map busy test) is preceded by the checks that authorize those reads (Task 2).
- **Denial outcomes** (spec table): whole request → the policy's `DenyError`, code and value as returned, never rewritten to `BadDevice`/`BadClass` and never turned into a mapping or grab status. Exceptions: `QueryKeymap` and core `QueryPointer` redact only when the error is `BadAccess` (zeroed bitmap; child, coordinates and mask cleared, root and same-screen kept), any other error is returned; `GetModifierMapping` → an empty map; the final focus change of core `SetInputFocus` → `Success`, focus unchanged; XI focus setters ask at their lookup and return the error; wildcard `XIQueryDevice`, `ListInputDevices`, `XIGetSelectedEvents` omit denied devices; `XIQueryDevice` `READ` denial keeps class metadata, clears held buttons, sets each valuator to its advertised minimum.
- **Modes.** Add to `AccessMode`, continuing the existing bit sequence: `GRAB`, `FREEZE`, `FORCE`, `GET_FOCUS`, `SET_FOCUS`, `BELL` (plan 1b uses the first three). Request context: `RequestOpcodes::for_request` of the request being run.
- **No-policy parity:** with no policy, every reply, error, event, frame order and backend call is byte-identical to today; nothing in this plan allocates, scans or looks up on that path (`state.policies_installed()` gate around any per-device loop or redaction).
- **Device ids in tests:** masters 2 (pointer) and 3 (keyboard); XTEST slaves **4 = pointer, 5 = keyboard**; physical pointer 6. Keyboard rows use 5, pointer rows 4 or 6 (or 2 where the handler rejects 4, e.g. `SetDeviceValuators`).
- **Xorg citation:** each site's doc comment cites Xorg 21.1.24 `file:line` from the survey for the mode (`QueryDeviceState`: Xorg `Xi/queryst.c:90` `DixReadAccess`; XLibre `Xext/xinput/queryst.c:75` only for the safe denial outcome). Out of scope: grabs, ungrab, allow-events, barriers, hierarchy, XKB, client checks, `XISetClientPointer` device stages (spec: stays out).
- **Tests (test-size rule).** Each task has a decision → check table; each check is one table-driven transcript through the dispatcher (`NotifyFixture::request`, `tests/access_input_support.rs::request`/`send_with_reply`), comparing no policy, allow-all and the scripted denial; literals only where that comparison cannot catch the mutation, with a comment naming it. Test lines ≤ 3× the task's production lines, including fixture changes; over budget → reduce before review. Reuse `RecordingExtensionPolicy` (`tests/extensions.rs`) and `access_input_support.rs`; no new parser or fixture where one exists. A reviewer may add a check only by naming a mutation no current check catches.
- Reuse first; no new `YSERVER_*` env vars. Commits signed (`-S`) with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and the implementer's `Implemented-By:` line; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo build --bin yserver` alone, `cargo clippy --all-targets -- -D warnings`, `cargo test -p yserver-core --lib`. Task 5 adds the full workspace `--features xdmcp` suite, the lavapipe `-- --ignored` suite, `-p yserver --test render_acceptance -- --ignored`, FreeBSD clippy and `just man`.

## Review Focus

1. A slave id that authorizes an operation on a shared master store (XI1 `GetDeviceKeyMapping`/`ChangeDeviceKeyMapping` on slave 5 with keyboard 3 denied) → denied.
2. A device check placed after the reply's state was read or after a mutation/notification (any setter: the denied run must leave readback and notification streams equal to before).
3. The `BadAccess`-only redaction applied to every error (a `BadValue` denial on `QueryKeymap` must come back as the error).
4. A wildcard query that errors instead of omitting, or a concrete query that omits instead of erroring (`XIQueryDevice` with id 0 vs id 5).
5. A no-policy path that now allocates or scans (the per-device omission and redaction loops are behind `policies_installed()`).

---

### Task 1: device hook and the eight device-property requests

**Files:** Modify `crates/yserver-core/src/access.rs` (modes, `device` hook), `crates/yserver-core/src/server.rs` (`check_device`), `core_loop/process_request/xi/dispatch/props.rs`, `core_loop/process_request/xi/dispatch.rs` (the router builds `access_request` at `:157`; pass it to each handler this plan checks, in this and later tasks), `core_loop/process_request/tests/extensions.rs` (record the device hook) and every existing `RecordedExtensionCheck` literal the new field breaks (e.g. `tests/access_input_support.rs:1908`). Create `core_loop/process_request/tests/access_device.rs` (registered in `tests/mod.rs`), shared by all tasks of plans 1a/1b.

**Interfaces:**
- Produces: `AccessMode::{GRAB, FREEZE, FORCE, GET_FOCUS, SET_FOCUS, BELL}`; `AccessPolicy::device(&self, ctx: &AccessContext<'_>, client: ClientId, device: u16, mode: AccessMode) -> Decision` (default `Allow`); `ServerState::check_device(&self, client: ClientId, device: u16, mode: AccessMode, request: Option<RequestOpcodes>) -> Decision` (`pub(crate)`, same shortcuts as `check_resource`); `ExtensionHook::Device` and `RecordedExtensionCheck.device: Option<u16>` in the test recorder; in `access_device.rs` a row runner `device_rows(rows: &[DeviceRow])` that, per row, builds a fresh fixture three times (no policy, allow-all, the row's denial script), runs the row's `setup`, then its requests, then its `observe`, and asserts (a) no-policy output == allow-all output, where output is wire bytes and effects only, never the hook trace (as `tests/access_notify_support.rs:492` already does), (b) the recorded device calls (allow-all and denied runs) equal the row's expected `(client, device, mode, request)` lists, (c) the denied run's output equals the row's expectation (by default: the no-policy run with the request's reply replaced by the expected error and every effect absent). `DeviceRow` carries: `setup` (seed state: held keys, a modifier map, selections, pointer position, a `RecordingBackend` configuration), `requests`, the denial script, `observe` (readback requests run with no policy plus the backend call log, `started_device_configs`, `warped_to`, every client's event stream, concatenated into the compared output; the raw hook trace, including `Send` calls, is returned beside it for (b) and for rows that assert on it) and the expectations. Requests go through `NotifyFixture::request`, which exposes `PendingXiConfig` (`tests/access_notify_support.rs:102`); `access_input_support::request`/`send_with_reply` assert `Handled` and are not used for such rows. A `PendingXiConfig` answer is routed through the existing config router (`tests/mod.rs:668` `route_t3_config_request`) in the allowed runs; in the denied run the runner asserts no pending request was produced. Later tasks add rows and, where a row needs it, a `setup`/`observe` helper; they do not change the runner.

The no-policy path is not a test row: with no policy `first_denial` returns before any call, so a zero-call assertion catches nothing. Instead `check_device` returns `Allow` as its first statement when `!policies_installed()`, and every per-device loop, scan, lookup or redaction a task adds sits behind `policies_installed()`; reviewers check this by reading the fast path (Review Focus 5).

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Hook asked with request context | `device_rows` (b) on every row | request context missing or wrong |
| `SERVER_OWNER` is never checked | one `check_device(SERVER_OWNER, …)` assertion added to the existing `server_owner_is_never_checked` (`tests/access_resources.rs:600`) under its denying policy | owner bypass removed |
| List / get / change / delete modes (XI1 minors 36–39, XI2 56–59) | one row per request, XI1 rows on slave 5 and XI2 rows on master 3: `LIST_PROP`, `GET_PROP`, `SET_PROP`, `SET_PROP` | delete asking `GET_PROP`; list asking `GET_PROP` |
| Read with delete asks `SET_PROP` alone (`Xi/xiproperty.c:956`) | XI1 and XI2 `GetProperty` with `delete=1` | asking `GET_PROP \| SET_PROP` |
| Denied before data, backend configuration or notification | deny `ChangeProperty` of the `xi_config.rs` accel property on a physical pointer: error bytes; no pending config request; `started_device_configs`, property readback and event stream unchanged | check after the config lane was entered |
| Denied before a synchronous property write | the ordinary `ChangeProperty`/`DeleteProperty` rows' denial: property readback unchanged, no `DevicePropertyNotify` | check after the store was written |
| `BadDevice` precedence | row with an unknown id: `BadDevice`, zero device calls | check before the id lookup |

- [ ] **Step 1 (RED):** the hook, recorder field and runner, then the rows above. Budget: production ≈ 95–155 lines; tests (runner included) ≤ 3× the actual production lines.
- [ ] **Step 2:** implement the modes, hook, `check_device` and the eight property sites, each citing `Xi/xiproperty.c:862,899,929,956` (XI1) and `:1103,1140,1171,1198` (XI2).
- [ ] **Step 3:** GREEN; per-task gate. Commit `feat(access): device hook and XI device-property checks`.

### Task 2: core controls and mappings, and the shared modifier-map helper

**Files:** Modify `core_loop/process_request/input_ctl.rs` (core handlers and the shared modifier-map helper `change_modifier_mapping` at `:573`), `xi/dispatch/control.rs` (`handle_xi1_set_device_modifier_mapping` at `:685` calls the helper and matches its outcome; it gains the helper's new arguments and denial arm, and asks its own `MANAGE` per §Order), `xi/dispatch.rs` (passes `access_request` to minor 27), `misc.rs` (`GetMotionEvents`), `backend/trait_def.rs` (doc line only, below), `backend/recording.rs` (a switch that gives the recording backend an XKB keymap: `keymap_auto_repeats` returns `Some`, `set_modifier_mapping` records a new call variant and returns a change whose `map_notify.changed` contains the existing `MODIFIER_MAP_MASK` (`xkb_select.rs:30`, `0x0004`), so allowed runs emit the MappingNotify the denied run must lack). Rows in `tests/access_device.rs`.

**Interfaces:** Consumes Task 1's `check_device` and `device_rows`. Produces the modifier-map helper's checks, which Task 3's `SetDeviceModifierMapping` row exercises.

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

**Modifier-map write target, decided before any write.** Today the helper learns whether the backend owns the map from `backend.set_modifier_mapping`'s return, after the KMS keymap has already changed. With a policy installed, the helper decides the target first, without side effects: the backend owns the shared map iff `backend.keymap_auto_repeats().is_some()`. Both methods are implemented only by a backend with an XKB keymap (KMS); add one doc line to `set_modifier_mapping` in `trait_def.rs` saying the two must stay paired. Target = keyboard 3 when the backend owns the map; otherwise the per-device map of the XI device (`xi1_modifier_map`), or keyboard 3 for the core request (`modifier_mapping_override`). Reuse the XI1 getter's existing per-device map lookup (`xi/dispatch/control.rs:573`) for the per-device-map test; put the target computation in one function both setters call. The predicate runs only behind `policies_installed()`.

**Modifier-map order** (Xorg `dix/inpututils.c:263` `change_modmap`: duplicate keycodes → `BadValue`, then `check_modmap_change` `:137` asks `DixManageAccess` before its range and held-key tests; XI1 asks `DixManageAccess` earlier, at `Xi/setmmap.c:108`). (1) XI1 only: `MANAGE` on the target. (2) The duplicate-keycode test. (3) Core only: `MANAGE` on 3. (4) The existing range/held-key loop and old-map busy test, unchanged except: when the target is not keyboard 3, `READ` on 3 is asked once, at the first held-key inspection (new-map loop or old-map test), so a range `BadValue` that never inspects a key keeps precedence; and when no per-device map exists for the target, `GET_ATTR` on 3 right before the fallback read of the shared map (`modifier_mapping_override` or the backend). (5) The write.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Every row's device and mode | one row per table line; expected call list | wrong master or mode |
| Setters deny before effect | each setter row's denial: readback, MappingNotify/XKB event streams and backend calls unchanged | gate after the map mutation |
| `QueryKeymap` BadAccess-only redaction; `GetModifierMapping` empty | `setup` seeds held keys and a nonempty modifier map; `QueryKeymap` under `BadAccess` (zeroed reply) and `BadValue` (error); `GetModifierMapping` denial (empty map, `Success`) | always redacting; redacting every error; ignoring the denial |
| Shared-write target checked before the write | core `SetModifierMapping` with the recording backend's XKB switch on: denial leaves the backend call log without `set_modifier_mapping` and no MappingNotify | MANAGE asked after `set_modifier_mapping` returned |
| One check per effective device | `ChangeKeyboardMapping` row: `MANAGE 3` once in its call list | a per-slave repeat |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 70–120 lines; tests ≤ 3× actual production, fixture switch included.
- [ ] **Step 2:** implement the sites with their Xorg citations (survey).
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on core controls and mappings`.

### Task 3: XI1 device state, controls and per-device mappings

**Files:** Modify `xi/dispatch/control.rs`, `xi/dispatch/devices.rs` (Open/Close/SetDeviceMode), `xi/dispatch.rs` (passes `access_request`). Rows in `tests/access_device.rs`.

**Interfaces:** Consumes Task 1's `check_device`/`device_rows` and Task 2's modifier-map helper and recording-backend switch.

| Request | Device | Mode |
|---|---|---|
| `GetDeviceMotionEvents` | 2 (shared motion history) | `READ` |
| `QueryDeviceState`, `Get/SetDeviceButtonMapping`, `SetDeviceValuators`, `Get/ChangeDeviceControl`, `OpenDevice`, `CloseDevice`, `SetDeviceMode`, `DeviceBell` | the concrete device | `READ`; `GET_ATTR`/`MANAGE`; `SET_ATTR`; `GET_ATTR`/`MANAGE`; `USE`; `USE`; `SET_ATTR`; `BELL` |
| `GetDeviceKeyMapping`, `ChangeDeviceKeyMapping` | 3 (shared keymap) | `GET_ATTR`, `MANAGE` |
| `GetFeedbackControl`, `ChangeFeedbackControl` | the master owning the feedback store the request reads or writes: 3 for a keyboard device, 2 for a pointer device | `GET_ATTR`, `MANAGE` |
| `GetDeviceModifierMapping` | the device whose map it returns: the concrete id when its per-device map exists, else 3 | `GET_ATTR` |
| `SetDeviceModifierMapping` | Task 2's helper | as Task 2 orders |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Every row's device and mode | one row per table line: keyboard rows on slave 5, pointer rows on 4 or 6, `SetDeviceValuators` on 2 (the handler rejects 4 before any change); `GetFeedbackControl` and `ChangeFeedbackControl` one keyboard row (5 → 3) and one pointer row (6 → 2) | checking the wire slave id for a shared store |
| Setters deny before effect | each setter's denial: readback, event streams and backend calls unchanged | gate after the mutation |
| `DeviceBell` checks at lookup | denial with an invalid percent: the policy's error, not `BadValue` (`Xi/devbell.c:100`) | check moved after the percent test |
| `GetDeviceModifierMapping` target | `setup` seeds a per-device map for 5: call `GET_ATTR 5`; unseeded: `GET_ATTR 3` | always checking the wire id |
| `SetDeviceModifierMapping` targets and their denials | switch off, no per-device map, on 5, deny `GET_ATTR 3`: error, calls `MANAGE 5, READ 3, GET_ATTR 3`; switch off, per-device map seeded for 5, deny `READ 3`: error, calls `MANAGE 5, READ 3`; switch on, on 5, deny `MANAGE 3`: error, calls `MANAGE 3`, no recorded `set_modifier_mapping`; switch off, on 3: calls `MANAGE 3` alone | wire id checked on the shared write; a read's denial ignored; extra reads asked when the target is 3 (guarding them by `xi_device.is_some()` instead of the target) |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 60–110 lines; tests ≤ 3× actual production.
- [ ] **Step 2:** implement the sites with their Xorg citations (survey).
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on XI1 device state, controls and mappings`.

### Task 4: discovery, selection, XI1 send and XTEST

**Files:** Modify `xi/dispatch/devices.rs` (`XIQueryDevice`, `ListInputDevices`), `xinput/query.rs` (`encode_reply` takes each device's `READ` decision and, through an internal helper, gates both held buttons and valuator values on it; `build_pointer_classes_for_shape` keeps its signature, so `DeviceChanged` (`xinput/hotplug.rs:183`, buttons always zeroed, valuators live) is unchanged), `xi/dispatch/events.rs` (`XISelectEvents`, `XIGetSelectedEvents`, `SelectExtensionEvent`, `ChangeDeviceDontPropagateList`, `SendExtensionEvent`), `process_request/xtest.rs`, `xi/dispatch.rs` (passes `access_request`). Rows in `tests/access_device.rs`.

**Interfaces:** Consumes Task 1.

**XIQueryDevice order** (Xorg `Xi/xiquerydevice.c:83,181,578`): the concrete query checks `GET_ATTR` at its lookup and errors, before any atom is interned or any device state read. The wildcard query first decides `GET_ATTR` for every device the selector lists (0 = all, 1 = masters only, `xinput/registry.rs:302`), in listing order, then runs the `READ` pass over the devices it kept. A `READ` denial reaches `encode_reply` as that device's redaction flag. The encoder substitutes each slave's live button and scroll values for the common class data (`xinput/query.rs:54-62`), so redacting the class data before the call cannot redact a slave. Redaction keeps the class metadata, clears held buttons and sets each valuator to its advertised minimum.

**SelectExtensionEvent preflight.** Today the handler installs the `DevicePresence` selection before the loop that validates ordinary classes. With a policy installed, a preflight runs first. It walks the ordinary classes in request order; a class is valid by the handler's existing test (`xi1_event_class_device` then `xi1_device_valid`, the masked device byte, not Xorg's unmasked rule). It asks `USE` once for each distinct device of a valid class and stops at the first invalid class, leaving the existing path to install presence and return `BadClass` as it does today. A denial returns before anything is installed. **ChangeDeviceDontPropagateList preflight**: after the window `SET_ATTR` check (`events.rs:891-904`, Xorg `Xi/chgprop.c:110`), before the `mode` branch and the mutation loop, walking the raw class array in request order (not the decoded per-device map, which drops zero-mask classes such as `NoExtensionEvent` and reorders by id).

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Concrete `GET_ATTR` errors (before any atom intern); wildcards and `ListInputDevices` omit | deny 5: query 5 → error, then `InternAtom(only_if_exists)` of a button label absent before the query still returns `None`; query 0 and `ListInputDevices` → replies equal no-policy minus device 5's record, counts adjusted; deny 3: query 1 → masters reply without 3 | omitting on the concrete query; erroring on the wildcard; the selector-1 omission path |
| All `GET_ATTR` before any `READ` | query 0 allow-all: the recorded call list is every `GET_ATTR` in listing order, then the `READ`s | interleaving per device |
| `READ` redaction (`Xi/xiquerydevice.c:282,376,578`) | `setup`: register physical pointer 6 with its own held button and a scroll valuator whose value differs from both 0 and its advertised minimum (`-1`); wildcard query, allow `GET_ATTR`, deny `READ` on 6 only; device 6's classes as literals (comment: no-policy comparison cannot catch minimum vs zero), every other record equal to its allow-all record | redacting to zero; redacting the class data before the encoder's slave substitution; redacting other devices; replacing `READ` with `GET_ATTR` |
| `XISelectEvents` `USE` preflight on every concrete id, before any mask change; wildcard masks unchecked | masks for 4 and 5, deny 5: error, `XIGetSelectedEvents` readback unchanged, calls `USE 4, USE 5`; a 0/1 mask row asks nothing | committing 4's mask before 5's denial |
| `XIGetSelectedEvents` asks nothing for 0–2, omits denied ids above 2 | selections on 1, 2 and 4, deny 4: reply has 1 and 2 only; calls `GET_ATTR 4` only; the filter runs after the existing device-id sort (`events.rs:409`) | checking id 2 |
| `SelectExtensionEvent` preflight before presence | classes for `DevicePresence`, 4 (twice) and 5, deny 5: error; selection readback unchanged (no presence entry); calls `USE 4, USE 5` | check inside the existing loop after the presence write; per-class repeat |
| `ChangeDeviceDontPropagateList` preflight | a propagating class on 4 (e.g. `DeviceButtonPress`) then `NoExtensionEvent` on 5, deny `USE 5`: error; `GetDeviceDontPropagateList` readback unchanged; calls `USE 4, USE 5` | partial suppression change on 4; skipping zero-mask classes |
| `SendExtensionEvent`: `WRITE` on the request device, `USE` per distinct class device, before sending; existing Send check unchanged | two denial scripts: deny `WRITE` → error, no `USE` call; allow `WRITE`, deny `USE` → error; both: no frame to the target, no `Send` call | either decision ignored; send-then-check |
| XTEST: XI `FakeInput` asks `WRITE` on its masked device id before injection; core form asks no device hook | XI form denied: error, no injected input observed; core form: zero device calls | checking the core form; checking after injection |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 110–190 lines; tests ≤ 3× actual production.
- [ ] **Step 2:** implement; omission, preflights and redaction only behind `policies_installed()`.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on discovery, selection, XI1 send and XTEST`.

### Task 5: focus, pointer query/warp, cursor; plan closure

**Files:** Modify `process_request/focus_pointer.rs`, `xi/mod.rs` (XI focus routing), `xi/dispatch/focus.rs`, `xi/dispatch.rs` (passes `access_request`), `backend/recording.rs` (a settable pointer position for `query_pointer`, which returns `(0, 0)` today; the mask reuses the existing `query_pointer_mask`, `recording.rs:480`); `docs/status.md`. Rows in `tests/access_device.rs`.

| Request | Device | Mode, outcome |
|---|---|---|
| core `QueryPointer` | 2 | `READ`; BadAccess → redacted reply (child, coordinates, mask cleared; root, same-screen kept); other errors returned |
| `XIQueryPointer`, `XIChangeCursor` | 2 (wire id ignored) | `READ`, `SET_ATTR`; error |
| core `WarpPointer` | 2, once, before the window lookups and the source-visibility return (Xorg `dix/events.c:3714`) | `WRITE`; error |
| `XIWarpPointer` | 2 (the only id it accepts): after its id validation, before either window lookup and before `warp_pointer_src_allows` (Xorg `Xi/xiwarppointer.c:91`) | `WRITE`; error |
| `GetInputFocus` / XI1 `GetDeviceFocus` / `XIGetFocus` | 3 / concrete / concrete | `GET_FOCUS`; error |
| core `SetInputFocus` | 3 | `SET_FOCUS` in `handle_set_input_focus`, after window/revert validation, before it calls `apply_core_input_focus`; denial → `Success`, focus unchanged. Not inside `apply_core_input_focus`: `XISetFocus` on 3 and the rootless seat call it too |
| XI1 `SetDeviceFocus`, `XISetFocus` | the concrete device, once at the lookup | `SET_FOCUS`; error |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Core `QueryPointer` redaction BadAccess-only | `setup`: backend pointer at nonzero coordinates over a child, nonzero mask; `BadAccess` denial → literal redacted reply (comment: comparison cannot pin which fields survive); `BadValue` denial → error | clearing root/same-screen; redacting every error |
| Ignored wire id → master 2 | `XIQueryPointer` and `XIChangeCursor` with device 4, deny 2: error; allow 2 deny 4: success | checking the wire id |
| Warp checked once, before the warp | core `WarpPointer` and `XIWarpPointer` denied: `observe` shows `warped_to` unchanged; calls `WRITE 2` once each | per-device repeat; warp-then-check |
| Core set-focus silent success vs XI error | focus on window A, set to B: core denial → `Success`, `GetInputFocus` (no policy) returns A, no FocusIn/Out; `XISetFocus` and XI1 `SetDeviceFocus` denial → error, focus A | erroring on core; succeeding on XI; XI1 setter unchecked |
| Getters | one row per getter | asking `GET_ATTR` instead of `GET_FOCUS` |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 85–140 lines; tests ≤ 3× actual production, recording-backend change included.
- [ ] **Step 2:** implement with citations.
- [ ] **Step 3:** sweep: list every handler in `input_ctl.rs`, `misc.rs`, `focus_pointer.rs`, `xi/mod.rs`, `xi/dispatch/{control,devices,events,focus,props}.rs`, `xtest.rs` that reads or changes a device and is not checked by plan 1a. Each must be a plan-1b/plan-2/plan-3 site or a named exclusion. Named exclusions: the XI1 selection getters (`GetSelectedExtensionEvents`, `GetDeviceDontPropagateList`) and `ChangeKeyboardDevice`/`ChangePointerDevice`, which have no device hook in Xorg. Put the list in the report.
- [ ] **Step 4:** `docs/status.md`: PR 5 plan 1a entry (hook, modes, effective-device rule, denial outcomes, out-of-scope items) with gate numbers.
- [ ] **Step 5:** full gate. Commit `docs(status): access control PR 5 plan 1a`.
