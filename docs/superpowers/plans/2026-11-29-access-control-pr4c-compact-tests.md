# Access control PR 4c — compact Receive tests (second review of #389) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Answer the maintainer's second review of #389. Fix the four XI tests that hard-code label atoms. Then bring the three Receive test files of PR 4c to the shape of the maintainer's prototype: one table row per site, the shared fanout's drop semantics proved once, and focused tests only where a caller has its own logic around the check.

**Architecture:** No production behaviour changes; the only production edit is one doc-comment sentence (Task 2). The maintainer's prototype commit `c101f7eb` (branch `joske/proto/389-compact-xkb-tests`) replaces `access_xkb_notify.rs` and is taken over as is. Its row runner moves to `access_notify_support.rs`, made frame-length and byte-order aware, with a per-row trace-order rule, so that XI2 GenericEvents, XI1 events and recipients in `HashMap` order go through it. `access_xi_notify.rs` and `access_crossing_notify.rs` are then rewritten as rows on that runner plus the focused tests listed below. The old three-mode runner (`check_receive_case` and its helpers) is deleted.

**Tech Stack:** Rust, `yserver-core` unit tests (`core_loop/process_request/tests`), `NotifyFixture`, `RecordingExtensionPolicy`; std only.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md`, "Input delivery under denial" → **Notifications**: a denial drops only that recipient's copy, recipients, order and multiplicity are unchanged, subjects are as listed, and no-policy bytes are unchanged. Site tables: plan 1 `2026-11-25-access-control-pr4c-xi-notify.md` (X1–X10), plan 2 `2026-11-26-access-control-pr4c-crossings-focus.md` (R1–R4, C1–C5, F1–F3, B1), plan 3 `2026-11-26-access-control-pr4c-xkb.md` (K1–K12).

**Request (maintainer, verbatim intent):**
1. Four `access_xi_notify` tests fail on master since #392 interns `DPI` at startup: their DeviceChanged bytes hard-code the button and valuator label atoms. Look the atoms up by name from the fixture's atom table; rebase on master; a separate commit.
2. Tests are too big (≈10,400 test lines for ≈1,000 production lines). What needs proving: the shared fanout's denial behaviour once (denied copy dropped without consuming a sequence number, other copies and order unchanged, no policy = no check); per site, that it passes the right client, request, subject and event descriptions to the policy, as a table; focused tests only where a caller has its own logic (XKB snapshot when every copy is denied, XI2-over-core crossing dedup, grab chains). Wire bytes already pinned elsewhere are not repeated; where a site has no wire coverage, assert just the fields it sets, with dynamic values (atoms) taken from the fixture. Take over the XKB prototype; B23 (`send_xkb_map_notify`'s returned recipient list, read by no production caller): keep a short direct test or drop that promise from the doc comment. Give the XI and crossing files the same shape; target for the three files together ≈2,000–2,500 lines; `check_receive_case` no longer needed.

## Global Constraints

- **Branch state.** `feat/access-control-pr4c-xi` in `/data/Projects/yserver-ac-pr4c` is already rebased on master `8c71d65e` (backup tag `backup/pr4c-pre-rebase-2026-11-29` = `053083ca`). On the rebased head exactly the four tests named in Task 1 fail (`cargo test -p yserver-core --lib access_` → 351 passed, 4 failed).
- **Production code.** The only production edit is Task 2's doc comment. Temporary production patches are allowed only while running a mutation probe, one at a time, removed before the next; the tree is clean of probes at every commit.
- **Entries.** Every row and focused test drives the site through the production entry today's test uses: `process_request`, the backend input entries, the server-work paths, the XTEST producer. No emitter is called directly to prove a state effect (rule B). One named exception: Task 3's X3x test (the emitter has no production caller).
- **Dynamic values.** Atoms and anything else the fixture allocates are read from the fixture after the drive with `state.atoms.id_for(name)` (takes `&self`; assert `Some`), never written as literals. Do not call `intern` from `fields`/`effects`/`expect` closures (they receive `&NotifyFixture`).
- **Bytes.** A row asserts only the fields the site itself chooses (subject window, detail, mode, flags, device id, request opcode fields), at fixed offsets, encoded in the receiving client's byte order. Full literal frames are kept only where no other test pins the encoder's layout; the implementer names, per dropped literal, the test that pins that layout (`yserver-protocol` encoder tests, `xi_hotplug.rs`, `xi2_grabs.rs`, …) in the report.
- **Trace order.** `HashMap` iteration order (clients, `xi2_masks`, `xi1_window_event_classes`, `subscribers_by_id`) differs between fixtures, so the runner supports two rules per row:
  - `Order::Total` — the whole Receive trace equals `expect` in order. Used only where production sorts or the row derives the order from the fixture: every XKB row (prototype unchanged).
  - `Order::PerClient` — traces grouped by client compare equal as `BTreeMap<u32, Vec<ExpectedReceive>>` keyed by `client.0` (`ClientId` is not `Ord`): across clients no order, within one client in order. Used by every XI and crossing row. Map order inside one client comes only from one emitter loop iterating several windows of that client (X1 `hotplug.rs:47-60`, X2, X3); separate emitter calls run in fixed code order. Rule: in a row, no client selects two windows that the same emitter loop iterates; a client may select windows or forms served by separate emitter calls (X9 + X10, R3 + R4), and then its in-client order is deterministic and pinned.
  Focused tests where one client selects several windows compare `(client, subject, events)` as a multiset (counting duplicates) and state why.
- **Mutation procedure (every task that rewrites a file).**
  - Inventory: every `// mutation:` probe named in the owning plan's tasks (plan 1 for XI, plan 2 for crossings), every probe recorded by the previous consolidation (ledger `/data/Projects/claude-scratch/access-control/pr4c-v2/consolidate/progress.md` and its `task-*-report.md` probe tables: B-, X- and C-numbers), and for XKB the `// Mutation B1`–`B35` comments of the old file at `backup/pr4c-pre-rebase-2026-11-29`. Split so each probe is one distinct edit; number them in the report.
  - Classify each probe as **production** (patches production code) or **test-side** (patches a test literal or a test driver). Test-side probes are recorded as retired, naming the row assertion that now covers the same behaviour; they are not replayed.
  - Each production probe: apply alone at the task's base commit, confirm the patched tree compiles and the old owning test fails; then apply alone on the rewritten file and record the failing row or focused test and its assertion message. A probe on an encoder layout the request says not to re-prove may be caught by another test instead: name it and show it failing.
  - A production probe no test catches is a coverage loss and blocks the task, unless this plan lists it under "uncaught, by design" (a promise no production caller relies on). Those listed are: B23 (Task 2), the X10 returned-vector probe (Task 3; callers `xi/dispatch/props.rs`, `run.rs`, and `xinput/hotplug.rs:113` whose callers bind it to `_dropped`). The report lists them with the reason.
  - The maintainer's four probe kinds are part of every file's inventory, per site: a missing hook (the site uses the unchecked fanout), a wrong event description, a wrong subject, a denial that changes server state.
- **Size.** Target: the three files together ≤ 2,500 lines, `access_notify_support.rs` smaller than today. A target, not a gate: coverage wins over lines; the report states the final counts.
- **Test rules.** A: every denial row and focused test checks the end state its scenario names (device, grab, barrier, snapshot, focus, writers). B: state advances only through production entries. C: no hardware. F: the gate's loaded runs (16 busy loops, 5 runs) stay green.
- **Gate per task:** `cargo +nightly fmt --all` first, then `bash /data/Projects/claude-scratch/access-control/pr4c-v2/gate/gate.sh` (fmt check, clippy ×3 feature sets, windows-gnu check, FreeBSD clippy, workspace tests, the lavapipe `--ignored` suite, 5 loaded runs, `tools/check-layout.sh`, `just man`). Run it under `systemd-run --user -p MemoryMax=16G`. Every step must pass. Each task deletes support helpers it leaves unused, so clippy `-D warnings` stays clean at every task.
- **Commits.** Signed (`git commit -S`), one or more per task, no squash. Message trailer: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude Haiku 5.5`. Never a session URL. Task 2's cherry-pick keeps the maintainer as author.
- No new `YSERVER_*` environment variables. No push.

## Review Focus

- **Frame splitting.** XI2 events are GenericEvents (type 35, `32 + 4 × length` bytes, length in the client's byte order); XI1 and core events are 32 bytes; XKB events are 32 bytes with type = XKB base. Pinned by `split_frames_honours_generic_event_length`.
- **Batches.** The XI1 DeviceStateNotify batch (F3) is one check covering several frames; the row runner pairs frames and checks one to one, so F3 is a focused test.
- **Per-pair loops.** X1, X2, X3 drop one (client, window) pair on denial and continue; client-wide row denial does not prove that, so each has a focused test.
- **Grab legs.** C1's grabbed leg, C2/C4 chains and B1 check the grab owner; a denied owner gets no fallback to selectors.
- **Unchecked scope.** Cooked pointer events and selected XI2 input events during an active grab are not checked.

---

### Task 1: Label atoms by name (separate commit)

**Files:**
- Modify: `crates/yserver-core/src/core_loop/process_request/tests/access_xi_notify.rs` (the literal class builders at today's lines ≈510–600: `literal_xtest_device_changed_event`, `literal_physical_pointer_classes`, and their callers)

**Interfaces:**
- Produces: the literal class builders take the label atoms as a parameter (a `&[u32]` of button labels and one of axis labels), filled by the caller from the fixture after the drive.

- [ ] **Step 1:** Confirm the four failures on the rebased head: `cargo test -p yserver-core --lib access_xi_notify` → `receive_xi_bootstrap_denies_one_master_only`, `receive_xi_device_changed_baseline_frames`, `receive_xi_device_changed_denial_per_window`, `receive_xtest_device_changed_checks_root_selectors` fail, all others pass.
- [ ] **Step 2:** Replace every hard-coded label atom (`0x4b..=0x51`, `0x52`, `0x53`, `0x5d..=0x63`, `0x64..=0x67`) with a lookup by the names the emitters intern (`core_loop/fanout.rs:pointer_class_data_for_device`, `process_request/xi/dispatch/devices.rs`): buttons `"Button Left"`, `"Button Middle"`, `"Button Right"`, `"Button Wheel Up"`, `"Button Wheel Down"`, `"Button Horiz Wheel Left"`, `"Button Horiz Wheel Right"`; axes `"Rel X"`, `"Rel Y"`, `"Rel Vert Scroll"`, `"Rel Horiz Scroll"`. Look up with `state.atoms.id_for(name)` after the drive and assert `Some`.
- [ ] **Step 3:** Run `cargo test -p yserver-core --lib access_` → 355 passed, 0 failed.
- [ ] **Step 4 (robustness probe, not committed):** In the XI fixture builder, intern one extra atom (`"PROBE_SHIFT"`) before the drive; rerun the four tests → still pass. Remove the probe. Record both runs in the report.
- [ ] **Step 5:** Gate. Commit alone: `test(access): #389 review — look up XI label atoms by name`.

### Task 2: Take over the XKB prototype; B23

**Files:**
- Modify: `access_xkb_notify.rs` (cherry-pick `c101f7eb`)
- Modify: `crates/yserver-core/src/core_loop/xkb_layout.rs:190-192` (doc comment only)

- [ ] **Step 1:** `git cherry-pick -S c101f7eb` (author stays the maintainer). Resolve conflicts, if any, in favour of the prototype. Run `cargo test -p yserver-core --lib access_xkb` → all pass.
- [ ] **Step 2:** Replay the XKB inventory (B1–B35 of the old file, classified production / test-side per the Mutation procedure, plus the maintainer's four kinds per K-site). Expected: every production probe caught except B23; test-side probes retired with their covering row assertion.
- [ ] **Step 3:** B23: restore the pre-PR doc wording of `send_xkb_map_notify`: "Returns the recipients." (drop "including those whose delivery is denied"). No test is added. Record B23 under "uncaught, by design: no production caller reads the returned list".
- [ ] **Step 4:** Gate (delete any support helper the prototype left unused). Commit: `docs(access): #389 review — send_xkb_map_notify promises only its recipients` (the cherry-pick is its own commit).

### Task 3: Shared row runner; XI notifications as rows

**Files:**
- Modify: `access_notify_support.rs` (add the runner and frame splitter; delete helpers this task leaves unused, e.g. `literal_mapping_notify` if no test uses it; keep `check_receive_case` and what it needs, the crossing file still uses them until Task 4)
- Modify: `access_xkb_notify.rs` (use the shared runner; delete its local copy)
- Rewrite: `access_xi_notify.rs`

**Interfaces:**
- Produces (in `access_notify_support.rs`):
  - `pub(super) fn split_frames(bytes: &[u8], order: ClientByteOrder) -> Vec<&[u8]>` — 32 bytes per event, except type 35 (GenericEvent, low 7 bits of byte 0): `32 + 4 × length` (u32 at bytes 4–7 in `order`).
  - `pub(super) enum Order { Total, PerClient }`.
  - `pub(super) struct Row { name, setup: fn(&mut NotifyFixture), drive: fn(&mut NotifyFixture), expect: fn(&NotifyFixture) -> Vec<ExpectedReceive>, order: Order, describe: fn(&NotifyFixture, ClientByteOrder, &[u8]) -> Option<EventDescription>, fields: fn(&NotifyFixture, ClientByteOrder) -> Vec<(EventDescription, usize, Vec<u8>)>, effects: fn(&NotifyFixture) -> String }`. `describe` returns `None` for a frame this row does not check; `fields` selects frames by description and pins bytes at an offset; `effects` is the end state a denial must leave unchanged (rule A).
  - `pub(super) fn check_row(row: &Row)` — the prototype's three runs (no policy, allow-all, deny every Receive for `DENIED`) and assertions, unchanged in meaning, with the trace compared under `row.order`: Receive trace equals `expect`; allow-all bytes and effects equal no-policy; delivered checked frames match the client's checks one to one, in order, and carry the client's last sequence; denial leaves effects and non-denied streams unchanged and removes exactly the denied client's checked frames; no writer failure.
- Consumes: `NotifyFixture`, `receive_trace`, `ExpectedReceive` (unchanged).

- [ ] **Step 1:** Unit test `split_frames_honours_generic_event_length`: a stream of one 32-byte core event then a GenericEvent with `length = 2` (40 bytes), in both byte orders, splits into lengths `[32, 40]`.
- [ ] **Step 2:** Move the prototype's runner into the support module with the interface above; port `access_xkb_notify.rs` to it (every XKB row `Order::Total`, its `effects` as today). Row and focused test content unchanged; `cargo test -p yserver-core --lib access_xkb` → all pass and the Task 2 replay result still holds.
- [ ] **Step 3:** Rewrite `access_xi_notify.rs`.
  - **Rows** (`Order::PerClient`; `DENIED` and `ALLOWED` both receive; selections follow the Trace order rule; X1–X3 rows select `CHILD_WINDOW`, so the subject is W(selected window) ≠ W(ROOT_WINDOW)): X1 presence, X2 hierarchy, X3 DeviceChanged, X5 DeviceMappingNotify fanout, X5b after an XKB change, X6 ChangeDeviceNotify, X7a key map and X7a button map (two rows), X7b modifier map, X8 ChangeKeyboardDevice, and one X9+X10 row in which `DENIED` and `ALLOWED` each select both XI2 PropertyEvent and XI1 DevicePropertyNotify for the device, so each per-client trace is [X9 call, X10 call] (pins "swap the X9 and X10 blocks"). The X7a, X7b and X8 rows issue the request from `DENIED` (originator-only sites). Each `expect` pins client, request opcodes (or `None` for server work), subject (per plan 1's table) and description. `fields`: X1/X2/X3 device id and the selected window; X5/X5b/X6/X7/X8 device id and first keycode / request field the site sets; X9/X10 device id and property atom (`id_for`). `effects`: device list with attachment and last slave, the device's key/button/modifier mapping, device properties.
  - **Focused tests** (the site has its own logic):
    - (a) X1, X2, X3 per-pair loops: one client selects root and `CHILD_WINDOW`; deny only the `CHILD_WINDOW` subject; the root copy still arrives. Compare `(client, subject, events)` as a multiset (two windows of one client, map order). One table over the three emitters.
    - (b) X4 bootstrap: compare the full Receive calls (two calls, the issuing client, XISelectEvents request opcodes, both W(ROOT_WINDOW), XI2 DeviceChanged) in master order; deny one master's event; the other master's event is still appended, in the original master order, and the reply is unchanged.
    - (c) Mapping order under no policy, as the code produces it today (`control.rs`), each from the named stream: SetDeviceButtonMapping — originator: reply → DeviceMappingNotify (no core MappingNotify; pins "append X7a's copy before the reply"); ChangeDeviceKeyMapping on the master keyboard (void, no reply; the core MappingNotify is sent only for that device) — originator: core MappingNotify → DeviceMappingNotify, and a selecting non-originator: core MappingNotify → DeviceMappingNotify (pins "move X5's write ahead of the core MappingNotify" on the non-originator stream); SetDeviceModifierMapping (XI minor 27) on the master keyboard — originator: DeviceMappingNotify → core MappingNotify → reply (pins "move X7b's write into the reply buffer"). If the tree disagrees with any of these orders, stop and report; do not change production.
    - (d) X3x XTEST DeviceChanged (`emit_xi2_device_changed_slave_pointer`, `fanout.rs`): it has no production caller, so this one test calls it directly (the named exception to Entries): root selectors are checked with W(ROOT_WINDOW), XI2 DeviceChanged; a denied client gets nothing, the other client gets its frame. No bytes pinned (the layout is pinned in `tests/xi2.rs`).
  - X10's returned vector: uncaught by design (no production caller reads it; `xi/dispatch/props.rs` and `run.rs` callers discard it). No test.
  - Delete the literal class builders (no remaining test needs them).
- [ ] **Step 4:** Mutation replay for XI per the procedure (plan 1's probes, the consolidation's XI probes, the maintainer's four kinds per site). Report the table probe → catching test.
- [ ] **Step 5:** Gate. Commit: `test(access): #389 review — XI notifications as site rows on the shared runner`.

### Task 4: Crossings, focus, barriers and root/COW ConfigureNotify as rows; delete the old runner

**Files:**
- Rewrite: `access_crossing_notify.rs`
- Modify: `access_notify_support.rs` (delete `check_receive_case`, `check_receive_case_with_deny`, `ReceiveCase`, `CallOrder` and every helper only they used)

- [ ] **Step 1:** Rewrite `access_crossing_notify.rs`.
  - **Rows** (`Order::PerClient`, selections per the Trace order rule): R1 RandR root ConfigureNotify, R2 screen-resize root, one R3+R4 row in which each client selects StructureNotify on the COW and SubstructureNotify on its parent (two emitter calls; per-client trace [R3 call, R4 call], pins probe C01); C1 ungrabbed core Enter/Leave; C3 ungrabbed XI2 Enter/Leave; C5 XIGrabDevice and XIUngrabDevice synthetic notifications (two rows, request from `DENIED`); F1 XI2 FocusIn/FocusOut; F2 XI1 DeviceFocusIn/Out; B1 barrier selectors (ungrabbed). Subjects and descriptions per plan 2's table. Selections for two-window sites (C1 Leave/Enter, C3, F1 and F2 Out/In): two rows each, `DENIED` on the old window and `ALLOWED` on the new one, then the reverse, so both directions are checked and denied (probes C19, C20). F2 row clients do not select DeviceStateNotify, so the F3 batch stays out of the row. `fields`: R1–R4 window and width/height; C1 detail and mode; C3 detail, mode and the focus flag (probe C09); C5 detail/mode; F1/F2 detail and mode; B1 the barrier id and evtype (BarrierHit 25 vs BarrierLeave 26, probe C24). `effects`: R rows screen size and overlay/parent geometry; C rows pointer window and grab; F rows focus window; B rows barrier state and pointer position.
  - **Focused tests:**
    - (a) C2 core grab chain and C4 XI2 grab chain: the full Receive calls (client, GrabPointer/UngrabPointer or XIGrabDevice opcodes, subject per chain window, description) in chain order equal the frames' chain order; denying one chain window drops only that window's frame.
    - (b) C1 grabbed leg and B1 grab owner: compare the full Receive calls (owner client, request opcodes or `None`, subject W(crossing window) for C1 — not the grab window, probe C07 — and W(barrier window) for B1, description); the owner is denied; no selector client receives the frame; grab state unchanged.
    - (c) C3 XI2-over-core dedup: a client selecting both forms on one window, the XI2 copy denied, receives neither form; a second XI2-only client gets its frame.
    - (d) F2 + F3: XI1 DeviceFocusIn precedes the DeviceStateNotify batch; the batch is one check whose events are every encoded description in order (`xi1(10)`, then `xi1(13)` / `xi1(0)` continuations as encoded); denying the batch keeps the focus event and the reverse.
    - (e) C5 keyboard re-grab: XIGrabDevice on the master keyboard on window A then on window B by the same client; old FocusOut precedes new FocusIn (probes C11, C15). C5 pointer grab: XIGrabDevice on the master pointer, then a ButtonPress delivered through the XIGrabDevice event mask (as `xi_grab_event_mask` does, not an XISelectEvents selection) arrives unchanged and no Receive call is recorded for it (probe C16, gated on `active_pointer_grab`).
    - (f) Unchecked cooked pointer events: motion and a ButtonPress, selected in core and XI2 form, under a deny-all policy; the cooked events arrive unchanged and no Receive call is recorded for them (probe C17 makes ButtonPress a checked kind).
- [ ] **Step 2:** Delete the old runner and its now-unused helpers; clippy `-D warnings` shows no dead code.
- [ ] **Step 3:** Mutation replay for crossings per the procedure (plan 2's probes, C01–C27 from the consolidation, the maintainer's four kinds per site).
- [ ] **Step 4:** Report line counts of the three files and of `access_notify_support.rs` (before at `backup/pr4c-pre-rebase-2026-11-29`, after).
- [ ] **Step 5:** Gate. Commit: `test(access): #389 review — crossings, focus, barriers and ConfigureNotify as site rows; drop the three-mode runner`.
