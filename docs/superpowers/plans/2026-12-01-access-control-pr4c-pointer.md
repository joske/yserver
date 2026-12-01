# Access control PR 4c part 2, plan 2: pointer and XI1 delivery under denial

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make a Receive denial take part in the pointer routing decisions (core walk and XI2 absorption, per-client form shadowing, XI2 form walks, owner-events resolution, grab-window delivery, passive activation, implicit-grab winners, slave press protocol choice, raw and scroll copies) and in the shared XI1 router, as the approved spec section says.

**Architecture:** One pointer dispatch (`pointer_event_fanout_to_state_inner`) owns one `ReceiveMemo`. Every selection-based decision asks the memo, which calls `check_receive` once per (client, subject, batch) and returns the stored result after that, so the resolvers that run more than once per dispatch (`owner_events_route`, the per-client form windows in the XI2 writer, the core candidate) see one result and the write reuses it. Grab-window writes are distinct attempts and check fresh through the existing `fanout_event_to_clients_with_receive`. With no policy, `receive_allows` returns `true` without asking, so every decision takes today's inputs and the bytes stay identical.

**Tech Stack:** Rust, yserver-core (`core_loop/pointer_fanout.rs`, `core_loop/pointer_fanout/owner_events.rs`, `core_loop/fanout.rs`, `core_loop/key_fanout.rs` for the XI1 key leg), the access layer (`ServerState::check_receive`, `EventSubject`, `EventBatch`, `EventDescription`).

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md`, section "Input delivery under denial" (lines 353–527), approved 2026-11-25, merged in #389.

**Series context:** plan 1 (keyboard, done at `aa8338c3`) converted the focused, grabbed and raw key paths with per-call lazy checks; this plan converts the pointer and the XI1 router, which the XI1 key leg (`deliver_xi1_focused_key`) shares. Plan 3 (replay, thaw, freeze) adds the re-delivery tests and does not convert these sites again. Why a memo here and not plan 1's callbacks: the pointer recomputes the same decision in several places of one dispatch (see Architecture), and a memo makes them agree without threading result lists through the 2300-line dispatch.

## Global Constraints

- With no policy, and with an allow-all policy, every scenario's bytes on every client, the order per client, and the grab/freeze/implicit-grab state equal today's (spec l.357–359).
- A denied copy is a non-delivery: it does not stop a walk, shadow another form, qualify an owner, or reject a grab (spec l.370–373). A selection that produces no copy still decides as today and Receive is not asked for it (spec l.374–380).
- One Receive result per recipient per delivery attempt, reused by the write. A grab-window fallback, an `owner_events = false` grab write and a passive activating write are distinct attempts with a fresh check; a denial there counts as delivered (spec l.381–385, 424–429).
- Subjects: `EventSubject::Window(<event window of that copy>)` for cooked copies; `Window(ROOT_WINDOW)` for raw root copies (spec l.455–461).
- Descriptions: core `EventDescription::core(4|5|6)` (ButtonPress, ButtonRelease, MotionNotify); XI2 `crate::xinput::xi2_event_description(evtype)` (slave and master forms share it); raw `xi2_event_description(raw evtype)`; XI1 `crate::xinput::xi1_event_description(offset)`. Batches: XI1 `DeviceMotionNotify` + its `DeviceValuator` = one `EventBatch` of two descriptions; the smooth-scroll stop = one batch of two XI2 Motion descriptions (spec l.463–475).
- Crossings keep their existing local check after the XI2-over-core dedup and are NOT routed through the memo; a denied XI2 crossing does not expose a core crossing (spec l.480–484).
- Keep every encoder, the write order (slave form before master per connection, deferred core after its client's slave form), and the multiplicity.
- No new `YSERVER_*` environment variables. Reuse first: new code only where a decision needs a Receive result it cannot get today.
- Tests drive production entries (`pointer_event_fanout_to_state`, `emit_scroll_stop_to_state`, `key_event_fanout_to_state`, requests through `NotifyFixture::request`), not private helpers; each test names the mutation it kills. Cite Xorg at `xorg-server-21.1.24` as `dix/events.c:<line>`.
- Commits signed (`-S`), a blank line before the trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude Haiku 5.5`; check with `git log -1 --format='%(trailers:only)'`. No session URL.
- Gate per task: `cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib -- <task filter>`, the whole `cargo test -p yserver-core --lib`. Task 5 also runs `cargo test --workspace --features xdmcp`. The `--ignored` lavapipe suite and loaded runs are the PR gate at the end of plan 3.

## Review Focus

1. A Receive call for a copy the dispatch never emits is a phantom: the master form when `button_transition.master_accepted` is false, a form excluded by the replay flags, a scroll-motion-only grab copy that encodes nothing, an owner-events foreign selector when the owner already qualified at that window, the trace-level click-hit diagnostic (`yserver::input::clickhit`), which must route with `None`. Test p7 pins the first.
2. A client that selects master XI2 and core at one window: allowed XI2 shadows core with no core call; denied XI2 neither absorbs the core walk nor shadows that client's core copy (p2, p5).
3. A deferred core copy (slave origin, client also selects the slave XI2 form) is checked once at admission and keeps slave-before-core order; the flush does not check (p6).
4. Owner-events: the owner qualifying in a later protocol at the same window (core after a foreign XI2 selector) still wins with no foreign call (p11).
5. Passive activation with the owner denied: the grab still activates, a sync grab still freezes with the stored press, and nobody else gets the press (p14).

---

### Task 1: the memo and the natural pointer attempt

**Files:**
- Modify: `crates/yserver-core/src/core_loop/fanout.rs` (`ReceiveMemo` beside `receive_allows` :297; `pointer_propagation_target_by_id` :200 and `xi2_pointer_selected_on` :166)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (memo created in `pointer_event_fanout_to_state_inner` :521; `xi2_form_selected_on_for_source` :4483, `xi2_route_window_for_source` :4509, `xi2_form_targets_for_source` :4531, `compute_xi2_targets_for_source` :4594, `xi2_pointer_forms_for_source` :4767; core step 4 and its XI2 dedup; the XI2 writer :2560–2830; `fanout_core_pointer_event_ordered` :4043 and the deferral :4009–4185)
- Create: `crates/yserver-core/src/core_loop/process_request/tests/access_input_support.rs` (helpers moved from `access_key_input.rs`: `send`, `send_with_reply`, `select_core`, `select_xi2`, the policy/trace plumbing, per-client trace comparison) and `access_pointer_input.rs` (+ `mod` lines)

**Interfaces:**
- Produces in `fanout.rs`:
  ```rust
  pub(crate) struct ReceiveMemo { /* private */ }
  impl ReceiveMemo {
      pub(crate) fn new() -> Self;
      /// First call per (client, subject, batch) asks `receive_allows`;
      /// later calls return the stored result without asking.
      pub(crate) fn allows(&self, state: &ServerState, client: ClientId,
                           subject: EventSubject, events: &EventBatch<'_>) -> bool;
  }
  ```
  Interior mutability so read-only resolvers taking `&ServerState` can use it. Keys compare by equality (the access types derive `Eq`, not `Hash`; a small `Vec` is fine).
- Produces: every pointer routing helper listed above takes `receive: Option<&ReceiveMemo>`. `None` = today's selection-only routing (crossings, the scroll stop, the click-hit diagnostic). `Some` = a selection at window W counts only if its copy is allowed: `selected && memo.allows(client, Window(W), <form description>)`.
- Produces in `pointer_fanout.rs`: `enum PointerWrite<'a> { Decided(&'a ReceiveMemo), Fresh }`. `Decided`: the writer keeps the recipients the memo allows (cache hits, no new call) and writes through the unchecked `fanout_event_to_clients`. `Fresh`: `fanout_event_to_clients_with_receive` (a denial = delivered). `fanout_core_pointer_event_ordered` takes it; core Enter/Leave pass `Fresh` (today's local check). Deferred core copies: `Decided` filters by the memo at admission, `Fresh` checks with `receive_allows` at admission; the flush writes unchecked.
- Produces (test support): `access_pointer_input.rs` scenario rows in plan 1's style: windows and selections through requests (`CreateWindow`, `ChangeWindowAttributes`, `XISelectEvents`, XI1 `SelectExtensionEvent`), a policy denying a set of `(client, subject, description)`, `pointer_event_fanout_to_state(.., handle_grabs = true, is_replay = false)` with a `HostPointerEvent` builder (reuse the one in `access_crossing_notify.rs:305`), per-client frames `(description, event window, child)` and the per-client Receive trace filtered to pointer, XI1 and raw descriptions (crossings, DeviceChanged and focus calls dropped). Slave origin = the XTEST pointer (`InputOrigin::XTest(<xtest pointer id>)`). Every row also runs with no policy and allow-all and asserts identical bytes and grab state.

Rules:
- Core walk (`pointer_propagation_target_by_id`): at each window, the XI2 absorption asks the master-form description for each client with a master-form selection there (devices 2, 1, 0) and absorbs only if one is allowed; then the core subscribers that are allowed stop the walk and are the recipients.
- XI2 form walks: `xi2_route_window_for_source` stops at the first window with an allowed selector of that form; `xi2_form_targets_for_source` returns the allowed ones; `xi2_pointer_forms_for_source` and the writer's per-form window use the same memo, so a client's slave and master forms at one window share one call.
- Core step 4 XI2 dedup: a client's core copy is shadowed only by its allowed master XI2 copy at the same window. The implicit-grab core candidate comes from the allowed core recipients.
- The XI2 writer: natural geometry → `Decided` (`delivered = allowed && not transport-failed`, which feeds `consider_xi2_press`); fixed grab-window geometry (`xi2_grab_window_target`, `xi2_slave_grab_window_target`, `xi2_grab_delivery`) → `Fresh` (Task 2 tests it); crossings → today's local check. No call for a form the dispatch does not write (`button_want` false, scroll-motion-only grab copy with no bytes).

- [ ] **Step 1: move the shared helpers** into `access_input_support.rs`; `access_key_input` stays 29/29 green, no behaviour change. Commit `test(access): share the input scenario helpers`.
- [ ] **Step 2: failing tests** in `access_pointer_input.rs` (tree: root ⊃ P ⊃ C, pointer over C; ButtonPress unless stated):
  - `p1_denied_core_selector_does_not_stop_the_core_walk`: B core on C, A core on P; deny B@C → A gets it at P with child C; trace [B@C core, A@P core]. Kills: stop on selection.
  - `p2_denied_xi2_selector_does_not_absorb_core`: X master XI2 on C, A core on P. No policy: A nothing (absorbed). Deny X@C XI2 → A gets core at P, X nothing; X's trace has exactly one XI2@C call although absorption and the XI2 walk both ask. Kills: absorption from selection; a second check.
  - `p3_xi2_walk_skips_a_denied_window`: X master XI2 on C denied, Y on P → Y gets XI2 at P, child C. Kills: route window from selection.
  - `p4_slave_and_master_forms_share_one_check`: slave origin; X selects XIAllDevices on C. Allowed → slave then master form, one call. Denied → nothing for X, Y (master XI2 on P) gets the master form at P. Kills: one check per form.
  - `p5_denied_xi2_reopens_that_clients_core`: A selects master XI2 and core on C. Allowed → XI2 only, no core call. XI2 denied → core at C, trace [A XI2@C, A core@C]. Kills: shadow from selection.
  - `p6_deferred_core_copy_is_checked_at_admission`: slave origin; A selects slave XI2 and core on C (core deferred). Allow-all → slave XI2 then core, as today. Core denied → slave XI2 only; one core call. Kills: check at flush; no check.
  - `p7_no_check_for_a_form_not_emitted`: hold button 1 through one slave, press button 1 through the XTEST slave (master bitmap unchanged, `master_accepted` false); X selects master XI2 ButtonPress on C → no call for X. Kills: phantom master-form check. Review focus 1.
- [ ] **Step 3:** run `cargo test -p yserver-core --lib access_pointer_input`. Expected: p1, p2, p3, p4 (denied row), p5 and p6 FAIL; p7 passes (guards the implementation).
- [ ] **Step 4: implement** `ReceiveMemo`, the `receive` parameters, `PointerWrite`, the memo in the dispatch. Existing callers outside the dispatch (crossing producers, diagnostics) pass `None`.
- [ ] **Step 5:** run the filter, `pointer_fanout::tests`, `access_crossing_notify` and the whole `--lib`. Expected PASS, existing tests unchanged.
- [ ] **Step 6: commit** `feat(access): Receive decides the natural pointer walks`.

### Task 2: grabs and passive activation

**Files:**
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs` (`owner_events_route` :384, `xi2_motion_targets_for_source` callers inside)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (core grab block :1430–1555, XI2 grab block :2220–2310, passive activation :1560–1700)
- Test: `access_pointer_input.rs`

**Interfaces:**
- Consumes: `ReceiveMemo`, `PointerWrite`, the harness (Task 1).
- Produces: `owner_events_route(.., receive: Option<&ReceiveMemo>)` following the rules below; `OwnerEventsRoute::Natural` means the owner's copy there is already allowed.

Rules (spec l.414–429, 431–440):
- At each window: the owner first, in today's protocol order (XI2, XI1, core), qualifies through the first protocol it selected whose copy is allowed. Only if it qualifies in none are the foreign selectors of all three protocols evaluated, every one (no short-circuit), and any allowed one rejects → `Fallback`. Else continue to the parent. With `None` this equals today's result.
- Natural core write → `PointerWrite::Decided`. Fallback and `owner_events = false` writes (core and XI2), the XI2 slave grab delivery and the passive activating press → `Fresh` with subject `Window(grab_window)`; a denial still sets `handled_core_via_grab` and nobody else gets the copy. Where today's grab mask filters the copy no write happens, so no check is made either (Ruling: Xorg checks before the mask, `dix/events.c:4388-4398`; the outcome is the same, no bytes and input captured).
- Activation, `CheckGrabForSyncs`, the stored event, confinement and the activation crossings are untouched.

- [ ] **Step 1: failing tests:**
  - `p9_denied_owner_copy_continues_the_natural_walk`: core `GrabPointer` owner_events by O on G, O selects ButtonPress on C and P; deny O@C → O gets it at P; O's trace [C, P]. Kills: qualifying by selection; a second check on the write.
  - `p10_denied_owner_with_allowed_foreign_falls_back`: O on C denied, F on C allowed, grab mask has ButtonPress → O gets it at G; trace O@C then O@G. Kills: the fallback reusing the memo.
  - `p11_denied_foreign_selector_does_not_reject`: F alone on C denied, O on P → O at P. Variant: O and F on C, O allowed → no call for F.
  - `p12_owner_qualifies_in_a_later_protocol`: F master XI2 on C, O core on C; allowed → O core at C, no F call; O denied → F's allowed XI2 rejects → fallback to G. Kills: foreign evaluated before the owner; latching F before O's core. Review focus 4.
  - `p13_grab_window_denial_counts_as_delivered`: owner_events false, O denied at G → no bytes for anyone (C's selectors included), grab still active. Same row through `XIGrabDevice` (master, XI2).
  - `p14_xi2_owner_events_fallback_is_fresh`: `XIGrabDevice` master owner_events by O with ButtonPress in the mask; O selects XI2 on C, denied; F XI2 on C allowed → O at G; trace O@C, O@G.
  - `p15_denied_activating_press_still_activates_and_freezes`: sync `GrabButton` by O on G; deny O@G → no bytes; `active_pointer_grab` set; the master's `xi1_frozen` entry is `FrozenWithEvent` with the press stored; a following motion is queued. Same through `XIPassiveGrabDevice`. Review focus 5.
- [ ] **Step 2:** run; Expected: p8, p9, p10, p11 (denied row) and p13 FAIL; p12 and p14 may pass (the grab-window writes become `Fresh` here, and these rows guard it).
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run the filter, `pointer_fanout::tests` (grab and XTS-derived rows) and the whole `--lib`. Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive decides grabbed pointer delivery`.

### Task 3: implicit grab and the slave press protocol choice

**Files:**
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (`resolve_slave_press_delivery` :3360; nothing else if Task 1 holds)
- Test: `access_pointer_input.rs`

Rules (spec l.392–397): Receive-denied candidates leave each winner calculation, which then runs as today; no candidate → no implicit grab. `resolve_slave_press_delivery` takes the memo: at each window, the allowed slave XI2 selectors, else the allowed XI1 `DeviceButtonPress` selectors (XI1 description), else the parent. Its recipients are already decided: the XI1 write the router makes for them must not check again (Task 5 relies on this).

- [ ] **Step 1: failing tests:**
  - `p16_denied_candidate_is_not_the_implicit_owner`: A core on C denied, B core on P → B gets the press, B owns the implicit grab: after moving the pointer over C, the release goes to B at P.
  - `p17_all_denied_no_implicit_grab`: A alone on C, denied → `active_pointer_grab` is `None` after the press.
  - `p18_xi2_owner_preference_among_allowed`: the window's owner W and another client X both select master XI2 on C; deny W → X owns the implicit grab (today W would).
  - `p19_denied_slave_xi2_falls_to_xi1`: slave origin; X slave XI2 on C denied, Y XI1 `DeviceButtonPress` on C → Y gets `DeviceButtonPress` at C and owns the XI1 implicit grab; Y's trace has one call. Kills: protocol choice by selection; a second XI1 check.
  - `p20_denied_xi1_press_continues`: Y XI1 on C denied, Z XI1 on P → Z.
- [ ] **Step 2:** run; Expected: p18, p19 FAIL; p15–p17 pass if Task 1 holds (they pin it).
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run the filter + whole `--lib`. Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive decides the slave press protocol`.

### Task 4: raw and scroll

**Files:**
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (raw writes :2340–2375, scroll Motion :2400–2440, `emit_scroll_stop_to_state` :2953)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs` (`xi2_motion_targets_for_source` :88 takes `receive: Option<&ReceiveMemo>`)
- Test: `access_pointer_input.rs`

Rules (spec l.455–475): each raw root copy (slave and master fanouts, recipients and order unchanged) is checked with subject `Window(ROOT_WINDOW)` through `fanout_event_to_clients_with_receive`; a denial drops only that copy. The scroll Motion of a wheel press follows the ordinary walk: `xi2_motion_targets_for_source(.., Some(&memo))`, natural writes `Decided`, grab-window writes `Fresh`. The scroll stop routes with `None` (today's window) and checks each recipient once with the two-Motion batch; a denial drops both events and the walk does not resume.

- [ ] **Step 1: failing tests:**
  - `p21_denied_raw_root_copy_drops_only_that_copy`: A and B select master RawButtonPress on root, S selects the slave form; deny A → B and S get theirs.
  - `p22_scroll_motion_follows_the_walk`: wheel press (button 4) from a source with a scroll class; X master XI2 Motion on C denied, Y on P → Y gets the scroll Motion at P.
  - `p23_scroll_stop_is_not_rerouted`: `emit_scroll_stop_to_state`; X on C denied, Y on P → nobody gets the stop; X's trace has one call whose batch is two XI2 Motion descriptions; Y has none. Allowed → X gets both events. Kills: routing the stop through the memo; one check per event.
- [ ] **Step 2:** run; Expected: p20, p21, p22 FAIL.
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run the filter, the raw and scroll rows in `pointer_fanout::tests`, and the whole `--lib`. Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive checks raw pointer and scroll copies`.

### Task 5: the XI1 router

**Files:**
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout.rs` (`xi1_route_device_event` :3064, `compute_xi1_route_targets` :3337, `compute_xi1_targets_bounded` :3861, `xi1_fan_device_event` :3418)
- Modify: `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs` (`xi1_window_selectors`, `xi1_window_selectors_with_grab_class` take the memo, or the router filters their result)
- Modify: callers: the pointer dispatch (passes its memo), `deliver_xi1_focused_key` (`key_fanout.rs`, fresh memo), the thaw path (fresh memo)
- Test: `access_pointer_input.rs`, `access_key_input.rs` (key rows)

**Interfaces:**
- Consumes: `ReceiveMemo`, `PointerWrite` (Task 1); `SlavePressDelivery` recipients already decided (Task 3).
- Produces: `xi1_route_device_event(state, q, allow_freeze, slave_press_delivery, receive: &ReceiveMemo)`; `xi1_fan_device_event(state, targets, window, q, write: PointerWrite<'_>)`. Plan 3 calls the router from thaw with a fresh memo.

Rules:
- The XI1 batch for one recipient: `DeviceMotionNotify` + its `DeviceValuator` = one batch of two descriptions; other events one description. The routing and the write use the same batch.
- Natural walk (`Walk`, `WalkUpTo`, `WindowOnly`): a window stops the walk when it has an allowed selector or a no-copy selector (a synthetic repeat release to a detectable-repeat client: no call). `WindowOnly` with every copy denied → no delivery (no direct attempt, spec l.409–413). Selection writes are `Decided`; `SlavePressDelivery::Xi1` recipients are `Decided`.
- XI1 grab: the owner gets the event at the natural window when `owner_events` and its copy there is allowed (`Decided`); otherwise at the grab window, `Fresh`, a denial = delivered. The passive XI1 activating write is `Fresh`; activation, sync freeze and the stored event are untouched. `xi1_freeze_this_event_if_needed` and `xi1_check_grab_for_syncs` run as today.
- XI1 implicit owner: computed from the allowed recipients; none → no implicit grab.

- [ ] **Step 1: failing tests:**
  - `p24_denied_xi1_selector_advances_the_walk`: slave origin motion; X `DeviceMotionNotify` on C denied, Y on P → Y at P.
  - `p25_device_motion_and_valuator_are_one_batch`: X selects `DeviceMotionNotify` on C. Allowed → both frames; denied → neither, one call with the two-description batch. Kills: checking per event.
  - `p26_xi1_grab`: `GrabDevice` owner_events by O on G; O selects on C, denied → O at G, trace O@C, O@G. `owner_events` false, O denied → no bytes, grab active.
  - `p27_xi1_implicit_owner_from_allowed`: two XI1 press selectors on C, the one with the grab class denied → the other owns the implicit grab.
  - `k16_xi1_focused_key_denial_advances_the_focus_walk` (in `access_key_input.rs`): XTEST keyboard origin; X `DeviceKeyPress` on C (pointer window under focus F) denied, Y on F → Y at F.
  - `k17_xi1_detectable_repeat_release_stops_without_a_check`: synthetic repeat release; X (detectable repeat) selects `DeviceKeyRelease` on C, Y on F → nothing written, no call for X.
- [ ] **Step 2:** run; Expected: p23, p24, p25 (first row), p26, k16 FAIL; k17 passes (guard).
- [ ] **Step 3: implement.**
- [ ] **Step 4:** run the filters, `xi1` tests, `pointer_fanout::tests`, `key_fanout` tests, the whole `--lib`, and `cargo test --workspace --features xdmcp`. Expected PASS.
- [ ] **Step 5: commit** `feat(access): Receive decides XI1 device event delivery`.
