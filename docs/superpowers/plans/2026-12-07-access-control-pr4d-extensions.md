# Access control PR 4d, plan A: Receive on SHAPE, XFIXES, DAMAGE, SYNC, saver/DPMS and SHM

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every selected-extension notification outside Present goes through Receive for its recipient, or is pinned as exempt where the spec says it is a direct result.

**Architecture:** Each site already encodes through `fanout_event_to_clients(state, clients, encode)`. It switches to `fanout_event_to_clients_with_receive(state, clients, subject, &EventBatch::new(&[desc]), encode)` (`core_loop/fanout.rs:315`), which asks per recipient before encoding and returns only transport failures. No new mechanism. State that advances before the write (damage report state, flush latch, alarm transitions, saver/DPMS state, backend cursor report) keeps advancing whether or not a copy is denied. Tests are rows on the shared notify runner (`tests/access_notify_support.rs`: `Row`, `check_row`, `NotifyFixture`), as the #389 XKB rows.

**Tech Stack:** Rust, yserver-core (`crates/yserver-core/src/core_loop/`), tests in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Denial with several targets" → **Receive** (l.611–688), §"Who is checked", §"A denial is interpreted by its site" (Receive: no delivery and no error). Inventory: `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr4d/inventory.md`; per-site detail (file:line, Xorg refs, test entries): `survey.md` in the same directory. Plan B (Present) follows in the same PR.

## Global Constraints

- With no policy and with an allow-all policy, every client's bytes, their order and server state equal today's (`check_row` enforces this per row).
- Receive denial: no delivery and no error (spec "A denial is interpreted by its site"). Only the denied recipient's copy disappears; other recipients, the request's reply and errors, and server state are unchanged.
- Descriptors: `EventDescription::extension(first_event, major_opcode, event_type)` built from the `nested.rs` constants (`SHAPE_FIRST_EVENT`/`SHAPE_MAJOR_OPCODE` etc.), never literals in production. Values at 9bfe4f13: Shape (64,141,0); XFIXES Selection (87,140,0), Cursor (88,140,1); DAMAGE (91,143,0); SYNC Counter (83,142,0), Alarm (84,142,1); MIT-SCREEN-SAVER (92,150,0); DPMS XGE (35,134,0); MIT-SHM (65,130,0).
- Subjects (spec "the event's window as subject" where there is one; `Global` where there is none): Shape `Window(changed window)`; XFIXES both families `Window(subscriber window)`; DAMAGE `Drawable(n.drawable)` (the drawable written in the event); AlarmNotify `Global` (spec); ScreenSaverNotify `Window(ROOT_WINDOW)` (plan ruling: the selected screen's root, carried in the event; the saver window may already be gone on Off); DPMSInfoNotify `Global` (yserver event, Xorg 21.1.24 has none — a yserver rule, not Xorg's).
- Exempt (zero Receive calls, spec l.668–676): MIT-SHM `Completion` to the `ShmPutImage` issuer; SYNC `CounterNotify` batch to the unblocked `Await` client.
- Xorg writes all these notifications with no Receive hook (`Xext/shape.c:897`, `xfixes/cursor.c:185`, `xfixes/select.c:91`, `damageext/damageext.c:129`, `Xext/sync.c:464`, `Xext/saver.c:428`, `Xext/shm.c:609`): checking them is a yserver decision. Never describe a check as Xorg behaviour. Cite Xorg 21.1.24 only.
- Out of scope (pre-existing, separate PRs): XFIXES `SetWindowShapeRegion` emits no ShapeNotify; SHAPE selections are not purged on window destroy. Do not change producers.
- Tests: rows on `check_row` (one `ROWS` per file, `#[test] fn … { for row in ROWS { check_row(row) } }`), new file `tests/access_ext_notify.rs` registered in `process_request/tests/mod.rs` next to `access_xkb_notify`; exempt sites as plain tests in `tests/access_notify_exemptions.rs`. Drive through production entries (dispatch or the real emitter's production caller); no literal frame encoders; each row's comment names a compile-valid mutation on a code path the row executes and what the runner reports. No `rustfmt::skip`, no macros.
- Reuse first: no new production helper unless a site cannot use `fanout_event_to_clients_with_receive`; no new `YSERVER_*` env vars.
- Commits signed (`-S`), a blank line before the trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and the implementer's `Implemented-By:` line; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --bin yserver` alone, `cargo test -p yserver-core --lib`; Task 6 also `cargo test --workspace --features xdmcp` and the lavapipe `-- --ignored` suite.

## Review Focus

1. A denied copy that also stops state from advancing (damage `pending_notify_fired`/flush latch, alarm rearm, saver Cycle reschedule, backend cursor report consumed) — each row's `effects` pins it.
2. A DAMAGE report split by the check: some rectangles of one `MORE_FLAG` run delivered and others not. One decision per report (Task 3).
3. A subscription removed because of a denial (saver/DPMS remove subscribers only on transport failure).
4. The request that triggered the notification getting an error or a different reply under denial (`ForceScreenSaver`, `DAMAGE Subtract`, `SetSelectionOwner`, `ChangeAlarm`).
5. An exempt site that starts asking Receive (SHM Completion, Await CounterNotify).

---

### Task 1: ShapeNotify

**Files:** Modify `crates/yserver-core/src/core_loop/process_request/shape_xfixes.rs` (`emit_shape_notify`, ~164–180). Create `tests/access_ext_notify.rs` (fixture helpers, `ROWS`, test fn), register in `tests/mod.rs`.

**Interfaces:** produces in `access_ext_notify.rs`: `fn ext_desc(first_event: u8, major: u8, event_type: u16) -> EventDescription`, `fn select_shape(f: &mut NotifyFixture, window: ResourceId)` (both receivers select ShapeNotify on `window`), and `fn effects(f: &NotifyFixture) -> String` extended per task.

- [ ] **Step 1 (RED):** row `S1 ShapeNotify from ShapeRectangles`: setup: a window owned by `NOTIFY_SENDER`, `DENIED` and `ALLOWED` select shape input on it; drive: `SHAPE Rectangles` (minor 1) from `NOTIFY_SENDER` through dispatch (the Rectangles path, `shape_xfixes.rs:360`); expect: one call per receiver, `Window(window)`, request `(141, 1)`, `Order::Total` (selection order); fields: pin the window at offset 4; effects: the window's bounding shape region. Mutation (comment): subject `Global` → trace mismatch; check dropped → denied client still gets the frame. Fails at HEAD (no calls).
- [ ] **Step 2:** `emit_shape_notify` uses the checked fanout with `Window(window)`.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on ShapeNotify`.

### Task 2: XFIXES cursor and selection notifications

**Files:** Modify `process_request/shape_xfixes.rs` (`emit_xfixes_cursor_notify`, ~809–835), `process_request/selection.rs` (XFIXES selection fanout, ~308–340). Rows in `access_ext_notify.rs`; update `tests/access_notify_exemptions.rs::receive_deny_all_keeps_later_extension_writers` (~1086), which today expects the XFIXES copy under deny-all.

- [ ] **Step 1 (RED):**
  - `X1 DisplayCursorNotify`: both receivers select `DisplayCursorNotify` on their own window; drive the production drain the run loop uses after dispatch (`run.rs` ~2007) with a `RecordingBackend.displayed_cursor_change`; expect one call per `(client, window)` subscription in the emitter's sort order, `Window(subscriber window)`, request `None` (post-dispatch drain); effects: the backend report is consumed (a second drain emits nothing) in every mode. Mutation: report consumption moved after the check loop and skipped when all are denied → effects differ.
  - `X2 XFIXES SelectionNotify SetOwner`: both receivers select `SetSelectionOwnerNotifyMask` for an atom on their window; drive core `SetSelectionOwner` from `NOTIFY_SENDER`; expect one call each, `Window(subscriber window)`, request `(22, 0)` (core requests carry minor 0); fields: subtype 0 at offset 1; effects: owner, timestamps and rootless `note_owner` state. Use `.only_calls` if the drive also makes the core `SelectionClear` call.
  - `X3` the same for subtypes WindowDestroy (drive `DestroyWindow` of the owner window) and ClientClose (drive disconnect of the owner client), one row each.
  - Update the exemptions aggregate: under deny-all the XFIXES copy is now absent and its call is recorded; keep its no-policy byte assertion and the core-only assertions.
- [ ] **Step 2:** both emitters use the checked fanout per subscription with `Window(subscriber window)`; the backend cursor report is consumed exactly as today regardless of the result.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on XFIXES cursor and selection notifications`.

### Task 3: DamageNotify (both writers)

**Files:** Modify `crates/yserver-core/src/core_loop/damage_fanout.rs` (`accumulate_damage_region_to_state` ~433–455, `report_existing_damage_to_state` ~600–625). Rows in `access_ext_notify.rs`.

**Ruling:** one Receive decision per logical report (one owner, one drawable), taken before its first rectangle; a denied report writes none of its rectangles; an allowed one writes all of them exactly as today (same per-rectangle writes, `MORE_FLAG`, timestamps, failure handling). Report state (`pending_notify_fired`, `last_reported_geometry`, region accumulation) and the `damage_notify_flush_pending` latch advance as today in every mode. Use `receive_allows` once and then the existing unchecked writes for that report, rather than the checked fanout per rectangle (which could split a run).

- [ ] **Step 1 (RED):**
  - `D1 DamageNotify from drawing` (`DeltaRectangles`, several rectangles so the report has `MORE_FLAG` frames): the Damage object owned by `DENIED`, a second object on the same drawable owned by `ALLOWED`; drive `PolyFillRectangle` with two disjoint rectangles from `NOTIFY_SENDER`; expect one call per owner, `Drawable(drawable)`, request `(70, 0)`; effects: each object's damage region, report flags and the flush latch. Mutation: per-rectangle check (checked fanout inside the rectangle loop) → trace has one call per rectangle.
  - `D2 DamageNotify after Subtract` (residual NonEmpty re-report): drive `DAMAGE Subtract` with a partial repair; expect one call per re-report, subject `Drawable(DamageObject.drawable)`, request `(143, 3)`; effects as D1 plus the Subtract request succeeding (no error frame for the requester in any mode).
  - `D3 alias subject` only if a named-pixmap alias reached through a window hit is constructible with existing helpers: subject is the hit window written in the event (`n.drawable`), not the object's own drawable. Otherwise the report says why and the controller records it.
- [ ] **Step 2:** both writers: one `receive_allows(state, owner, Drawable(n.drawable), &batch)` per report before writing; skip the report's writes when denied; nothing else moves.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on DamageNotify, one decision per report`.

### Task 4: SYNC AlarmNotify; Await CounterNotify exempt

**Files:** Modify `crates/yserver-core/src/core_loop/sync_await.rs` (`send_alarm_notify` ~237–260). Rows in `access_ext_notify.rs`; exemption test in `access_notify_exemptions.rs`.

- [ ] **Step 1 (RED):**
  - `A1 AlarmNotify on counter crossing`: alarm created by `DENIED` with events on, `ALLOWED` selects it (`ChangeAlarm` events on its own); drive `SetCounter` from `NOTIFY_SENDER` crossing the trigger; expect owner then other selectors in the emitter's order (owner first, then newest selector first), `Global`, request `(142, 3)`; effects: alarm state, rearmed wait value, counter. Mutation: subject `Window(root)` → trace mismatch.
  - `A2 AlarmNotify immediate on ChangeAlarm`: the trigger already satisfied when `ChangeAlarm` runs; the requester `DENIED` gets no error and its reply/error stream is as with no policy.
  - `receive_exempt_await_counter_notify` (exemptions file): a client blocked in `Await` on a counter, `SetCounter` from another client wakes it; under a deny-all-Receive policy the waiter gets the same `CounterNotify` bytes as with no policy and the recorded hooks contain no `Receive`. Mutation: Await batch routed through the checked fanout → a Receive call appears.
- [ ] **Step 2:** `send_alarm_notify` uses the checked fanout with `Global`; `fire_await` unchanged.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on SYNC AlarmNotify; Await stays exempt`.

### Task 5: ScreenSaverNotify and DPMSInfoNotify

**Files:** Modify `process_request/saver_dpms.rs` (`emit_screen_saver_notify` ~486–530, `emit_dpms_notify` ~97–115). Rows in `access_ext_notify.rs` (reuse `tests/access_saver.rs` request/activation helpers through `pub(super)` if needed).

- [ ] **Step 1 (RED):**
  - `V1 ScreenSaverNotify from ForceScreenSaver(Activate)`: both receivers `SelectInput` NotifyMask on the root; drive core `ForceScreenSaver` from `NOTIFY_SENDER`; expect one call each, `Window(ROOT_WINDOW)`, request `(115, 0)`; effects: saver active/forced state, saver window existence, `selected_by` unchanged (a denied subscriber is not removed). Mutation: denial treated as a transport failure (subscriber removed) → effects differ.
  - `V2 ScreenSaverNotify Cycle`: CycleMask, drive the cycle timer path the run loop uses (`run.rs` ~4631); request `None`; effects include the next-cycle deadline rescheduled in every mode.
  - `V3 DPMSInfoNotify from DPMSForceLevel`: both receivers `DPMSSelectInput(DPMS_INFO_NOTIFY_MASK)`; drive `DPMSForceLevel` to Off; expect one call each, `Global`, request `(134, 6)`; effects: level, enabled, backend transition, saver coupling, subscribers. If the drive also emits ScreenSaverNotify (saver coupling), pin both in one `Order::Total` trace in today's order (saver before DPMS).
- [ ] **Step 2:** both emitters use the checked fanout (ScreenSaver `Window(ROOT_WINDOW)`, DPMS `Global`); subscriber removal stays keyed to the returned transport failures only.
- [ ] **Step 3:** GREEN; gate. Commit `feat(access): Receive on ScreenSaverNotify and DPMSInfoNotify`.

### Task 6: SHM Completion exempt; plan A closure

**Files:** `tests/access_notify_exemptions.rs`; `docs/status.md` (access-control line) if it lists 4d progress.

- [ ] **Step 1:** `receive_exempt_shm_completion`: `ShmPutImage` with `send_event = 1` (body byte 26) from a client, a deny-all-Receive policy, and a Damage object owned by the same client on the destination: the Completion bytes equal the no-policy bytes, the recorded hooks contain exactly one Receive (the DamageNotify, which is denied and absent) and none for Completion. Mutation: Completion routed through the checked fanout → a second Receive call and a missing Completion.
- [ ] **Step 2:** Sweep: grep `fanout_event_to_clients(` in production; every remaining caller is a site the inventory lists as checked upstream, exempt, MappingNotify, Present (plan B) or 4e. List any other in the report.
- [ ] **Step 3:** Full gate incl. `cargo test --workspace --features xdmcp` and the lavapipe ignored suite. Commit `test(access): SHM Completion stays exempt; plan A sweep`.
