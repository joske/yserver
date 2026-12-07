# Access control PR 4c part 2, plan 3: replay, thaw and freeze under denial

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Pin the spec's replay, thaw and freeze rules with rows, fix the one phantom check plans 1–2 left on the thaw path, close the coverage gaps carried from plans 2 and 2b, and make the branch ready for the PR.

**Architecture:** Plans 1 and 2 already converted every write site that replay and thaw reach: `pointer_event_fanout_to_state_inner` builds one `ReceiveMemo` per dispatch (each replay or queued whole event is its own dispatch), `xi1_compute_freezes` gives each `Xi1Routed` entry a fresh memo, and key replay goes through `replay_frozen_key_to_focus{,_after_transition}` / `deliver_routed_key*` with plan 1's per-write checks. This plan does not convert them again. It changes production code at one site, the XI1 thaw filter's XI2 leg, which asks Receive for copies a thaw never writes. Everything else is rows on plan 2b's input runner (`access_input_support.rs`).

**Tech Stack:** Rust, yserver-core (`crates/yserver-core/src/core_loop/`), tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Input delivery under denial" (l.353–527), in particular "Replay and thaw", "Freeze", "Passive grab activation", "Grab window". Carry list: `/data/Projects/claude-scratch/access-control/pr4c-input/plan3-carry.md`.

**Series context and carry dispositions:** plan 1 (keyboard) `aa8338c3`, plan 2 (pointer + XI1 router) `44f7dfb3`, plan 2b (tests in the #389 shape) `246634d1`, all one PR. Closed without work here:
- plan 1 M4 (freeze read only the master keyboard): closed by 2b's per-device grab facts;
- plan 2 T5 M3 (p28 without a no-policy run): closed by 2b's runner;
- 1a M1 (cross-client call order): triaged "leave", the spec does not order calls across clients; 1a M5 (Device subject panic): went with 2b's runner rewrite;
- plan 2 final m3 (core grab block's owner-events route asks master XI2 under a slave-only replay): **not reachable**. A replay sets `master_accepted = replay_has_master_form` (`pointer_fanout.rs:708-710`), and `grab_for_form(.., Master, replay)` returns `None` for a slave replay, so a slave-only replay never enters the core grab block. No code, no row; the controller records it in the ledger.

## Global Constraints

- With no policy, and with an allow-all policy, every scenario's bytes on every client, the order per client, and the grab/freeze/queue state equal today's (spec l.357–359). The runner checks this on every row.
- Queue bookkeeping, thaw, the choice of event to replay, and a passive grab matching again are not checked (spec "Replay and thaw"): queuing or storing an event asks Receive nothing.
- A replayed or thawed event is checked again at each write, under the rule that applies at that write; it never reuses a result from the attempt that queued or stored it.
- Receive is asked for a copy only when this attempt writes that copy if allowed (spec l.374–385). A form an attempt does not write routes selection-only, as in plan 2.
- Freeze: a sync grab freezes on today's triggers; a denied grab-window delivery counts as delivered for a trigger that depends on delivery (spec "Freeze", `dix/events.c:4390`, `4467-4473`). A denied activating write still activates, freezes and stores the event, and replay works as today (spec "Passive grab activation").
- A gone client is never asked (as `grab_window_allows` and `fanout_event_to_clients_inner` already do).
- Tests: rows on the plan 2b runner (`InputRow`, `Scenario`, `Step`, `Outcome`, `check_rows`), denied outcomes stated in full, never derived (grab fallback as in 2b), checkpoints as `<test>@<step>` scenarios, no literal frame encoders, no `rustfmt::skip`, no macro DSL. Each row's comment names a compile-valid mutation on a code path the row executes and what it changes (trace, frames or facts). Cite Xorg 21.1.24 as `dix/events.c:<line>`.
- Probes: one source, `/data/Projects/claude-scratch/access-control/pr4c-input/sdd-p3/probes.py`, which imports the 2b list (`sdd-p2b/probes.py`) and appends plan 3's; one replay script `sdd-p3/replay.py` (a copy of `sdd-p2b/replay.py`) whose test filter is `access_key_input access_pointer_input access_replay_input`, results in `sdd-p3/results-<tag>.json`, logs in `sdd-p3/logs/`, table regenerated into `sdd-p3/probes.md` with 2b's `genmd.py`. A probe that does not compile is invalid, not caught. Every probe (2b and plan 3) is replayed against all three row files at the end of each task.
- Reuse first: no new production code except where a decision needs it; no new `YSERVER_*` env vars.
- Commits signed (`-S`), a blank line before the trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude Sonnet 5.5`; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib`; Tasks 2 and 4 also `cargo test --workspace --features xdmcp`.

## Review Focus

1. A thaw or replay that asks Receive for a form it does not write (XI2 legs in the XI1 thaw filter; a non-emitted form in `play_queued_master_pointer_event`).
2. The live XI1 filter diverging from the slave route it must agree with (an owner whose slave XI2 copy is denied losing its XI1 copy).
3. A freeze, store or activation that depends on whether the grab-window or activating write was allowed.
4. A thaw or replay request whose requester gets an X error or reply the row never states.
5. A non-Receive policy hook (or a second Dispatch) added inside passive activation or inside a thaw request's replay.

---

### Task 1: runner fixes and the carried coverage rows

**Files:** Modify `crates/yserver-core/src/core_loop/process_request/tests/access_input_support.rs`, `access_pointer_input.rs`. Create (outside the repo) `sdd-p3/probes.py`, `sdd-p3/replay.py` as in Global Constraints.

**Interfaces (produces):** the 2b runner plus:
- a recorded call takes its step's shorthand only when its step lists exactly one event (2b R2-I1);
- request bytes: a request step's requester receives exactly the errors and replies the row states for that step, `Outcome.replies: &'static [(usize, u32, u8)]` (step index, client, first byte: 0 error, 1 reply), default empty through `..NOTHING`; other non-input frames stay out of scope;
- policy hooks: an event step records no non-Receive hook; a request step records exactly its own admission hooks (one `Dispatch` for an extension request, none for a core request), derived from the step (the `request()` helper records the opcode it sent, so the runner allows exactly one `Dispatch` for that opcode), not stated per row; any other non-Receive hook fails the row.

- [ ] **Step 1:** Write `sdd-p3/probes.py` and `sdd-p3/replay.py`; replay the 2b probes at HEAD to confirm the baseline (74 caught, P-5c uncaught). Add and replay the new probes, each uncaught or unstateable at HEAD: R2-I1 (a two-event request step whose press and motion calls are swapped), M3 (a production edit that makes a thaw request also send its requester an X error, e.g. the `XIAllowEvents` handler queuing a `BadValue` after it thaws), M2 (a non-Receive hook added at passive activation, e.g. a `check_extension_dispatch`-style call in the activation path), P-5c (`sdd-p2b/probes.py`), T5 M1 (the XI1 grab-window check moved after the `device_mask` test, `pointer_fanout.rs` ~3369-3381).
- [ ] **Step 2:** Runner: the three interface changes. Existing rows keep passing unchanged; list in the report any row whose requester now has bytes to state, and what they are.
- [ ] **Step 3:** Rows in `access_pointer_input.rs`: `p5d_denied_master_copy_does_not_shadow_that_clients_core` (two master-XI2 selectors at the route window, one denied; the denied client also selects core on the walk; its core copy is written; kills P-5c) and `p26_xi1_implicit_grab_window_is_checked_before_the_device_mask` (XI1 implicit grab whose `device_mask` filters the event: the grab-window call is in the trace; kills T5 M1).
- [ ] **Step 4:** Replay every probe; each caught by its stated row, P-5c by p5d. Gate. Commit `test(access): input runner states request bytes and hooks; shadow and XI1 grab-window rows`.

### Task 2: the XI1 thaw filter asks no XI2 copy

**Files:** Modify `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs` (and `core_loop/fanout.rs` only if `ReceiveMemo` needs the lookup below); rows in `access_pointer_input.rs`.

**Interfaces:** `owner_events_route` keeps `core_checked: bool` and gains `xi2_known_only: bool`: when true, the XI2 leg uses the result the memo already holds for that (client, subject, batch) and otherwise counts the selection, and never asks. `ReceiveMemo::known(&self, client, subject, batch) -> Option<bool>` if the memo has no such lookup. Every caller except `xi1_selection_filter_for_slave_grab` passes `false`. With `receive: None`, every leg is selection-only, as today.

- [ ] **Step 1: rows first (RED).**
  - `p27_thawed_xi1_press_filter_asks_no_xi2_copy` (plan 2 final m6 / T5 M2): a slave XI2 passive sync grab with `owner_events`; the live XI1 press is queued at router step 1; `XIAllowEvents(AsyncDevice)` thaws it through `xi1_compute_freezes`. The owner selects slave XI2 and XI1 on the route; its XI2 copy denied. The thaw asks only XI1 copies and the owner gets the XI1 copy it gets with no policy. Kill: the filter's XI2 leg asks (today's code). Fails at HEAD on the trace.
  - `p27_live_filter_agrees_with_a_denied_slave_xi2_route` (invariant: in a live dispatch the filter's decision equals the slave route's for the same memo): the same selections in a live dispatch (no freeze), the owner's slave XI2 copy denied; the owner gets its XI1 copy where the slave route put it. Kill: the filter's XI2 leg routed selection-only. Passes at HEAD (pin).
  - Gone grab owner (plan 2 T4 M2, and the filter's read of `xi2_pointer_grabs` without the gone-owner gate): one reachability ruling for both. If a grab can outlive its owner's disconnect until teardown while input arrives through production entries, add the guard (skip a gone owner, as `grab_window_allows` does) with a row each; if not, write why in the report, change no code, and the controller records it.
- [ ] **Step 2:** Implement `xi2_known_only` and pass `true` from `xi1_selection_filter_for_slave_grab`.
- [ ] **Step 3:** GREEN; replay every probe plus one per new row (the kills above). Gate incl. workspace xdmcp. Commit `fix(access): the XI1 thaw filter asks no XI2 copy`.

### Task 3: replay, thaw and freeze rows

**Files:** Create `crates/yserver-core/src/core_loop/process_request/tests/access_replay_input.rs` (setups + one `ROWS` + `#[test] fn replay_rows() { check_rows(ROWS) }`), registered in `process_request/tests/mod.rs` next to `access_key_input`; input-only helpers go in `access_input_support.rs`.

Already pinned by 2b rows, not repeated: `HostPointerMaster` thaw (p14 slave origin), XI2 `ReplayDevice` of a stored `HostPointer` (p14 master `@replay`), `AllowDeviceEvents(ReplayThisDevice)` of a stored `Xi1Routed` press with the owner from the allowed (p28). Paths that share writers with the rows below and get no row of their own: `xi_cleanup_source` → `xi1_compute_freezes`, the XI2 paired-master modes → `xi1_compute_freezes` (`grabs.rs` ~440-470), XI2 `ReplayDevice` of a stored `HostKeyTransition` (the same function as r5), `HostKey` entries (`deliver_routed_key`, `replay_frozen_key_to_focus`).

- [ ] **Step 1: core replay.** `r4_replay_pointer_rechecks_the_natural_target`: a sync passive button grab, the activating write to the owner denied; `AllowEvents(ReplayPointer)`; the natural selector B gets the press with its own call in the trace. `@press` checkpoint: B asked nothing, freeze and stored press as with no policy (kill: a check added at the store or the replay choice). Denied variant with B denied: the replayed press continues to the next allowed selector (kill: the replay walk made selection-only, e.g. `None` for the replay dispatch's memo). `r5_replay_keyboard_rechecks_the_focus`: the same for a sync key grab and `AllowEvents(ReplayKeyboard)`.
- [ ] **Step 2: thaw.** `r6_thawed_queued_motion_is_checked_at_its_write`: a sync pointer grab with `owner_events`, a motion queued; `@queue` asks nothing; `AllowEvents(AsyncPointer)` thaws it and it is asked for its own recipient; the owner's natural copy denied, the motion falls back to the grab window with that attempt's own check, as at a live write (a second variant also denies the grab-window copy: the owner gets nothing and stays grabbed). Kill: the thawed write made unchecked when `state.playing_sync_events` (name the exact site in the row comment). `r7_thawed_queued_key_is_checked_at_its_write`: the same for a queued `HostKeyTransition` and the master `RawKey` leg (`AllowEvents(AsyncKeyboard)`). The per-entry memo for whole-event entries is structural (each is its own dispatch); a memo hoisted out of the `xi1_compute_freezes` loop is killable only with two equal-key `Xi1Routed` entries in one pass: add that row only if the shape is constructible, otherwise the report says it is not and the controller records it. `r8_denied_xi1_activating_write_still_replays`: an XI1 passive sync grab whose activating write to the owner is denied, then `AllowDeviceEvents(ReplayThisDevice)`: the press replays to the natural selector as with no policy, checked at that write. Kill: the XI1 activation's store or freeze gated on the activating copy's check.
- [ ] **Step 3: freeze.** `r9_denied_xi1_grab_window_write_trips_freeze_next`: an XI1 device grab, `AllowDeviceEvents(SyncThisDevice)` arms FreezeNextEvent, the next press's grab-window write denied: FrozenWithEvent with that press stored, as with no policy. Kill: `xi1_freeze_this_event_if_needed` in router step 2 (`pointer_fanout.rs` ~3392) gated on `deliver`. Pins only (no denial-dependent mutation exists on their path; say so in the comment): the same for a core pointer grab (`AllowEvents(SyncPointer)`) and a key grab (`AllowEvents(SyncKeyboard)`), which trip through the router's bridged branch (~3535).
- [ ] **Step 4:** Every request step states its requester's replies and errors (none expected). Replay every probe. Gate. Commit `test(access): replay, thaw and freeze rows`.

### Task 4: PR readiness

**Files:** Modify `docs/status.md`.

- [ ] **Step 1:** A new `docs/status.md` entry for PR 4c part 2 in the file's format and date convention, after the part 1 entry (l.42, #389, which says "Pointer, keyboard and replay delivery follow in the next PR"; do not edit it). It describes input delivery under denial, the deletions this branch made (`emit_xi2_device_changed_slave_pointer` and its tests, `xi2_stamp_deviceid_for_source`), and the yserver rules the spec lists (activating-write check, stop batch, repeat rule).
- [ ] **Step 2:** Full gate: fmt, clippy `-D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib`, `cargo test --workspace --features xdmcp`, each `tests/*.rs` integration test, the CI `cargo test --workspace --features xdmcp -- --ignored` lavapipe suite (with `/data/Projects/claude-scratch/issue-388/walk/lvp-env.sh`), `just man`; the key, pointer and replay rows 20 times under 16 busy loops. Record commands and result lines in the report. Hardware parity (AMD, NVIDIA) is not part of this task: the controller asks the user.
- [ ] **Step 3:** Commit `docs(status): access control PR 4c part 2`.
