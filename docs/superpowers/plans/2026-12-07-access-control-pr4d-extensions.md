# Access control PR 4d, plan A: Receive on SHAPE, XFIXES, DAMAGE, SYNC, saver/DPMS and SHM

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every selected-extension notification outside Present goes through Receive for its recipient, or is pinned as exempt where the spec says it is a direct result.

**Architecture:** Each site already encodes through `fanout_event_to_clients(state, clients, encode)`. Single-frame sites switch to `fanout_event_to_clients_with_receive(state, clients, subject, &EventBatch::new(&[desc]), encode)` (`core_loop/fanout.rs:315`), which asks per recipient before encoding and returns only transport failures. DAMAGE, whose reports span several frames, asks `receive_allows` (`fanout.rs:330`) once per report and then writes that report's frames as today. No new mechanism. State that advances before the write (damage report state, flush latch, alarm transitions, saver/DPMS state, backend cursor report) keeps advancing whether or not a copy is denied. Tests are rows on the shared notify runner (`tests/access_notify_support.rs`: `Row`, `check_row`, `NotifyFixture`), as the #389 XKB rows, plus focused tests where a row cannot express the site (multi-frame reports, a departing client).

**Tech Stack:** Rust, yserver-core (`crates/yserver-core/src/core_loop/`), tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Denial with several targets" → **Receive** (l.611–690), §"Who is checked", §"A denial is interpreted by its site" (Receive: no delivery and no error), §"The interface" (`EventBatch`: one description per event). Inventory: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr4d/inventory.md`; per-site detail (file:line, Xorg refs, test entries): `survey.md` in the same directory. Plan B (Present) follows in the same PR.

## Global Constraints

- No-policy behaviour is unchanged. `check_row` compares no-policy, allow-all and denial runs of the changed code, so it cannot see a change shared by all three; each task therefore keeps its family's existing baseline tests green **unchanged** (named per task) and edits an existing test only where the task says so.
- Receive denial: no delivery and no error (spec "A denial is interpreted by its site"). Only the denied recipient's copy disappears; other recipients, the request's reply and errors, and server state are unchanged.
- Descriptors: `EventDescription::extension(wire_type, major_opcode, event_type)` (`access.rs:160`) called directly, with the `nested.rs` constants: Shape `(SHAPE_FIRST_EVENT, SHAPE_MAJOR_OPCODE, 0)`; XFIXES Selection `(XFIXES_FIRST_EVENT, XFIXES_MAJOR_OPCODE, 0)`, Cursor `(XFIXES_FIRST_EVENT + 1, XFIXES_MAJOR_OPCODE, 1)`; DAMAGE `(DAMAGE_FIRST_EVENT, DAMAGE_MAJOR_OPCODE, 0)`; SYNC Alarm `(SYNC_FIRST_EVENT + 1, SYNC_MAJOR_OPCODE, 1)`; MIT-SCREEN-SAVER `(MIT_SCREEN_SAVER_FIRST_EVENT, MIT_SCREEN_SAVER_MAJOR_OPCODE, 0)`; DPMS XGE `(35, DPMS_MAJOR_OPCODE, 0)`. The task that first uses a private constant (`SHAPE_MAJOR_OPCODE`, `XFIXES_MAJOR_OPCODE`, `SYNC_MAJOR_OPCODE`, `DAMAGE_MAJOR_OPCODE`) makes it `pub(crate)`. No wrapper helper.
- Subjects (spec "the event's window as subject" where there is one; `Global` where there is none): Shape `Window(changed window)`; XFIXES both families `Window(subscriber window)`; DAMAGE `Drawable(n.drawable)` (the drawable written in the event); AlarmNotify `Global` (spec); ScreenSaverNotify `Window(ROOT_WINDOW)` (plan ruling: the selected screen's root, carried in the event; the saver window may already be gone on Off); DPMSInfoNotify `Global` (yserver event, Xorg 21.1.24 has none — a yserver rule, not Xorg's).
- Exempt (zero Receive calls, spec l.668–690): MIT-SHM `Completion` to the `ShmPutImage` issuer; SYNC `CounterNotify` batch to the unblocked `Await` client.
- A recipient marked `gone` (`ClientState.gone`, set at `process_disconnect.rs:152`) is never asked; its copy is skipped as the transport would discard it.
- Xorg writes all these notifications with no Receive hook (`Xext/shape.c:897`, `xfixes/cursor.c:185`, `xfixes/select.c:91`, `damageext/damageext.c:129`, `Xext/sync.c:464`, `Xext/saver.c:428`, `Xext/shm.c:609`): checking them is a yserver decision. Never describe a check as Xorg behaviour. Cite Xorg 21.1.24 only.
- Out of scope (pre-existing, separate PRs): XFIXES `SetWindowShapeRegion` emits no ShapeNotify; SHAPE selections are not purged on window destroy. Do not change producers or emitter iteration order.
- Tests: rows on `check_row` in a new file `tests/access_ext_notify.rs` (one `ROWS`, one `#[test]` looping `check_row`), registered in `process_request/tests/mod.rs` next to `access_xkb_notify`; focused tests in the same file where named; exempt sites in `tests/access_notify_exemptions.rs`. Order: `Order::PerClient` unless the emitter's order is deterministic (named per row). Drive through production entries (dispatch or the real emitter's production caller); no literal frame encoders. Each row/test comment names a compile-valid mutation on a code path it executes and what fails. No `rustfmt::skip`, no macros.
- Reuse first; no new `YSERVER_*` env vars.
- Commits signed (`-S`), a blank line before the trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and the implementer's `Implemented-By:` line; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib`; Task 6 also `cargo test --workspace --features xdmcp` and the lavapipe `-- --ignored` suite.

## Review Focus

1. A denied copy that also stops state from advancing (damage `pending_notify_fired`/flush latch, alarm rearm, saver Cycle reschedule, backend cursor report consumed) — rows' `effects` and the focused tests pin it.
2. A DAMAGE report split by the check: some frames of one `MORE_FLAG` run delivered and others not (Task 3).
3. A subscription removed because of a denial (saver/DPMS remove subscribers only on transport failure).
4. The request that triggered the notification getting an error or a different reply under denial (`ForceScreenSaver`, `DAMAGE Subtract`, `SetSelectionOwner`, `ChangeAlarm`).
5. An exempt site, or a departing client, that starts asking Receive.

---

### Task 1: ShapeNotify

**Files:** Modify `process_request/shape_xfixes.rs` (`emit_shape_notify`, ~164–180), `nested.rs` (visibility). Create `tests/access_ext_notify.rs`, register in `tests/mod.rs`. Baselines kept unchanged: `tests/xfixes_shape.rs`.

**Interfaces:** produces in `access_ext_notify.rs`: `fn select_shape(f: &mut NotifyFixture, window: ResourceId)` (both receivers select ShapeNotify on `window`) and `fn effects(f: &NotifyFixture) -> String`, extended by later tasks.

- [ ] **Step 1 (RED):** row `S1 ShapeNotify from ShapeRectangles`: a window owned by `NOTIFY_SENDER`, `DENIED` and `ALLOWED` select shape input on it; drive `SHAPE Rectangles` (minor 1) from `NOTIFY_SENDER` through dispatch; expect one call per receiver, `Window(window)`, request `(141, 1)`, `Order::PerClient` (the emitter iterates a `HashMap`); fields: the window at offset 4; effects: the window's bounding shape region. Mutation: subject `Global` → trace mismatch; check dropped → the denied client still gets the frame. Fails at HEAD (no calls).
- [ ] **Step 2:** `emit_shape_notify` uses the checked fanout with `Window(window)`.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on ShapeNotify`.

### Task 2: XFIXES cursor and selection notifications

**Files:** Modify `process_request/shape_xfixes.rs` (`emit_xfixes_cursor_notify`, ~809–835), `process_request/selection.rs` (XFIXES selection fanout, ~308–340). Rows/tests in `access_ext_notify.rs`. Existing tests edited (they count Receive calls on drives that now also check the XFIXES copy): `access_notify_exemptions.rs::receive_deny_all_keeps_later_extension_writers` (~1086), `access_notify_selection.rs::receive_selection_clear_targets_previous_setter` (~380) and `::receive_bridge_clear_denial_does_not_queue` (~1297) — each now expects the XFIXES call too, and keeps its assertion that denying the core `SelectionClear` leaves the independently decided XFIXES copy and the rootless ownership update intact. Baselines kept unchanged: `tests/selection.rs`, `tests/xfixes_shape.rs`.

- [ ] **Step 1 (RED):**
  - `X1 DisplayCursorNotify`: both receivers select `DisplayCursorNotify` on their own window; drive the production post-dispatch drain (`run.rs` ~2007) with `RecordingBackend.displayed_cursor_change`; expect one call per `(client, window)` subscription, `Window(subscriber window)`, request `None`, `Order::Total` (the emitter sorts by client and window). Focused companion `x1_cursor_report_consumed_when_every_copy_is_denied`: only `DENIED` subscribes, deny-all Receive: it gets nothing, and a second drain emits and asks nothing (the report was consumed). Mutation: consume the report only when some copy is allowed → the second drain asks again.
  - `X2 XFIXES SelectionNotify SetOwner`: both receivers select `SetSelectionOwnerNotifyMask` for an atom on their own window; drive core `SetSelectionOwner` from `NOTIFY_SENDER`; expect one call each, `Window(subscriber window)`, request `(22, 0)` (core requests carry minor 0); fields: subtype 0 at offset 1; effects: owner, timestamps, rootless `note_owner` state. `.only_calls` keeps the XFIXES calls if the drive also checks a core `SelectionClear`.
  - `X3 XFIXES SelectionNotify WindowDestroy`: as X2 with `SelectionWindowDestroyNotifyMask`; drive core `DestroyWindow` (4) of the owner window; request `(4, 0)`.
  - `x4_client_close_skips_the_departing_client` (focused; `check_row` drains every client and the departing one is removed): `NOTIFY_SENDER` owns the selection and itself subscribes `SelectionClientCloseNotifyMask`, as do `DENIED` and `ALLOWED`; drive the real disconnect of `NOTIFY_SENDER`; under deny-for-`DENIED`: calls only for `DENIED` and `ALLOWED`, request `None`, none for the departing client; `ALLOWED` gets subtype 2 with the same bytes as with no policy, `DENIED` nothing; selection cleared in every mode. Mutation: drop the `gone` skip → a call for the departing client.
  - Update the three existing tests above.
- [ ] **Step 2:** both emitters use the checked fanout per subscription with `Window(subscriber window)`, skipping `gone` recipients before asking; the backend cursor report is consumed exactly as today whatever the results.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on XFIXES cursor and selection notifications`.

### Task 3: DamageNotify (both writers)

**Files:** Modify `core_loop/damage_fanout.rs` (`accumulate_damage_region_to_state` write loop ~444–455, `report_existing_damage_to_state` write loop ~605–625). Focused tests in `access_ext_notify.rs`. Baselines kept unchanged: `tests/damage_ext.rs`, `tests/access_composite_damage.rs`, the damage tests in `run/tests.rs`.

**Ruling:** a report is a run of consecutive `PendingNotify` entries for one Damage object that ends at the first entry without `MORE_FLAG` (BoundingBox and NonEmpty reports are one entry). Each report gets one `receive_allows(state, owner, Drawable(n.drawable), &batch)` whose `EventBatch` holds one DAMAGE description per frame of the report (spec §"The interface": one description per event), asked before its first frame. An allowed report writes all its frames exactly as today (unchecked per-frame writes, `MORE_FLAG`, timestamps, failure collection); a denied one writes none. Gone owners are skipped as today (`owner_alive` / the `contains_key` early return). Report state (`rects`, `pending_notify_fired`, `last_reported_geometry`) and `damage_notify_flush_pending` advance as today in every mode; `Subtract`'s explicit backend flush runs as today.

- [ ] **Step 1 (RED):** focused tests (a multi-frame report is one call for N frames, which `check_row` does not express):
  - `d1_delta_report_is_one_decision`: Damage objects at `DeltaRectangles` on one window, one owned by `DENIED`, one by `ALLOWED`; drive `DAMAGE Add` (minor 4) from `NOTIFY_SENDER` with a region of two disjoint rectangles. Recorded Receive calls: one per owner, subject `Drawable(window)`, two DAMAGE descriptions each, request `(143, 4)`. Bytes: `ALLOWED` gets two frames, the first with `MORE_FLAG`, equal to its no-policy bytes; `DENIED` gets none; with an allow-all policy both get their no-policy bytes. State: each object's region, `pending_notify_fired`, `last_reported_geometry` and the flush latch equal across all modes. Mutation: checked fanout per frame → four calls with one description each.
  - `d2_subtract_rereport_is_one_decision`: a `DeltaRectangles` object owned by `DENIED` with two disjoint damaged rectangles; drive `DAMAGE Subtract` (minor 3) whose repair removes part of one so two rectangles remain. One call, `Drawable(object's drawable)`, two descriptions, request `(143, 3)`; `DENIED` gets no frames and no error; the parts region, residual region, report state and the recorded backend flush equal the no-policy run. Mutation: per-frame check → two calls.
  - `d3_alias_subject` only if a named-pixmap alias reached through a window hit is constructible with existing helpers: the subject is the drawable written in the event (`n.drawable`). Otherwise the report says why and the controller records it.
- [ ] **Step 2:** both write loops group `pending` into reports as ruled, ask once per report, and skip a denied report's frames.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on DamageNotify, one decision per report`.

### Task 4: SYNC AlarmNotify; Await CounterNotify exempt

**Files:** Modify `core_loop/sync_await.rs` (`send_alarm_notify` ~237–260). Rows in `access_ext_notify.rs`; exemption test in `access_notify_exemptions.rs`. Existing test edited: `access_sync.rs` resource ASK test (`sync_resource_calls`, ~251/~1463) — it panics on any Receive call; it now accepts the `AlarmNotify` Receive calls its alarm requests cause (subject `Global`, the alarm descriptor) and still fails on any other Receive call, in particular one on Await. Baselines kept unchanged: `tests/sync.rs`.

- [ ] **Step 1 (RED):**
  - `A1 AlarmNotify on counter crossing`: alarm created by `DENIED` with events on, `ALLOWED` selects it with `ChangeAlarm` (events on); drive `SetCounter` (minor 3) from `NOTIFY_SENDER` crossing the trigger; expect owner first, then the other selectors newest first (the emitter's order, `Order::Total`), `Global`, request `(142, 3)`; effects: alarm state, rearmed wait value, counter value. Mutation: subject `Window(ROOT_WINDOW)` → trace mismatch.
  - `A2 AlarmNotify immediate on ChangeAlarm`: the trigger already satisfied when `DENIED` sends `ChangeAlarm` (minor 9); `DENIED` gets no frame and no error; request `(142, 9)`.
  - `receive_exempt_await_counter_notify` (exemptions file): a client blocked in `Await` (minor 7) on a counter, `SetCounter` from another client wakes it; under deny-all Receive the waiter gets the same `CounterNotify` bytes as with no policy and no `Receive` hook is recorded. Mutation: Await batch through the checked fanout → a Receive call appears.
  - Update the resource ASK test.
- [ ] **Step 2:** `send_alarm_notify` uses the checked fanout with `Global`; `fire_await` unchanged.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on SYNC AlarmNotify; Await stays exempt`.

### Task 5: ScreenSaverNotify and DPMSInfoNotify

**Files:** Modify `process_request/saver_dpms.rs` (`emit_screen_saver_notify` ~486–530, `emit_dpms_notify` ~97–115). Rows in `access_ext_notify.rs` (reuse `tests/access_saver.rs` request/activation helpers, made `pub(super)` if needed). Baselines kept unchanged: `tests/saver_dpms.rs`, `tests/access_saver.rs`.

- [ ] **Step 1 (RED):**
  - `V1 ScreenSaverNotify from ForceScreenSaver(Activate)`: setup: saver attributes set (`SetAttributes`) so activation creates the saver window; both receivers `SelectInput` NotifyMask on the root; drive core `ForceScreenSaver` (115) from `NOTIFY_SENDER`; expect one call each, `Window(ROOT_WINDOW)`, request `(115, 0)`, `Order::PerClient`; effects: saver active/forced state, saver window existence, `selected_by` (a denied subscriber stays subscribed). Mutation: treat a denial as a transport failure (unsubscribe) → effects differ.
  - `V2 ScreenSaverNotify Cycle`: saver active, both select CycleMask; drive the production cycle timer path (`run.rs` ~4631); request `None`; effects: the next-cycle deadline is rescheduled, checked within each run as `previous < next <= now + cycle` rather than compared across runs (each run takes a fresh `Instant`).
  - `V3 DPMSInfoNotify from DPMSForceLevel`: setup: `DPMSEnable` first (disabled by default; `ForceLevel` would answer `BadMatch`), both receivers `DPMSSelectInput(DPMS_INFO_NOTIFY_MASK)`; drive `DPMSForceLevel` (minor 6) to Off; expect `Global`, request `(134, 6)`, `Order::PerClient`; if saver coupling also emits ScreenSaverNotify, each client's calls are saver then DPMS (today's order); effects: level, enabled, backend transition, saver state, subscribers.
- [ ] **Step 2:** both emitters use the checked fanout (ScreenSaver `Window(ROOT_WINDOW)`, DPMS `Global`); subscriber removal stays keyed to the returned transport failures only.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on ScreenSaverNotify and DPMSInfoNotify`.

### Task 6: SHM Completion exempt; plan A closure

**Files:** `tests/access_notify_exemptions.rs`. Baselines kept unchanged: `tests/access_shm.rs`, `tests/dri3_shm.rs`.

- [ ] **Step 1:** `receive_exempt_shm_completion`: `ShmPutImage` with `send_event = 1` (body byte 26) from a client that also owns a Damage object on the destination, under deny-all Receive: the Completion bytes equal the no-policy bytes; the recorded hooks contain exactly one Receive (its DamageNotify report, denied and absent) and none for Completion. Mutation: Completion through the checked fanout → a second Receive call and no Completion.
- [ ] **Step 2:** Sweep: grep `fanout_event_to_clients(` in production; every remaining caller is a site the inventory lists as checked upstream, exempt, MappingNotify, DAMAGE's per-report writes, Present (plan B) or 4e. List any other in the report.
- [ ] **Step 3:** Full gate incl. `cargo test --workspace --features xdmcp` and the lavapipe ignored suite. Commit `test(access): SHM Completion stays exempt; plan A sweep`.
