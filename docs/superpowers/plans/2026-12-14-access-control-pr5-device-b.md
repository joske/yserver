# Access control PR 5, plan 1b: grab, ungrab, barrier and hierarchy device checks

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every core, XI1 and XI2 request that establishes or removes a grab, the two pointer-barrier requests and the reachable `XIChangeHierarchy` entries ask the device hook (plan 1a) with Xorg's mode; and the follow-ups joske left on #411 are closed first.

**Architecture:** Each site calls `ServerState::check_device` (plan 1a) once, at the point the spec's *Grabs*, *Removing grabs*, *Hierarchy* and barrier rules name, and returns the policy's `DenyError` through `emit_device_access_denial`. Grab modes come from one helper that maps the modes yserver stores and the cursor it keeps to `GRAB | FREEZE | FORCE`. XI1 class lists ask `USE` interleaved with their class validation, as Xorg's `CreateMaskFromList` does. With no policy installed nothing new runs.

**Tech Stack:** Rust, `yserver-core`; tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` (as on master 9e53fee9): the denial table (l.316–341, including `XIBarrierReleasePointer`), **Device.** first bullet (barriers), *Grabs*, *Removing grabs*, *One check per effective device*, *Hierarchy*. Plan 1a: `docs/superpowers/plans/2026-12-10-access-control-pr5-device-a.md` (runner, effective-device rule, order rule). Survey: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr5/survey.md` §"Core, XI1 and XI2 grabs" (Xorg sites; its yserver line numbers predate #411). Test-size rule: `/home/ariel_santangelo/Projects/claude-scratch/access-control/test-size-rule.md`. joske's merge comment on #411 (2026-12-14): follow-ups 2, 3, 5 and the nits are Task 0; 1 (precedence wording) and 4 (`SetDeviceModifierMapping` `GET_ATTR 3` without XKB) are PR-text items for this PR's body; 6 (core XTEST `FakeInput` is gated only at extension dispatch) goes to the PR 6 spec.

## Global Constraints

- **Plan 1a's constraints hold unchanged:** effective device, one check per effective device and purpose, the three insertion points, denial outcomes, no-policy parity, device ids (masters 2/3, XTEST 4 = pointer, 5 = keyboard, physical pointer 6), Xorg 21.1.24 citations, reuse, signed commits with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By:`, no `YSERVER_*` env vars, the per-task gate (`cargo +nightly fmt --all`, `cargo build --bin yserver` alone, `cargo clippy --all-targets -- -D warnings`, `cargo test -p yserver-core --lib`), and the last task's full gate (workspace `--features xdmcp`, lavapipe `-- --ignored`, `-p yserver --test render_acceptance -- --ignored`, FreeBSD clippy, `just man`).
- **Grab mode** (spec *Grabs*: `FREEZE` "when a mode yserver keeps is synchronous", `FORCE` "only where yserver keeps a cursor"). Sync is `0` in core, XI1 and XI2 wire modes.
  - Core active and passive grabs: `FREEZE` when either wire mode is 0. `FORCE` only for `GrabPointer` with a cursor ≠ `None`.
  - XI1 active and passive grabs: `FREEZE` when `this_mode` or `other_mode` is 0. No `FORCE`.
  - `XIGrabDevice`: `FREEZE` when `grab_mode` is 0, or the device is a master and `paired_device_mode` is 0 (a slave's paired mode is forced async in Xorg, `Xi/xigrabdev.c:88`, and ignored by yserver, `pointer_fanout/xi1.rs:853-858`). `FORCE` only for a pointer-class device with a cursor ≠ `None` (`ActiveKeyboardGrab` stores no cursor, `xi/dispatch/grabs.rs:230-239`; `ActivePointerGrab` does, `:252`).
  - `XIPassiveGrabDevice`: button grabs store their paired mode as async (`:987`), so `FREEZE` follows `grab_mode` only; key grabs store both (`:1012-1013`). No `FORCE` on any passive grab (yserver discards their cursor).
- **Grab device.** Core pointer grabs (`GrabPointer`, `GrabButton`) check master 2, core keyboard grabs (`GrabKeyboard`, `GrabKey`) master 3. XI1 grabs, ungrabs and `AllowDeviceEvents`, and `XIGrabDevice`/`XIUngrabDevice`/`XIAllowEvents`, check the concrete wire device. `XIPassiveGrabDevice` checks the device the grab is stored on (`passive_grab_device`, `xi/dispatch/grabs.rs:821`): `XIAllMasterDevices` (1) → master 2 or 3 by grab type, `XIAllDevices` (0) → `0` itself, a concrete id → that id. `XIPassiveUngrabDevice` on 0 or 1 asks nothing.
- **Where each check goes.** Active grabs: once, after the request's existing validation (including window, confine-to and cursor resource checks) and before the grab status is evaluated (Xorg `dix/events.c:5280-5283`). Passive grabs: once, after the existing foreign-conflict `BadAccess` and before the first existing grab is removed or the new one stored (Xorg `dix/grabs.c:540-547`); `XIPassiveGrabDevice` has no conflict pass, so before its first `retain`, outside the per-modifier loop. Ungrab and allow requests: plan 1a's point (a), right after the existing device lookup/role check, before the remaining parameter and window checks (Xorg `Xi/ungrdev.c:97`, `Xi/allowev.c:98`, `Xi/xigrabdev.c:162`, `Xi/xiallowev.c:89`, `Xi/ungrdevk.c:107`, `Xi/ungrdevb.c:105`, `Xi/xipassivegrab.c:317`).
- **XI1 class lists ask `USE` interleaved with validation.** In the existing loop that validates the class list, a class whose device passes validation and that contributes to what the handler stores asks `USE` on its device, before the next class is validated; so `[denied device, invalid class]` returns the denial and `[invalid class, denied device]` returns `BadClass` (Xorg `Xi/grabdev.c:185-189`). Hook order with other checks follows Xorg: a window resource check that Xorg makes before `CreateMaskFromList` is asked before the first class `USE`. "Contributes" is the handler's own rule: for XI1 grabs, a class of the grabbed device with a nonzero `xi1_class_mask` (`xi/mod.rs:130`; classes of other devices, which `xi1_grab_class_mask` drops, ask nothing); for `ChangeDeviceDontPropagateList`, every class that passes validation, zero-mask ones included (plan 1a ruling). The `USE` calls are separate from the grab's `GRAB` call (different purpose). Any policy-only bookkeeping (dedup set, mask computation for the decision) is behind `policies_installed()` and created lazily.
- **What asks nothing:** core `UngrabPointer`/`UngrabKeyboard`/`UngrabButton`/`UngrabKey`, core `AllowEvents`, `ChangeActivePointerGrab`, grab activation (passive or implicit), release, replay and thaw (spec *Removing grabs*); XI2 passive types other than button (0) and keycode (1); the XI1 modifier device of `GrabDeviceKey`/`GrabDeviceButton` and their ungrabs (validated then discarded); `XIChangeHierarchy` `AddMaster`; `XFixesDeletePointerBarrier` (Xorg checks only the barrier resource, `Xi/xibarriers.c:833`).
- **Denial outcomes:** every site in this plan returns the policy's `DenyError` with the request's opcodes; never a grab status, never `BadDevice`/`BadClass`. `XIBarrierReleasePointer` entries before the denied one keep their effect (spec table).
- **Test budgets.** The 3× ratio applies to the task's actual production insertions (not net lines); shared runner or `effects()` changes count toward the task that needs them. Task 0, whose production is mostly deletions, has a fixed test cap instead.

## Review Focus

1. A grab stored, replaced or activated before the check (passive re-grab by the same client with a different mode, denied: the old grab must survive).
2. `FREEZE`/`FORCE` computed from the wire instead of what yserver stores (XI2 passive button grab with a sync paired mode; a slave `XIGrabDevice` with a sync paired mode; `XIGrabDevice` on a keyboard with a cursor; a passive core `GrabButton` with a cursor).
3. A check that overrides existing precedence: a foreign-conflict `BadAccess` on a passive grab, or a `BadCursor`/`BadWindow` on an active grab, must still win over a denial with zero device calls.
4. A device hook asked on the input path (passive activation through real input, replay, core `AllowEvents` thaw): zero device calls.
5. A wildcard or ignored operand checked as a concrete id (`XIPassiveUngrabDevice` on 1, `XIPassiveGrabDevice` grab type 2, a foreign-device class in an XI1 passive grab).

---

### Task 0: #411 follow-ups

**Files:** Modify `core_loop/process_request/xi/dispatch/events.rs` (`handle_xi1_change_device_dont_propagate_list`, `:890`), `backend/trait_def.rs` (`:3280-3298`), `backend/recording.rs` (`:3172-3199`), `crates/yserver/src/kms/render/backend/trait_impl.rs` (`:2055-2064`), `core_loop/process_request/input_ctl.rs` (`modifier_mapping_target` `:673`, the per-device fallback write `:826`, and the `Bell`/`ChangePointerControl` handlers), `xi/dispatch/control.rs` (`:139`, `:679-680` guards and comment), `xi/mod.rs:15`, `xi/dispatch.rs:29`, `xi/dispatch/props.rs:21` and their callers, `tests/extensions.rs` (`:1100-1108`), `tests/access_device.rs` (the new row).

**Interfaces:** Produces `Backend::owns_modifier_mapping(&self) -> bool` (default `false`; the KMS backend `true`; the recording backend returns its `modifier_mapping_xkb` switch, and its `keymap_auto_repeats` reverts to the trait default `None`, so the switch no longer feeds that probe).

| Decision | The one check | Mutation it must catch |
|---|---|---|
| `ChangeDeviceDontPropagateList`: the window `SET_ATTR` resource check (`events.rs:974-987`) moves up to right after the `mode` test (`:914-923`), ahead of class decoding (no-op without a policy: it only yields policy errors). Xorg checks the window before the mode (`Xi/chgprop.c:110,114`); yserver keeps its `BadMode` precedence and only moves the hook ahead of the class `USE`; `USE` is asked per distinct device inside the class-decode loop (`:929-946`) after the class passes validation, with a lazily created set behind `policies_installed()` as in `SendExtensionEvent` (`:1201-1242`); the separate preflight (`:988-1016`) is removed | new row: classes `[class on 5, class on an invalid device]`, deny `USE 5`: the policy's error, calls `USE 5` (joske's case), and an `expected_denial` callback asserting that the raw trace of the allow-all run has the window `Resource` `SET_ATTR` call before `Device(5, USE)`; plan 1a's existing row (`USE 4, USE 5`, zero-mask class kept) unchanged | `USE` asked after the whole list (returns `BadClass`); `USE` before the window check; zero-mask classes skipped |
| `modifier_mapping_target` decides by `owns_modifier_mapping()`; `set_modifier_mapping`'s doc names it as the pair; on the policy path the caller `debug_assert_eq!(change.is_some(), backend.owns_modifier_mapping())` | plan 1a's `SetModifierMapping`/`SetDeviceModifierMapping` rows with the recording switch on and off pass; with `keymap_auto_repeats` decoupled from the switch, restoring the old probe sends the switch-on XI1 row (`access_device.rs:1194`) to the per-device target and fails | target decided by `keymap_auto_repeats` |
| "Core requests never reach the dispatch hook" covers a core opcode without a device hook again | `tests/extensions.rs:1100-1108` iterates `[108, 200]` (108 = `GetScreenSaver`, no access hook, empty body) | the loop shrunk to one opcode |
| Nits | callers name `crate::core_loop::process_request::emit_device_access_denial` directly and the three re-exports are deleted; the `policies_installed()` guards at `control.rs:139,680` are removed and the stale comment at `:679` updated; core `Bell` and `ChangePointerControl` build `RequestOpcodes::for_request(header)` once | (no behaviour change; the existing rows are the check) |

- [ ] **Step 1 (RED):** the new row in `tests/access_device.rs`, the opcode list and the recording-backend decoupling; run, see the new row fail with `BadClass`. Budget: production insertions ≈ 80–130 lines, mostly mechanical (≈ 38 call-site renames, the reindent of the two unwrapped guards); new test lines ≤ 60.
- [ ] **Step 2:** implement the items above, citing `Xi/chgprop.c:110` and `Xi/grabdev.c:185-189`.
- [ ] **Step 3:** GREEN; gate. Commit `fix(access): #411 follow-ups — interleaved class USE, modifier-map ownership, hook coverage`.

### Task 1: grab mode helper, core grabs, and the grab-state effects

**Files:** Modify `core_loop/process_request/grabs.rs` (`handle_grab_pointer` `:725`, `handle_grab_keyboard` `:1619`, `handle_grab_button` `:1290`, `handle_grab_key` `:1945`), `tests/access_device.rs` (`effects()` `:268`; `pub(super)` on the row constructors and types, and on the `DeviceRow` fields this plan's rows set (denial target, expected calls, `expected_denial`), or setters for them), `tests/access_grabs.rs` (`task8_core_resource_requests_ask_in_protocol_order`, `:453`: its exact hook count gains the trailing `Device` call for opcodes 26, 28, 31, 33 the way it already does for 42). Create `tests/access_device_grabs.rs` (registered in `tests/mod.rs`) for all grab, barrier and hierarchy rows of this plan; `access_device.rs` is 2,592 lines.

**Interfaces:**
- Produces `pub(in crate::core_loop::process_request) fn grab_access_mode(any_sync: bool, force: bool) -> AccessMode` in `grabs.rs` (`GRAB`, `| FREEZE` when `any_sync`, `| FORCE` when `force`); Tasks 2 and 3 call it.
- Produces the grab-state part of `effects()`: a deterministic snapshot (maps converted to `BTreeMap` or key-sorted `Vec` before formatting; reuse the sorted grab snapshot in `access_input_support.rs:1073` if it covers the stores) of every grab store the handlers in this plan write (core and XI active grabs, `button_grabs`, `key_grabs`, `xi1_passive_grabs`, XI1 active device grabs, `xi1_frozen`), and the recording backend's `grab_cursor_calls` (`recording.rs:1079`, outside `calls()`). Every row compares effects, so a check placed after a store, a `retain`, a freeze or a cursor install fails the default denial expectation with no per-row literal. Barriers are not in this string: Task 4 adds them as one typed field.

| Request | Device | Mode | Where |
|---|---|---|---|
| `GrabPointer` | 2 | `GRAB`, `FREEZE` if either mode is 0, `FORCE` if cursor ≠ 0 | after the cursor `USE` check (`:870`), before the status block (`:872`); Xorg `dix/events.c:5283` |
| `GrabKeyboard` | 3 | `GRAB`, `FREEZE` if either mode is 0 | after `:1684`, before the status block (`:1686`) |
| `GrabButton` | 2 | `GRAB`, `FREEZE` if either mode is 0 | after the conflict `BadAccess` (`:1452-1454`), before `retain` (`:1455`); Xorg `dix/grabs.c:547` |
| `GrabKey` | 3 | `GRAB`, `FREEZE` if either mode is 0 | after the conflict `BadAccess` (`:2047`), before `retain` (`:2049`); Xorg `dix/grabs.c:547` |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Device and mode per request | `GrabPointer` with `pointer_mode` async, `keyboard_mode` sync and a cursor (`GRAB \| FREEZE \| FORCE`); `GrabKeyboard` with `keyboard_mode` sync, succeeding (`GRAB \| FREEZE`); `GrabButton` with `pointer_mode` sync and a cursor (`GRAB \| FREEZE`, no `FORCE`); `GrabKey` with `pointer_mode` sync, `keyboard_mode` async (`GRAB \| FREEZE`) | `FREEZE` from one mode only; `FORCE` on a passive grab; wrong master |
| Denied before the status, the store and the cursor | every row's denial: error bytes, effects and event streams equal to before | check after activation, after `set_grab_cursor`, or only on the success path |
| Check runs whatever the status | one extra async row per active-grab status branch, `GrabKeyboard` and `GrabPointer` here (`XIGrabDevice` in Task 2, XI1 `GrabDevice` in Task 3), whose `setup` gives another client an active grab of that device, so the allowed run replies `AlreadyGrabbed`; calls `GRAB` on the device (the main rows stay successful, so a check after activation is still caught there) | check placed inside the success branch |
| Passive re-grab: the old grab survives a denial | the `GrabButton` row's `setup` gives the client an async `GrabButton` on the same button and modifiers; and the `GrabKey` row's `setup` the same for its key: denied effects unchanged | check after `retain` |
| Existing precedence | `GrabPointer` with an unknown cursor under a denying policy: `BadCursor`, zero device calls; `GrabButton` conflicting with a second client's grab (seeded in `setup`), denial targeted at `GRAB 2` with `BadValue`: the baseline `BadAccess` (`expected_denial` = the no-policy run), zero device calls | check moved before validation or before the conflict test |
| Activation, release, replay and thaw ask nothing | already pinned, no new test: `access_input_support::check_hooks` (`:1578`) asserts zero non-`Receive` hooks on every event step and core request step of the real-input scenarios (`R4_REPLAY`, `R5_REPLAY`, `R6_THAW`, `R7_THAW`, the `access_pointer_input`/`access_key_input` rows). Task 2 keeps that assertion intact for those steps | a device check on activation, release, replay or thaw |

- [ ] **Step 1 (RED):** the effects extension, the new file and its rows. Budget: production ≈ 45–80 lines; tests ≤ 3× production.
- [ ] **Step 2:** implement `grab_access_mode` and the four sites with their Xorg citations.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on core grabs`.

### Task 2: XI2 grabs, ungrab and allow

**Files:** Modify `xi/dispatch/grabs.rs` (`handle_xi_grab_device` `:59`, `handle_xi_ungrab_device` `:484`, `handle_xi_allow_events` `:733`, `handle_xi_passive_grab_device` `:829`, `handle_xi_passive_ungrab_device` `:1046`), `xi/dispatch.rs` (passes `access_request` where a handler lacks it), `tests/access_input_support.rs` (`check_hooks`, `:1578`). Rows in `tests/access_device_grabs.rs`.

**Interfaces:** Consumes Task 1's `grab_access_mode` and effects. `check_hooks` today requires exactly one non-`Receive` hook (`Dispatch`) on an extension request step; `XIAllowEvents` (minor 53) and, in Task 3, `AllowDeviceEvents` (minor 19) now add a `Device` call, which breaks `P27_THAWED_XI1_FILTER`, the two `p14_denied_xi2_activating_press_*` rows, `P28_REPLAY` and `R8_REPLAY`. Change `check_hooks` here: on an XI request step with minor 53 the non-`Receive` hooks are exactly `[Dispatch, Device(the request's device, GET_ATTR)]`; every other extension request step keeps exactly `[Dispatch]`; event steps and core request steps keep zero. Task 3 adds minor 19 to the same rule. Counts toward this task's budget.

| Request | Device | Mode | Where |
|---|---|---|---|
| `XIGrabDevice` | the wire device | `GRAB`; `FREEZE` per Global Constraints (master-only paired mode); `FORCE` for a pointer-class device with cursor ≠ 0 | after the window/cursor resource checks (`:125-147`), before the grab status (`:158`); Xorg `Xi/xigrabdev.c:81` + `dix/events.c:5283`, collapsed |
| `XIUngrabDevice`, `XIAllowEvents` | the wire device | `GET_ATTR` | right after the role lookup (`:498`, `:758`), before release or any mode branch |
| `XIPassiveGrabDevice`, grab type 0 or 1 | `passive_grab_device(deviceid, grab_type)` | `GRAB`; `FREEZE` if `grab_mode` is 0 (button) or `grab_mode` or `paired_device_mode` is 0 (key) | once, after `passive_grab_device` (`:934`) and the modifier decode, before the `match` that runs the per-modifier `retain`/`push` (`:965`); Xorg `Xi/xipassivegrab.c:107` + `dix/grabs.c:547`, collapsed |
| `XIPassiveUngrabDevice`, grab type 0 or 1, concrete id | the wire device | `GRAB` | after the role check (`:1067-1097`), before the window check (`:1099`); Xorg `Xi/xipassivegrab.c:317` |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Device and mode per request | `XIGrabDevice` on master 2 with sync paired mode and a cursor (`GRAB \| FREEZE \| FORCE`); `XIGrabDevice` on slave 4 with async `grab_mode`, sync paired mode (`GRAB`); `XIGrabDevice` on 3 with sync `grab_mode`, async paired mode and a cursor (`GRAB \| FREEZE`, no `FORCE`); passive button on slave 4 with `grab_mode` async and `paired_device_mode` sync (`GRAB`); passive key with only `paired_device_mode` sync (`GRAB \| FREEZE`) | paired mode counted on a slave; `FORCE` on a keyboard; `FREEZE` from the wire paired mode on a button grab; key grab ignoring its paired mode |
| Check runs whatever the status | an async `XIGrabDevice` row on 2 whose `setup` gives another client an active grab of 2 (`AlreadyGrabbed`): calls `GRAB 2` | check inside the success branch |
| Wildcards and unsupported types | passive grab on 1 (button), sync `grab_mode`, with the client's own matching button grab seeded in `setup` → `GRAB \| FREEZE 2`, denied effects unchanged (also catches a late check after `button_grabs.retain`); on 0 → `GRAB 0`; grab type 2 (Enter) on 6 → no device call; passive ungrab on 1 → no device call | checking 1 as a device; checking unsupported types; checking wildcard ungrabs |
| Passive grab: one check, before the first removal | the passive key row sends three modifiers and its `setup` holds the client's own grab on the same key and first modifier: calls one `GRAB \| FREEZE 3`; denied effects unchanged | a check inside the per-modifier loop; a check after the first `retain` |
| Ungrab, allow: denied before effect | `setup` seeds what each removes: an owned `XIGrabDevice` on 2 for `XIUngrabDevice`, a sync one for `XIAllowEvents` (an allowed run thaws), an owned passive grab for `XIPassiveUngrabDevice`; denied effects and streams unchanged | check after release, thaw or removal |
| `XIGrabDevice` precedence | allow-all run with a real cursor: the raw trace has the cursor `USE` resource call before the device call (`validate_resource_if_present` lets an unknown cursor through, so there is no `BadCursor` to assert) | the device check moved ahead of the resource checks |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 50–90 lines; tests ≤ 3× production.
- [ ] **Step 2:** implement with citations.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on XI2 grabs, ungrab and allow`.

### Task 3: XI1 grabs, ungrabs and AllowDeviceEvents

**Files:** `tests/access_input_support.rs` (`check_hooks`: minor 19 joins Task 2's exact rule). Modify `xi/dispatch/grabs.rs` (`handle_xi1_grab_device` `:1171`, `handle_xi1_ungrab_device` `:1342`, `handle_xi1_grab_device_key` `:1396`, `handle_xi1_ungrab_device_key` `:1555`, `handle_xi1_grab_device_button` `:1660`, `handle_xi1_ungrab_device_button` `:1812`, `handle_xi1_allow_device_events` `:1906`), `xi/dispatch.rs`. Rows in `tests/access_device_grabs.rs`.

**Interfaces:** Consumes `grab_access_mode` (Task 1). The class-list `USE` uses a local `bool` (only the grabbed device can contribute, so at most one `USE` per request), set only when `policies_installed()`; the existing validation and `xi1_grab_class_mask` are unchanged, and the contribution test (`xi1_class_mask(class) != 0`) runs only on the policy path.

| Request | Device | Mode | Where |
|---|---|---|---|
| `GrabDevice` | the wire device | class `USE` (interleaved, `:1246` loop); then `GRAB`, `FREEZE` if `this_mode` or `other_mode` is 0 | `GRAB` after the existing validation (class loop, window resource check `:1261`), before the status (`:1286`); Xorg `Xi/grabdev.c:123,185` + `dix/events.c:5283` |
| `GrabDeviceKey`, `GrabDeviceButton` | the wire device | class `USE` (interleaved, `:1486` loop and its button twin at `:1741-1750`); then `GRAB`, `FREEZE` if either stored mode is 0 | `GRAB` after the conflict `BadAccess` (`:1523` and twin), before the store; Xorg `Xi/grabdevk.c:112`, `Xi/grabdevb.c:114`, `Xi/exevents.c:2574,2518`, `dix/grabs.c:547` |
| `UngrabDevice`, `AllowDeviceEvents` | the wire device | `GET_ATTR` | right after the device lookup (`:1358`, `:1918`), before the mode/`BadValue` checks; Xorg `Xi/ungrdev.c:97`, `Xi/allowev.c:98` |
| `UngrabDeviceKey`, `UngrabDeviceButton` | the wire (grabbed) device | `GRAB` | right after the grabbed-device lookup (`:1572` and twin), before the modifier-device validation; the modifier device asks nothing |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Device and mode per request | one row each on slave 5 (key) or 4 (button/device); the passive and ungrab rows pass a concrete modifier device (3), not `UseXKeyboard`; the main row of each of `GrabDevice`, `GrabDeviceKey`, `GrabDeviceButton` is synchronous (`GRAB \| FREEZE`); an extra async `GrabDevice` row whose `setup` gives another client an active grab of 4 replies `AlreadyGrabbed` and still calls `GRAB 4` | `FREEZE` dropped in one handler; modifier device checked; check inside the success branch |
| Class `USE` interleaved, contributing classes only | `GrabDevice` with `[DeviceKeyPress on 5, DeviceKeyPress on 5 again, class on an invalid device]`, deny `USE 5`: the policy's error, one `USE 5`; the reverse order: `BadClass`, zero device calls; a list whose only class of 5 has a zero mask: no `USE`, `GRAB 5` asked; the `GrabDeviceKey` row adds a valid class on device 4 next to 5's class: calls `USE 5`, `GRAB \| FREEZE 5`, nothing on 4; for each passive handler one row `[contributing class, class on an invalid device]` with denial targeted at its `USE`: the policy's error | `USE` after the loop (active or either passive handler); per-class repeat; `USE` on non-contributing or foreign-device classes |
| `GrabDeviceButton` class `USE` | its row passes `DeviceButtonPress` on 4 and a valid class on 5: calls `USE 4`, `GRAB \| FREEZE 4`, nothing on 5 | the `USE` check missing from the button loop (`:1741-1757`) |
| Passive re-grab survives a denial | `GrabDeviceKey` and `GrabDeviceButton` main rows' `setup` hold the client's own grab on the same detail and modifiers, and their denial targets the `GRAB \| FREEZE` call (so `USE` passes and the store boundary is reached): denied effects unchanged | check after the removal of the old grab |
| Ungrab, allow: denied before effect | `setup` seeds an owned grab for each ungrab row and a sync XI1 grab on 4 for `AllowDeviceEvents` (an allowed run thaws); denied effects and streams unchanged | check after removal, release or thaw |
| Existing precedence | `GrabDeviceKey` conflicting with a second client's grab, async modes, denial targeted at `GRAB 5` with `BadValue`: the baseline `BadAccess` (`expected_denial` = the no-policy run), calls only the interleaved `USE 5` | `GRAB` moved before the conflict test |

- [ ] **Step 1 (RED):** rows, and minor 19 in `check_hooks`. Budget: production ≈ 70–120 lines; tests ≤ 3× production.
- [ ] **Step 2:** implement with citations.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on XI1 grabs, ungrabs and AllowDeviceEvents`.

### Task 4: barriers, hierarchy; plan closure

**Files:** Modify `core_loop/process_request/shape_xfixes.rs` (`CREATE_POINTER_BARRIER`, `:1194`), `xi/dispatch/focus.rs` (`handle_xi_barrier_release_pointer`, `:506`), `xi/mod.rs` (`handle_xi_change_hierarchy`, `:427`), `xi/dispatch.rs` (`:459`, passes `access_request` to the hierarchy handler), `tests/access_device.rs` (`DenialScript`: an optional ordinal of the matching device call to deny, counted over matching device calls only, not the global hook index; a typed `barriers: Vec<(u32, u32)>` field (barrier id, `release_event_id`, sorted) on `DeviceOutput`, with its `before_` copy on the run: the only place barrier state is captured); `docs/status.md`. Rows in `tests/access_device_grabs.rs`.

| Request | Device | Mode | Where |
|---|---|---|---|
| `XFixesCreatePointerBarrier` | 2 | `READ`, once, only when the device list is nonempty | inside the existing device loop (`:1238`), at the first entry that passes its validation, so an invalid earlier entry keeps `BadDevice` and an invalid later entry comes after the denial (Xorg `Xi/xibarriers.c:594`, lookup then validation per entry) |
| `XIBarrierReleasePointer` | 2 | `READ`, per entry, aliases 0 and 1 included, in entry order | in the entry loop, after the device-id validation (`:516`), before the barrier lookup (`:527`); Xorg `Xi/xibarriers.c:903` |
| `XIChangeHierarchy` `RemoveMaster` | the wire id when `xi1_device_valid` | `DESTROY` | after the `return_mode` `BadValue` (`xi/mod.rs:478-481`, Xorg `Xi/xichangehierarchy.c:240` order), before the existing `BadDevice` rejection (`:482-493`); Xorg `:243`. Bind the validity result once |
| `XIChangeHierarchy` `AttachSlave`/`DetachSlave` | the wire id when valid | `MANAGE` | before the rejection (`:499-507`); Xorg `:361,393` |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Barrier create | `setup` negotiates XFIXES ≥ 5.0; devices `[2]` → `READ 2`; `[]` → no call; `[1, 1]` → one `READ 2`; `[5, 2]` under a denying policy → `BadDevice`, no call; `[0, 5]` under a denying policy → the policy's error | asking on an empty list; per-entry repeat; skipping aliases; check after the whole list; check before validation |
| Release is per entry, in order | `setup`: the client owns barriers B1 and B2 and sets their `event_id` to E1 and E2 directly in state; entries `(0, B1, E1), (1, B2, E2), (2, B1, E1)`; allow-all calls `READ 2` three times; with the second matching `READ 2` denied: error; an `expected_denial` override derives the expected barrier field from the baseline with `B1.release_event_id = E1` and B2's unchanged; the denied run's `Device` and `Resource` calls (ignoring `Dispatch`) are `Device(2) → Resource(B1) → Device(2)` | preflighting every entry; a check after the write; a check after the barrier resource check; deduplicating per device; skipping an alias |
| Hierarchy | `RemoveMaster` on 4 → `DESTROY 4` then `BadDevice` (allowed) or the policy's error (denied); `AttachSlave` on 4 → `MANAGE 4`; `DetachSlave` on 4 → `MANAGE 4`; an unknown id → no call; `AddMaster` → no call; `RemoveMaster` with a bad `return_mode` → `BadValue`, no call | check after the rejection; checking invalid ids; one arm only; wrong mode; check before the `return_mode` test |

- [ ] **Step 1 (RED):** rows and the `DenialScript` ordinal. Budget: production ≈ 30–60 lines; tests ≤ 3× production (the runner change included).
- [ ] **Step 2:** implement with citations.
- [ ] **Step 3:** sweep: list every handler in `grabs.rs`, `xi/dispatch/grabs.rs`, `xi/dispatch/focus.rs`, `xi/mod.rs`, `shape_xfixes.rs` that establishes, removes or changes a grab, a barrier or the hierarchy and is not checked by plans 1a/1b; each must be one of this plan's named exclusions (Global Constraints, "What asks nothing") or a plan-2/plan-3 site. Put the list in the report.
- [ ] **Step 4:** `docs/status.md`: PR 5 plan 1b entry (grab modes and sites, the interleaved class `USE`, barriers, hierarchy, exclusions) with gate numbers.
- [ ] **Step 5:** full gate. Commit `docs(status): access control PR 5 plan 1b`.
