# Access control PR 4c — compact Receive tests (second review of #389) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Answer the maintainer's second review of #389. Fix the four XI tests that hard-code label atoms. Then bring the three Receive test files of PR 4c to the shape of the maintainer's prototype: one table row per site, the shared fanout's drop semantics proved once, and focused tests only where a caller has its own logic around the check.

**Architecture:** No production behaviour changes; the only production edit is one doc-comment sentence (Task 2). The maintainer's prototype commit `c101f7eb` (branch `joske/proto/389-compact-xkb-tests`) replaces `access_xkb_notify.rs` and is taken over as is. Its row runner moves to `access_notify_support.rs`, made frame-length aware so that XI2 GenericEvents (longer than 32 bytes) and XI1 events go through it. `access_xi_notify.rs` and `access_crossing_notify.rs` are then rewritten as rows on that runner plus a short list of focused tests. The old three-mode runner (`check_receive_case` and its helpers) is deleted.

**Tech Stack:** Rust, `yserver-core` unit tests (`core_loop/process_request/tests`), `NotifyFixture`, `RecordingExtensionPolicy`; std only.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md`, "Input delivery under denial" → **Notifications**: a denial drops only that recipient's copy, recipients, order and multiplicity are unchanged, subjects are as listed, and no-policy bytes are unchanged. Site tables: plan 1 `2026-11-25-access-control-pr4c-xi-notify.md` (X1–X10), plan 2 `2026-11-26-access-control-pr4c-crossings-focus.md` (R1–R4, C1–C5, F1–F3, B1), plan 3 `2026-11-26-access-control-pr4c-xkb.md` (K1–K12).

**Request (maintainer, verbatim intent):**
1. Four `access_xi_notify` tests fail on master since #392 interns `DPI` at startup: their DeviceChanged bytes hard-code the button and valuator label atoms. Look the atoms up by name from the fixture's atom table; rebase on master; a separate commit.
2. Tests are too big (≈10,400 test lines for ≈1,000 production lines). What needs proving: the shared fanout's denial behaviour once (denied copy dropped without consuming a sequence number, other copies and order unchanged, no policy = no check); per site, that it passes the right client, request, subject and event descriptions to the policy, as a table; focused tests only where a caller has its own logic (XKB snapshot when every copy is denied, XI2-over-core crossing dedup, grab chains). Wire bytes already pinned elsewhere are not repeated; where a site has no wire coverage, assert just the fields it sets, with dynamic values (atoms) taken from the fixture. Take over the XKB prototype; B23 (`send_xkb_map_notify`'s returned recipient list, read by no production caller): keep a short direct test or drop that promise from the doc comment. Give the XI and crossing files the same shape; target for the three files together ≈2,000–2,500 lines; `check_receive_case` no longer needed.

## Global Constraints

- **Branch state.** `feat/access-control-pr4c-xi` in `/data/Projects/yserver-ac-pr4c` is already rebased on master `8c71d65e` (backup tag `backup/pr4c-pre-rebase-2026-11-29` = `053083ca`). On the rebased head exactly the four tests named in Task 1 fail (`cargo test -p yserver-core --lib access_` → 351 passed, 4 failed).
- **Production code.** The only production edit is Task 2's doc comment. Temporary production patches are allowed only while running a mutation probe, one at a time, removed before the next; the tree is clean of probes at every commit.
- **Entries.** Every row and focused test drives the site through the production entry today's test uses: `process_request`, the backend input entries, the server-work paths, the XTEST producer. No emitter is called directly to prove a state effect (rule B).
- **Dynamic values.** Atoms, sequence numbers and anything else the fixture allocates are read from the fixture after the drive (`state.atoms.intern(name, true)`, asserting the result is not `NONE`), never written as literals.
- **Bytes.** A row asserts only the fields the site itself chooses (subject window, detail, mode, flags, device id, request opcode fields), at fixed offsets, as the prototype's `fields` do. Full literal frames are kept only where no other test pins the encoder's layout; the implementer names, per dropped literal, the test that pins that layout (`yserver-protocol` encoder tests, `xi_hotplug.rs`, `xi2_grabs.rs`, …) in the report.
- **Mutation procedure (every task that rewrites a file).**
  - Inventory: every `// mutation:` probe named in the owning plan's tasks (plan 1 for XI, plan 2 for crossings, the comments in the prototype for XKB), plus every probe recorded by the previous consolidation (ledger `/data/Projects/claude-scratch/access-control/pr4c-v2/consolidate/progress.md` and its `task-*-report.md` probe tables), split so each is one distinct production edit; number them in the report.
  - Apply each probe alone at the task's base commit, confirm the patched tree compiles and the old owning test fails. Then apply it alone on the rewritten file and record the failing row or focused test and its assertion message. A probe on a behaviour the request says not to re-prove (an encoder layout pinned elsewhere) may be caught by that other test instead: name it and show it failing.
  - A probe no test catches is a coverage loss and blocks the task, unless it targets a promise no production caller relies on (the B23 kind); such a probe is listed under "uncaught, by design" with the reason, and the promise is removed from comments if one states it.
  - The maintainer's extra probes are part of every file's inventory: a missing hook (site uses the unchecked fanout), a wrong event description, a wrong subject, a denial that changes server state.
- **Size.** Target: the three files together ≤ 2,500 lines, `access_notify_support.rs` smaller than today. A target, not a gate: coverage wins over lines, and the report states the final counts and anything that kept a file above its share (XKB 688, XI ≈ 600–800, crossings ≈ 900–1,200).
- **Test rules.** A: every denial row and focused test checks the end state its scenario names (device, grab, barrier, snapshot, focus, writers). B: state advances only through production entries. C: no hardware. F: the gate's loaded runs (16 busy loops, 5 runs) stay green.
- **Gate per task:** `cargo +nightly fmt --all` first, then `bash /data/Projects/claude-scratch/access-control/pr4c-v2/gate/gate.sh` (fmt check, clippy ×3 feature sets, windows-gnu check, FreeBSD clippy, workspace tests, the lavapipe `--ignored` suite, 5 loaded runs, `tools/check-layout.sh`, `just man`). Run it under `systemd-run --user -p MemoryMax=16G`. Every step must pass.
- **Commits.** Signed (`git commit -S`), one or more per task, no squash. Message trailer: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude Haiku 5.5`. Never a session URL. Task 2's cherry-pick keeps the maintainer as author.
- No new `YSERVER_*` environment variables. No push.

## Review Focus

- **Frame splitting.** XI2 events are GenericEvents (type 35, `32 + 4 × length` bytes); XI1 and core events are 32 bytes; XKB events are 32 bytes with type = XKB base. A runner that chunks by 32 bytes misattributes XI2 frames. The shared splitter is pinned by a unit test that splits a stream mixing a 32-byte core event and a GenericEvent with `length = 2`.
- **Batches.** A check may cover several frames (XI1 DeviceStateNotify batch, F3: `xi1(10)`, then `xi1(13)` / `xi1(0)` continuations, one Receive call). The row runner pairs frames with checks one-to-one, so F3 is a focused test, not a row.
- **Per-pair loops.** X1, X2, X3 iterate (client, window) pairs and drop one pair on denial ("Drop; continue pairs"). Client-wide denial in the row runner does not prove that one window's denial keeps the same client's other window; each of these three emitters gets that focused test.
- **Grab legs.** C1's grabbed leg, C2/C4 chains and B1 check the grab owner, and a denied owner gets no fallback to selectors. Rows deny a client, so one focused test per path denies the owner and asserts no selector client receives the frame and the grab state is unchanged.
- **Unchecked scope.** Cooked (non-crossing) pointer events are not checked (plan 2's scope guard). One focused test drives motion under a deny-all policy and asserts the cooked events arrive unchanged and no Receive call was recorded for them.

---

### Task 1: Label atoms by name (separate commit)

**Files:**
- Modify: `crates/yserver-core/src/core_loop/process_request/tests/access_xi_notify.rs` (the literal class builders at today's lines ≈510–600: `literal_xtest_device_changed_event`, `literal_physical_pointer_classes`, and their callers)

**Interfaces:**
- Produces: the literal class builders take the label atoms as a parameter (a `&[u32]` of button labels and one of axis labels, or a small struct), filled by the caller from the fixture after the drive.

- [ ] **Step 1:** Confirm the four failures on the rebased head: `cargo test -p yserver-core --lib access_xi_notify` → `receive_xi_bootstrap_denies_one_master_only`, `receive_xi_device_changed_baseline_frames`, `receive_xi_device_changed_denial_per_window`, `receive_xtest_device_changed_checks_root_selectors` fail, all others pass.
- [ ] **Step 2:** Replace every hard-coded label atom (`0x4b..=0x51`, `0x52`, `0x53`, `0x5d..=0x63`, `0x64..=0x67`) with a lookup by the names the emitters intern (`core_loop/fanout.rs:pointer_class_data_for_device`, `process_request/xi/dispatch/devices.rs`): buttons `"Button Left"`, `"Button Middle"`, `"Button Right"`, `"Button Wheel Up"`, `"Button Wheel Down"`, `"Button Horiz Wheel Left"`, `"Button Horiz Wheel Right"`; axes `"Rel X"`, `"Rel Y"`, `"Rel Vert Scroll"`, `"Rel Horiz Scroll"`. Look up with `state.atoms.intern(name, true)` after the drive and assert each result is not `NONE`.
- [ ] **Step 3:** Run `cargo test -p yserver-core --lib access_` → 355 passed, 0 failed.
- [ ] **Step 4 (robustness probe, not committed):** In the XI fixture builder, intern one extra atom (`"PROBE_SHIFT"`) before the drive; rerun the four tests → still pass. Remove the probe. Record both runs in the report.
- [ ] **Step 5:** Gate. Commit alone: `test(access): #389 review — look up XI label atoms by name`.

### Task 2: Take over the XKB prototype; B23

**Files:**
- Modify: `access_xkb_notify.rs` (cherry-pick `c101f7eb`)
- Modify: `crates/yserver-core/src/core_loop/xkb_layout.rs:190-192` (doc comment only)

- [ ] **Step 1:** `git cherry-pick -S c101f7eb` (author stays the maintainer). Resolve conflicts, if any, in favour of the prototype. Run `cargo test -p yserver-core --lib access_xkb` → all pass.
- [ ] **Step 2:** Replay the prototype's mutation inventory (the 31 probes listed in the old file's comments at `backup/pr4c-pre-rebase-2026-11-29`, plus the maintainer's four extra probes) per the Mutation procedure. Expected: 30 of 31 caught; B23 uncaught.
- [ ] **Step 3:** B23: restore the pre-PR doc wording of `send_xkb_map_notify`: "Returns the recipients." (drop "including those whose delivery is denied"). No test is added for it. Record B23 under "uncaught, by design: no production caller reads the returned list".
- [ ] **Step 4:** Gate. Commit: `docs(access): #389 review — send_xkb_map_notify promises only its recipients` (the cherry-pick is its own commit).

### Task 3: Shared row runner; XI notifications as rows

**Files:**
- Modify: `access_notify_support.rs` (add the runner, frame splitter)
- Modify: `access_xkb_notify.rs` (use the shared runner; delete its local copy)
- Rewrite: `access_xi_notify.rs`

**Interfaces:**
- Produces (in `access_notify_support.rs`):
  - `pub(super) fn split_frames(bytes: &[u8]) -> Vec<&[u8]>` — 32 bytes per event, except type 35 (GenericEvent, low 7 bits of byte 0): `32 + 4 × length`, length read in the client's byte order (take the order as a parameter).
  - `pub(super) struct Row` with the prototype's fields plus `describe: fn(&NotifyFixture, &[u8]) -> Option<EventDescription>` (None = a frame this row does not check) replacing the prototype's `is_xkb`/`desc`, and `fields: &'static [(FrameKey, usize, &'static [u8])]` where `FrameKey` selects frames by description. A row whose fields need fixture values uses a `fields_fn: Option<fn(&NotifyFixture) -> Vec<(FrameKey, usize, Vec<u8>)>>`.
  - `pub(super) fn check_row(row: &Row)` — the prototype's three runs (no policy, allow-all, deny every Receive for `DENIED`) and assertions, unchanged in meaning: Receive trace equals `expect`; allow-all bytes and effects equal no-policy; delivered checked frames match the client's checks one to one, in order, and carry the client's last sequence; denial leaves effects and non-denied streams unchanged and removes exactly the denied client's checked frames; no writer failure. `effects` becomes a row field (`effects: fn(&NotifyFixture) -> String`) so each file names its own end state (rule A).
- Consumes: `NotifyFixture`, `receive_trace`, `ExpectedReceive` (unchanged).

- [ ] **Step 1:** Unit test `split_frames_honours_generic_event_length`: a stream of one 32-byte core event then a GenericEvent with `length = 2` (40 bytes), in both byte orders, splits into lengths `[32, 40]`.
- [ ] **Step 2:** Move the prototype's runner into the support module with the interface above; port `access_xkb_notify.rs` to it. Its row and focused tests are unchanged in content; `cargo test -p yserver-core --lib access_xkb` → all pass and the Task 2 probe replay still gives 30/31.
- [ ] **Step 3:** Rewrite `access_xi_notify.rs`:
  - **Rows**, one per site, driven through today's production entries: X1 presence, X2 hierarchy, X3 DeviceChanged, X5 DeviceMappingNotify fanout, X5b after an XKB change, X6 ChangeDeviceNotify, X7a key map and button map originator copies (two rows), X7b modifier map originator copy, X8 ChangeKeyboardDevice originator copy, X9 PropertyEvent, X10 DevicePropertyNotify. Each `expect` pins client, request opcodes (or `None` for server work), subject (W(selected window), W(ROOT_WINDOW) or D(deviceid) per plan 1's table) and description; `fields` pin the subject window/device and detail fields the site sets.
  - **Focused tests** (the site has its own logic): (a) X1, X2, X3 per-pair loop: deny one (client, window) subject, the same client's other window still gets its frame (three tests or one table over the three emitters); (b) X4 bootstrap: deny one master's event, the other master's event is still appended, in the original master order, and the reply is unchanged; (c) X7a: originator denial keeps the reply and the reply-before-event order; (d) X8 / X6 originator denial keeps the core MappingNotify and reply; (e) X9 and X10 are checked independently: deny only the XI2 form, the XI1 form arrives, and the reverse. X10's "denial is not a disconnect" is covered by the runner's writer check; no separate test.
  - Delete the literal class builders unless a remaining test needs one; if kept, they take atoms from the fixture (Task 1).
- [ ] **Step 4:** Mutation replay for XI per the procedure (plan 1's probes, the consolidation ledger's XI probes, the maintainer's four kinds). Report the table probe → catching test.
- [ ] **Step 5:** Gate. Commit: `test(access): #389 review — XI notifications as site rows on the shared runner`.

### Task 4: Crossings, focus, barriers and root/COW ConfigureNotify as rows; delete the old runner

**Files:**
- Rewrite: `access_crossing_notify.rs`
- Modify: `access_notify_support.rs` (delete `check_receive_case`, `check_receive_case_with_deny`, `ReceiveCase` and every helper only they used)

- [ ] **Step 1:** Rewrite `access_crossing_notify.rs`:
  - **Rows:** R1 RandR root ConfigureNotify, R2 screen-resize root, R3 overlay, R4 overlay parent; C1 ungrabbed core Enter/Leave; C3 ungrabbed XI2 Enter/Leave; C5 XIGrabDevice and XIUngrabDevice synthetic notifications (two rows); F1 XI2 FocusIn/FocusOut; F2 XI1 DeviceFocusIn/Out; B1 barrier selectors (ungrabbed). Subjects and descriptions per plan 2's table.
  - **Focused tests:** (a) C2 core grab chain and C4 XI2 grab chain: chain order of checks equals chain order of frames, and denying one chain window drops only that window's frame; (b) C1 grabbed leg and B1 grab owner: the owner is denied, no selector client receives the frame, grab state unchanged; (c) C3 XI2-over-core dedup: a client selecting both forms on one window, the XI2 copy denied, receives neither form (plan 2 Task 3), a second XI2-only client gets its frame; (d) R3/R4 on one client selecting both: overlay before parent, deny one, the other arrives; (e) F2 + F3: XI1 DeviceFocusIn before the DeviceStateNotify batch; deny the batch, focus event arrives; deny focus, batch arrives; the batch is one check with every encoded description in order; (f) cooked pointer events unchecked (Review Focus).
- [ ] **Step 2:** Delete the old runner and its now-unused helpers from `access_notify_support.rs`; `cargo clippy --all-targets -- -D warnings` must show no dead code.
- [ ] **Step 3:** Mutation replay for crossings per the procedure (plan 2's probes, the consolidation ledger's crossing probes, the maintainer's four kinds).
- [ ] **Step 4:** Report line counts of the three files and of `access_notify_support.rs` (before at `backup/pr4c-pre-rebase-2026-11-29`, after).
- [ ] **Step 5:** Gate. Commit: `test(access): #389 review — crossings, focus, barriers and ConfigureNotify as site rows; drop the three-mode runner`.
