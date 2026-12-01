# Access control PR 4c part 2, plan 1: follow-ups and keyboard delivery under denial

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the 4c part 1 leftovers, then make a Receive denial take part in the keyboard routing decisions (focused walk, XI2-over-core shadowing, grabbed natural walk, grab-window delivery, raw key legs) as the approved spec section says.

**Architecture:** A routing decision asks Receive once per recipient and form at the window it is deciding about, and the write uses the recipients that decision allowed, through the existing unchecked writer. With no policy installed `check_receive` returns `Allow` without calling anything, so every decision takes today's inputs and the bytes stay identical.

**Tech Stack:** Rust, yserver-core (`core_loop/key_fanout.rs`, `core_loop/fanout.rs`), the access layer from PR 4a (`ServerState::check_receive`, `EventSubject`, `EventBatch`, `EventDescription`).

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md`, section "Input delivery under denial" (lines 353–527), approved by the user on 2026-11-25 and merged in #389.

**Series context:** 4c part 2 is three plans in one PR: this plan (keyboard), plan 2 (pointer, including the XI1 router `xi1_route_device_event`, which keys share), plan 3 (replay, thaw, freeze). The XI1 key leg (`deliver_xi1_focused_key`) is NOT converted here; plan 2 converts the shared router.

## Global Constraints

- With no policy, and with an allow-all policy, every scenario's bytes on every client and the grab/freeze/focus state equal today's (spec l.357–359).
- A denied copy is a non-delivery: it does not stop a walk, shadow another form, qualify an owner, or reject a grab (spec l.370–373).
- A selection that stops a walk or shadows another form without producing bytes (synthetic-repeat release suppression: XI2 release, or core release for a detectable-repeat client) still does so, and Receive is NOT asked for it (spec l.374–380).
- One Receive result per recipient per form per delivery attempt; the write reuses it. A grab-window fallback is a distinct attempt with a fresh check (spec l.381–385).
- Subject is `EventSubject::Window(<event window>)` for cooked keys; `EventSubject::Window(ROOT_WINDOW)` for raw root copies; `EventSubject::Window(<grab window>)` for the raw grab-window fallback (spec l.455–461).
- Descriptions: core key = `EventDescription::core(2)` / `core(3)` (KeyPress/KeyRelease); XI2 = `crate::xinput::xi2_event_description(evtype)`.
- Keep every encoder, the write order (core before XI2 at a window, slave form before master), and the per-client detectable-repeat eligibility.
- No new `YSERVER_*` environment variables. Reuse first: new code only where a decision needs a Receive result it cannot get today.
- Tests drive production entries (`key_event_fanout_to_state`, requests through `NotifyFixture::request`), not private helpers; each test names the mutation it kills. Cite Xorg at tag `xorg-server-21.1.24` as `dix/events.c:<line>`, never local paths.
- Commits signed (`-S`), trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude Haiku 5.5`. No session URL.
- Gate per task: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --bin yserver` (alone, not with test features), `cargo test -p yserver-core --lib -- <task filter>` and the whole `cargo test -p yserver-core --lib`. Task 1 and Task 4 also run `cargo test --workspace --features xdmcp` (Task 1 deletes a pub fn). The CI `--ignored` lavapipe suite and loaded runs are the PR gate at the end of plan 3.
- Replay (`replay_frozen_key_to_focus_after_transition`) is converted here through `deliver_key_to_window`; plan 3 adds replay tests and does not convert it again.

## Review Focus

1. A client that selects both XI2 (master and slave forms) and core at one window: its XI2 forms share subject and description, so they get ONE check; allowed → both XI2 copies written and core shadowed with no core check recorded; denied → no XI2 copy and core reopened and checked.
2. A synthetic-repeat release where the only selector at the pointer window is XI2: the walk still stops there, nothing is written, no Receive call is recorded.
3. `owner_events` grab whose owner selected at a lower window and a foreign client at the same window is denied: the owner still gets it at that window; the foreign denial must not turn into a rejection.
4. A Receive check must never run for a client the code then does not write to for another reason (dead client, suppressed form): the trace would show a phantom check.
5. Passive key grab activation with the owner denied: the grab still activates, a sync grab still freezes with the stored event, and focus selectors get nothing.

---

### Task 1: 4c part 1 follow-ups

**Files:**
- Modify: `docs/status.md` (new entry for 4c part 1, #389, merged as 3e09d8a9)
- Modify: `crates/yserver-core/src/core_loop/fanout.rs:434`, `:479–539`
- Modify: `crates/yserver-core/src/core_loop/process_request/tests/{access_crossing_notify.rs, access_xi_notify.rs, access_notify_support.rs, xi2.rs}`

- [ ] **Step 1: status.md.** One entry in the existing style: PR #389, the three areas (XI device notifications; crossings, focus, barriers, root/COW ConfigureNotify; native XKB), the subject rules (device subject for once-per-client XI notifications, XKB subject device 1), and "pointer, keyboard and replay delivery follow in the next PR". No task or plan references.
- [ ] **Step 2: F1.** `emit_xi2_focus_event_to_state` builds `EventDescription::extension(35, xi2_major_opcode, evtype)` inline (`fanout.rs:434`). Give `xi2_event_description` an opcode-taking sibling or parameter so both call sites share one constructor; the existing XI2 focus rows must still pass.
- [ ] **Step 3: delete `emit_xi2_device_changed_slave_pointer`** (`fanout.rs:479`) and `build_slave_pointer_class_block` (`:540`) if nothing else uses it. No production caller; it writes a little-endian class block to big-endian clients. Delete its tests in `xi2.rs` (`:2987–3130`) and the row at `access_xi_notify.rs:1145`. `cargo build --bin yserver` and the XI suites must stay green.
- [ ] **Step 4: test minors** (each only if still present after the #389 compaction; if gone, say so in the report):
  - `access_crossing_notify.rs`: the `pointer_root` assertion message that credits MotionNotify with moving it: it only stays.
  - C5 keyboard re-grab stream literal built twice: build it once.
  - m1: C4 with `xi = true` asserts XI2 frames exist (extend `core_details` to XI2 frames).
  - m2: the re-grab test makes ALLOWED select XI2 focus on both windows, and asserts no Receive call names ALLOWED.
  - m3: in the R2+R3+R4 row, ALLOWED also selects the COW and its parent, and its R3/R4 copies are asserted.
  - m5: add `dec16`/`dec32` beside `enc16`/`enc32` in `access_notify_support.rs` and use them for the duplicated readers (`read_u16`, `read_u32`, the inline decode in `xi2_describe`, the hard-coded `u16::from_be_bytes([frame[8], frame[9]])`).
  - X5b: drop the tautological `no_policy.1.is_empty()` assertion.
  - m4 (macro shapes) stays as is: readability only, and joske's XKB file has no macros.
- [ ] **Step 5: gate and commit.** Commits: `docs(status): access control PR 4c part 1`, `refactor(xi): one XI2 event description constructor`, `refactor(xi): drop the test-only slave DeviceChanged emitter`, `test(access): 4c part 1 review minors`.

### Task 2: Receive-aware focused key delivery

**Files:**
- Modify: `crates/yserver-core/src/core_loop/fanout.rs` (one helper)
- Modify: `crates/yserver-core/src/core_loop/key_fanout.rs` (`deliver_key_to_window` :709, `focused_walk_target` :1500, `key_selectors` :1543, callers :560, :651, :690)
- Create: `crates/yserver-core/src/core_loop/process_request/tests/access_key_input.rs` (+ `mod` line in `tests/mod.rs`)

**Interfaces:**
- Produces: `pub(crate) fn receive_allows(state: &ServerState, client: ClientId, subject: EventSubject, events: &EventBatch<'_>) -> bool` in `fanout.rs` (`!matches!(check_receive(.., state.receive_request), Deny)`; `true` without asking when no policy is installed). Plan 2 uses it.
- Produces: `struct KeyCopies { core: Vec<ClientId>, xi2: Vec<(u16 /*device*/, u16 /*source*/, Vec<ClientId>)>, stops: bool }` and `fn key_copies_at(state, event, window, include_master_form, include_core_form, synthetic_repeat) -> KeyCopies` in `key_fanout.rs`: the per-window plan, checked once.
- Produces: `fn write_key_copies(state, event, window, copies: &KeyCopies, synthetic_repeat) -> Vec<ClientId>`: the existing writes, unchecked, on the allowed lists.
- Produces (test support): an input scenario harness in `access_key_input.rs`: build windows and selections through requests, set focus and pointer position, install a policy that denies a set of `(client, subject, EventDescription)`, drive `key_event_fanout_to_state`, return per-client `(description, event window)` frames and the Receive trace. Reuse the `NotifyFixture` helpers (`request`, `install_policy`, `receive_trace`, `split_frames`, `dec16`/`dec32`). Compare traces per client (`by_client`, as `Order::PerClient`), since `state.clients` is a HashMap. Keep only key and raw-key descriptions in the trace: drop the slave-switch DeviceChanged, XKB StateNotify and focus calls the same dispatch makes. Synthetic-repeat rows drive `key_event_fanout_after_transition(.., synthetic_repeat = true)`; a slave origin is `InputOrigin::XTest(5)`. Every scenario also runs with no policy and allow-all and asserts identical bytes. Plan 2 moves it to a shared `access_input_support.rs` if it needs it.

Rules `key_copies_at` implements:
- Per client at `window`, its XI2 forms (filtered by `include_master_form`) produce copies unless suppressed (synthetic release). The forms share subject and description, so the client's XI2 copies get one check, reused for every form written to it. A client with allowed XI2 copies, or a suppressed XI2 selection, shadows core.
- The core copy (if `include_core_form`, the client selected core, it is not shadowed, and the detectable-repeat rule does not suppress it) is checked.
- `stops` is per selection, not per client. Every selection at `window` counted by today's `key_selectors` (core mask, any XI2 form, whatever the include flags) stops the walk if it produces no copy or its copy is allowed. A selection produces no copy when an include flag excludes its form, when the synthetic-release rule suppresses it, or when an allowed or suppressed XI2 selection shadows it. `stops` is false only when every selection there produced a copy and every copy was denied.
- Put the per-selection predicate in one function that Task 3 reuses. Check a client's core copy only when it is not shadowed. A denied XI2 copy reopens core, and core is then checked.
- With no policy, `core`/`xi2` lists equal today's `core_targets`/`targets` and `stops == !key_selectors(..).is_empty()`.

`focused_walk_target` takes the include flags and `synthetic_repeat` from its caller and returns `(ResourceId, KeyCopies)`: the first window in today's bounded chain whose copies `stops`, with those copies; otherwise the focus and its copies (no separate direct attempt, spec l.409–413). `deliver_key_to_window` becomes `key_copies_at` + `write_key_copies`; callers that pass a target directly (replay at :690, slave path at :560) call it the same way.

- [ ] **Step 1: failing tests** in `access_key_input.rs`, each a scenario row (no policy == allow-all bytes asserted for every row):
  - `k1_denied_pointer_window_selector_advances_the_focus_walk`: focus F, pointer in child C ⊂ F; A selects KeyPress on C, B on F; deny A at C → B gets the press at F, A nothing; trace = [A@C core, B@F core]. Kills: `stops` ignoring denial.
  - `k2_one_allowed_selector_stops_the_walk`: A and B on C, D on F; deny A → B at C, D nothing. Kills: `stops` requiring all allowed.
  - `k3_denied_xi2_copy_reopens_core_for_that_client`: A selects XI2 KeyPress (master) and core on C; deny A's XI2 → A gets core at C; deny both → walk continues to F. Kills: shadow computed from selection.
  - `k4_xi2_forms_share_one_check`: A selects master and slave XI2 and core on C (slave keyboard origin, master transition accepted). Allowed → A gets both XI2 copies, no core copy, trace has exactly one call for A (XI2@C). XI2 denied → A gets only core at C, trace = [A XI2@C, A core@C]. Kills: one check per form; core check while shadowed. Review focus 1.
  - `k5_suppressed_repeat_release_stops_without_a_check`: synthetic repeat release; A selects only XI2 KeyRelease on C, B core on F → nothing written, trace has no call for A, B nothing. Second row: A core on C with detectable repeat → same. Kills: asking Receive for a no-copy selection; treating no-copy as non-stop.
  - `k5b_form_excluded_by_the_include_flags_still_stops`: the slave path with the master transition rejected (`key_fanout.rs:556–562`), driven by `key_event_fanout_after_transition(.., master_transition_accepted = false, ..)` with `InputOrigin::XTest(5)`. A selects slave XI2 KeyPress (denied) and core on C; core is excluded on this path, so it produces no copy. B selects slave XI2 on F. Expected: the walk stops at C, nothing is written, and B gets nothing. Kills: a per-client `stops` (under that mutation, B gets the press at F).
  - `k5c_slave_paths`: the same slave origin goes through an exact slave XI2 grab (`:540–555`), and then through the slave focus path. Both reach their recipient with allow-all, and a denial drops the copy. Kills: the slave grab write left unchecked, and the slave focus path skipping `key_copies_at`.
  - `k6_all_denied_lands_on_focus`: A selects on C, and A and B select on F (the focus). A is denied everywhere. The walk passes C and lands on F, which still stops because B is allowed there. B gets the press at F. Second row: only A selects (on C and F), and A is denied. The attempt lands on the focus, nothing is written, and the trace shows A@C and A@F.
- [ ] **Step 2:** run `cargo test -p yserver-core --lib access_key_input`. Expected: k1, k2, k3, k5b, k5c and k6 FAIL (denied clients still stop, shadow and receive). k4 and k5 may pass only on their allow paths.
- [ ] **Step 3: implement** `receive_allows`, `KeyCopies`, `key_copies_at`, `write_key_copies`, and the `focused_walk_target` change. The focus/slave/replay callers write the copies their target decision computed (no second check).
- [ ] **Step 4:** run the filter and the whole `--lib` suite. Expected: PASS; existing `key_fanout` tests unchanged.
- [ ] **Step 5: commit** `feat(access): Receive decides the focused key walk and form shadowing`.

### Task 3: grabbed key delivery

**Files:**
- Modify: `crates/yserver-core/src/core_loop/key_fanout.rs` (`deliver_key_to_grab_owner` :831, `key_grabbed_natural_target` :1570, `deliver_routed_key_with_master_status` :523–642)
- Test: `access_key_input.rs`

**Interfaces:**
- Consumes: `receive_allows`, harness (Task 2).
- Produces: `key_grabbed_natural_target(state, event, owner, via_xi2, synthetic_repeat) -> Option<ResourceId>`, following the rules below. A returned window means the owner's copy there is already allowed (or suppressed). The natural write uses the unchecked writer, with no second check. The grab-window write (owner_events false, activating, or fallback) goes through the existing `fanout_event_to_clients_with_receive`. That is a fresh check, and a denial counts as delivered: no other recipient. The trace for a natural delivery has exactly one owner call.

Rules (spec l.414–429):
- At each window of today's walk, with `S` = today's selectors there:
  - the owner qualifies if it is in `S` and its grab-protocol copy at that window is allowed or suppressed (core grab + detectable repeat release, or XI2 grab + synthetic release);
  - check foreign clients only when the owner does not qualify, so that no phantom check is recorded. A foreign client rejects if any selection it has there stops under Task 2's predicate (allowed copy, or no copy);
  - owner qualifies → natural delivery at that window (the check result is reused for the write); else any foreign rejects → `None` (grab-window fallback); else continue to the next ancestor up to today's stop. Foreign selections are evaluated with both include flags true and the event's `synthetic_repeat`. The unchecked natural write keeps the suppression rules in `deliver_key_to_grab_owner` (synthetic XI2 release, detectable-repeat core release).
- The fallback and the `owner_events == false` / activating write are a fresh check at the grab window.
- Activation, freeze storage (`xi1_frozen`, `FrozenWithEvent`) and the XI1 leg are untouched.

- [ ] **Step 1: failing tests:**
  - `k7_denied_owner_copy_continues_the_natural_walk`: owner_events grab by O; O selects on C and P; deny O at C → O gets it at P; trace for O exactly [O@C, O@P]. Kills: owner qualifying by selection; a second check on the natural write.
  - `k8_denied_owner_with_allowed_foreign_falls_back`: O on C denied, foreign F allowed on C → O gets it at the grab window (fresh check, trace shows O@C then O@grab window).
  - `k9_denied_foreign_selector_does_not_reject`: F alone on C, denied; O on P allowed → O at P. Review focus 3 variant: O and F both on C, F denied, O allowed → O at C, and the trace has no call for F (the owner qualified first).
  - `k10_suppressed_foreign_selector_still_rejects` (today's behaviour kept): an explicit core `GrabKeyboard` with `owner_events = true` on grab window G. O has no detectable repeat. C lies inside P, on the walk to the focus. O selects on P, the grab window is G ≠ P, and F selects XI2 KeyRelease on C. A synthetic release (F's XI2 copy is suppressed) → O gets the release with event window G, and there is no Receive call for F. Kills: the no-copy rule ignored for foreign selectors (under that mutation, O gets it at P).
  - `k11_denied_grab_window_copy_is_delivered`: `owner_events` false, O denied at grab window → no bytes anywhere, focus selectors get nothing, grab still active.
  - `k12_denied_activating_press_still_activates_and_freezes`: sync passive GrabKey, O denied → no bytes; `active_keyboard_grab` set; `xi1_frozen[device].stored` holds the press and the state is `FrozenWithEvent`. Review focus 5.
- [ ] **Step 2:** run; Expected: k7, k8 and k9 FAIL. k10, k11 and k12 pass already: Task 2 routes every grab-owner write through `fanout_event_to_clients_with_receive` (grab-window check, denial counts as delivered), so they guard that behaviour. Task 3 must remove that check from the natural owner-events write, because the natural decision's result is reused there (k7 asserts exactly one owner call per window).
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run filter + whole `--lib`; Expected PASS; existing grab tests (`sync_passive_key_grab_delivers_to_owner_and_freezes`, XTS-derived ones) unchanged.
- [ ] **Step 5: commit** `feat(access): Receive decides grabbed key delivery`.

### Task 4: raw key legs

**Files:**
- Modify: `crates/yserver-core/src/core_loop/key_fanout.rs` (`raw_key_event_to_state` :1062, `deliver_raw_key_master` :1120, `send_raw_key` :1199)
- Test: `access_key_input.rs`

Rules (spec l.455–461): every root copy (slave and master root fanouts) is checked with subject `Window(ROOT_WINDOW)` and a denial drops only that copy; recipients, filters and order stay. Master XI2 grab leg: if today's `natural` holds, check the owner's root copy (subject root); allowed → send. Otherwise (not natural, or denied) and the grab mask has the raw bit → check with subject `Window(g.grab_window)`; allowed → send. At most one copy. The root fanout after it is unchanged, including the "owner skipped when the grab window is the root" filter. That fanout is a separate attempt with its own check, so with a non-root grab window the owner can still get its root-fanout copy as today (`raw_key_under_xi2_grab_matches_xorg`, G3/O1 = 2 copies). Root copies reuse `fanout_event_to_clients_with_receive`.

- [ ] **Step 1: failing tests:**
  - `k13_denied_raw_root_copy_drops_only_that_copy`: A and B select RawKeyPress on root (master); deny A → B only; slave-form selector C unaffected.
  - `k14_denied_raw_owner_root_copy_falls_back_to_the_grab_window`: XI2 grab on a child G (not root), owner_events, focus PointerRoot. The owner selected raw on root, and the grab mask has RawKeyPress. Deny the owner with subject root:
    - The owner gets one copy, from the grab leg at G. Its root-fanout copy is denied too, since it has the same inputs.
    - The owner's trace is [O@root, O@G, O@root].
    - Allow-all gives 2 copies, as today.
    - Without the raw bit in the grab mask, the owner gets nothing and the trace is [O@root, O@root].
    - Kills: a missing fallback, and a fallback with the root subject.
  - `k15_allowed_natural_raw_leg_skips_the_grab_window_check`: same setup, allowed. The trace has no O@G call. Kills: always checking the grab window.
- [ ] **Step 2:** run; Expected: k13, k14 FAIL.
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run filter + whole `--lib` + the raw-key tests in `key_fanout.rs` (`raw_key_*`); Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive checks raw key copies and the grab leg`.
