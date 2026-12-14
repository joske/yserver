# Access control PR 5, plan 1b: grab, ungrab, barrier and hierarchy device checks

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every core, XI1 and XI2 request that establishes or removes a grab, the two pointer-barrier requests and the reachable `XIChangeHierarchy` entries ask the device hook (plan 1a) with Xorg's mode; and the follow-ups joske left on #411 are closed first.

**Architecture:** Each site calls `ServerState::check_device` (plan 1a) once, at the point the spec's *Grabs*, *Removing grabs*, *Hierarchy* and barrier rules name, and returns the policy's `DenyError` through the existing `emit_device_access_denial`. Grab modes come from one helper that maps the modes yserver stores and the cursor it keeps to `GRAB | FREEZE | FORCE`. XI1 class lists ask `USE` interleaved with their class validation, as Xorg's `CreateMaskFromList` does; Task 0 builds that shape once and the XI1 grabs reuse it. With no policy installed nothing new runs.

**Tech Stack:** Rust, `yserver-core`; tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` (as on master 9e53fee9): the denial table (l.316–341, including `XIBarrierReleasePointer`), **Device.** first bullet (barriers), *Grabs*, *Removing grabs*, *One check per effective device*, *Hierarchy*. Plan 1a: `docs/superpowers/plans/2026-12-10-access-control-pr5-device-a.md` (runner, effective-device rule, order rule). Survey: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr5/survey.md` §"Core, XI1 and XI2 grabs" (Xorg sites; its yserver line numbers predate #411). Test-size rule: `/home/ariel_santangelo/Projects/claude-scratch/access-control/test-size-rule.md`. joske's merge comment on #411 (2026-12-14): follow-ups 2, 3, 5 and the nits are Task 0; 1 (precedence wording) and 4 (`SetDeviceModifierMapping` `GET_ATTR 3` without XKB) are PR-text items for this PR's body; 6 (core XTEST `FakeInput` is gated only at extension dispatch) goes to the PR 6 spec.

## Global Constraints

- **Plan 1a's constraints hold unchanged:** effective device, one check per effective device and purpose, the three insertion points, denial outcomes, no-policy parity, device ids (masters 2/3, XTEST 4 = pointer, 5 = keyboard, physical pointer 6), Xorg 21.1.24 citations, reuse, signed commits with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By:`, no `YSERVER_*` env vars, the per-task gate (`cargo +nightly fmt --all`, `cargo build --bin yserver` alone, `cargo clippy --all-targets -- -D warnings`, `cargo test -p yserver-core --lib`), and the last task's full gate (workspace `--features xdmcp`, lavapipe `-- --ignored`, `-p yserver --test render_acceptance -- --ignored`, FreeBSD clippy, `just man`).
- **Grab mode.** `GRAB`, plus `FREEZE` when a mode yserver stores for the grab is synchronous, plus `FORCE` only on an active grab whose cursor yserver keeps (core `GrabPointer` and `XIGrabDevice` with a cursor other than `None`). Passive grabs never ask `FORCE` (yserver discards their cursor). Sync is `0` in core, XI1 and XI2 wire modes. Stored modes: core active and passive grabs store both modes; XI1 active and passive grabs store `this_mode` and `other_mode`; `XIGrabDevice` stores `grab_mode` and `paired_device_mode`; an XI2 passive **button** grab stores its paired mode as async (`xi/dispatch/grabs.rs:987`), so only its own `grab_mode` counts; an XI2 passive **key** grab stores both (`:1012-1013`).
- **Grab device.** Core pointer grabs (`GrabPointer`, `GrabButton`) check master 2, core keyboard grabs (`GrabKeyboard`, `GrabKey`) master 3. XI1 and `XIGrabDevice`/`XIUngrabDevice`/`XIAllowEvents` check the concrete wire device. `XIPassiveGrabDevice` checks the device the grab is stored on (`passive_grab_device`, `xi/dispatch/grabs.rs:821`): `XIAllMasterDevices` (1) → master 2 or 3 by grab type, `XIAllDevices` (0) → `0` itself, a concrete id → that id. `XIPassiveUngrabDevice` on 0 or 1 asks nothing.
- **Where each check goes.** Active grabs: once, after the request's existing validation (including window, confine-to and cursor resource checks) and before the grab status is evaluated (Xorg `dix/events.c:5280-5283`). Passive grabs: once, after the existing foreign-conflict `BadAccess` and before the first existing grab is removed or the new one stored (Xorg `dix/grabs.c:540-547`); `XIPassiveGrabDevice` has no conflict pass, so before its first `retain`. Ungrab and allow requests: plan 1a's point (a), right after the existing device lookup/role check, before the remaining parameter and window checks (Xorg `Xi/ungrdev.c:97`, `Xi/allowev.c:98`, `Xi/xigrabdev.c:162`, `Xi/xiallowev.c:89`, `Xi/ungrdevk.c:107`, `Xi/ungrdevb.c:105`, `Xi/xipassivegrab.c:317`).
- **XI1 class lists ask `USE` interleaved with validation.** In the existing loop that validates the class list, a class whose device passes validation and that contributes to what the handler stores asks `USE` on its device the first time that device appears, before the next class is validated; so `[denied device, invalid class]` returns the denial and `[invalid class, denied device]` returns `BadClass` (Xorg `Xi/grabdev.c:185-189`). "Contributes" is the handler's own rule: for XI1 grabs, a class of the grabbed device with a nonzero `xi1_class_mask` (`xi/mod.rs:152`); for `ChangeDeviceDontPropagateList`, every class that passes validation, zero-mask ones included (plan 1a ruling). The `USE` calls are separate from the grab's `GRAB` call (different purpose).
- **What asks nothing:** core `UngrabPointer`/`UngrabKeyboard`/`UngrabButton`/`UngrabKey`, core `AllowEvents`, `ChangeActivePointerGrab`, grab activation (passive or implicit), release, replay and thaw (spec *Removing grabs*); XI2 passive types other than button (0) and keycode (1); the XI1 modifier device of `GrabDeviceKey`/`GrabDeviceButton` and their ungrabs (validated then discarded); `XIChangeHierarchy` `AddMaster`; barrier device ids the handler does not validate.
- **Denial outcomes:** every site in this plan returns the policy's `DenyError` with the request's opcodes; never a grab status, never `BadDevice`/`BadClass`. `XIBarrierReleasePointer` entries before the denied one keep their effect (spec table).

## Review Focus

1. A grab stored, replaced or activated before the check (passive re-grab by the same client with a different mode, denied: the old grab must survive).
2. `FREEZE`/`FORCE` computed from the wire instead of what yserver stores (XI2 passive button grab with a sync paired mode must not ask `FREEZE`; a passive core `GrabButton` with a cursor must not ask `FORCE`).
3. A check that overrides existing precedence: a foreign-conflict `BadAccess` on a passive grab, or a `BadCursor`/`BadWindow` on an active grab, must still win over a denial with zero device calls.
4. A device hook asked on the input path (passive activation through injected input, core `AllowEvents` thaw): zero device calls.
5. A wildcard or ignored operand checked as a concrete id (`XIPassiveUngrabDevice` on 1, `XIPassiveGrabDevice` grab type 2).

---

### Task 0: #411 follow-ups

**Files:** Modify `core_loop/process_request/xi/dispatch/events.rs` (`handle_xi1_change_device_dont_propagate_list`, `:890`), `backend/trait_def.rs` (`:3280-3298`), `backend/recording.rs` (`:3172-3199`), `crates/yserver/src/kms/render/backend/trait_impl.rs` (`:2055-2064`), `core_loop/process_request/input_ctl.rs` (`modifier_mapping_target`, `:673`, and the `Bell`/`ChangePointerControl` handlers), `xi/dispatch/control.rs` (`:139`, `:680` guards), `xi/mod.rs:15`, `xi/dispatch.rs:29`, `xi/dispatch/props.rs:21` and their callers, `tests/extensions.rs` (`:449`).

**Interfaces:** Produces `Backend::owns_modifier_mapping(&self) -> bool` (default `false`; the KMS backend `true`; the recording backend returns its `modifier_mapping_xkb` switch) and the interleaved class-list `USE` shape that Task 3 reuses (the existing `check_device_use_once`, `events.rs:32`, called inside a validation loop).

| Decision | The one check | Mutation it must catch |
|---|---|---|
| `ChangeDeviceDontPropagateList` asks `USE` per distinct device inside its class-decode loop (`events.rs:925-946`), after the class passes validation; the separate preflight (`:988-1016`) is removed | new row: classes `[class on 5, class on an invalid device]`, deny `USE 5`: the policy's error, calls `USE 5` (joske's case); plan 1a's existing row (`USE 4, USE 5`, zero-mask class kept) unchanged | `USE` asked after the whole list (returns `BadClass`); zero-mask classes skipped |
| `modifier_mapping_target` decides by `owns_modifier_mapping()`; `set_modifier_mapping` doc names it as the pair, and its caller `debug_assert!`s that `Some` is returned only when `owns_modifier_mapping()` | plan 1a's `SetModifierMapping`/`SetDeviceModifierMapping` rows (switch on and off) pass unchanged | target decided by `keymap_auto_repeats` (compile-level: the function no longer calls it) |
| "Core requests never reach the dispatch hook" covers a core opcode without a device hook again | `tests/extensions.rs:449` iterates `[108, 200]` (108 = `GetScreenSaver`) | the loop shrunk to one opcode |
| Nits | callers name `crate::core_loop::process_request::emit_device_access_denial` directly and the three re-exports are deleted; the `policies_installed()` guards at `control.rs:139,680` are removed (`check_device` returns first); core `Bell` and `ChangePointerControl` build `RequestOpcodes::for_request(header)` once | (no behaviour change; the existing rows are the check) |

- [ ] **Step 1 (RED):** the new `ChangeDeviceDontPropagateList` row in `tests/access_device.rs` and the opcode list; run, see the row fail with `BadClass`. Budget: production ≈ 30–60 lines (net, deletions counted); tests ≤ 3× production.
- [ ] **Step 2:** implement the five items above, citing `Xi/grabdev.c:185-189` at the interleaved check.
- [ ] **Step 3:** GREEN; gate. Commit `fix(access): #411 follow-ups — interleaved class USE, modifier-map ownership, hook coverage`.

### Task 1: grab mode helper, core grabs, and the grab-state effects

**Files:** Modify `core_loop/process_request/grabs.rs` (`handle_grab_pointer` `:725`, `handle_grab_keyboard` `:1619`, `handle_grab_button` `:1290`, `handle_grab_key` `:1945`), `tests/access_device.rs` (`effects()` `:268`, and `pub(super)` on the row constructors `row`/`drow` and the types a second file needs). Create `tests/access_device_grabs.rs` (registered in `tests/mod.rs`) for all grab, barrier and hierarchy rows of this plan; `access_device.rs` is 2,592 lines.

**Interfaces:**
- Produces `pub(in crate::core_loop::process_request) fn grab_access_mode(any_sync: bool, force: bool) -> AccessMode` in `grabs.rs` (`GRAB`, `| FREEZE` when `any_sync`, `| FORCE` when `force`); Tasks 2 and 3 call it.
- Produces the grab-state part of `effects()`: a `Debug` snapshot of every grab store the handlers in this plan write (core and XI active grabs, `button_grabs`, `key_grabs`, `xi1_passive_grabs`, XI1 active device grabs, freeze state) and of `pointer_barriers` (each barrier's `release_event_id`). Because every row compares effects, a check placed after a store, a `retain` or a freeze fails the default denial expectation with no per-row literal.

| Request | Device | Mode | Where |
|---|---|---|---|
| `GrabPointer` | 2 | `GRAB`, `FREEZE` if either mode is 0, `FORCE` if cursor ≠ 0 | after the cursor `USE` check (`:870`), before the status block (`:872`); Xorg `dix/events.c:5283` |
| `GrabKeyboard` | 3 | `GRAB`, `FREEZE` if either mode is 0 | after `:1684`, before the status block (`:1686`) |
| `GrabButton` | 2 | `GRAB`, `FREEZE` if either mode is 0 | after the conflict `BadAccess` (`:1452-1454`), before `retain` (`:1455`); Xorg `dix/grabs.c:547` |
| `GrabKey` | 3 | `GRAB`, `FREEZE` if either mode is 0 | after its conflict `BadAccess`, before its `retain`; Xorg `dix/grabs.c:547` |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Device and mode per request | one row per request with async modes, plus `GrabPointer` sync + cursor (`GRAB \| FREEZE \| FORCE`), `GrabButton` sync with a cursor (`GRAB \| FREEZE`, no `FORCE`), `GrabKey` with only the keyboard mode sync (`GRAB \| FREEZE`) | `FREEZE` from one mode only; `FORCE` on a passive grab; wrong master |
| Denied before the status, the store and the cursor | every row's denial: error bytes, effects (grab snapshot, recorded `set_grab_cursor`) and event streams equal to before | check after activation or after `set_grab_cursor` |
| Passive re-grab: the old grab survives a denial | `setup`: the client holds `GrabButton` button 1 async; request the same button sync, denied: grab snapshot unchanged | check after `retain` |
| Existing precedence | `GrabPointer` with an unknown cursor under a denying policy: `BadCursor`, zero device calls; `GrabButton` conflicting with a second client's grab (seeded in `setup`) under a policy that denies with `BadValue`: `BadAccess`, zero device calls | check moved before validation or before the conflict test |
| Activation asks nothing | `setup`: `GrabButton` button 1 sync; requests: core XTEST `FakeInput` button 1 press and release, then core `AllowEvents(ReplayPointer)`: allow-all call list has no device call | a device check on activation, release or thaw |

- [ ] **Step 1 (RED):** the effects extension, the new file and its rows. Budget: production ≈ 45–80 lines; tests ≤ 3× production (effects and visibility changes count).
- [ ] **Step 2:** implement `grab_access_mode` and the four sites with their Xorg citations.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on core grabs`.

### Task 2: XI2 grabs, ungrab and allow

**Files:** Modify `xi/dispatch/grabs.rs` (`handle_xi_grab_device` `:59`, `handle_xi_ungrab_device` `:484`, `handle_xi_allow_events` `:733`, `handle_xi_passive_grab_device` `:829`, `handle_xi_passive_ungrab_device` `:1046`), `xi/dispatch.rs` (passes `access_request` where a handler lacks it). Rows in `tests/access_device_grabs.rs`.

**Interfaces:** Consumes Task 1's `grab_access_mode` and effects.

| Request | Device | Mode | Where |
|---|---|---|---|
| `XIGrabDevice` | the wire device | `GRAB`, `FREEZE` if `grab_mode` or `paired_device_mode` is 0, `FORCE` if cursor ≠ 0 | after the window/cursor resource checks (`:131` block), before the grab status (`:158`); Xorg `Xi/xigrabdev.c:81` + `dix/events.c:5283`, collapsed |
| `XIUngrabDevice`, `XIAllowEvents` | the wire device | `GET_ATTR` | right after the role lookup (`:498`, `:758`), before release or any mode branch |
| `XIPassiveGrabDevice`, grab type 0 or 1 | `passive_grab_device(deviceid, grab_type)` | `GRAB`; `FREEZE` if `grab_mode` is 0 (button) or `grab_mode` or `paired_device_mode` is 0 (key) | after `passive_grab_device` (`:934`) and the modifier decode, before the first `retain` (`:970`, `:997`); Xorg `Xi/xipassivegrab.c:107` + `dix/grabs.c:547`, collapsed |
| `XIPassiveUngrabDevice`, grab type 0 or 1, concrete id | the wire device | `GRAB` | after the role check (`:1067-1097`), before the window check (`:1099`); Xorg `Xi/xipassivegrab.c:317` |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Device and mode per request | one row each; `XIGrabDevice` sync paired mode + cursor (`GRAB \| FREEZE \| FORCE`); passive button with `grab_mode` async and `paired_device_mode` sync (`GRAB` only); passive key with only `paired_device_mode` sync (`GRAB \| FREEZE`) | `FREEZE` from the wire paired mode on a button grab; key grab ignoring its paired mode |
| Wildcards | passive grab on 1 (button) → `GRAB 2`; on 0 → `GRAB 0`; grab type 2 (Enter) on 6 → no device call; passive ungrab on 1 → no device call | checking 1 as a device; checking unsupported types; checking wildcard ungrabs |
| Denied before effect | each row's denial: effects and streams equal to before (no grab, no crossing/NotifyGrab, no release, no thaw); for `XIAllowEvents`, `setup` holds a sync `XIGrabDevice` on 2 so an allowed run thaws | check after release, thaw or store |
| `XIGrabDevice` precedence | unknown cursor under a denying policy: `BadCursor`, zero device calls | check before the resource checks |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 50–90 lines; tests ≤ 3× production.
- [ ] **Step 2:** implement with citations.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on XI2 grabs, ungrab and allow`.

### Task 3: XI1 grabs, ungrabs and AllowDeviceEvents

**Files:** Modify `xi/dispatch/grabs.rs` (`handle_xi1_grab_device` `:1171`, `handle_xi1_ungrab_device` `:1342`, `handle_xi1_grab_device_key` `:1396`, `handle_xi1_ungrab_device_key` `:1555`, `handle_xi1_grab_device_button` `:1660`, `handle_xi1_ungrab_device_button` `:1812`, `handle_xi1_allow_device_events` `:1906`), `xi/dispatch.rs`. Rows in `tests/access_device_grabs.rs`.

**Interfaces:** Consumes `grab_access_mode` (Task 1) and Task 0's interleaved class-list `USE` (`check_device_use_once` inside the class loop).

| Request | Device | Mode | Where |
|---|---|---|---|
| `GrabDevice` | the wire device | class `USE` (interleaved, `:1246` loop); then `GRAB`, `FREEZE` if `this_mode` or `other_mode` is 0 | `GRAB` after the class loop and the window check, before the status (`:1286`); Xorg `Xi/grabdev.c:123,185` + `dix/events.c:5283` |
| `GrabDeviceKey`, `GrabDeviceButton` | the wire device | class `USE` (interleaved, `:1486` loop and its button twin); then `GRAB`, `FREEZE` if either stored mode is 0 | `GRAB` after the conflict `BadAccess` (`:1523` and twin), before the store; Xorg `Xi/grabdevk.c:112`, `Xi/exevents.c:2574,2518`, `dix/grabs.c:547` |
| `UngrabDevice`, `AllowDeviceEvents` | the wire device | `GET_ATTR` | right after the device lookup (`:1358`, `:1918`), before the mode/`BadValue` checks; Xorg `Xi/ungrdev.c:97`, `Xi/allowev.c:98` |
| `UngrabDeviceKey`, `UngrabDeviceButton` | the wire (grabbed) device | `GRAB` | right after the grabbed-device lookup (`:1572` and twin), before the modifier-device validation; the modifier device asks nothing |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Device and mode per request | one row each on slave 5 (key) or 4 (button/device), async; one sync row per grab family (`GRAB \| FREEZE`) | `FREEZE` dropped; modifier device checked |
| Class `USE` interleaved | `GrabDevice` with `[DeviceKeyPress on 5, class on an invalid device]`, deny `USE 5`: the policy's error, calls `USE 5`; the reverse order: `BadClass`, zero device calls; a list whose only class of 5 has a zero mask: no `USE` call, `GRAB 5` asked | `USE` after the loop; `USE` on non-contributing classes |
| Denied before effect | each row's denial: effects and streams equal to before; `AllowDeviceEvents` `setup` holds a sync XI1 grab on 4 so an allowed run thaws | check after store, release or thaw |
| Existing precedence | `GrabDeviceKey` conflicting with a second client's grab under a `BadValue`-denying policy: `BadAccess`, calls only the interleaved `USE` | `GRAB` moved before the conflict test |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 70–120 lines; tests ≤ 3× production.
- [ ] **Step 2:** implement with citations.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): device checks on XI1 grabs, ungrabs and AllowDeviceEvents`.

### Task 4: barriers, hierarchy; plan closure

**Files:** Modify `core_loop/process_request/shape_xfixes.rs` (`CREATE_POINTER_BARRIER`, `:1194`), `xi/dispatch/focus.rs` (`handle_xi_barrier_release_pointer`, `:506`), `xi/mod.rs` (`handle_xi_change_hierarchy`, `:427`); `docs/status.md`. Rows in `tests/access_device_grabs.rs`.

| Request | Device | Mode | Where |
|---|---|---|---|
| `XFixesCreatePointerBarrier` | 2 | `READ`, once, only when the device list is nonempty | inside the existing device loop (`:1238`), at the first entry that passes its validation, so an invalid earlier entry keeps `BadDevice` (Xorg `Xi/xibarriers.c:594`, lookup then validation per entry) |
| `XIBarrierReleasePointer` | 2 | `READ`, per entry, aliases 0 and 1 included, in entry order | in the entry loop, after the device-id validation (`:516`), before the barrier lookup (`:527`); Xorg `Xi/xibarriers.c:903` |
| `XIChangeHierarchy` `RemoveMaster` | the resolved id | `DESTROY` | when `xi1_device_valid`, before the existing `BadDevice` rejection (`xi/mod.rs:478-485`); Xorg `Xi/xichangehierarchy.c:243` |
| `XIChangeHierarchy` `AttachSlave`/`DetachSlave` | the resolved id | `MANAGE` | when `xi1_device_valid`, before the rejection (`:491-497`); Xorg `:361,393` |

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Barrier create | devices `[2]` → `READ 2`; `[]` → no call; `[2, 2]` → one `READ 2`; `[5, 2]` under a denying policy → `BadDevice` and no call | asking on an empty list; per-entry repeat; check before validation |
| Release is per entry, not a preflight | `setup`: the client owns barrier B, and sets B's `event_id` to E directly in state (a barrier hit is not needed); entries `(2, B, E)`, `(2, B, E)` with the second `READ 2` denied (scripted denial on the second call): error; effects show B's `release_event_id = E` (comment: the grab-state snapshot makes the first entry's effect visible) | preflighting every entry before the first effect; deduplicating per device |
| Hierarchy | `RemoveMaster` on 4 → calls `DESTROY 4`, then `BadDevice` (allowed) or the policy's error (denied); `DetachSlave` on 4 → `MANAGE 4`; an unknown id → no call; `AddMaster` → no call | check after the rejection; checking invalid ids; wrong mode |

- [ ] **Step 1 (RED):** rows. Budget: production ≈ 30–60 lines; tests ≤ 3× production. Target the second call with the runner's existing `DenialScript::errors_by_call`; if it cannot express allow-then-deny, extend it here (the runner's interface stays; the change counts toward the budget).
- [ ] **Step 2:** implement with citations.
- [ ] **Step 3:** sweep: list every handler in `grabs.rs`, `xi/dispatch/grabs.rs`, `xi/dispatch/focus.rs`, `xi/mod.rs`, `shape_xfixes.rs` that establishes, removes or changes a grab, a barrier or the hierarchy and is not checked by plans 1a/1b; each must be one of this plan's named exclusions (Global Constraints, "What asks nothing") or a plan-2/plan-3 site. Put the list in the report.
- [ ] **Step 4:** `docs/status.md`: PR 5 plan 1b entry (grab modes and sites, the interleaved class `USE`, barriers, hierarchy, exclusions) with gate numbers.
- [ ] **Step 5:** full gate. Commit `docs(status): access control PR 5 plan 1b`.
