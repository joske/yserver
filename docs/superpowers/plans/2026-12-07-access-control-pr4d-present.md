# Access control PR 4d, plan B: Receive on Present notifications

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every Present `ConfigureNotify`, `IdleNotify` and `CompleteNotify` copy is checked for its recipient, except the copies the spec exempts as direct results for the issuing client.

**Architecture:** The four Present writers (`process_request/present_ext.rs`: `fire_present_idle_notify_now` ~184, `fire_present_completion_events_at` ~2755, `send_present_configure_notify` ~2914, `fire_present_notify_msc_complete_events` ~2967) write each selected EID copy directly with `write_to_client`, not through the fanout. Each gets one decision per copy before the client is borrowed mutably and before encoding, through one private helper in `present_ext.rs` that all four call:

`fn present_copy_allowed(state: &ServerState, owner: ClientId, issuer: Option<ClientId>, window: ResourceId, description: EventDescription) -> bool`

It returns `true` without asking when no policy is installed or when `Some(owner) == issuer`; `false` without asking when the owner is missing or marked `gone`; otherwise `receive_allows(state, owner, EventSubject::Window(window), &EventBatch::new(&[description]))` (`core_loop/fanout.rs:330`). The description lives on the stack; the no-policy path allocates nothing and asks nothing. A denial skips only that EID's copy of that event; selections, pending work, fences and completion state advance exactly as today.

**Tech Stack:** Rust, yserver-core; tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Denial with several targets" → **Receive**, the paragraph on MIT-SHM / Await / Present (l.668–690): Present `CompleteNotify` and `IdleNotify` to the `PresentPixmap` issuer are exempt; `PixmapSynced` shares that path and its issuer is exempt the same way; the `CompleteNotify` answering a `NotifyMSC` is exempt for the client that issued the `NotifyMSC`, at once, when the target MSC is reached, or when a clock change completes it early; among the copies the window/event-mask selection writes, each copy selected by the issuer is exempt and each copy selected by any other client, including each of its event IDs, gets its own check; every `ConfigureNotify` copy is checked; the subject is the event's window. Survey: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr4d/survey.md` §Present (file:line, Xorg refs, existing tests). Plan A: `2026-12-07-access-control-pr4d-extensions.md` (same PR, merged first on the branch).

## Global Constraints

- Descriptions: `EventDescription::extension(35, PRESENT_MAJOR_OPCODE, evtype)` with evtype ConfigureNotify `0`, CompleteNotify `1`, IdleNotify `2` (XGE, Present major 145; use the existing constant or `x11present` evtype constants, no new literals beyond what the file already defines).
- Issuer: Pixmap and PixmapSynced completions and both Idle writers: `event.client_id` (`CompletedPresentEvent.client_id`, `backend/trait_def.rs:317`). NotifyMSC: the immediate caller's `client_id` (~2280) and `PendingNotifyMsc.owner` for the deferred and forced (clock-change) caller (~3056); `fire_present_notify_msc_complete_events` gains an `issuer: ClientId` parameter. ConfigureNotify has no issuer (`None`).
- With no policy installed, no client-visible byte, frame order, EID multiplicity, sequence source or byte order changes. In particular NotifyMSC keeps encoding in `p.byte_order` (the issuer's) with the recipient's sequence: a pre-existing defect, out of scope.
- Receive denial: no delivery, no error, no state difference (spec "A denial is interpreted by its site"). Idle and Complete of one pass get independent decisions; Idle stays before Complete. At destruction, `ConfigureNotify(WindowDestroyed)` is decided while the window and selections exist, and the purge runs regardless of delivery.
- Xorg 21.1.24 writes all three Present events with no check (`present/present_event.c:133, 171, 201`): checking them is a yserver decision; never describe a check as Xorg behaviour.
- Out of scope (pre-existing): Pixmap `notifies` windows get no CompleteNotify; NotifyMSC mixed-endian encoding. No producer changes.
- Tests: rows on `check_row` (`tests/access_notify_support.rs`) in `tests/access_present_notify.rs` (new, registered in `tests/mod.rs`), plus focused tests where a row cannot express the case. Reuse the request bodies, `SelectInput` and dispatch helpers of `tests/access_present.rs` (~108, 250, 276, 304, 1045) and the completion drivers of `tests/present_pixmap.rs`; make them `pub(super)` if needed, no copies. `present_event_selections` is a `HashMap`: use `Order::PerClient`. Every row/test names a compile-valid mutation on a path it executes. Keep tests small: one runner per writer at most; the maintainer objects to oversized tests (a reduction pass over A+B follows this plan).
- Reuse first; no new `YSERVER_*` env vars. Commits signed (`-S`) with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and the implementer's `Implemented-By:` line; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo build --bin yserver` alone, `cargo clippy --all-targets -- -D warnings`, `cargo test -p yserver-core --lib`; Task 4 the full workspace `--features xdmcp` suite, the lavapipe `-- --ignored` suite and `-p yserver --test render_acceptance -- --ignored`.

## Review Focus

1. An issuer copy that is asked (or a non-issuer copy that is not): two EIDs on the issuer, one EID on another client.
2. A denied Idle that also stops its fence/syncobj release or the following Complete, or a denied Complete that stops retirement or reordering.
3. A NotifyMSC entry that stays queued, or is fired twice, when every copy is denied; the forced (clock-change) path losing its issuer.
4. A destroyed window whose selections are not purged when its WindowDestroyed copy is denied.
5. No-policy byte changes from moving the decision before the mutable borrow.

---

### Task 1: helper and ConfigureNotify

**Files:** Modify `present_ext.rs` (helper; `send_present_configure_notify`). Create `tests/access_present_notify.rs`. Existing test edited: `access_notify_exemptions.rs::receive_deny_all_keeps_later_extension_writers` (~1286–1315) asserts the Present ConfigureNotify frame survives deny-all; it now asserts the frame is absent under deny-all; in both the allow-all and deny-all branches the trace is the Present call `(Window(window), [(35,145,0)])` then the core call (today one core call each); the no-policy literal baseline (`literal_present_configure`) and the no-policy/allow-all byte equality stay unchanged.

- [ ] **Step 1 (RED):**
  - `P1 ConfigureNotify on ConfigureWindow`: `DENIED` and `ALLOWED` each `PresentSelectInput` CONFIGURE on a window owned by `NOTIFY_SENDER`; drive core `ConfigureWindow` resizing it; one call per EID, `Window(window)`, request `(12, 0)`. Mutation: subject `Global` → trace mismatch.
  - `P2 root and COW resize` (focused): reuse the COW resize setup of `tests/randr_crtc.rs` ~2403/2484 but drive `RRSetScreenSize` through `NotifyFixture::request` (the existing test calls the handler directly and bypasses the dispatch context); Present CONFIGURE selections on the root and on the materialized COW; deny one selector: its copies absent, the other's bytes equal to no policy, core ConfigureNotify order unchanged; both Present calls carry request `(128, 7)`. Mutation: check only the ordinary path → recorded calls missing.
  - `P3 WindowDestroyed`: both select CONFIGURE; drive core `DestroyWindow`; request `(4, 0)`; the denied selector gets no frame, the allowed one gets flags `1`. A second run denies every selector: no frames, and in every run `present_event_selections` holds no entry for the window afterwards. Mutation: purge only after an allowed copy → the all-denied run keeps a selection.
- Every trace in Tasks 1-3 is asserted as full tuples: recipient, exact `Window` subject (root vs COW distinguished in P2), descriptor and request context. P2 denies only the Present copies so the core Configure frames stay for the order comparison.
- [ ] **Step 2:** add `present_copy_allowed` as specified; `send_present_configure_notify` asks it with `issuer = None` before `get_mut`.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on Present ConfigureNotify`.

### Task 2: IdleNotify and Pixmap CompleteNotify, issuer exempt

**Files:** Modify `present_ext.rs` (`fire_present_idle_notify_now`, `fire_present_completion_events_at`). Tests in `access_present_notify.rs`.

- [ ] **Step 1 (RED):** in every Task 2/3 fixture the issuer is a client other than the window owner (the `access_present.rs` fixture uses one client for both; add the other selector/issuer as a separate client), so an issuer taken from the window owner is a distinguishable mutation. Frames are compared per EID (decode the EID from each frame), never by stream position: `present_event_selections` is a `HashMap` and EID order differs between fresh fixtures; within each EID Idle precedes Complete.
  - `present_pixmap_issuer_exempt_others_checked`, one runner for `PresentPixmap` and `PixmapSynced`: the issuer selects IDLE|COMPLETE with two EIDs; `OBSERVER` selects IDLE|COMPLETE with two EIDs; the installed policy (`NotifyFixture::install_policy`, which decides per recorded call) denies `OBSERVER`'s first Idle call and its second Complete call, counted in the closure; the policy cannot see EIDs, and the selection map's order varies, so the assertion is order-free: `OBSERVER` receives exactly one Idle and one Complete, on different EIDs. Drive to normal completion through the `present_pixmap.rs` completion driver, request `None` (loop tail). Expect: the issuer's four frames byte-equal to no policy, no call names the issuer; `OBSERVER` has four calls (one per EID per event type, `Window(window)`, `(35,145,2)` / `(35,145,1)`) matching that script; the backend's present wake is recorded (`RecordingBackend::signal_present_wake`) and the present retired as with no policy. Mutations: issuer from the window owner → the issuer is asked; one decision per EID for both events → three or two calls; Complete suppressed after a denied Idle → `OBSERVER`'s allowed Complete missing.
  - `present_immediate_idle_is_checked`: the request-time scrap path through `fire_present_idle_notify_now`, reusing the supersession setup of `present_pixmap.rs` ~445 but submitting the successor through `NotifyFixture::request` and draining each client's stream separately (the existing test reads a `GetInputFocus` reply first and selects only Complete). Request = the successor's opcode `(145, 1)`. `OBSERVER`'s Idle absent under denial with one call; the issuer's Idle delivered unasked; the scrapped present's release point is actually signalled (the scrap path at `present_ext.rs` ~259) in every mode. Mutation: this writer left unchecked → `OBSERVER` gets the frame.
- Driver (Tasks 2-3): dispatch through `NotifyFixture::request` (the `dispatch_present` helper of `access_present.rs` is fixed to one client and sequence 1); expose the existing Present body builders and their argument types as `pub(super)` in this task, parameterising the NotifyMSC builder's target MSC (it hardcodes `0`, which completes at dispatch); move the request's recorded completion into `RecordingBackend`'s drain queue before running the production tail, as `present_pixmap.rs` ~566 does.
- Side effects pinned under denial: the classic Pixmap's nonzero idle fence is triggered at normal completion; the scrapped present's ordered Skip completion is still queued and delivered after `OBSERVER`'s Idle is denied.
- [ ] **Step 2:** both writers ask `present_copy_allowed(state, owner, Some(event.client_id), window, desc)` per event type and EID before borrowing the client; `emit_idle`/`emit_complete` and the Idle-before-Complete order unchanged.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on Present Idle and Pixmap Complete; issuer exempt`.

### Task 3: NotifyMSC CompleteNotify, issuer exempt

**Files:** Modify `present_ext.rs` (`fire_present_notify_msc_complete_events` signature and its two callers). Tests in `access_present_notify.rs`.

- [ ] **Step 1 (RED):** one runner, three drives, the NotifyMSC issuer a client other than the window owner: immediate (target already reached; request `(145, 2)`), deferred (a later vblank reaching the target, delivered from the loop tail, request `None`), forced (target unsatisfied, the backend's CRTC epoch changed, then the production iteration tail so it derives `force` itself, `run.rs` ~3556; request `None`). In each: the issuer and `OBSERVER` both select COMPLETE; deny-all Receive: the issuer gets its copy, unasked, byte-equal to no policy; `OBSERVER` gets nothing and one call `(Window(window), [(35,145,1)])`. A second deferred run where the issuer does not select COMPLETE and `OBSERVER`'s copy is denied: `present_pending_msc` no longer holds the entry and a later drain writes and asks nothing. Mutations: issuer from the window owner → the issuer is asked; keep the entry when every copy is denied → the later drain asks again.
- [ ] **Step 2:** add `issuer: ClientId` to the writer; callers pass `client_id` / `p.owner`; the writer asks `present_copy_allowed` per EID. Byte order stays `p.byte_order`.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on NotifyMSC CompleteNotify; issuer exempt`.

### Task 4: parity and 4d closure

**Files:** `tests/access_present_notify.rs`; `docs/status.md`.

- [ ] **Step 1:** no-policy parity. Full literal pins exist only for ConfigureNotify (`access_notify_exemptions.rs::literal_present_configure`); the `present_pixmap.rs` completion/retirement tests pin selected fields, and the disconnect test emits no NotifyMSC frame. Add full-frame literal pins for Idle, Pixmap Complete and NotifyMSC Complete with no policy, each to a recipient whose byte order and sequence differ from the issuer's. NotifyMSC is a focused raw-byte assertion (not a `check_row` row: the runner frames XGE lengths in the recipient's order, and NotifyMSC encodes in the issuer's), pinning today's mixed encoding as-is. Idle is pinned for both writers separately, reusing the two Task 2 drives (the immediate and the completion writer source their sequence and byte order independently); each pin names a sequence-source or byte-order mutation of its writer. The parked NotifyMSC drives first assert a pending entry and no delivery before the clock advance or epoch change.
- [ ] **Step 2:** sweep: no production Present writer calls `write_to_client` for a selected event without `present_copy_allowed`; list the result in the report.
- [ ] **Step 3:** `docs/status.md`: one entry for PR 4d (plans A and B): what is checked, subjects, the exempt direct results, the shared fanout `gone` skip, the out-of-scope items (SetWindowShapeRegion ShapeNotify, SHAPE purge on destroy, Present `notifies` windows, NotifyMSC byte order, the two pre-existing DPMS comments) and the gate numbers.
- [ ] **Step 4:** full gate including the render acceptance ignored suite. Commit `docs(status): access control PR 4d`.
