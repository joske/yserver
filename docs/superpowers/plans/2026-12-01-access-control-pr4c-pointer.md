# Access control PR 4c part 2, plan 2: pointer and XI1 delivery under denial

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make a Receive denial take part in the pointer routing decisions (core walk and XI2 absorption, per-client form shadowing, XI2 form walks, owner-events resolution, grab-window delivery, passive activation, implicit-grab winners, slave press protocol choice, raw and scroll copies) and in the shared XI1 router, as the approved spec section says.

**Architecture:** One pointer dispatch (`pointer_event_fanout_to_state_inner`) owns one `ReceiveMemo`. A decision whose result becomes a write asks the memo, which calls `check_receive` once per (client, subject, batch) and returns the stored result after that, so the resolvers that run more than once per dispatch (`owner_events_route`, the per-client form windows in the XI2 writer, the core shadow) see one result and the write reuses it. A computation whose result does not become a write decides from selection, with no check. Grab-window writes are distinct attempts and check fresh. With no policy, `receive_allows` returns `true` without asking, so every decision takes today's inputs and the bytes stay identical.

**Tech Stack:** Rust, yserver-core (`core_loop/pointer_fanout.rs`, `core_loop/pointer_fanout/owner_events.rs`, `core_loop/fanout.rs`, `core_loop/key_fanout.rs` for the XI1 key leg), the access layer (`ServerState::check_receive`, `EventSubject`, `EventBatch`, `EventDescription`).

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md`, section "Input delivery under denial" (lines 353–527), approved 2026-11-25, merged in #389.

**Series context:** plan 1 (keyboard, done at `aa8338c3`) converted the focused, grabbed and raw key paths with per-call lazy checks. This plan converts the pointer and the XI1 router, which the XI1 key leg (`deliver_xi1_focused_key`) and the thaw re-entries share. Plan 3 (replay, thaw, freeze) adds the re-delivery tests and does not convert these sites again. The pointer uses a memo instead of plan 1's callbacks because it recomputes the same decision in several places of one dispatch; the memo makes them agree without threading result lists through the 2300-line dispatch.

## Global Constraints

- With no policy, and with an allow-all policy, every scenario's bytes on every client, the order per client, and the grab/freeze/implicit-grab state equal today's (spec l.357–359).
- A denied copy is a non-delivery: it does not stop a walk, shadow another form, qualify an owner, or reject a grab (spec l.370–373). A selection that produces no copy (shadowed, suppressed, or of a form this dispatch does not write) still decides as today, and Receive is not asked for it (spec l.374–380).
- Receive is asked for a (client, window, form) copy only when this dispatch writes that copy if it is allowed. One result per recipient per attempt, reused by the write (spec l.381–385).
- Grab-window delivery (fallback, `owner_events = false`, XI2 grab delivery, passive activating write) is a distinct attempt with a fresh check in the grab's protocol (core grab: core; XI2 grab: XI2; XI1 grab: XI1), made BEFORE the grab mask, the implicit `device_mask` and the `!via_xi2` guard; a denial counts as delivered (spec l.424–429, `dix/events.c:4388-4398`).
- Subjects: `EventSubject::Window(<event window of that copy>)`; `Window(ROOT_WINDOW)` for raw root copies (spec l.455–461).
- Descriptions: core `EventDescription::core(4|5|6)` (ButtonPress, ButtonRelease, MotionNotify); XI2 `crate::xinput::xi2_event_description(evtype)` (slave and master forms share it); raw `xi2_event_description(raw evtype)`; XI1 `crate::xinput::xi1_event_description(offset)`. Batches (spec l.463–475): XI1 `DeviceMotionNotify` + `DeviceValuator` = one batch of two descriptions, used by routing and write alike; the smooth-scroll stop = one batch of two XI2 Motion descriptions.
- Crossings keep their existing local check after the XI2-over-core dedup and are not routed through the memo; a denied XI2 crossing does not expose a core crossing (spec l.480–484).
- Keep every encoder, the write order (slave form before master per connection, deferred core after its client's slave form), and the multiplicity.
- No new `YSERVER_*` environment variables. Reuse first: new code only where a decision needs a Receive result it cannot get today.
- Tests drive production entries (`pointer_event_fanout_to_state`, `emit_scroll_stop_to_state`, `key_event_fanout_to_state`, requests through `NotifyFixture::request`), not private helpers; each test names the mutation it kills. Cite Xorg at `xorg-server-21.1.24` as `dix/events.c:<line>`.
- Commits signed (`-S`), a blank line before the trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude Haiku 5.5`; check with `git log -1 --format='%(trailers:only)'`. No session URL.
- Gate per task: `cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib -- <task filter>`, the whole `cargo test -p yserver-core --lib`. Task 5 also runs `cargo test --workspace --features xdmcp`. The `--ignored` lavapipe suite and loaded runs are the PR gate at the end of plan 3.

## Review Focus

1. Phantom checks: a Receive call for a copy the dispatch never writes. Sources: a form not emitted (`master_accepted` false, replay flags, floating slave, `is_replay`), a form owned or redirected by a grab (its natural selectors), clients `xi2_grab_delivery` drops, master selectors at the slave pass's earlier window, the deferral's `has_slave_form` probe, the click-hit diagnostic, a foreign selector where the owner already qualified (pointer and XI1 grabs), the XI1 grab's natural walk with `owner_events` false. Tests p7, p11, p12, p26 pin several.
2. Core shadowing: a client's core copy is shadowed when that client receives the allowed master XI2 form in this dispatch, wherever that copy goes (today's rule, not "same window"); a shadowed core selection stops the core walk with no core check (p5, p5b).
3. A deferred core copy is checked once at admission, keeps slave-before-core order, and a denied one is not the implicit-grab core candidate (p6).
4. Owner-events: the owner qualifying in a later protocol at the same window still wins with no foreign call (p11).
5. Passive activation with the owner denied: the grab still activates, a sync grab still freezes with the stored press, nobody else gets the press (p14).

---

### Task 1: the memo, the harness, and the natural pointer attempt

**Files:**
- Modify: `crates/yserver-core/src/core_loop/fanout.rs` (`ReceiveMemo` beside `receive_allows` :297; `pointer_propagation_target_by_id` :200, `xi2_pointer_selected_on` :166)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (memo in `pointer_event_fanout_to_state_inner` :521; `xi2_route_window_for_source` :4509, `xi2_form_targets_for_source` :4531, `compute_xi2_targets_for_source` :4594, `xi2_pointer_forms_for_source` :4767, core step 4 and its dedup :1780–1930; the XI2 targets :2113–2160 and writer :2509–2830; `fanout_core_pointer_event_ordered` :4043 and the deferral :4009–4185; the click-hit diagnostic :1395)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs` (callers of the changed helpers, :187, :202, :404; routing semantics change in Task 2)
- Create: `crates/yserver-core/src/core_loop/process_request/tests/access_input_support.rs` (harness moved from `access_key_input.rs`) and `access_pointer_input.rs` (+ `mod` lines)

**Interfaces:**
- Produces in `fanout.rs`:
  ```rust
  pub(crate) struct ReceiveMemo { /* private */ }
  impl ReceiveMemo {
      pub(crate) fn new() -> Self;
      /// First call per (client, subject, batch) asks `receive_allows`;
      /// later calls return the stored result without asking.
      pub(crate) fn allows(&mut self, state: &ServerState, client: ClientId,
                           subject: EventSubject, events: &EventBatch<'_>) -> bool;
  }
  ```
  Keys compare by equality (the access types derive `Eq`, not `Hash`; a small `Vec` is fine). With no policy installed it records nothing.
- Produces: the routing helpers above take `receive: Option<&mut ReceiveMemo>`. The two-form helpers (`compute_xi2_targets_for_source`, `xi2_pointer_forms_for_source`) also take which forms are checked (slave, master), since one call can need the memo for one form and selection-only for the other. `None`, or an unchecked form, = today's selection-only routing. `Some` = a selection at window W counts only if its copy is allowed: selected and `allows(client, Window(W), <form description>)`. The client-state predicate `xi2_form_selected_on_for_source` stays selection-only; its callers add the check with the `ClientId` they have.
- Produces: writers take `fresh_check: bool`. In this task every core grab-block write and the passive activating press (:1471, :1503, :1527, :1680) pass `true`, so they are checked at the write as a fixed recipient; Task 2 moves that check before the mask. `false`: the recipients were decided by the memo, the write is the unchecked `fanout_event_to_clients`. `true`: `fanout_event_to_clients_with_receive` (a denial = delivered). `fanout_core_pointer_event_ordered` takes it; core Enter/Leave keep today's check. Deferred core copies: admitted only if allowed (memo when decided, `receive_allows` when fresh); the flush writes unchecked.
- Produces (test support, `access_input_support.rs`): plan 1's harness, generalised:
  - the policy denies and the trace records whole batches, as ordered description lists (today `decide` :451 and the trace :562 only match one description);
  - it recognises core and XI2 key and pointer descriptions, raw descriptions, and XI1 device descriptions, and decodes the matching frames, including the `DeviceValuator` continuation;
  - each row states the expected grab state of its denied run (active pointer and keyboard grab owner, window, implicit/passive flags, XI1 implicit grab, freeze state) instead of requiring it to equal allow-all;
  - the no-policy and allow-all runs still assert identical bytes and grab state;
  - a pointer driver: `pointer_event_fanout_to_state(.., handle_grabs = true, is_replay = false)` with `core_pointer_event` (`access_crossing_notify.rs:299`); master origin `InputOrigin::XTest(2)`, slave origin `XTest(4)`, a second slave as `InputOrigin::Physical` (as in `pointer_fanout/tests/implicit_grabs.rs:741`).
  `access_key_input` keeps 29/29 after the move.

Rules:
- **Emitted forms.** Before routing, the dispatch knows which XI2 forms it writes: the slave form when it is pushed (`replay_has_slave_form`, `source_accepted`, not a slave activation), the master form when it is pushed (`replay_has_master_form`, `master_accepted`, the attached-master condition at :2593, not `is_replay`). A form that is not written, or whose delivery a grab owns or redirects (master grab, slave grab, `xi2_grab_delivery`), routes its natural selectors with `None`. The earlier-window computation (:2158) uses the memo only for the slave form. The `owner_events_route` calls for a form that is not written (:2009, :2235), the deferral's `has_slave_form` probe (:4068) and the click-hit diagnostic use `None`.
- **XI2 form walks.** For an emitted, ungrabbed form: the route window is the first window with an allowed selector of that form; the recipients are the allowed ones; `xi2_pointer_forms_for_source` and the writer's per-form window use the same memo, so a client's slave and master forms at one window share one call.
- **Core shadow and walk.** The master route is resolved before the core walk. A client's core copy is shadowed when the client is among the master form's allowed recipients, wherever that copy goes. With no policy this is what today's dedup (`:1838–1869`: the two-form `xi2_dedup` minus the slave-stamped clients) reduces to, so the dedup becomes that membership test. `xi2_stamp_deviceid_for_source` then has no production caller: delete it and its unit test (`pointer_fanout/tests.rs:4537`). Crossings keep today's selection-only master recipients from `cross_start`. At each core-walk window: the window absorbs when it is the master form's route window (selection-only when the master form is not emitted); a shadowed core subscriber stops the walk with no core check; the unshadowed subscribers are checked, and the walk stops if any is allowed or shadowed. The recipients are the allowed unshadowed ones.
- **Implicit-grab candidates.** The core candidate comes from the core copies actually admitted (immediate allowed, or deferred and admitted). The XI2 candidate: `delivered = allowed && not transport-failed`.
- **XI2 writer.** Every written copy is either decided by the memo or checked fresh. Natural geometry of an ungrabbed form → `fresh_check = false`. Owner-events natural windows (:2618, :2645) are fresh in this task and memo-decided from Task 2. Fixed grab-window geometry (`xi2_grab_window_target`, `xi2_slave_grab_window_target`) and every owner copy under `xi2_grab_delivery`, whatever window it goes to (:2652, :2672, :2765) → fresh (Task 2 tests it). Crossings → today's local check.

- [ ] **Step 1: move and generalise the harness** (batches, XI1, per-row denied grab state); `access_key_input` 29/29. Commit `test(access): share the input scenario helpers`.
- [ ] **Step 2: failing tests** in `access_pointer_input.rs` (tree: root ⊃ P ⊃ C, pointer over C; master origin and ButtonPress unless stated):
  - `p1_denied_core_selector_does_not_stop_the_core_walk`: B core on C, A core on P; deny B@C → A gets it at P with child C; trace [B@C core, A@P core]; denied grab: implicit owner A at P. Kills: stop on selection.
  - `p2_denied_xi2_selector_does_not_absorb_core`: X master XI2 on C, A core on P. No policy: A nothing. Deny X@C XI2 → A gets core at P; X has exactly one call. Kills: absorption from selection; a second check.
  - `p3_xi2_walk_skips_a_denied_window`: X master XI2 on C denied, Y on P → Y at P, child C. Kills: route window from selection.
  - `p4_slave_and_master_forms_share_one_check`: slave origin, Motion within C (a press's slave form is routed by `resolve_slave_press_delivery`, converted in Task 3); X selects XIAllDevices Motion on C. Allowed → slave then master form, one call. Denied → X nothing, Y (master XI2 on P) gets the master form at P. Kills: one check per form.
  - `p5_denied_xi2_reopens_that_clients_core`: A master XI2 and core on C. Allowed → XI2 only, no core call. XI2 denied → core at C, trace [A XI2@C, A core@C]. Kills: shadow from selection.
  - `p5b_shadow_follows_the_master_copy_anywhere`: A core on C and master XI2 on P, B core on P. Allow-all: A gets XI2 at P only, as today. Deny A's core at C → same bytes, no A core call, B nothing. Deny A's XI2 at P → A gets core at C. Kills: a same-window shadow; checking a shadowed core copy (walk then dedup).
  - `p5c_shadow_uses_the_allowed_master_route`: slave origin, Motion within C; X master XI2 on C denied; A selects core on C and master and slave XI2 on P → A gets the slave and master XI2 forms at P and no core, and no A core call. Kills: a shadow computed from the selection-only master route (which ends at C, where A has no XI2 selection, so A would keep core at C).
  - `p6_deferred_core_copy_is_checked_at_admission`: slave origin; A slave XI2 and core on C (core deferred). Allow-all → slave XI2 then core, as today. Core denied → slave XI2 only, one core call, no master implicit grab owned by A. Kills: check at flush; no check.
  - `p7_no_check_for_a_form_not_emitted`: the `Physical` slave holds button 1; the XTEST slave then presses button 1 (`master_accepted` false); X master XI2 ButtonPress on C → no call for X on the second press. Kills: phantom master-form check.
- [ ] **Step 3:** run `cargo test -p yserver-core --lib access_pointer_input`. Expected: p1, p2, p3, p4 (denied row), p5, p5b (XI2-denied row), p5c, p6 FAIL; p7 passes (guard).
- [ ] **Step 4: implement.**
- [ ] **Step 5:** run the filter, `pointer_fanout::tests`, `access_crossing_notify`, `access_key_input` and the whole `--lib`. Expected PASS, existing tests unchanged.
- [ ] **Step 6: commit** `feat(access): Receive decides the natural pointer walks`.

### Task 2: grabs and passive activation

**Files:**
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs` (`owner_events_route` :384)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (core grab block :1430–1555, passive activation :1560–1700, XI2 grab block :2220–2310)
- Test: `access_pointer_input.rs`

**Interfaces:**
- Consumes: `ReceiveMemo`, `fresh_check`, the harness (Task 1).
- Produces: `owner_events_route(.., receive: Option<&mut ReceiveMemo>)`; `OwnerEventsRoute::Natural` means the owner's copy there is allowed. `fn xi1_batch(evcode: u8) -> Vec<EventDescription>` (two descriptions for `DeviceMotionNotify`, one otherwise), used by the XI1 leg here and by Task 5.

Rules (spec l.414–429, 431–440):
- At each window: the owner first, in today's protocol order (XI2, XI1 with `xi1_batch`, core), qualifies through the first protocol it selected whose copy is allowed. Only if it qualifies in none are the foreign selectors of the three protocols evaluated, every one (no short-circuit); any allowed one → `Fallback`. Else the parent. With `None` this equals today's result.
- Natural core write: `fresh_check = false`. Every grab-window attempt (core fallback and `owner_events = false` at :1494–1540, the XI2 master and slave fallbacks, the passive activating press at :1680) checks fresh in the grab's protocol, before the grab mask and the `!via_xi2` guard: a core grab checks the core copy, an XI2 grab the XI2 copy (in the XI2 block, before `xi2_grab_accepts_event`). That check feeds the write, which is then unchecked: one call per attempt. A denial sets `handled_core_via_grab` as today and nobody else gets the copy.
- Activation, `CheckGrabForSyncs`, the stored event, confinement and the activation crossings are untouched.

- [ ] **Step 1: failing tests** (core grabs through `GrabPointer`/`GrabButton`, XI2 through `XIGrabDevice`/`XIPassiveGrabDevice`; each names its origin):
  - `p8_denied_owner_copy_continues_the_natural_walk`: core grab, owner_events, by O on G; O selects on C and P; deny O@C → O at P; O's trace [C, P]. Kills: qualifying by selection; a second check on the write.
  - `p9_denied_owner_with_allowed_foreign_falls_back`: O on C denied, F on C allowed → O at G; trace O@C then O@G. Kills: the fallback reusing the memo.
  - `p10_denied_foreign_selector_does_not_reject`: F alone on C denied, O on P → O at P.
  - `p11_owner_qualifies_in_a_later_protocol`: core grab; F master XI2 on C, O core on C. Allowed → O core at C, no call for F (also not from the XI2 target computation). O denied → F's allowed XI2 rejects → O at G. Kills: foreign before owner; F asked under a grab-owned master form.
  - `p12_grab_window_denial_counts_as_delivered`: `owner_events` false, O denied at G → no bytes for anyone, C's selectors included; grab active. Second row: the grab mask lacks ButtonPress, O denied → O's trace still has the G call (check before the mask). XI2 row: `XIGrabDevice` master, master origin, foreign master XI2 selector on C → no call for it.
  - `p13_xi2_owner_events_fallback_is_fresh`: `XIGrabDevice` master owner_events by O, ButtonPress in the mask, master origin; O XI2 on C denied, F XI2 on C allowed → O at G; trace O@C, O@G.
  - `p14_denied_activating_press_still_activates_and_freezes`: sync `GrabButton` by O on G; deny O@G → no bytes; `active_pointer_grab` set; the master's `xi1_frozen` entry is `FrozenWithEvent` with the press stored; a following motion is queued. Same through `XIPassiveGrabDevice` on the master from an attached slave origin (the master `Fallback` block path): a following motion delivers its slave part and defers the master part, so assert the `HostPointerMaster` queue entry. Third row: the same grab from a master origin (`xi2_grab_delivery`); O also selects master XI2 ButtonPress on C; deny O's XI2 copy at C (its natural route window) → no bytes, one O XI2 call, frozen with the press stored. Kills: an unchecked owner write under `xi2_grab_delivery`.
- [ ] **Step 2:** run; Expected: p8, p9, p10, p11 (both rows), p12 (second row), p13 FAIL; p12 (first row) and p14 pass after Task 1 (those writes are `fresh_check = true` there) and guard the move of the check before the mask.
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run the filter, `pointer_fanout::tests` (grab and XTS-derived rows), the whole `--lib`. Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive decides grabbed pointer delivery`.

### Task 3: implicit grab and the slave press protocol choice

**Files:**
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (`resolve_slave_press_delivery` :3360)
- Test: `access_pointer_input.rs`

Rules (spec l.392–397): Receive-denied candidates leave each winner calculation, which then runs as today; no candidate → no implicit grab. `resolve_slave_press_delivery` takes the memo: at each window the allowed slave XI2 selectors, else the allowed XI1 `DeviceButtonPress` selectors, else the parent. Its XI1 recipients are decided: the router writes them unchecked and picks the XI1 implicit owner among them.

- [ ] **Step 1: tests:**
  - `p15_denied_candidate_is_not_the_implicit_owner`: A core on C denied, B core on P → B gets the press and owns the implicit grab at P; the release, with the pointer still over C, goes to B at P.
  - `p16_all_denied_no_implicit_grab`: A alone on C, denied → no active pointer grab after the press.
  - `p17_xi2_owner_preference_among_allowed`: C's owner W and X both select master XI2 on C; deny W → X owns the implicit grab (allow-all: W).
  - `p18_denied_slave_xi2_falls_to_xi1`: slave origin; X slave XI2 on C denied, Y XI1 `DeviceButtonPress` on C → Y gets it at C and owns the XI1 implicit grab; Y has one call. Kills: protocol choice by selection; a second XI1 check.
  - `p19_denied_xi1_press_continues`: Y XI1 on C denied, Z XI1 on P → Z.
  - `p20_xi1_implicit_owner_from_allowed`: slave origin; two XI1 press selectors on C, the one with the grab class denied → the other owns the XI1 implicit grab.
- [ ] **Step 2:** run; Expected: p18, p19, p20 FAIL; p15–p17 pass if Task 1 holds (they pin it).
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run the filter + whole `--lib`. Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive decides the slave press protocol`.

### Task 4: raw and scroll

**Files:**
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (raw writes :2340–2375, scroll Motion :2400–2440, `emit_scroll_stop_to_state` :2953)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs` (`xi2_motion_targets_for_source` :89 takes `receive: Option<&mut ReceiveMemo>`)
- Test: `access_pointer_input.rs`

Rules (spec l.455–475):
- Each raw root copy (slave and master fanouts, recipients and order unchanged) is checked with subject `Window(ROOT_WINDOW)` through `fanout_event_to_clients_with_receive`; a denial drops only that copy.
- The scroll Motion of a wheel press follows the ordinary walk: `xi2_motion_targets_for_source(.., Some(memo))` for emitted, ungrabbed forms; natural writes unchecked, grab-window writes fresh.
- The scroll stop routes with `None` (today's windows). Each recipient is checked once per window with the two-Motion batch (a client whose slave and master forms resolve to the same window shares one call, as in p4); a denial drops that recipient's events there and the walk does not resume.

- [ ] **Step 1: failing tests:**
  - `p21_denied_raw_root_copy_drops_only_that_copy`: A and B master RawButtonPress on root, S the slave form; slave origin; deny A → B and S get theirs.
  - `p22_scroll_motion_follows_the_walk`: wheel press (button 4) from a source with a scroll class; X master XI2 Motion on C denied, Y on P → Y gets the scroll Motion at P.
  - `p23_scroll_stop_is_not_rerouted`: `emit_scroll_stop_to_state`, with the stop's `root_x`/`root_y` over C (it routes from its own probe hit); X master XI2 Motion on C denied, Y on P → nobody gets the stop; X has one call, batch = two XI2 Motion descriptions; Y none. Allowed → X gets both events. Two-form row: X selects XIAllDevices on C → allowed: both forms, one call. Kills: routing the stop through the memo; one check per event; one per form.
- [ ] **Step 2:** run; Expected: p21, p22, p23 FAIL.
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run the filter, the raw and scroll rows in `pointer_fanout::tests`, the whole `--lib`. Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive checks raw pointer and scroll copies`.

### Task 5: the XI1 router

**Files:**
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (`xi1_route_device_event` :3064, `compute_xi1_route_targets` :3337, `compute_xi1_targets_bounded` :3861, `xi1_fan_device_event` :3418)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs` (`xi1_selection_filter_for_slave_grab` :226)
- Modify: callers: the pointer dispatch (its memo), `deliver_xi1_focused_key` (`key_fanout.rs`, a new memo), the thaw re-entries `pointer_fanout.rs:3610` and `process_request/xi/dispatch/grabs.rs:1958` (a new memo each)
- Test: `access_pointer_input.rs`, `access_key_input.rs`

**Interfaces:**
- Consumes: `ReceiveMemo`, `fresh_check` (Task 1); `xi1_batch` (Task 2); decided `SlavePressDelivery::Xi1` recipients (Task 3).
- Produces: `xi1_route_device_event(state, q, allow_freeze, slave_press_delivery, receive: &mut ReceiveMemo)`; `xi1_fan_device_event(state, targets, window, q, fresh_check: bool)`. Plan 3 calls the router from thaw with a fresh memo.

Rules:
- Routing and write use `xi1_batch(q.evcode)`.
- Natural walk (`Walk`, `WalkUpTo`, `WindowOnly`): a window stops the walk when it has an allowed selector or a no-copy selector (a synthetic repeat release to a detectable-repeat client: no call). `WindowOnly` with every copy denied → no delivery (no direct attempt, spec l.409–413). Selection writes are unchecked.
- XI1 grab (:3149): with `owner_events` false, no natural walk is checked; the owner gets the event at the grab window, checked fresh before the implicit `device_mask` gate (:3164) and after the synthetic-repeat filter (:3442–3456: an owner that gets no copy gets no call); that check feeds an unchecked write; a denial = delivered. With `owner_events` true, at each window the owner first (allowed → natural, unchecked write), then the foreign selectors where the owner does not qualify (any allowed → grab window, fresh); with `None` this is today's "first window with any selector, owner among them". The passive XI1 activating write (:3235) is fresh; activation, freezes and the stored event are untouched.
- XI2 slave grab filter (`xi1_selection_filter_for_slave_grab`): its `owner_events_route` uses the dispatch memo. On `Natural { protocol: Xi1, window }` the router writes the owner at that window without walking the selectors again; on `Fallback` the XI1 selection path delivers nothing to the owner (today's `Client(owner)` filter on the walk result).
- XI1 implicit owner (thaw re-entry, `slave_press_delivery = None`): chosen among the allowed recipients; none → no implicit grab.

- [ ] **Step 1: failing tests:**
  - `p24_denied_xi1_selector_advances_the_walk`: slave origin motion with `master_sprite_root` over C; X `DeviceMotionNotify` on C denied, Y on P → Y at P.
  - `p25_device_motion_and_valuator_are_one_batch`: X `DeviceMotionNotify` on C. Allowed → both frames; denied → neither, one call with the two-description batch. Kills: checking per event.
  - `p26_xi1_grab`: slave origin; `GrabDevice` owner_events by O on G; O on C denied, F on C allowed → O at G, trace O@C, O@G. O allowed → O at C, no F call. `owner_events` false, O denied, F on C → no bytes, no F call, grab active.
  - `p27_xi1_slave_grab_filter_agrees_with_the_xi2_route`: slave origin; `XIGrabDevice` on the slave, owner_events, ButtonPress in the mask, O selects XI1 `DeviceButtonPress` on C; O's XI1 copy at C denied → O gets no XI1 copy and the XI2 fallback at G as Task 2 decides; one O@C XI1 call. Kills: a selection-only filter (double delivery).
  - `p28_thawed_xi1_press_picks_the_owner_from_allowed`: slave origin; a sync `GrabDeviceButton` by O on G = P (on C's chain) activates on the press and stores it; O's `AllowDeviceEvents(ReplayThisDevice)` re-routes it through `grabs.rs:1958` with `slave_press_delivery = None`; two XI1 press selectors on C, the one with the grab class denied → the other owns the XI1 implicit grab.
  - `k16_xi1_focused_key_denial_advances_the_focus_walk` (`access_key_input.rs`): XTEST keyboard origin; X `DeviceKeyPress` on C (pointer window under focus F) denied, Y on F → Y at F.
  - `k17_xi1_detectable_repeat_release_stops_without_a_check`: synthetic repeat release; X (detectable repeat) selects `DeviceKeyRelease` on C, Y on F → nothing written, no X call. Must fail if X is asked.
- [ ] **Step 2:** run; Expected: p24, p25, p26, p27, p28, k16 FAIL; k17 passes (guard).
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run the filters, `xi1` tests, `pointer_fanout::tests`, `key_fanout` tests, the whole `--lib`, and `cargo test --workspace --features xdmcp`. Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive decides XI1 device event delivery`.
