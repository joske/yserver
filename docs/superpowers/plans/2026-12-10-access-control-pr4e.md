# Access control PR 4e: Receive on RANDR notifications and RECORD device events

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The last unchecked event writers of PR 4 go through Receive: every RANDR notification copy, checked per selection, and every recorded device-event copy, checked for the client that enabled the RECORD context.

**Architecture:** Two gates on existing code, no new mechanism. Present's per-copy helper `present_copy_allowed` (`process_request/present_ext.rs:3033`) already answers "may this selected copy be written": no policy → `true` without asking; recipient missing or `gone` → `false`; otherwise `receive_allows`. Task 1 moves its issuer-free part to `core_loop/fanout.rs` as `selected_copy_allowed`, which Present keeps calling after its own issuer exemption. The four RANDR emitters in `core_loop/run.rs` and `record_device_event` in `core_loop/record.rs` call it before encoding each copy, only when a policy is installed (`state.policies_installed()`), so the no-policy path computes nothing new. State changes, timestamps and replies happen in the callers and do not depend on delivery, so a denied copy only skips its encode, telemetry and write.

**Tech Stack:** Rust, yserver-core (`crates/yserver-core/src/core_loop/`); tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Denial with several targets" → **Receive** (the RANDR and RECORD paragraphs added in b56f9c40, before **Send**), §"The interface" (`EventBatch`, `describe_wire_event`). Survey with file:line for every site: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr4e/survey.md`.

## Global Constraints

- No-policy behaviour is byte-for-byte unchanged: with no policy installed nothing is asked, nothing extra is computed on the write path, and every existing RANDR and RECORD test stays green **unchanged** (`tests/randr_output.rs`, `tests/randr_crtc.rs`, `tests/randr_user_modes.rs`, `core_loop/run/tests.rs`, the tests in `core_loop/record.rs`, `tests/access_record.rs`, `tests/access_randr.rs` except where a task says otherwise).
- A denied copy: no bytes, no telemetry, no error; the other copies, the request's reply, and all state (RANDR configuration, `timestamp`, `config_timestamp`, primary output, properties, provider relationships; RECORD context enablement, registrations, `state.record.failed`) are as allow-all leaves them.
- Descriptors with `EventDescription::extension(type_code, major_opcode, event_type)` (`access.rs:160`): `ScreenChangeNotify` `(89, 128, 0)`, every `RRNotify` `(90, 128, 1)` (the subtype is not in the description, spec). Name the existing constants: the emitters' `RANDR_FIRST_EVENT` and `nested.rs`'s `RANDR_MAJOR_OPCODE` (made `pub(crate)` by the task that first needs it). Recorded device events: `EventDescription::core(event_type)` with the recorded code 2–6.
- Subjects: RANDR `Window(request_window)`, the window of the `RRSelectInput` selection being served. RECORD `Device(3)` for codes 2–3 (master keyboard), `Device(2)` for codes 4–6 (master pointer), derived from the code inside `record_device_event`: only master input is recorded (spec), so no producer changes and no new field.
- Recipient: RANDR the selection's owner; RECORD the client that enabled the context (`Recorder.client`), not the context's owner.
- Not checked: `StartOfData`, `EndOfData`, client-started and client-died records (`send_to_recorder` itself stays unchecked); RANDR `ProviderProperty`, `ResourceChange` and `Lease` have no emitter; the dormant `server.rs` writers stay out of scope (spec).
- Xorg writes these with no Receive hook (`randr/rrscreen.c:123`, `randr/rrcrtc.c:255`, `randr/rroutput.c:360`, `randr/rrproperty.c:44`, `randr/rrprovider.c:487`, `record/record.c:234-249`): the checks are yserver decisions. Cite Xorg 21.1.24 only.
- **Per copy, not per selection:** a denied copy skips only its own encode, telemetry and write. A denied `ScreenChangeNotify` does not skip the same selection's CRTC or Output copies; inside the CRTC and Output loops a denial skips that one copy. Check before taking the client's mutable borrow for that write.
- Order and multiplicity unchanged: per selection, the emitters' existing order (topology: Screen → dirty CRTCs → dirty outputs; layout: Screen → old/new output); one decision per copy, including two selections of one client and two RCAPs of one context. Do not feed RANDR copies through `fanout_event_to_clients_with_receive`: it deduplicates client ids.
- **Test budget (test-size rule):** each task's new or changed test lines ≤ the budget stated in the task (3× production, or a stated exception), counted before review with `git diff --numstat BASE` plus `wc -l` of new untracked files; a task over budget is cut before review. One check per decision, as listed in each task's table; a check that repeats another is a review finding. Reuse `tests/access_notify_support.rs` (`Row`, `check_row`, `NotifyFixture`, `split_frames`, `receive_trace`, `expected_receive`); no new parser, fixture or harness. Literal bytes only where the no-policy vs allow-all comparison cannot catch the named mutation, with a comment naming it. Each check's comment names its mutation.
- Reuse first; no new `YSERVER_*` env vars.
- Commits signed (`-S`), trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and the implementer's `Implemented-By:` line, no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo clippy --all-targets -- -D warnings` and `cargo clippy --workspace --all-targets --features xdmcp -- -D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib`; Task 2 also `cargo test --workspace --features xdmcp` and the lavapipe `-- --ignored` suite.

## Review Focus

1. A RANDR denial that rolls back or skips state the caller commits (primary output, property removal on Get-delete, provider relationship, CRTC config reply).
2. A denied ScreenChangeNotify, or one denied selection, taking the other copies of the same client with it.
3. A denied recorded event that disables the context or lands in `state.record.failed`.
4. A record without an X event (StartOfData, ClientStarted, ClientDied, EndOfData) asking Receive.
5. Present's issuer exemptions changing when its helper moves.

---

### Task 1: Shared per-copy helper and the four RANDR emitters

**Files:** Modify `core_loop/fanout.rs` (add `selected_copy_allowed`), `core_loop/process_request/present_ext.rs` (`present_copy_allowed` calls it), `core_loop/run.rs` (`notify_randr_layout_changed` ~3714, `notify_randr_provider_changed` ~3821, `notify_randr_output_property_changed` ~3865, `emit_randr_change_notifications_split` ~4130–4295), `nested.rs` (visibility of `RANDR_MAJOR_OPCODE`). Tests: new file `tests/access_randr_notify.rs`, registered in `tests/mod.rs` next to `access_ext_notify`; extend R234 in `tests/access_crossing_notify.rs` (~757). Baselines unchanged and green: `tests/access_present_notify.rs`, the RANDR tests in Global Constraints, `core_loop/run/tests.rs:2011` (wire order of the topology notifications).

**Interfaces:**
- Produces `pub(crate) fn selected_copy_allowed(state: &ServerState, owner: ClientId, subject: EventSubject, description: EventDescription) -> bool` in `core_loop/fanout.rs`: the body of `present_copy_allowed` without the issuer test.
- Produces in `tests/access_randr_notify.rs`: `fn select_randr(f: &mut NotifyFixture, client: ClientId, window: ResourceId, mask: u16)` (sends `RRSelectInput`, minor 4) and a `Row::describe` function mapping wire type 89 → `(89,128,0)` and 90 → `(90,128,1)`.

Production ≈ 50 lines; test budget ≤ 150 lines (3×).

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Layout copies checked per copy with `Window(request_window)`; the commit is not | Row `L1 SetOutputPrimary`: `DENIED` and `ALLOWED` select Screen+Output on root; drive `RRSetOutputPrimary` (minor 30) to another output; expect per receiver one `(89,128,0)` call and one `(90,128,1)` call per changed output, `Window(ROOT)`, request `(128, 30)`, `Order::PerClient`; effects: `state` primary output | Either gate removed; gate placed before the primary commit |
| A denied Screen copy does not skip the same selection's Output copies | Focused `screen_denial_keeps_output_copies`: `DENIED` selects Screen+Output on root, then on a child; the policy denies `(89,128,0)` only, and only for `Window(child)`; drive `RRSetOutputPrimary`: the root selection gets Screen and Output copies with `request_window` = root, the child selection gets only its Output copies | `continue` of the selection loop on a Screen denial; one decision per client; subject `ROOT` instead of the selection window |
| Property copies checked; the request's own effects are not | Rows `P1a/P1b/P1c`: `RRChangeOutputProperty` (13), `RRDeleteOutputProperty` (14), `RRGetOutputProperty` with delete (15) issued by `DENIED` itself; effects: the output's property list and, for 15, the reply bytes | Gate moved before the removal or the reply; gate missing on one path |
| Provider copy checked; backend call and void success kept | Row `V1 ProviderChange`: `RRSetProviderOutputSource` (35) with the `RecordingBackend` configured to report a changed relationship; effects: the backend's logged `set_provider_output_source` call and the absence of an error | Gate missing; denial skipping the backend call or producing an error |
| Topology copies (Screen, each CRTC, each Output) checked | Row `T1 SetCrtcConfig`: receivers select Screen+Crtc+Output on root; `RecordingBackend.apply_crtc_configs = true`; drive `RRSetCrtcConfig` (21) changing a CRTC's mode so both dirty lists are non-empty; expect per receiver Screen, then CRTC, then Output calls; effects: `GetCrtcInfo` of the CRTC and the status reply | Any of the three topology gates removed; denial aborting the config or its reply. (Wire order stays pinned by `run/tests.rs:2011`.) |
| Size-only topology still checks its Screen copy | Extend R234: its receivers also select the RANDR Screen mask; expect the extra `(89,128,0)` calls | Gate skipped when both dirty lists are empty |
| Present behaviour unchanged by the move | Existing `tests/access_present_notify.rs`, unchanged | Issuer exemption lost or applied to non-issuers |

- [ ] **Step 1 (RED):** write the rows, the focused test and the R234 extension; run `cargo test -p yserver-core --lib access_randr_notify access_crossing_notify`; expected FAIL: the RANDR Receive calls are missing.
- [ ] **Step 2:** add `selected_copy_allowed`; `present_copy_allowed` returns `true` for the issuer, else calls it. Gate the seven writes per the per-copy constraint, inside `if state.policies_installed()`.
- [ ] **Step 3:** GREEN; gate; budget count. Commit `feat(access): Receive on RANDR notifications`.

### Task 2: RECORD device-event copies, status and full gate

**Files:** Modify `core_loop/record.rs` (`record_device_event` ~914–965). Tests: extend `tests/access_record.rs` (it already has RECORD request fixtures, ~29 and ~55). Docs: `docs/status.md` entry for 4e (style of the 4d entry).

**Interfaces:** consumes `selected_copy_allowed`; `take_failed_recorders` (`record.rs`, `pub(crate)`) to observe failures; `record_device_event` called directly (it holds the decision; producers only pass the event code, so they are unchanged, as in the existing `record.rs` stream tests).

Production ≈ 15 lines; test budget ≤ 70 lines. **Exception to 3× (45):** the one scenario needs three clients, two contexts, one with two matching RCAPs, and reply framing; no existing RECORD test installs a policy to extend.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Recipient is the enabling client; subject is the master device; one decision per recorded copy, including two RCAPs of one context | Focused `record_device_copies_checked_per_recorder` with the fixture clock frozen: context A owned by `NOTIFY_SENDER`, enabled by `DENIED`; context B enabled by `ALLOWED` with two RCAPs both selecting device events 2–6; a policy denying `DENIED`; call `record_device_event` for a KeyPress (2) and a ButtonPress (4); the full Receive trace is exactly `(DENIED, Device(3), [core 2])`, `(ALLOWED, Device(3), [core 2])` ×2, `(DENIED, Device(2), [core 4])`, `(ALLOWED, Device(2), [core 4])` ×2, all with request `None`; `ALLOWED`'s stream equals the no-policy stream; `DENIED` gets no device record | Owner asked instead of the enabling client; `Global` or one fixed device; RCAPs deduplicated; one decision gating every context |
| Non-event records are not checked, and denial is not a transport failure | Same test, policy installed before `EnableContext`: a client then connects under `FutureClients` (as `future_clients_join_the_context`), the owner sends `DisableContext`; `DENIED` receives `StartOfData`, the client-started record and `EndOfData`; the exact trace above has no other call; `take_failed_recorders` is empty | Gate in `send_to_recorder` or on any lifecycle record; denial pushed into the failed list |

- [ ] **Step 1 (RED):** focused test; expected FAIL: no Receive calls.
- [ ] **Step 2:** in `record_device_event`, inside `if state.policies_installed()`, skip a target whose recorder is already failed and `continue` unless `selected_copy_allowed(state, recorder.client, subject, EventDescription::core(event.event_type))`, with the subject derived from the code as in Global Constraints. `send_to_recorder` keeps its own failed guard for every record type.
- [ ] **Step 3:** GREEN; status entry; full gate (workspace + `--ignored`). Commit `feat(access): Receive on RECORD device-event records`, then `docs(status): access control PR 4e`.
