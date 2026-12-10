# Access control PR 4e: Receive on RANDR notifications and RECORD device events

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The last unchecked event writers of PR 4 go through Receive: every RANDR notification copy, checked per selection, and every recorded device-event copy, checked for the client that enabled the RECORD context.

**Architecture:** Three gates on existing code, no new mechanism. Present's per-copy helper `present_copy_allowed` (`process_request/present_ext.rs:3033`) already answers "may this selected copy be written": no policy → `true` without asking; recipient missing or `gone` → `false`; otherwise `receive_allows`. Task 1 moves its issuer-free part to `core_loop/fanout.rs` as `selected_copy_allowed`, which Present keeps calling after its own issuer exemption. The four RANDR emitters in `core_loop/run.rs` and `record_device_event` in `core_loop/record.rs` call it before encoding each copy. State changes, timestamps and replies happen in the callers and do not depend on delivery, so a denied copy only skips its encode, telemetry and write.

**Tech Stack:** Rust, yserver-core (`crates/yserver-core/src/core_loop/`); tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Denial with several targets" → **Receive** (the RANDR and RECORD paragraphs added in b56f9c40, before **Send**), §"The interface" (`EventBatch`, `describe_wire_event`). Survey with file:line for every site: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr4e/survey.md`.

## Global Constraints

- No-policy behaviour is byte-for-byte unchanged: with no policy installed nothing is asked, nothing extra is computed on the write path, and every existing RANDR and RECORD test stays green **unchanged** (`tests/randr_output.rs`, `tests/randr_crtc.rs`, `tests/randr_user_modes.rs`, `core_loop/run/tests.rs`, the tests in `core_loop/record.rs`, `tests/access_record.rs`, `tests/access_randr.rs` except where a task says otherwise).
- A denied copy: no bytes, no telemetry, no error; the other copies, the request's reply, and all state (RANDR configuration, `timestamp`, `config_timestamp`, primary output, properties, provider relationships; RECORD context enablement, registrations, `state.record.failed`) are as allow-all leaves them.
- Descriptors with `EventDescription::extension(type_code, major_opcode, event_type)` (`access.rs:160`): `ScreenChangeNotify` `(89, 128, 0)`, every `RRNotify` `(90, 128, 1)` (the subtype is not in the description, spec). Name the existing constants: the emitters' `RANDR_FIRST_EVENT` and `nested.rs`'s `RANDR_MAJOR_OPCODE` (made `pub(crate)` by the task that first needs it). Recorded device events: `EventDescription::core(event_type)` with the recorded code 2–6.
- Subjects: RANDR `Window(request_window)`, the window of the `RRSelectInput` selection being served. RECORD `Device(3)` for codes 2–3 (master keyboard), `Device(2)` for codes 4–6 (master pointer), derived from the code inside `record_device_event`: only master input is recorded (spec), so no producer changes and no new field.
- Recipient: RANDR the selection's owner; RECORD the client that enabled the context (`Recorder.client`), not the context's owner.
- Not checked: `StartOfData`, `EndOfData`, client-started and client-died records (`send_to_recorder` itself stays unchecked); RANDR `ProviderProperty`, `ResourceChange` and `Lease` have no emitter; the dormant `server.rs` writers stay out of scope (spec).
- Xorg writes these with no Receive hook (`randr/rrscreen.c:123`, `randr/rrcrtc.c:255`, `randr/rroutput.c:360`, `randr/rrproperty.c:43`, `randr/rrprovider.c:487`, `record/record.c:234-249`): the checks are yserver decisions. Cite Xorg 21.1.24 only.
- Order and multiplicity unchanged: per selection, the emitters' existing order (topology: Screen → dirty CRTCs → dirty outputs; layout: Screen → old/new output); one decision per copy, including two selections of one client and two RCAPs of one context. Do not feed RANDR copies through `fanout_event_to_clients_with_receive`: it deduplicates client ids.
- **Test budget (test-size rule):** each task's new or changed test lines ≤ 3× its production lines, counted with `git diff --numstat` before review; a task over budget is cut before review. One check per decision, as listed in each task's table; a check that repeats another is a review finding. Reuse `tests/access_notify_support.rs` (`Row`, `check_row`, `NotifyFixture`, `split_frames`, `receive_trace`, `expected_receive`); no new parser, fixture or harness. Literal bytes only where the no-policy vs allow-all comparison cannot catch the named mutation, with a comment naming it. Each check's comment names its mutation.
- Reuse first; no new `YSERVER_*` env vars.
- Commits signed (`-S`), trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and the implementer's `Implemented-By:` line, no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo clippy --all-targets -- -D warnings` and `cargo clippy --workspace --all-targets --features xdmcp -- -D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib`; Task 3 also `cargo test --workspace --features xdmcp` and the lavapipe `-- --ignored` suite.

## Review Focus

1. A RANDR denial that rolls back or skips state the caller commits (primary output, property removal on Get-delete, provider relationship, CRTC config reply).
2. A client with two RANDR selections getting both copies or neither when only one window's subject is denied.
3. A denied recorded event that disables the context or lands in `state.record.failed`.
4. A record without an X event (StartOfData, ClientStarted, ClientDied, EndOfData) asking Receive.
5. Present's issuer exemptions changing when its helper moves.

---

### Task 1: Shared per-copy helper and RANDR layout, property and provider emitters

**Files:** Modify `core_loop/fanout.rs` (add `selected_copy_allowed`), `core_loop/process_request/present_ext.rs` (`present_copy_allowed` calls it), `core_loop/run.rs` (`notify_randr_layout_changed` ~3714, `notify_randr_provider_changed` ~3821, `notify_randr_output_property_changed` ~3865), `nested.rs` (visibility of `RANDR_MAJOR_OPCODE`). Tests: new rows in a new file `tests/access_randr_notify.rs`, registered in `tests/mod.rs` next to `access_ext_notify`. Baseline: `tests/access_present_notify.rs` unchanged and green.

**Interfaces:**
- Produces `pub(crate) fn selected_copy_allowed(state: &ServerState, owner: ClientId, subject: EventSubject, description: EventDescription) -> bool` in `core_loop/fanout.rs`.
- Produces in `tests/access_randr_notify.rs`: `fn select_randr(f: &mut NotifyFixture, client: ClientId, window: ResourceId, mask: u16)` (sends `RRSelectInput`, minor 4) and `fn randr_describe(...)` for `Row::describe` (wire type 89 → `(89,128,0)`, 90 → `(90,128,1)`), reused by Task 2.

Production ≈ 30 lines; test budget ≤ 90 lines.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Layout copies are checked per copy with `Window(request_window)` | Row `L1 SetOutputPrimary`: `DENIED` and `ALLOWED` select Screen+Output masks on root; drive `RRSetOutputPrimary` (minor 30) to a different output; expect per receiver one `(89,128,0)` and one `(90,128,1)` call per changed output, `Window(ROOT)`, request `(128, 30)`, `Order::PerClient`; effects: `GetOutputPrimary` result | Gate removed from either write; Screen copy gating the Output copies |
| Property copies are checked; the request's own effects are not | Row `P1 OutputProperty`: rows for `RRChangeOutputProperty` (13), `RRDeleteOutputProperty` (14) and `RRGetOutputProperty` with delete (15) issued by `DENIED` itself; effects: the property list and, for 15, the reply bytes | Gate moved before the removal or the reply; gate missing on one call path |
| Provider copy is checked | Row `V1 ProviderChange`: `RRSetProviderOutputSource` (35) with a changed relationship; effects: `GetProviderInfo` association | Gate missing; a second reciprocal copy |
| Two selections of one client are two decisions | Focused `two_selections_two_decisions`: `DENIED` selects on root and on a child; policy denies only `Window(child)`; drive `RRSetOutputPrimary`; `DENIED` gets the root copies with `request_window` = root and none for the child | One decision per client; subject `ROOT` instead of the selection window |
| Present behaviour unchanged by the move | Existing `tests/access_present_notify.rs`, unchanged | Issuer exemption lost or applied to non-issuers |

- [ ] **Step 1 (RED):** write the rows and the focused test; run `cargo test -p yserver-core --lib access_randr_notify`; expected FAIL: no Receive calls recorded.
- [ ] **Step 2:** add `selected_copy_allowed` (body = `present_copy_allowed` minus the issuer test); `present_copy_allowed` returns `true` for the issuer, else calls it. In each of the three emitters, inside the per-selection loop and before each encode, `continue` unless `selected_copy_allowed(state, ClientId(owner), EventSubject::Window(request_window), description)`. Read what the helper needs before the `get_mut(&owner)` borrow.
- [ ] **Step 3:** GREEN; gate; budget count. Commit `feat(access): Receive on RANDR layout, property and provider notifications`.

### Task 2: RANDR topology emitter

**Files:** Modify `core_loop/run.rs` (`emit_randr_change_notifications_split` ~4130–4295: ScreenChange ~4226, CrtcChange ~4260, OutputChange ~4291). Tests: rows in `tests/access_randr_notify.rs`. Edit `tests/access_crossing_notify.rs` R234 (~729–775) only as needed: it selects RANDR on the COW and asserts core-only Receive calls; narrow its trace filter to core calls in this task.

**Interfaces:** consumes `selected_copy_allowed`, `select_randr`, `randr_describe` from Task 1.

Production ≈ 15 lines; test budget ≤ 45 lines.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Screen, CRTC and Output topology copies are each checked, in the existing order | Row `T1 SetCrtcConfig`: `DENIED`/`ALLOWED` select Screen+Crtc+Output masks on root; drive `RRSetCrtcConfig` (21) that changes a CRTC's mode; `Order::PerClient` expecting Screen, then each dirty CRTC, then each dirty output; effects: `GetCrtcInfo` of the CRTC and the request's status reply | Any of the three gates removed; order of calls changed; denial aborting the config or its reply |
| Size-only change still sends a checked Screen copy | Row `T2 SetScreenSize`: drive `RRSetScreenSize` (7); expect one `(89,128,0)` per receiver; effects: root geometry | Gate skipped when both dirty lists are empty |

- [ ] **Step 1 (RED):** rows; expected FAIL: no calls.
- [ ] **Step 2:** gate each of the three writes as in Task 1.
- [ ] **Step 3:** GREEN; gate; budget count. Commit `feat(access): Receive on RANDR topology notifications`.

### Task 3: RECORD device-event copies, status and full gate

**Files:** Modify `core_loop/record.rs` (`record_device_event` ~914–965). Tests: extend `tests/access_record.rs`. Docs: `docs/status.md` entry for 4e (style of the 4d entry), `docs/superpowers/plans/` status line of this plan.

**Interfaces:** consumes `selected_copy_allowed`.

Production ≈ 12 lines; test budget ≤ 40 lines (a focused test; RECORD frames are 64/68-byte replies, split with `split_frames`).

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Recipient is the enabling client; subject is the master device; one decision per recorded copy | Focused `record_device_copies_checked_per_recorder`: context owned by `NOTIFY_SENDER`, enabled by `DENIED`; a second context enabled by `ALLOWED`; both register device events 2–6; drive one key press and one button press through the production producers (`dispatch_pending_host_events` for the key, the pointer fanout entry for the button, as the existing `core_loop/record.rs` tests do); policy denies `DENIED`: trace has `(DENIED, Device(3), [core 2])`, `(DENIED, Device(2), [core 4])` and the same for `ALLOWED`; `ALLOWED`'s stream equals the no-policy stream; `DENIED` gets no device record | Owner asked instead of the enabling client; `Global` or one fixed device; one decision gating both contexts |
| Denial is not a transport failure, and non-event records are not checked | Same test, then `DisableContext` from the owner: `DENIED` still receives `EndOfData`, `state.record.failed` stays empty, and no Receive call names a non-device record | Denial pushed into `state.record.failed`; gate placed in `send_to_recorder` |

- [ ] **Step 1 (RED):** focused test; expected FAIL: no Receive calls.
- [ ] **Step 2:** in `record_device_event`, before encoding each target, `continue` unless `selected_copy_allowed(state, recorder.client, subject, EventDescription::core(event.event_type))`, with the subject from the code as in Global Constraints. Do not check after a recorder is in `state.record.failed` (existing guard first).
- [ ] **Step 3:** GREEN; status entry; full gate (workspace + `--ignored`). Commit `feat(access): Receive on RECORD device-event records`, then `docs(status): access control PR 4e`.
