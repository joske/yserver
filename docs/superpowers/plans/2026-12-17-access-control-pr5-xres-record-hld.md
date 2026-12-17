# Access control PR 5, plan 3b: X-Resource, RECORD, HLD access-control section

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- X-Resource asks the client hook `READ` for each client it reports on, at XLibre's five sites.
- RECORD asks the client hook `READ` for each client a context records: explicit specifiers, `CurrentClients`/`AllClients` expansion, and `FutureClients` at admission.
- The HLD gains an "Access control" section with the rule that new extensions, requests and event paths are designed together with their access sites. The security warning moves into that section, reworded, and is not deleted.
- After this plan every site of the spec is covered: the access layer is complete. The first denying policy is SECURITY (PR 6).

**Architecture:**
- **No new hook.** Every site calls the existing `ServerState::check_client` (plan 3a) with `AccessMode::READ`. With no policy, `check_client` returns `Allow` before any work, and the replies, their order and the error precedence stay as they are today.
- **X-Resource** (`core_loop/process_request/misc.rs`, `handle_x_resource_request`):
  - list requests leave denied clients out;
  - singleton requests return the policy's error after today's range lookup.
- **RECORD** (`core_loop/record.rs`):
  - explicit specifiers are checked in `check_client_specs`, before any context change;
  - the `CurrentClients`/`AllClients` expansion in `canonicalize` skips denied clients;
  - each `Rcap` remembers who registered its `FutureClients`, and `client_started` asks that client before adding the new one.

**Tech Stack:** Rust, `yserver-core`. Tests go in `core_loop/process_request/tests/`.

**Spec:** `docs/superpowers/specs/2026-10-30-access-control-layer-design.md`:
- **X-Resource** and **RECORD** paragraphs after **Client.** (l.964–979);
- the deferred-work paragraph on `FutureClients` (l.568–572);
- the denial table row "A check per returned entry, such as `XResQueryClients`" (l.319);
- the no-policy paragraph (l.991–999).

**Other references:**
- **Plan 3a** (format, harness, `check_client`): `docs/superpowers/plans/2026-12-16-access-control-pr5-client-server.md`.
- **Survey:** `/home/ariel_santangelo/Projects/claude-scratch/access-control/pr5/survey.md` §"Plan 3", rows XRes and RECORD (l.188–191).
- **HLD decision (user, 2026-12-14):**
  - **5c (this plan):** a new HLD section, "Access control", plus the design-with-hooks rule. The warning at `docs/high-level-design.md:267` moves into the section, reworded, and is not deleted.
  - **PR 6:** removes the warning, describes the policy, and updates `README.md` and the man page.

**Base:** branch `feat/access-control-pr5-3b` on `96181e681` (head of #420, not yet merged). Rebase onto master once #420 merges.

## Global Constraints

- **Plan 1a/1b/2/3a constraints hold unchanged:**
  - no-policy parity for every access addition;
  - a denial returns the policy's `DenyError` with the request's opcodes, except where the spec's denial table says the entry is left out;
  - cite Xorg 21.1.24, or XLibre where Xorg has no site; yserver rules are named as such and never attributed to Xorg;
  - reuse first;
  - commits are signed and carry `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Implemented-By:`;
  - no new `YSERVER_*` env vars.
- **Per-task gate:**
  - `cargo +nightly fmt --all`;
  - `cargo build --bin yserver` alone;
  - `cargo clippy --all-targets -- -D warnings`;
  - `cargo test -p yserver-core --lib` (lavapipe env);
  - `tools/check-layout.sh`.
- **Last task's full gate:**
  - workspace tests with `--features xdmcp`;
  - lavapipe `-- --ignored`;
  - `render_acceptance -- --ignored`;
  - workspace clippy with `xdmcp`;
  - FreeBSD clippy;
  - `just man`.
- **Test-size rule:**
  - each decision gets one check in its task's table;
  - test lines (including test-only harness edits) ≤ 3× the task's production lines;
  - a reviewer adds a check only by naming a mutation that no current check catches.
- **Mode and opcodes:**
  - every new site asks `AccessMode::READ`;
  - X-Resource major is `X_RESOURCE_MAJOR_OPCODE` (149) and RECORD major is `RECORD_MAJOR_OPCODE` (154), with the request's minor;
  - the `FutureClients` admission check passes `None` as the request.
- **Self is asked.** The client hook covers "a client, including itself" (`access.rs:372`). The requester's own entry is checked like any other, as XLibre does.
- **Hot path.** Admission (`client_started`) adds no hook call and no allocation when no policy is installed. Branch on `state.policies_installed()` before collecting anything.

## Review Focus

1. **A denied client named twice.** `QueryClientIds` with an explicit specifier and a wildcard that both select a denied client: the client is left out once, the others keep their merged masks, and each client is asked once.
2. **The `FutureClients` registrar is not the context owner.** Client 2 registers `FutureClients` on client 1's context. Admission must ask client 2, not the owner. If client 2 disconnects while client 1's context survives, then with a policy the next client is not added; with no policy it is added (Xorg).
3. **`AllClients` under a denial.** The expansion leaves the denied client out but keeps `FutureClients` at the end. The context is created and the request succeeds.
4. **Unregister is not checked.** `UnregisterClients` naming a client that a policy denies still removes it and asks no client hook (spec: "keep their existing checks").
5. **A denied explicit spec leaves nothing behind.** A denied `RegisterClients` changes neither membership nor ranges, and a denied `CreateContext` creates no context.

Each line is a row in the task that owns it: 1 in Task 1, 3–5 in Task 2, 2 in Task 3.

---

### Task 1: X-Resource client checks

**Files:**
- Modify `core_loop/process_request/misc.rs`, `handle_x_resource_request` (`:36`).
- Create `core_loop/process_request/tests/access_xres.rs` (register it in `tests/mod.rs`).

**Interfaces:**
- Consumes `ServerState::check_client(&self, client: ClientId, target: ClientId, mode: AccessMode, request: Option<RequestOpcodes>) -> Decision` (plan 3a, `server.rs:1913`).
- Consumes `RecordingExtensionPolicy::custom` and `ExtensionHook::Client` (`tests/extensions.rs`).
- Produces nothing for later tasks.

**Sites** (XLibre `Xext/xres/xres.c`). Each site asks `READ` with request `(149, minor)`.

| Minor | Request | XLibre | Site | On deny |
|---|---|---|---|---|
| 1 | `QueryClients` | `:192` | per live client, in today's id order | entry left out, reply succeeds |
| 2 | `QueryClientResources` | `:242` | after `target_client_for_xid` resolves (an absent range keeps `BadValue(xid)` with no call) | policy error; XLibre's forced `BadValue(xid)` is not copied (spec) |
| 3 | `QueryClientPixmapBytes` | `:300` | same as minor 2 | same as minor 2 |
| 4 | `QueryClientIds` | `:431,442` | once per client in `merged`, before its identities are pushed | the client is left out, even if a specifier names it |

- **The lookup stays as it is today.** It resolves by live id range, including unoccupied ids (spec l.965), so an in-range id with no resource still asks the owner of that range.
- **`QueryClientIds` asks each client once, after the merge.** XLibre asks per specifier, before deduplication, so the number of hook calls can differ. That count is a yserver ruling. The reply is the same, because a denial removes the client whatever its mask.
- **No check** on `QueryVersion` (0) or `QueryResourceBytes` (5). Neither has a callback in XLibre, and minor 5 is an empty-reply stub (`misc.rs:210`).

| Decision | The one check | Mutation it must catch |
|---|---|---|
| `QueryClients` filter | Clients 1 (requester), 2 and 3; the policy denies `Client` on 2. The reply lists the bases of 1 and 3 in that order. The calls are `Client(1→1)`, `(1→2)`, `(1→3)`, all `READ` with `(149, 1)`. With allow-all, the bytes equal no-policy. | aborting the list; asking the requester as the target; wrong mode; filtering before the sort |
| Singleton requests | For minors 2 and 3: (a) the base of 2 is denied → `assert_policy_error` with minor 2/3 and major 149, and the backend and resource tables are not read (no reply); (b) `base + 5` (unoccupied) asks `Client(1→2)`; (c) an id in no client's range gives `BadValue(xid)` with zero calls. With allow-all, the bytes equal no-policy. | check before the lookup; skipping instead of erroring; using resource occupancy |
| `QueryClientIds` | Specs `[base of 2, mask ClientXID]` plus `[0, mask 0]`, with 2 denied. The entries are those of 1 and 3 only, with the masks they had with no policy, and each of 1, 2 and 3 is asked exactly once. A second request naming only 2 returns an empty reply that succeeds. | a named denied client kept; one call per specifier; denial dropping other clients' masks |
| No-check minors | `QueryVersion` and `QueryResourceBytes` under a policy that denies `Client`: bytes equal no-policy, zero `Client` calls. | a blanket check at the top of the handler |

- [ ] **Step 1 (RED):** create `access_xres.rs` with the four rows. They fail with no `Client` calls recorded. Budget: production ≈ 25–35 lines; tests ≤ 3×.
- [ ] **Step 2:** implement the four sites in `misc.rs`. Emit the singleton denial with `emit_x11_error_with_minor(state, client_id, sequence, error.code, error.value, u16::from(minor), header.opcode)`, as the existing `BadValue` does.
- [ ] **Step 3:** GREEN, per-task gate. Commit `feat(access): client checks on X-Resource, as XLibre`.

### Task 2: RECORD explicit specifiers and Current/All expansion

**Files:**
- Modify `core_loop/record.rs`:
  - `check_client_specs` (`:330`);
  - `canonicalize` (`:369`);
  - `register_clients` (`:515`);
  - their callers in `handle_record_request` (`CREATE_CONTEXT | REGISTER_CLIENTS` and `UNREGISTER_CLIENTS`).
- Rows in `core_loop/process_request/tests/access_record.rs`, reusing its fixture: `create_context`, `register_body`, `unregister_body`, `get_context_report`, `assert_policy_error`, `install_deny_policy`.

**Interfaces:**
- Consumes `check_client` (plan 3a).
- Produces:
  - `check_client_specs(state, specs, recorder, client_id, request, ask_client: bool) -> Result<(), Error>`;
  - `canonicalize(state, specs, exclude, reader: Option<(ClientId, RequestOpcodes)>) -> Vec<u32>`;
  - `register_clients(state, context, element_header, specs, ranges, actor: ClientId, request: RequestOpcodes)`.
  - Task 3 extends `register_clients`.

Placement (spec l.969–974; this is a yserver rule, since Xorg's `record/record.c` has no client hook):
- **Explicit specifiers** (`check_client_specs`, when `ask_client`):
  - an exact client base: after it resolves, `check_client(client_id, owner, READ, Some(request))`;
  - an occupied real XID: the same call, after the existing `validate_arbitrary_resource_if_present` check;
  - a denial returns `(error.code, error.value)` and stops the loop, before any context is created or changed;
  - the recorder `BadMatch`, the unoccupied `BadValue` and the no-client `BadMatch` keep their order and ask nothing.
- **Current/All expansion** (`canonicalize`, when `reader` is `Some`): a base whose owner is denied `READ` is left out. `AllClients` still appends `FUTURE_CLIENTS`.
- **Callers:**
  - CreateContext and RegisterClients pass `ask_client = true` and `reader = Some((client_id, request))`;
  - UnregisterClients passes `false` / `None` (spec: "keep their existing checks").
- **Unchanged:** `GetContext`, the stream and the context `CREATE`/`USE` checks.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Exact base denied | `CreateContext` with `[CLIENT_TWO_BASE]` and 2 denied: the policy error with minor 1, no context exists (`state.record.contains(NEW_CONTEXT)` is false), calls `[Client(1→2, READ, (154,1))]`. `RegisterClients` with the same spec on an existing context: the policy error, and `get_context_report` is byte-equal before and after. | check after `register_clients`; wrong actor or mode; context created first |
| Real XID order | `RegisterClients` naming an occupied XID of client 2. With allow-all, the calls are `Resource(GET_ATTR)` then `Client(1→2, READ)`. If the resource is denied, the result is the resource error and there is no `Client` call. | client checked before the resource; client checked after a resource denial |
| No call | Unoccupied in-range XID → `BadValue` with zero `Client` calls. A spec naming the recorder (`RegisterClients` on an enabled context) → `BadMatch` with zero calls. | asking before the existing errors |
| Current/All filter | `CreateContext` with `[ALL_CLIENTS]` and 2 denied: success. `get_context_report` lists the bases of 1 and 3 and then `FUTURE_CLIENTS`. Calls are `Client(1→1)`, `(1→2)`, `(1→3)`. The same for `CURRENT_CLIENTS`, without `FUTURE_CLIENTS`. | aborting the request; dropping `FUTURE_CLIENTS`; filtering the explicit list |
| Unregister unchecked | A context holding 2, then `UnregisterClients [CLIENT_TWO_BASE]` under a policy that denies all `Client` calls: 2 is removed, zero `Client` calls. | `ask_client` or `reader` passed on Unregister |
| No-policy parity | The existing `record.rs` unit tests and the `access_record.rs` rows pass unchanged, except that rows that now see an allowed `Client` call add it to their expected calls (for example, `record_client_base_spec_is_not_asked`, `:640`, keeps its "no `Resource` call" assertion). | a no-policy change |

- [ ] **Step 1 (RED):** add the rows. Budget: production ≈ 30–45 lines; tests ≤ 3×.
- [ ] **Step 2:** implement.
- [ ] **Step 3:** GREEN, per-task gate. Commit `feat(access): client checks on RECORD client specifiers`.

### Task 3: RECORD FutureClients at admission

**Files:**
- Modify `core_loop/record.rs`:
  - `Rcap` (`:81`) gains `future_registrar: Option<ClientId>`;
  - `register_clients` sets it;
  - `client_started` (`:990`) asks before adding.
- Rows in `tests/access_record.rs`.

**Interfaces:**
- Consumes `register_clients(…, actor, request)` from Task 2.
- Produces `Rcap::future_registrar`. It is `Some(actor)` when the canonical list holds `FUTURE_CLIENTS`, and `None` otherwise. A later registration of `FutureClients` moves it to a new `Rcap` through the existing `delete_client`, so the latest registrar wins.

Placement (spec l.568–572 and l.974–979; yserver rule):
- **When it runs.** In `client_started`, before `rcap.clients.push(base)` and before the `ClientStarted` announcement. This is after the policy's `client_connected` (`run.rs:4443` precedes `client_started` at `:4491`), as the spec orders it.
- **With policies installed:**
  - registrar no longer in `state.clients` → the context does not take the client;
  - otherwise `check_client(registrar, new_client, READ, None)`, and a denial → the context does not take the client and writes no `ClientStarted`.
- **Admission is unchanged** either way: the new client stays connected.
- **No policy:** today's path, with no hook call and no new allocation (Global Constraints, Hot path). Collect the per-context decisions before taking `values_mut()` only when `state.policies_installed()`.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Registrar, not owner | Client 1 creates the context; client 2 registers `[FUTURE_CLIENTS]` on it; client 4 is admitted (`add_client` + `client_started`). Allow-all: calls `[Client(2→4, READ, None)]`, and `get_context_report` includes 4. Denying `Client` with actor 2: the report has no 4, the enabled context's stream has no `ClientStarted` for 4, and client 4 is still in `state.clients`. | owner asked; request opcodes passed; check after `push`; `ClientStarted` written on denial |
| Registrar gone | Same setup, then client 2 disconnects and client 4 is admitted. With an allow-all policy: 4 is not added, zero calls. With no policy: 4 is added (today's behavior, byte-equal `ClientStarted`). | the gone-registrar rule applied with no policy; the owner used instead |
| Latest registrar | Client 2 registers `FutureClients`, then client 1 registers it again; admission asks `Client(1→4)` only. | registrar kept from the first registration |

- [ ] **Step 1 (RED):** add the rows. Budget: production ≈ 25–40 lines; tests ≤ 3×.
- [ ] **Step 2:** implement.
- [ ] **Step 3:** GREEN, per-task gate. Commit `feat(access): FutureClients asks the registering client at admission`.

### Task 4: HLD access-control section, leftovers, full gate

**Files:**
- Modify `docs/high-level-design.md`:
  - a new `## Access control` section before `## What's not in this document`;
  - remove the "Security model" bullet from that list; its content moves into the new section.
- Modify the spec: the XKB length wording (plan 3a deferred minor).
- Modify `docs/status.md`: a plan 3b entry at the top. The entry also names `KillClient(AllTemporary)` if the plan 3a entry does not (plan 3a deferred minor).
- Modify `core_loop/process_request/xkb.rs` (Bell's redundant `body.len() >= 24`) and `tests/access_client_server.rs` (the `KillClient` callback's repeated `Client(DESTROY)` mode assertion): the two plan 3a code minors.

**The HLD section.** About one screen, prose with a short list. It cites the spec rather than copying it. It says:
- **What the layer is.**
  - One `AccessPolicy` trait (`crates/yserver-core/src/access.rs`) with nine checks: server, extension access, extension dispatch, resource, device, client, property, send, receive. Plus the lifecycle notifications: `client_connected`, `connection_gone`, `owner_gone`, `generation_ended`.
  - Modes are the `AccessMode` bits.
  - Policies are a list, and the first denial wins.
- **Where checks run.**
  - After an operand's own validation and before any effect.
  - `SERVER_OWNER` is never checked.
  - With no policy installed, nothing is computed and every reply, order and error is unchanged.
  - Deferred work (RECORD `FutureClients`, MIT-SCREEN-SAVER attributes) is checked for the client that installed it.
- **What a denial does.** Each site interprets `Deny`: a whole request returns the policy's error; a listed entry is left out; a delivery is skipped; an extension is reported absent. The spec's table "A denial is interpreted by its site" is the reference.
- **The rule (user decision 2026-12-14).** A new extension, request or event path is designed together with its access sites. Its spec lists, per check kind, the sites, modes, insertion points and denial outcomes, and its PR adds them with tests. A PR that adds handlers or event producers without access sites is a review question.
- **The reworded warning.**
  - The layer covers every site, but no policy denies yet. Until SECURITY (PR 6), a client can still read other clients' windows, observe global input and read the clipboard.
  - Selections and the clipboard are not mediated by the layer (spec non-goal). Their mediation is planned as its own design.

| Decision | The one check | Mutation it must catch |
|---|---|---|
| Warning moved, not deleted | `grep -n "clipboard" docs/high-level-design.md` finds the reworded sentence inside `## Access control`, and the "What's not in this document" list no longer has a Security bullet. | the warning deleted; the warning kept twice |
| Code minors | The existing XKB Bell and `KillClient` rows pass unchanged. | a behavior change hidden in a cleanup |

- [ ] **Step 1:** HLD section, spec wording, status entry, the two code minors.
- [ ] **Step 2:** per-task gate and the **full gate**. Commit `docs(hld): access-control section and the design-with-hooks rule` (code minors in a separate commit, `chore(access): plan 3a review leftovers`).
