# Access control PR 4c part 2, plan 2b: input tests in the reviewed shape

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Bring the key and pointer Receive tests of plans 1 and 2 to the shape the maintainer asked for in #389 (round 2), keeping what they prove, before plan 3 adds replay/thaw tests on top.

**Architecture:** No production change. Each input test file becomes one `ROWS` table run by one test, plus focused tests only where a scenario needs checkpoints a row cannot state. One input runner drives an ordered list of steps (events and client requests) under the installed policy, so the multi-step harnesses of p14, p15 and p28 fold into it and plan 3 can reuse it for replay and thaw. Coverage is measured by mutation: every named production mutation is replayed before and after, and must still be caught by the same row or test.

**Tech Stack:** Rust, yserver-core tests (`core_loop/process_request/tests/`).

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` §"Input delivery under denial" (l.353–527). The maintainer's test-shape request, #389 review round 2: prove the shared fanout's denial behaviour once; per site a table row; focused tests only where the caller has its own logic around the check; do not repeat wire bytes other tests pin; assert only the fields a site sets, dynamic values from the fixture. The accepted result is `access_xkb_notify.rs` / `access_xi_notify.rs`: one `ROWS` table per file, one runner.

**Why a separate input runner** (not `access_notify_support::check_row`): these tests check routing (who receives, at which window, which grab and freeze state follows), driven through `pointer_event_fanout_to_state` / `key_event_fanout_to_state` and grab requests, not one site's description. The notify runner stays as it is; the input runner reuses its fixture and frame helpers.

**Baseline (at `44f7dfb3`):** `access_pointer_input.rs` 2640 lines (41 tests, 51 rows), `access_key_input.rs` 1243 (31 tests), `access_input_support.rs` 1166. Row literals 1761 lines, setups ~520, probe comments ~390.

## Global Constraints

- No production change: `git diff 44f7dfb3 -- ':!crates/yserver-core/src/core_loop/process_request/tests' ':!docs'` stays empty. `access_notify_support.rs` gets additions only, if any.
- Plan 1/2 test names (p1–p28 incl. p4b, p4c, p5b, p5c, p20b, i1a, i1b, k1–k17) live on as row names (or focused-test names); a failing row's panic message names it. Rows removed as duplicates are listed in the commit message with the row that covers them.
- The runner asserts, for every row: the Receive trace (client, subject window, ordered description batch) in the row's stated order (total, per client, or multiset — p6 keeps Core before XI2); which frames each client gets (kind, device, event window), and for frames the denial moves, the decoded event window, child, event x/y and device; the denied run's grab and freeze state, freeze keyed by device (plan 3 needs every device); allow-all equal to no policy in bytes and grab state (pins the plan 2 memo under an allow-all policy; no row lines).
- The denied expectation is a full outcome compared exactly, per client and in order. It is never derived from the actual allow-all run, with one exception, grab facts below. Grab facts: `grab: None` in a denied outcome means "as the scenario's stated allow grab"; scenarios whose point is grab ownership or freeze (p6, p14–p20, p26, p28, the key grab rows) state their allow grab explicitly; a scenario that states none compares the denied facts with the actual allow-all run's facts, as today.
- Checkpoints: a multi-step test's intermediate assertions (calls after the press, none after the follow-up motion, the freeze right after the press, the queued events) become their own `Scenario`s whose `steps` are the prefix, each with its own stated allow outcome; rows are named `<test>@<step>` (e.g. `p14_slave@press`). The state facts include each device's freeze state and its queued events (`sync_pending` shape), so plan 3's replay/thaw checkpoints are rows too.
- The runner also keeps today's `(core_focus, keys_down)` check: allow-all equal to no policy, and denied equal to allow-all.
- No literal frame encoders (`literal_moved` and its per-kind patches go). An exception needs a baseline probe that only those bytes catch, named in the code.
- No `rustfmt::skip`, no macro DSL for rows.
- Size budget, counting all four support/test files' change against baseline: rows ≤ 1500, setups ≤ 450, focused tests ≤ 350, harness ≤ 950; total about 3700 (from 5049). Overage is reported with its cause: a probe that forces it (named), or the row format (with the per-row line count). Never compress rows (DSL-like packing, one-letter names, dropped comments naming probes) to meet the number.
- Commits signed (`-S`), blank line before trailers `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By: Claude <model> 5.5`; no URLs. Gate per task: `cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p yserver-core --lib`.

## Review Focus

1. A row shorter because it lost the denied frames, the moved-frame fields or the grab/freeze state.
2. A probe caught at baseline only by the allow-all-vs-no-policy comparison, or only by a full-frame literal, now uncaught.
3. A probe "caught" by a compile error or by a notify test (crossing/XI/XKB) instead of the input row that should catch it.
4. The no-policy run asserting "no calls" without a recorder (proves nothing; drop that assertion or record).

---

### Task 1: probe baseline, the runner, and the key table

**Files:**
- Create (outside the repo): `/data/Projects/claude-scratch/access-control/pr4c-input/sdd-p2b/probes.md` and one replay script (reuse `sdd-p1/mutate*.py` and `sdd-p2/*mut*.py`)
- Modify: `crates/yserver-core/src/core_loop/process_request/tests/access_input_support.rs`, `access_key_input.rs`

**Interfaces (produces):**
```rust
pub(super) enum Step { Event(Drive), Request(fn(&mut NotifyFixture)) }
pub(super) struct Outcome {
    pub(super) frames: &'static [Frame],   // (client, Kind, event window)
    pub(super) moved: &'static [Moved],    // decoded event window, child, event x/y, device of frames the denial moves
    pub(super) calls: &'static [Call],     // (client, CallKind/batch, subject window)
    pub(super) grab: Option<&'static [Grab]>, // grab, freeze and queued-event facts keyed by device; None in `denied` = as the stated allow grab, or, if the scenario states none, as the actual allow-all facts
}
pub(super) struct Scenario { pub(super) setup: fn(&mut NotifyFixture), pub(super) steps: &'static [Step], pub(super) allow: Outcome, pub(super) order: CallOrder }
pub(super) struct InputRow { pub(super) name: &'static str, pub(super) scenario: &'static Scenario, pub(super) deny: &'static [Call], pub(super) denied: Outcome }
pub(super) fn check_rows(rows: &[InputRow]); // runs every row, collects failures, panics once listing each failing row name and its message
```
Names may differ if they avoid clashing with `access_notify_support`'s `Row`/`check_row`; shapes may gain a field only with a reason in the report. Defaults through a const base and `..BASE`.

- [ ] **Step 1: probes.** Collect every named production mutation (test comments in the three files; sdd-p1/sdd-p2 reports and scripts) into `probes.md`: id, file, the exact original text (asserted to occur once), its replacement, the row/test expected to catch it. Replay each at `44f7dfb3` one at a time with `cargo test -p yserver-core --lib -- access_key_input access_pointer_input`; record compiled yes/no (a probe that does not compile is invalid, not caught), caught/uncaught, and the catching test/row name taken from the failure output. Restore from a saved copy and `cmp`. Prose-only mutations get an executable edit or are marked "not replayable" with the reason. No commit.
- [ ] **Step 2: runner.** Implement the interfaces above in `access_input_support.rs`; moved frames by decoded fields; drop `literal_moved`; reuse `access_notify_support` helpers (`split_frames`, `enc/dec`, fixture) instead of local copies.
- [ ] **Step 3: key table.** `access_key_input.rs` = setups + one `ROWS` + `#[test] fn key_rows() { check_rows(ROWS) }` + focused tests only where needed. `K4_ALLOWED`-style rows that repeat another row's runs with identical expectations are dropped (named in the commit message).
- [ ] **Step 4:** replay the key probes; each caught by the same row name as at baseline. Gate. Commit `test(access): input rows runner and key table`.

### Task 2: pointer table

**Files:** Modify `access_pointer_input.rs` (and input-only helpers in `access_input_support.rs`).

**Interfaces (consumes):** Task 1's runner.

- [ ] **Step 1:** Port p1–p28 to `ROWS`; p14, p15 and p28 become step lists (press, follow-up motion, `AllowDeviceEvents`, thaw…) on the shared runner, with every intermediate assertion they make today carried over as a checkpoint scenario (`<test>@<step>`); `Activation`, `activate_denied`, `follow_with_motion`, `Replay`, `replay_p28` and the inline second run in p15 go. Drop `P4_ALLOWED`/`P5_ALLOWED` (named in the commit message).
- [ ] **Step 2:** replay every probe (key and pointer); each caught by the same row/test as at baseline (`probes.md` maps each baseline catcher to the row or `@step` rows that catch it now). Record before/after and the per-component line counts in `probes.md` and the report.
- [ ] **Step 3:** Gate, plus `cargo test --workspace --features xdmcp`. Commit `test(access): pointer table`.
