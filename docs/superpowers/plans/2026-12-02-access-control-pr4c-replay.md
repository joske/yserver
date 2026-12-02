# Access control PR 4c part 2, plan 3: replay, thaw and freeze under denial

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Pin the spec's replay, thaw and freeze rules with rows, fix the three phantom checks plans 1–2 left on those paths, close the coverage gaps carried from plans 2 and 2b, and make the branch ready for the PR.

**Architecture:** Plans 1 and 2 already converted every write site that replay and thaw reach (`pointer_event_fanout_to_state_inner` with one `ReceiveMemo` per dispatch, `xi1_route_device_event` with a fresh memo per thaw re-entry, `deliver_key_to_window` for key replay). This plan does not convert them again. It changes production code only where a replay or thaw attempt asks Receive for a copy it never writes, or asks about a gone client. Everything else is rows on plan 2b's input runner (`access_input_support.rs`), which gets the two fixes its final review asked for.

**Tech Stack:** Rust, yserver-core (`crates/yserver-core/src/core_loop/`), tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Input delivery under denial" (l.353–527), in particular "Replay and thaw", "Freeze", "Passive grab activation", "Grab window". Carry list: `/data/Projects/claude-scratch/access-control/pr4c-input/plan3-carry.md`.

**Series context:** plan 1 (keyboard) `aa8338c3`, plan 2 (pointer + XI1 router) `44f7dfb3`, plan 2b (tests in the #389 shape) `246634d1`. All one PR. Carry items closed elsewhere: plan 1 M4 (freeze read only the master keyboard) is closed by 2b's per-device grab facts; plan 2 T5 M3 (p28 without a no-policy run) is closed by 2b's runner; 1a M1 (cross-client order) was triaged "leave" (the spec does not order calls across clients); 1a M5 (Device subject panic) went with 2b's runner rewrite.

## Global Constraints

- With no policy, and with an allow-all policy, every scenario's bytes on every client, the order per client, and the grab/freeze/queue state equal today's (spec l.357–359). The runner checks this on every row.
- Queue bookkeeping, thaw, the choice of event to replay, and a passive grab matching again are not checked (spec "Replay and thaw"): queuing an event or storing it asks Receive nothing.
- A replayed or thawed event is checked again at each write, under the rule that applies at that write; it never reuses a result from the attempt that queued or stored it. Each thaw re-entry (each `sync_pending` entry played, each stored event replayed) is a distinct attempt with its own memo.
- Receive is asked for a copy only when this attempt writes that copy if allowed (spec l.374–385). A form a replay does not emit routes selection-only (`None`), as in plan 2.
- Freeze: a sync grab freezes on today's triggers; a denied grab-window delivery counts as delivered for a trigger that depends on delivery (spec "Freeze", `dix/events.c:4390`, `4467-4473`). A denied activating write still activates, freezes and stores the event (spec "Passive grab activation").
- A gone client is never asked (as `grab_window_allows` and `fanout_event_to_clients_inner` already do).
- Tests: rows on the plan 2b runner (`InputRow`, `Scenario`, `Step`, `Outcome`, `check_rows`), denied outcomes stated in full, never derived (grab fallback as in 2b), checkpoints as `<test>@<step>` scenarios, no literal frame encoders, no `rustfmt::skip`, no macro DSL. Each row's comment names the mutation it kills; that mutation is in `sdd-p2b/probes.md` (or a `sdd-p3/probes.md` that extends it) and was replayed with the 2b replay script: compiled, caught by that row. Cite Xorg 21.1.24 as `dix/events.c:<line>`.
- Reuse first: no new production code except where a decision needs it; no new `YSERVER_*` env vars.
- Commits signed (`-S`), a blank line before the trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude Sonnet 5.5`; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib`; Tasks 2 and 4 also `cargo test --workspace --features xdmcp`.

## Review Focus

1. A thaw or replay that asks Receive for a form it does not write (master XI2 under a slave-only replay, XI2 legs in the XI1 thaw filter, a non-emitted form in `play_queued_master_pointer_event`).
2. A result from the original attempt reused by its replay (a memo hoisted out of the `xi1_compute_freezes` loop or shared between the activation and `AllowEvents` replay).
3. A freeze, store or activation that depends on whether the grab-window or activating write was allowed.
4. A thaw request whose requester gets an X error or reply bytes the row never states.
5. Two queued events of the same (client, window, description) played in one thaw, the second answered from the first's result.

---

### Task 1: runner fixes and the carried coverage rows

**Files:** Modify `crates/yserver-core/src/core_loop/process_request/tests/access_input_support.rs`, `access_pointer_input.rs`. Create (outside the repo) `/data/Projects/claude-scratch/access-control/pr4c-input/sdd-p3/probes.md` (new probes, same format as `sdd-p2b/probes.md`; reuse `sdd-p2b/replay.py`).

**Interfaces (produces):** the runner as in 2b, plus: a call names its step shorthand only when its step lists exactly one event (2b R2-I1); every client's non-input bytes during the steps (errors, replies, non-input events) are compared against the row's stated `Outcome.other: &'static [(u32, u8)]` (client, first byte: 0 error, 1 reply, else event code), default empty through `..NOTHING`; the recorded hook trace holds only Receive calls unless the row states otherwise (2b Task 2 M2: a non-Receive hook fails the row).

- [ ] **Step 1:** Add the new probes to `sdd-p3/probes.md` and replay them at HEAD (`246634d1`) to show each is uncaught or the runner cannot state it: R2-I1 (a two-event request step whose press and motion calls are swapped), M3 (a thaw step whose requester receives an X error), P-5c (text in `sdd-p2b/probes.md`), T5 M1 (move the XI1 grab-window check after the `device_mask` test, `pointer_fanout.rs` ~3369-3381).
- [ ] **Step 2:** Runner: the three interface changes above. Existing rows keep passing unchanged except where a row now has to state bytes it receives (list each in the report with what they are).
- [ ] **Step 3:** Rows in `access_pointer_input.rs`: `p5d_denied_master_copy_does_not_shadow_that_clients_core` (two master-XI2 selectors at the route window, one denied; the denied client also selects core on the walk; its core copy is written; kills P-5c) and `p26_xi1_implicit_grab_window_is_checked_before_the_device_mask` (XI1 implicit grab whose `device_mask` filters the event: the grab-window call is in the trace; kills T5 M1).
- [ ] **Step 4:** Replay all probes (2b's and the new ones): each caught by its stated row; P-5c no longer open. Gate. Commit `test(access): input runner states request bytes; shadow and XI1 grab-window rows`.

### Task 2: no phantom check on replay and thaw

**Files:** Modify `crates/yserver-core/src/core_loop/pointer_fanout.rs`, `pointer_fanout/owner_events.rs`, `core_loop/fanout.rs` (only if `ReceiveMemo` needs the lookup below); tests in `access_pointer_input.rs`.

**Interfaces:** `owner_events_route` replaces `core_checked: bool` with per-leg modes for the core and XI2 legs, `LegCheck::{Ask, KnownOnly, SelectionOnly}` (XI1 leg as today). `KnownOnly` uses the result the memo already holds for that (client, subject, batch) and otherwise routes selection-only; it never asks. `ReceiveMemo::known(&self, client, subject, batch) -> Option<bool>` if the memo has no such lookup. With `receive: None` every leg is selection-only, as today.

- [ ] **Step 1: rows first (RED).** Each row fails at HEAD on its trace or frames:
  - `r1_slave_only_replay_asks_no_master_xi2_copy` (plan 2 final m3): a slave-only replay (`replay_has_master_form` false) while a core `owner_events` master grab is live, the owner selecting master XI2 on the walk; the owner's master XI2 copy denied. No master XI2 call; the owner gets what it gets with no policy (`Natural{Xi2}` still consumes core).
  - `r2_xi1_thaw_filter_asks_no_xi2_copy` (plan 2 final m6 / T5 M2): a queued XI1 press thawed under an `owner_events` XI2 slave grab (`xi2_grab_delivery`), the owner selecting slave XI2 at a window on the route; the owner's XI2 copy denied. The thaw asks only XI1 copies; the filter result equals no policy. `p27_*` keep passing (the live dispatch still shares the slave route's result).
  - `r3_scroll_stop_asks_no_gone_grab_owner` (plan 2 T4 M2): only if reachable through production entries (a grab that survives its owner's disconnect until teardown while a stop arrives). If not reachable, write in the report why, make no code change for it, and record it in the ledger.
  If r1's shape is not reachable through production entries, stop and report NEEDS_CONTEXT with what you tried.
- [ ] **Step 2:** The core grab block's `owner_events_route` call (`pointer_fanout.rs` ~1461) asks the XI2 leg only when the master XI2 form is emitted in this dispatch (lift the `master_form_emitted` predicate above the block, do not duplicate it); otherwise `SelectionOnly`. `xi1_selection_filter_for_slave_grab` passes `KnownOnly` for the XI2 leg. The scroll stop's grab branch skips a gone owner (r3, if reachable).
- [ ] **Step 3:** GREEN; replay all probes plus a probe per fix that restores the old argument (each caught by its row). Gate incl. workspace xdmcp. Commit `fix(access): replay and thaw ask no copy they do not write`.

### Task 3: replay, thaw and freeze rows

**Files:** Create `crates/yserver-core/src/core_loop/process_request/tests/access_replay_input.rs` (setups + one `ROWS` + `#[test] fn replay_rows() { check_rows(ROWS) }`), register it in the tests `mod.rs`; input-only helpers go in `access_input_support.rs`.

Rows (each with the named kill; denials on the client/window named):
- [ ] **Step 1: core replay.** `r4_replay_pointer_rechecks_the_natural_target` (sync passive button grab, activating write to the owner denied; `AllowEvents(ReplayPointer)`; the natural selector B gets the press with a new call in the trace; `@press` checkpoint: B asked nothing, freeze + stored press). Denied variant with B denied: the replayed press continues the walk to the next allowed selector. Kill: the replay answered from the activation's result, and a check added to the store/replay choice. `r5_replay_keyboard_rechecks_the_focus` the same for a sync key grab and `AllowEvents(ReplayKeyboard)`.
- [ ] **Step 2: thaw.** `r6_thawed_queued_motion_is_checked_at_its_write` (sync pointer grab, two motions queued, `AllowEvents(AsyncPointer)`): `@queue` checkpoint asks nothing; on thaw each motion is asked for its own recipients, two calls for the same (client, window, description) — kills a memo hoisted out of the `xi1_compute_freezes` loop; the denied recipient loses both copies, nobody else changes. `r7_thawed_queued_key_is_checked_at_its_write` the same for `HostKeyTransition` and the master `RawKey` leg (`AllowEvents(AsyncKeyboard)`). `r8_xi1_replay_this_device_rechecks` (`AllowDeviceEvents(ReplayThisDevice)` of a stored `Xi1Routed` press: fresh check at the replay's write, owner chosen from the allowed).
- [ ] **Step 3: freeze.** `r9_denied_grab_window_write_trips_freeze_next` (core pointer grab, `AllowEvents(SyncPointer)` arms FreezeNextEvent, next press to the grab window denied: FrozenWithEvent with that press stored, as with no policy; kill: gating `xi1_freeze_this_event_if_needed` on `deliver`), the same for an XI1 device grab (`AllowDeviceEvents(SyncThisDevice)`) and a key grab (`AllowEvents(SyncKeyboard)`).
- [ ] **Step 4:** Every request step states its requester's bytes (`other`), none expected for these requests. Replay all probes. Gate. Commit `test(access): replay, thaw and freeze rows`.

### Task 4: PR readiness

**Files:** Modify `docs/status.md`.

- [ ] **Step 1:** One `docs/status.md` entry for PR 4c (both halves: #389's notifications and this PR's input delivery), in the file's existing format and date convention, naming the deletions (`emit_xi2_device_changed_slave_pointer` and its tests, `xi2_stamp_deviceid_for_source`) and the yserver rules the spec lists (activating-write check, stop batch, repeat rule, XKB device subject).
- [ ] **Step 2:** Full gate: fmt, clippy `-D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib`, `cargo test --workspace --features xdmcp`, each `tests/*.rs` integration test, the CI `cargo test --workspace --features xdmcp -- --ignored` lavapipe suite (with `/data/Projects/claude-scratch/issue-388/walk/lvp-env.sh`), `just man`; the key/pointer/replay rows 20 times under 16 busy loops. Record commands and result lines in the report. Hardware parity (AMD, NVIDIA) is not part of this task: the controller asks the user.
- [ ] **Step 3:** Commit `docs(status): access control PR 4c`.
