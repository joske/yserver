# Access control PR 4c part 2, plan 4: #396 review (no-policy cost, test size)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Answer the maintainer's review of #396.
- With no policy installed, the input path allocates no more than it did at the base.
- The four input test files shrink to about half, keeping every distinct case.

**Architecture:** Two independent tasks.

Task 1 changes production at three sites, without changing any decision:
- the keyboard focus walk;
- the XI1 selection walk;
- the owner-events walk.

At each site, the no-policy path does only the work the base did, and policy-only work (event batches, descriptions, per-window copies) happens only when a memo exists.

Task 2 is test-only. It compacts `access_input_support.rs`, `access_key_input.rs`, `access_pointer_input.rs` and `access_replay_input.rs`.

**Tech Stack:** Rust, yserver-core (`crates/yserver-core/src/core_loop/`).

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Input delivery under denial" (l.353–527). With no policy, bytes and state must equal today's (l.357–359).

**Review being answered:** joske on #396, 2026-12-03, items 1 and 2. Items 3 (PR description) and 4 (spec l.481–483 already states the crossing shadow) need no code.

## Global Constraints

**Behaviour must not change:**
- With no policy, and with allow-all, every row's bytes, order, grab, freeze and queue state stay as they are.
- The existing row tables are the oracle for Task 1. They must pass unchanged in Task 1, and Task 1 may not edit a test.
- Receive is asked for the same copies, in the same order, with the same subject and batch as before. Task 1 changes when work happens, never what is decided.

**Allocations:**
- "No policy" means `state` has no access policy installed: the memo is `None`, or the policy list is empty.
- On that path, a site may not allocate per window or per client where the base did not.
  - The base is `ef3bc7ac` (`git show ef3bc7ac:<path>`).
  - Per-event work that the base also did may stay.

**Reuse first:**
- Use existing types and helpers. No new crate dependency (no `smallvec`/`arrayvec`); stack arrays or iterators are enough.
- No new `YSERVER_*` env vars.

**Tests (Task 2):**
- Every distinct routing, grab and replay case keeps a row or a checkpoint.
- Every existing probe still compiles and is caught. Probes are in `/data/Projects/claude-scratch/access-control/pr4c-input/sdd-p3/probes.py`, replayed by `sdd-p3/replay.py`.
  - A probe whose catcher row was merged is re-pointed to the surviving row.
  - No probe is dropped.
- Shared outcome fragments are allowed: named consts, or a helper that builds a denied outcome from an allowed one.
  - Each row must still state, or visibly derive, its frames, calls and grab facts.
  - A derived denied outcome must name which copy the denial drops.
- No macro DSL, no `rustfmt::skip`, no literal frame encoders.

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

1. A lazy path that changes Receive order: for example, the keyboard forms computed once but read in a different order, or XI1 selectors filtered before the no-copy rule.
2. An early return in the XI1 walk that skips a window whose selectors stop the walk without a copy (`xi1_gets_no_copy`).
3. The owner-events walk's known-only XI2 leg (`xi2_known_only`), and the core leg's `core_checked` rule, still behaving the same when descriptions are built lazily.
4. A compacted row that lost the frame or grab fact its mutation changes. The probe replay must still show every probe caught by a named row.
5. A runner shortcut that compares less than before: bytes per client, per-step replies, hooks, grab, freeze and queue facts.

---

### Task 1: no-policy input path does the base's work only

**Files:**
- `crates/yserver-core/src/core_loop/key_fanout.rs`: `client_key_plan` (~744), `key_xi2_forms` (~1124), and its callers (~769, ~861, ~1831).
- `crates/yserver-core/src/core_loop/pointer_fanout/xi1.rs`:
  - `xi1_route_windows` (~309);
  - `xi1_allowed_selectors` (~352);
  - their callers in the XI1 route and the bounded fan.
- `crates/yserver-core/src/core_loop/pointer_fanout/owner_events.rs`: `owner_events_route` (~448–540).

**Interfaces:** none change outside these modules. Signatures of private helpers may change. For example, `client_key_plan` takes the forms as `&[(u16, u16)]`, and `xi1_route_windows` may become an iterator or a walk with a visitor.

- [ ] **Step 1: Measure the base.** The controller measures this before dispatch, in a scratch copy that is never committed.
  - Use a counting `#[global_allocator]`, thread-local counters, and a single test thread.
  - Count allocations per event, with no policy, for three scenarios run through the row fixtures, at the base and at the branch head:
    - a focused key press over a 5-deep window chain with 3 connected clients;
    - an XI1 device press over the same chain with selectors only at the root;
    - a grabbed owner-events motion over the chain.
  - Record the numbers in the brief.
  - Step 4's pass criterion: branch ≤ base, for each scenario.
- [ ] **Step 2: Keyboard.**
  - Compute `key_xi2_forms` once per event, in the function that runs the focus walk.
  - Pass the slice to `client_key_plan` and to the grabbed-walk call that uses it.
  - The forms' order and content must be unchanged.
- [ ] **Step 3: XI1.**
  - `xi1_route_windows` no longer builds a `Vec` for the walk. The walk visits windows in the same order with the same stop rules (`Walk`, `WalkUpTo`, `WindowOnly`, `Drop`).
  - `xi1_allowed_selectors`:
    - with no memo, returns before building the batch;
    - at a window with no selectors, returns before building anything;
    - otherwise keeps the no-copy rule ahead of the Receive call.
- [ ] **Step 4: Owner-events.**
  - The per-ancestor legs live on the stack.
  - A leg's description batch is built only when `receive` is `Some`.
  - The order (XI2, XI1, core), `known_only` and `core_checked` stay as they are.
- [ ] **Step 5: Verify.**
  - The row tables pass unchanged: `cargo test -p yserver-core --lib -- access_key_input access_pointer_input access_replay_input`.
  - Every probe is replayed. A probe whose anchor text moved is updated to the same mutation at its new place, and stays caught.
  - The controller reruns Step 1's measurement, and the numbers go in the commit body.
  - Commit `perf(access): no-policy input walks allocate as before`.

### Task 2: compact the input tests

**Files:**
- `crates/yserver-core/src/core_loop/process_request/tests/access_input_support.rs` (1871 lines);
- `access_key_input.rs` (931);
- `access_pointer_input.rs` (2569);
- `access_replay_input.rs` (1079);
- `sdd-p3/probes.py`, only to re-point catchers.

Target: at most ~3200 lines in total across the four files, down from 6450. Aim for the runner well under 1000.

- [ ] **Step 1: Inventory.** In the report, list every row and checkpoint with its case (what routing, grab or replay decision it pins) and its probes. Rows that pin the same decision with different setups are merge candidates.
- [ ] **Step 2: Runner.**
  - Remove machinery no row needs.
  - Fold duplicate comparison paths into one.
  - Keep every check named in the Global Constraints.
- [ ] **Step 3: Tables.**
  - Share repeated setups and outcome fragments.
  - Merge duplicate cases, keeping each case's strongest row.
  - Denied outcomes may be derived from the allowed one by naming the dropped copies.
- [ ] **Step 4: Verify.**
  - Every probe is replayed; all compile, all are caught, and catchers are re-pointed where rows merged.
  - Then run the gate.
  - Report the line counts per file.
  - Commit `test(access): compact the input row tables`.
