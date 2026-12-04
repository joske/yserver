# Access control PR 4c part 2, plan 4: #396 review (no-policy cost, test size)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Answer the maintainer's review of #396.
- When no policy is installed, the input path allocates no more than it did at the base.
- The four input test files shrink substantially, keeping every distinct case.

**Architecture:** Four tasks.
- Task 0 builds the evidence tools. It produces no commit.
- Tasks 1 and 2 change production without changing any decision:
  - Task 1 covers the pointer walks.
  - Task 2 covers the keyboard walk and the XI1 router.
- Task 3 is test-only. It compacts `access_input_support.rs`, `access_key_input.rs`, `access_pointer_input.rs` and `access_replay_input.rs`.

**Tech Stack:** Rust, yserver-core (`crates/yserver-core/src/core_loop/`).

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Input delivery under denial" (l.353–527). With no policy, bytes and state must equal today's (l.357–359).

**Review being answered:** joske on #396, 2026-12-03, items 1 and 2.
- Item 3 (PR description) is already fixed.
- Item 4 is answered by spec l.481–483.

**Plan review r1** (sol, `sdd-p4/plan-review-r1.md`) found:
- missing pointer sites;
- allocations left in the three named sites;
- a weak measurement;
- stale probe anchors;
- an imprecise derivation rule.

This revision folds all of them in.

## Global Constraints

**"No policy"** means the installed policy list is empty, which is the predicate `ReceiveMemo::allows` already tests. A memo may exist in that mode. An absent memo with an installed policy is a deliberate "this form is not checked" and keeps today's meaning.

**No-policy invariant.** On the no-policy path, no input-delivery site may allocate per window, per client or per form where the base `ef3bc7ac` did not. Per-event work the base also did may stay. The acceptance evidence is a per-site account (each site the series touched: base allocations, branch allocations, reason) plus Task 0's measured totals. A lower total does not excuse a new per-window allocation at another site.

**With a policy installed, nothing changes:**
- the same Receive calls, in the same order, with the same subject and batch;
- the same recipients;
- the same frames and order;
- the same grab, freeze and queue state.

The existing row tables are the oracle for Tasks 1–2. They pass unchanged, and Tasks 1–2 edit no test.

**Decision rules that must survive:**
- the shadowed core subscriber stops the walk with no frame and no check;
- the no-copy XI1 selector stops the walk without a copy;
- the owner is tried in XI2, XI1, core order before any foreign selector;
- `known_only` looks up the memo and treats a missing entry as allowed;
- an unchecked core leg still takes part in selection;
- XI1 node order and multiplicity are kept;
- the focus endpoint is inclusive;
- the fresh grab-window check stays where it is, relative to the implicit device mask and the freeze transition;
- keyboard check order is client-major (one XI2 check per client's forms, then any unshadowed core check), with the grab owner before foreign clients, and the write order is core, slave XI2, master XI2.

**Reuse first:**
- Use existing types and predicates: the base's selection-only `.any()` paths still exist.
- No new crate dependency. Stack arrays, `Option` slots and iterators are enough.
- No new `YSERVER_*` env vars.

**Probes.** Source: `/data/Projects/claude-scratch/access-control/pr4c-input/sdd-p3/probes.py` (it imports the 2b list); runner: `sdd-p3/replay.py`.
- Each task replays every probe with a fresh tag. A reused tag can load old results.
- A probe counts as caught only if the row, checkpoint or runner self-test it names fails, at the assertion its comment describes.
- A probe whose anchor moved is updated to the same mutation at its new place.
- Task 3 may update anchors inside the runner the same way. No probe is dropped.

**Tests (Task 3):**
- No macro DSL, no `rustfmt::skip`, no literal frame encoders.
- A denied outcome may be derived from the row's allowed outcome only by naming each dropped copy uniquely: client, protocol and device, window, and step or event occurrence wherever fewer fields would match more than one copy. The derivation must resolve to exactly the stated number of copies, the XI1 motion and valuator pair counting as one. Every other delta must be stated explicitly: new deliveries, a new Receive call, a different grab or freeze owner.
- Rows whose denial changes protocol, recipient, trace and grab together keep a full outcome. Examples: p14's replay, with two equal tuples, and p18's fallback.
- The runner keeps every comparison it makes today: per-client bytes and order, moved-frame placement, call order, per-step replies and errors, hooks, and grab, freeze and queue facts.

**Commits:**
- signed (`-S`), with a blank line before the trailers;
- trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: codex (gpt-6-luna xhigh)`;
- no URLs.

**Gate per task:**
- `cargo +nightly fmt --all`, then `--check`;
- `cargo clippy --workspace --all-targets -- -D warnings`;
- `cargo build --bin yserver` on its own;
- `cargo test -p yserver-core --lib`;
- `sh tools/check-layout.sh`;
- `cargo test --workspace --features xdmcp`;
- every probe replayed.

## Review Focus

1. A lazy path that changes Receive order or recipients. Examples: a lower leg's selectors skipped when an owner later fails; a no-copy XI1 selector filtered before it stops the walk; the keyboard forms read in another order.
2. A no-policy shortcut taken while a policy is installed. The shortcut must test the policy list, not the memo's presence.
3. The shadowed-subscriber rule in the core walk, once the second vector is removed.
4. A compacted row that lost the frame, call or grab fact its mutation changes.
5. A measurement that counts setup or draining, or that measures a path other than the intended one.

---

### Task 0: evidence tools (no commit)

**Files:** scratch only, under `/data/Projects/claude-scratch/access-control/pr4c-input/sdd-p4/`. `sdd-p3/probes.py` is edited in place.

- [ ] **Step 1: Probe anchors.**
  - Relocate the probe anchors that still name `pointer_fanout.rs` but now match in `pointer_fanout/xi1.rs`. The plan review counted 19 probes and 21 anchors.
  - Check that every anchor matches exactly once at HEAD.
  - Build a catcher map in `sdd-p4/catchers.md`: for each probe, the row, checkpoint or runner self-test that must fail, and the assertion (frames, trace, reply or grab fact). Take it from the probe comments and the plan 2b/3 reports and logs. A probe with two catchers (for example R2-I1: the p14 replay trace check and the repeated-press shorthand self-test) lists both, and both must stay.
  - Replay every probe with a fresh tag (`t0`). Each must fail at its mapped catcher and assertion. A probe caught only elsewhere is a finding to report, not a pass. Every later replay (`t1`–`t3`) is checked against the same map.
- [ ] **Step 2: Allocation harness.** One scratch test module, added to both a base tree (`ef3bc7ac`) and a HEAD tree in throwaway worktrees, using only entry points that exist in both.
  - **Allocator:** a counting `#[global_allocator]` with thread-local counters. It counts allocations, zeroed allocations and reallocations, and the bytes of each; the counter and its guard allocate nothing.
  - **What is counted:** only the dispatch of one event, with an empty policy list. Setup, draining and assertions stay outside the count. State is reset between samples. Outside the count, assert that the intended path ran (the frame was delivered, or the grab exists).
  - **Fixture:** identical on both revisions. A 5-deep window chain under root, and 3 clients, built through requests.
  - **Scenarios:**
    - an ungrabbed press with two XI2 master selectors on the same window (both receive it, so each recipient's re-resolution runs) and one core subscriber on an ancestor;
    - a press reaching a core subscriber only;
    - a focused key press with an empty-selection walk;
    - a focused key press with XI2 and core selectors;
    - an ungrabbed slave button press with an XI1 selection only at the root (the slave-press prepass);
    - slave motion with an XI1 selection only at the root (the unrestricted XI1 walk);
    - an XI1 press under an XI1 device grab with owner-events;
    - a grabbed master owner-events motion where the owner hits in XI2 at the first window and a core selector sits on that same window;
    - the same as a slave grab, with an XI1 selector on that same window;
    - a smooth-scroll update from a physical slave with no grab (the p22 shape).
  - Each scenario asserts, outside the count, the recipient, protocol and device, and window that show the intended route ran.
  - **Output:** a per-scenario table of calls and bytes for base and HEAD, in `sdd-p4/alloc-baseline.md`.

### Task 1: pointer walks allocate as the base does with no policy

**Files:**
- `crates/yserver-core/src/core_loop/pointer_fanout.rs`:
  - `xi2_route_window_for_source` (~3984) and its callers, including the per-recipient re-resolution (~2629);
  - the core-walk caller (~1904);
  - `xi2_form_targets_for_source`.
- `crates/yserver-core/src/core_loop/fanout.rs`: the `CoreWalk` branch of the propagation walk (~225–260).
- `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs`: `owner_events_route` (~448–560), and its scroll caller (~202).

Sites known so far: the plan review names these. The implementer also compares every pointer-path function the series changed against `ef3bc7ac` and lists any other per-window, per-client or per-form allocation in the report.

- [ ] **Step 1:** Run Task 0's harness at HEAD on the pointer scenarios and record the per-site account (base, HEAD, reason) in the report.
- [ ] **Step 1b: XI1 batch.** `xi1_batch` returns stack storage: one description, or the ordered motion-and-valuator pair. The slave-press prepass builds no batch before it knows a selector exists. This is in Task 1 because the pointer scenarios (wheel, press) run the prepass; Task 2 only uses it.
- [ ] **Step 2: Route window.** With an empty policy list, the route-window lookup uses the selection-only predicate. With a policy, the all-selectors scan stays.
- [ ] **Step 3: Core walk.** The core walk no longer builds a second subscriber vector; the subscribers are filtered in place. The shadowed-subscriber rule and the order of the remaining checks are kept.
- [ ] **Step 4: Owner-events.**
  - Owner-events no longer collects a leg's selectors, or builds its descriptions, before they are needed.
  - With no policy, an owner hit in a higher leg returns before lower legs are built, as at the base.
  - With a policy, the two phases (owner in XI2, XI1, core order; then every foreign selector in protocol order) are kept.
- [ ] **Step 5: Verify.**
  - Run the harness: branch ≤ base for each pointer scenario, and the per-site account shows no new per-window, per-client or per-form allocation.
  - The row tables pass unchanged. Replay every probe (`t1`); add one probe per changed site (for example, the shortcut taken while a policy is installed), each caught.
  - Run the gate.
  - Commit `perf(access): no-policy pointer walks allocate as before`, with the harness table in the body.

### Task 2: keyboard walk and XI1 router allocate as the base does with no policy

**Files:**
- `crates/yserver-core/src/core_loop/key_fanout.rs`:
  - `client_key_plan` (~744);
  - `key_xi2_forms` (~1124);
  - the per-window `KeyCopies` collection (~829);
  - the grabbed foreign-client checks (~1081);
  - the focus-replay call (~698).
- `crates/yserver-core/src/core_loop/pointer_fanout/xi1.rs`:
  - `xi1_route_windows` (~309) and `xi1_allowed_selectors` (~352);
  - the selection caller (~239), including the unrestricted router that always passes a memo;
  - the XI1 owner-events walk (~389);
  - the fresh grab-window check (~422);
  - the slave-press prepass (~468).
- `xi1_batch` (`owner_events.rs` ~415) is already stack-backed by Task 1; Task 2 uses it.

- [ ] **Step 1:** Run the harness at HEAD on the keyboard and XI1 scenarios, and record the per-site account in the report.
- [ ] **Step 2: Keyboard.**
  - The keyboard forms (at most two) and their plan slots live on the stack. They are computed once per event and threaded through both walks and the focus-replay call.
  - With an empty policy list, the walk's stop test at each window uses the existing per-client selection predicate, with no per-window collection; per-form recipients are materialized only at delivery, as at the base.
  - With a policy installed, the walk keeps its single client-major pass at every visited window, including a window passed over after a denial (k1: A denied on CHILD, B delivered on FOCUS).
- [ ] **Step 3: XI1.**
  - The XI1 window walk is lazy, with the same stop rules (`Walk`, `WalkUpTo` inclusive, `WindowOnly`, `Drop`).
  - With an empty policy list, or at a window with no selectors, no batch or selector copy is built.
  - The no-copy and owner-first rules are kept.
- [ ] **Step 4: Verify.**
  - Run the harness, as in Task 1.
  - The row tables pass unchanged. Replay every probe (`t2`), and add one probe per changed site, each caught.
  - Run the gate.
  - Commit `perf(access): no-policy keyboard and XI1 walks allocate as before`.

### Task 3: compact the input tests

**Files:**
- `crates/yserver-core/src/core_loop/process_request/tests/access_input_support.rs` (1871 lines);
- `access_key_input.rs` (931);
- `access_pointer_input.rs` (2569);
- `access_replay_input.rs` (1079);
- `sdd-p3/probes.py`, for catchers and anchors only.

Target: a stretch goal of about half (~3200 lines across the four files, down from 6450). The mapped cases and the probe gate decide what is safe; the target does not. The report states the final counts and what blocked further cuts.

- [ ] **Step 1: Inventory.**
  - In the report, list every row and checkpoint (113 named entries, 14 of them checkpoints) with the decision it pins and its probes.
  - Merge candidates: rows pinning the same decision with different setups.
  - Checkpoints merge only where the fixture and event prefix match and the same facts are asserted at the same boundary. For example, p14's press checkpoint stays separate from its replay row, which also drives the runner's swapped-call self-test.
- [ ] **Step 2: Runner.** Reuse the runner's existing records:
  - one per-step byte capture feeds the frame splitter, byte parity and step-aware checks, instead of concatenated plus per-step copies;
  - one hook representation, instead of two.

  Keep every comparison listed in the Global Constraints.
- [ ] **Step 3: Tables.**
  - Share repeated setups. For example, the pointer and replay files share the physical-pointer fixture, keeping the replay fixture's device-ID assertion.
  - Share repeated outcome fragments.
  - Derive denied outcomes only under the Global Constraints' derivation rule.
  - Merge duplicate cases.
- [ ] **Step 4: Verify.**
  - Replay every probe (`t3`): all compile, and each is caught by its named catcher; catchers are re-pointed where rows merged.
  - Run the gate.
  - Report the line counts per file.
  - Commit `test(access): compact the input row tables`.
