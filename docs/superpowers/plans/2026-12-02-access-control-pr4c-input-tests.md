# Access control PR 4c part 2, plan 2b: input tests in the reviewed shape

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Bring the key and pointer Receive tests of plans 1 and 2 to the shape the maintainer asked for in #389 (round 2), keeping what they prove, before plan 3 adds replay/thaw tests on top.

**Architecture:** No production change. The input tests keep one runner, rewritten so a scenario is a setup plus a few short rows, and the harness reuses `access_notify_support.rs` instead of duplicating it. Coverage is measured by mutation, not test count: every production mutation the current tests name is replayed before and after, one at a time, and must still be caught.

**Tech Stack:** Rust, yserver-core tests (`core_loop/process_request/tests/`).

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Input delivery under denial" (l.353–527). The maintainer's test-shape request, #389 review round 2: prove the shared fanout's denial behaviour once; per site a table row (client, request, subject, descriptions); focused tests only where the caller has its own logic around the check; do not repeat wire bytes other tests pin; assert only the fields a site sets, with dynamic values from the fixture.

**Baseline (at `44f7dfb3`):** `access_pointer_input.rs` 2640 lines (41 tests, 51 rows), `access_key_input.rs` 1243 (31 tests), `access_input_support.rs` 1166. Row literals are 1761 of those lines, setups 552.

## Global Constraints

- No production change. `git diff 44f7dfb3 -- ':!crates/yserver-core/src/core_loop/process_request/tests' ':!docs'` stays empty.
- Every test named in plans 1 and 2 keeps its name (p1–p28 incl. p4b, p4c, p5b, p5c, p20b, i1a, i1b, k1–k17 and the rewritten `access_crossing_notify` tests), so plan reviews and the PR body still point at something.
- Coverage by mutation: each production mutation named in a test comment of the three files (and in the task reports under `/data/Projects/claude-scratch/access-control/pr4c-input/sdd-p1/` and `sdd-p2/`) is caught by the same test before and after migration. A probe that the old tests did not catch is listed, not fixed here.
- What the runner still asserts for every row: the Receive trace (client, subject window, ordered description batch), per call order as the row states; for each client which frames arrive (kind, device, event window; child and event coordinates only for frames the denial moves); the grab/freeze state of the denied run; allow-all equal to no policy in bytes and grab state. That last comparison costs no row lines and pins the plan 2 memo under an allow-all policy, so it stays.
- No literal frame encoders in the input tests except where a frame's content is the point (moved frames: child and coordinates); dynamic values (atoms, sequence) from the fixture.
- One shared helper per job: no second copy of `split_frames`, `enc16/dec16`, request senders, or a second `Row`/`check_row` pair with the same purpose. Helpers live in `access_notify_support.rs` (shared) or `access_input_support.rs` (input-only).
- Target size: the three files together at or below 2500 lines. If a test can only be shortened by dropping an assertion that catches a probe, keep it and report the number.
- Commits signed (`-S`), blank line before trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude <model> 5.5`; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p yserver-core --lib`.

## Review Focus

1. A row that becomes shorter by losing the denied run's frames or grab state (a weaker test with the same name).
2. A probe caught before only by the allow-all-vs-no-policy comparison, now silently uncaught.
3. Per-client call order turned into a multiset where a test relied on order (p6: Core before XI2).
4. Shared-helper merge changing `access_crossing_notify`/`access_xi_notify`/`access_xkb_notify` assertions.

---

### Task 1: mutation baseline and the compact runner

**Files:**
- Create: `/data/Projects/claude-scratch/access-control/pr4c-input/sdd-p2b/probes.md` (outside the repo)
- Modify: `crates/yserver-core/src/core_loop/process_request/tests/access_input_support.rs`, `access_notify_support.rs`

**Interfaces:**
- Produces: the probe list and its baseline (probe → catching test(s) at `44f7dfb3`); a scenario/row form where a row states only what differs between its allow-all and denied runs (deny list, denied frames, denied calls, denied grab when it differs) and the allow-all expectation is stated once per scenario; the runner keeps the checks listed in Global Constraints.

- [ ] **Step 1:** Collect every named production mutation (test comments in the three files, sdd-p1/sdd-p2 reports and mutate scripts) into `probes.md` as: id, file:line, the edit, the test(s) expected to catch it. Replay each at `44f7dfb3` one at a time (`cargo test -p yserver-core --lib access_`), record caught/uncaught and by which test, restore by re-applying the exact original text and `cmp` against a saved copy. Commit nothing for this step.
- [ ] **Step 2:** Rewrite the runner and row types into the compact form; remove helpers duplicated with `access_notify_support.rs` (or move shared ones there). Port `access_key_input.rs` onto it (31 tests).
- [ ] **Step 3:** Replay the probes that `access_key_input.rs` catches; each must still be caught by the same test. Gate. Commit `test(access): compact input runner and key scenarios`.

### Task 2: pointer scenarios

**Files:**
- Modify: `crates/yserver-core/src/core_loop/process_request/tests/access_pointer_input.rs` (and `access_input_support.rs` only for input-only helpers it needs)

**Interfaces:**
- Consumes: the runner and row form from Task 1.

- [ ] **Step 1:** Port p1–p28 (with every row and variant) to the compact form. Drop rows that repeat another row's runs with identical expectations (plan 2 ledger: `P4_ALLOWED`, `P5_ALLOWED`); fold scenarios sharing a setup into one test only when the test name list above is kept.
- [ ] **Step 2:** Replay every probe; each is caught by the same test as at baseline. Record before/after in `probes.md` and the line counts of the three files.
- [ ] **Step 3:** Gate, plus `cargo test --workspace --features xdmcp`. Commit `test(access): compact pointer scenarios`.
