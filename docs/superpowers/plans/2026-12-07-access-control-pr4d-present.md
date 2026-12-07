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

**Files:** Modify `present_ext.rs` (helper; `send_present_configure_notify`). Create `tests/access_present_notify.rs`. Existing test edited: `access_notify_exemptions.rs::receive_deny_all_keeps_later_extension_writers` (~1286–1315) asserts the Present ConfigureNotify frame survives deny-all; it now asserts the frame is absent under deny-all, a recorded Receive call `(window, (35,145,0))`, and keeps its no-policy literal baseline (`literal_present_configure`) and allow-all equality unchanged.

- [ ] **Step 1 (RED):**
  - `P1 ConfigureNotify on ConfigureWindow`: `DENIED` and `ALLOWED` each `PresentSelectInput` CONFIGURE on a window owned by `NOTIFY_SENDER`; drive core `ConfigureWindow` resizing it; one call per EID, `Window(window)`, request `(12, 0)`. Mutation: subject `Global` → trace mismatch.
  - `P2 root and COW resize` (focused if the resize entry cannot run under `check_row`): drive the production root-resize function that contains `run.rs:4005`/`:4065` with a Present CONFIGURE selection on the root (and on the materialized COW when the fixture of `tests/randr_crtc.rs` ~2403 provides one); deny one selector: its copy absent, the other's bytes equal to no policy, core ConfigureNotify order unchanged. Mutation: check only the ordinary path → a recorded call missing.
  - `P3 WindowDestroyed`: both select CONFIGURE; drive core `DestroyWindow`; the denied selector gets no frame, the allowed one gets flags `1`; in every mode `present_event_selections` holds no entry for the window afterwards. Mutation: purge only after an allowed copy → a selection remains.
- [ ] **Step 2:** add `present_copy_allowed` as specified; `send_present_configure_notify` asks it with `issuer = None` before `get_mut`.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on Present ConfigureNotify`.

### Task 2: IdleNotify and Pixmap CompleteNotify, issuer exempt

**Files:** Modify `present_ext.rs` (`fire_present_idle_notify_now`, `fire_present_completion_events_at`). Tests in `access_present_notify.rs`.

- [ ] **Step 1 (RED):** focused test `present_pixmap_issuer_exempt_others_checked`, run for `PresentPixmap` and `PixmapSynced` (one parameterised runner): the issuer selects IDLE|COMPLETE with two EIDs on the window; `DENIED` selects IDLE|COMPLETE with one EID; drive a present through to completion via the existing `present_pixmap.rs` completion driver. Under a deny-all Receive policy: the issuer receives both Idle and both Complete copies byte-equal to no policy, and no Receive call names the issuer; `DENIED` receives nothing and has exactly two calls, `(Window(window), [(35,145,2)])` then `(Window(window), [(35,145,1)])`; the idle fence / release syncobj is signalled and the present retired exactly as with no policy. Mutations: compare `owner` with the window owner instead of `event.client_id` → the issuer is asked; one decision for both events → one call for `DENIED`.
  - `present_immediate_idle_is_checked`: the scrap/copy-failure path through `fire_present_idle_notify_now` (driver: the supersession case of `present_pixmap.rs` ~445): `DENIED`'s Idle absent and one call; the issuer's Idle delivered unasked. Mutation: leave this writer unchecked → `DENIED` gets the frame.
- [ ] **Step 2:** both writers ask `present_copy_allowed(state, owner, Some(event.client_id), window, desc)` per event type and EID before borrowing the client; `emit_idle`/`emit_complete` and the Idle-before-Complete order unchanged.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on Present Idle and Pixmap Complete; issuer exempt`.

### Task 3: NotifyMSC CompleteNotify, issuer exempt

**Files:** Modify `present_ext.rs` (`fire_present_notify_msc_complete_events` signature and its two callers). Tests in `access_present_notify.rs`.

- [ ] **Step 1 (RED):** one runner, three drives: immediate (target already reached, ~2280), deferred (a later vblank through `fire_due_present_notify_msc_for_domain` with `force = false`) and forced (the clock-change caller with `force = true`). In each: the NotifyMSC issuer and `DENIED` both select COMPLETE on the window; deny-all Receive: the issuer gets its copy, unasked, byte-equal to no policy; `DENIED` gets nothing and one call `(Window(window), [(35,145,1)])`; `present_pending_msc` no longer holds the entry and a second drain writes nothing. Mutations: pass the window owner as issuer → the issuer is asked; keep the entry when every copy is denied → the second drain writes or asks again.
- [ ] **Step 2:** add `issuer: ClientId` to the writer; callers pass `client_id` / `p.owner`; the writer asks `present_copy_allowed` per EID. Byte order stays `p.byte_order`.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on NotifyMSC CompleteNotify; issuer exempt`.

### Task 4: parity and 4d closure

**Files:** `tests/access_present_notify.rs`; `docs/status.md`.

- [ ] **Step 1:** no-policy parity: the existing literal Present baselines stay unchanged and green (`access_notify_exemptions.rs::literal_present_configure`, `present_pixmap.rs` ~2325/2364/2573/3244/3333). Add one row only if a writer has no literal baseline today, pinning its bytes for a big-endian recipient.
- [ ] **Step 2:** sweep: no production Present writer calls `write_to_client` for a selected event without `present_copy_allowed`; list the result in the report.
- [ ] **Step 3:** `docs/status.md`: one entry for PR 4d (plans A and B): what is checked, subjects, the exempt direct results, the shared fanout `gone` skip, the out-of-scope items (SetWindowShapeRegion ShapeNotify, SHAPE purge on destroy, Present `notifies` windows, NotifyMSC byte order, the two pre-existing DPMS comments) and the gate numbers.
- [ ] **Step 4:** full gate including the render acceptance ignored suite. Commit `docs(status): access control PR 4d`.
