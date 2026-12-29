# SECURITY S2a: the policy, its activation and request classification

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** yserver knows which clients are untrusted, shows them 14 extensions, and refuses every request the classification does not allow, while a session without untrusted clients keeps today's bytes and costs.

**Architecture:** `SecurityPolicy` implements `AccessPolicy` and is installed at startup, inactive until an untrusted client connects. The layer gains three small hooks: `is_active`, `core_dispatch` and `fail_with_status`. One data table classifies every request; the hooks only look it up.

**Tech Stack:** Rust, `yserver-core`, `yserver-protocol`.

**Spec:** `docs/superpowers/specs/2026-12-20-security-extension-design.md`: amendments 1, 2, 14 and 15, "Activation", "Trust", and rule 1. S2 is three plans in two PRs, S2a with S2b and then S2c: S2a (this one), S2b (objects, root, references across trust), S2c (invisibility and reply filters).

**Approved** by the user on 2026-12-29, with `GrabServer` succeeding without a grab and `SetCrtcConfig`'s length check for every client.

**Base:** master 38da81ea0; line numbers are to it. `PR/` = `crates/yserver-core/src/core_loop/process_request/`.

## Global Constraints

- Nothing can create an untrusted client in production until S6. Tests build one through its `Admission`.
- With no untrusted client connected, replies, errors and events are byte-identical to master, with two exceptions, both Xorg's behaviour: an over-long DRI3, MIT-SHM or VidMode request answers `BadLength` before the transport's error (Task 1), and a RANDR `SetCrtcConfig` too short for its fixed part answers `BadLength` (Task 3).
- Denials: core `BadAccess`, value 0; extensions `BadRequest`, value 0, with the request's minor. A denied request changes nothing and calls no backend.
- Default-deny: an opcode absent from the table is denied, unassigned minors and future extensions included.
- The table is data. No request-specific code in the hooks.
- Not in this plan: who may touch which object (S2b); filtered replies, the no-effect `SetCloseDownMode`, `GetScreenResources` answered as current, and the keyboard and pointer conditions (S2c); events and `SendEvent` (S3); grabs (S4). Their requests are classified Own here and stay as permissive as today.
- No `YSERVER_*` variables. Signed commits (`-S`) ending with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`; no session URL.
- Reuse first: `first_denial`, `NotifyFixture`, `RecordingExtensionPolicy`; no new fixture or parser.
- Test-size rule: one check per table row; tests at most 3x the task's production lines.
- Gate per task: `cargo +nightly fmt --all`; `cargo build --bin yserver`; `cargo clippy --all-targets -- -D warnings`; `cargo test -p yserver-core --lib`; `cargo test -p yserver-protocol --lib`; `tools/check-layout.sh`.

## Review Focus

- A trusted client connected beside an untrusted one: none of its requests may be refused by the table.
- An untrusted client that disconnects while its resources are still being freed: it stays untrusted until they are gone.
- BIG-REQUESTS `Enable` refused or malformed must still release the parked reader.
- A policy installed by a test that does not implement `is_active` keeps being asked (default `true`).
- An untrusted client over TCP asking for DRI3, MIT-SHM or VidMode must learn nothing from the error it gets.

---

### Task 1: the layer's hooks

**Files:**
- Modify: `crates/yserver-core/src/access.rs:322` (trait), `crates/yserver-core/src/server.rs:1769-1795`, `:1987-2020`
- Modify: `crates/yserver-core/src/core_loop/process_request.rs:348`, `:389`, `:445-461`
- Modify: `crates/yserver-protocol/src/x11/request_lengths.rs:363`, `PR/fonts.rs:80-135`
- Test: `PR/tests/extensions.rs`, `PR/tests/access_client_server.rs`

**Interfaces:**
- Produces, in `AccessPolicy`:
  - `fn is_active(&self) -> bool` — default `true`.
  - `fn core_dispatch(&self, ctx: &AccessContext<'_>, client: ClientId, opcode: u8) -> Decision` — default `Allow`.
  - `fn fail_with_status(&self, ctx: &AccessContext<'_>, client: ClientId, opcodes: RequestOpcodes) -> bool` — default `false`.
- Produces, in `ServerState`: `check_core_dispatch(&self, client: ClientId, opcode: u8, request: Option<RequestOpcodes>) -> Decision`; `denied_with_status(&self, client: ClientId, request: RequestOpcodes) -> bool`, true when any active policy says so.
- Changes: `policies_installed()` and `first_denial` consider only active policies. `notify_policies` keeps reaching every installed one.

Order of checks in `process_request_inner` after this task:

1. core length, then maximum length;
2. extension dispatch check;
3. `reject_non_local_extension_request` (moved down from before 1);
4. exact length;
5. **`core_dispatch`**, for opcodes 1-119 and 127 only, and only with an active policy;
6. the device check of opcode 102, value mask and value checks, as today.

| Decision | Check that pins it |
|---|---|
| An inactive policy is not asked, and gets lifecycle notices | `inactive_policy_is_only_notified` |
| `core_dispatch` runs after length checks and before value checks | `core_dispatch_order` |
| Unassigned core opcodes (0, 120-126) keep `BadRequest` and never reach the hook | `core_dispatch_order` |
| A denied extension request answers `BadRequest` on every transport | `dispatch_denial_precedes_transport` |
| An over-long request to DRI3, MIT-SHM or VidMode answers `BadLength` before the transport's error | `dispatch_denial_precedes_transport` |
| `SetFontPath` framing is checked before the hook | `core_dispatch_order` |

- [ ] **Step 1: Write the failing tests**
  - `inactive_policy_is_only_notified` (`extensions.rs`): a recording policy whose `is_active` is false and whose every hook denies: `QueryExtension`, a RENDER request and `GetGeometry` of a window answer as with no policy, no hook was called, and `client_connected` and `owner_gone` were.
  - `core_dispatch_order` (`access_client_server.rs`): a policy that denies in `core_dispatch` and records its calls. Rows: `CreateWindow` one unit short: `BAD_LENGTH`, not called; `CreateWindow` with an invalid mask bit: `BAD_ACCESS`, value 0, called; `SetFontPath` with a path running past the end: `BAD_LENGTH`, not called; opcode 120: `BAD_REQUEST`, not called; a RENDER request: not called; `NoOperation`: called.
  - `dispatch_denial_precedes_transport` (`extensions.rs`), replacing `transport_gate_and_max_length_answer_before_the_dispatch_check` (`:1188`), which pins today's order; its maximum-length half stays: a client with `is_local` and `fd_passing` false. With a policy denying dispatch, DRI3 `Open`, MIT-SHM `Attach`, `AttachFd` and `CreateSegment`, VidMode `SwitchToMode`: `BAD_REQUEST`, value 0, the request's opcodes. Without a policy, the same five answer what they answer today, and one over-long request to each of the three extensions answers `BAD_LENGTH`.
- [ ] **Step 2:** `cargo test -p yserver-core --lib -- inactive_policy_is_only_notified core_dispatch_order dispatch_denial_precedes_transport` — Expected: do not compile, then FAIL.
- [ ] **Step 3:** Add the hooks and checks. Move `SetFontPath`'s framing into `exact_required_length` for opcode 51: walk `nFonts` strings (`body[0..2]`, strings from `body[4..]`); a string running past the end, or 4 or more bytes left over, is a wrong length (`dix/dispatch.c:3363-3386`). The handler keeps only the parsing. The two existing `SetFontPath` rows keep their expected bytes.
- [ ] **Step 4:** Same command, then both crates' suites — Expected: PASS.
- [ ] **Step 5:** Gate, then commit: `feat(access): policy activity, core dispatch check and denial as a status`.

### Task 2: trust and activation

**Files:**
- Create: `crates/yserver-core/src/security.rs` (`pub mod security;` in `lib.rs`)
- Modify: `crates/yserver-core/src/access.rs:243` (`CredentialSource`), `crates/yserver-core/src/backend/mod.rs:149` (`into_server_state_with_dpi`)
- Test: `crates/yserver-core/src/security.rs`, `PR/tests/access_client_server.rs`

**Interfaces:**
- Produces: `pub enum Trust { Trusted, Untrusted }`, with the derives of `CredentialSource`; `CredentialSource::Generated { trust: Trust }`; `Admission::is_untrusted(&self) -> bool`, true only for a cookie whose source is `Generated { trust: Untrusted }`.
- Produces: `pub struct SecurityPolicy`, `SecurityPolicy::new() -> Self`, `fn is_untrusted(&self, client: ClientId) -> bool`.
- Produces: test helper `fn make_untrusted(state: &mut ServerState, client: ClientId)` in `PR/tests/mod.rs`: sets the admission and notifies the policies as registration does.

The set of untrusted clients is filled by `client_connected`, and emptied by `owner_gone`, not by `connection_gone`, since resources can outlive the connection; `generation_ended` clears it. `is_active` is "the set is not empty" and must not take a lock on the path of every request (an atomic count beside the set). Client ids are never reused (`poll_tokens.rs`), so no entry can pass to another client.

The policy is installed in `into_server_state_with_dpi`, which both production servers and the nested one go through (`yserver/src/lib.rs:894`, `surface/server.rs:300`, `nested.rs:410`). A server reset builds its state there too, then replaces `host_access` with the previous one (`reset.rs:447`), so the same policy goes on and there is never a second.

| Decision | Check that pins it |
|---|---|
| Only a generated untrusted credential makes a client untrusted | `only_generated_untrusted_is_untrusted` |
| Active from registration until the last untrusted owner is gone | `activity_follows_untrusted_owners` |
| Installed once, also after a server reset | `startup_installs_one_security_policy` |

- [ ] **Step 1: Write the failing tests**
  - `only_generated_untrusted_is_untrusted`: file, session, host access, internal, generated trusted: false; generated untrusted: true.
  - `activity_follows_untrusted_owners`: inactive with a trusted client; active after an untrusted one connects; still active after its `connection_gone`; inactive after its `owner_gone`; two untrusted clients, one gone: still active; `generation_ended`: inactive.
  - `startup_installs_one_security_policy` (`reset.rs`, beside `reset_generation_carries_installed_policies_in_order`): one policy after `into_server_state`, and the same one, alone, after a reset.
- [ ] **Step 2:** `cargo test -p yserver-core --lib -- untrusted startup_installs` — Expected: do not compile, then FAIL.
- [ ] **Step 3:** Implement and install. No request handler changes.
- [ ] **Step 4:** Same command, then the crate's suite — Expected: PASS, with no existing test changed.
- [ ] **Step 5:** Gate, then commit: `feat(security): SecurityPolicy, inactive until an untrusted client connects`.

### Task 3: the classification table

**Files:**
- Create: `crates/yserver-core/src/security/requests.rs`
- Modify: `crates/yserver-core/src/security.rs`
- Modify: `PR/misc.rs:339`, `PR/randr_ext/screen.rs:488`, `PR/randr_ext/crtc.rs:312`, `:615`, `PR/xi/dispatch.rs:95`
- Test: `crates/yserver-core/src/security/requests.rs`, `PR/tests/access_client_server.rs`

**Interfaces:**
- Consumes: Task 1's hooks; `SecurityPolicy::is_untrusted`, `make_untrusted`.
- Produces: `pub(crate) enum Class { Own, Static, Denied, DeniedWithStatus }`; `pub(crate) fn classify(major: u8, minor: u8) -> Class`; `pub(crate) const VISIBLE_EXTENSIONS: [&str; 14]`.

For an untrusted client, and `Allow` for everyone else: `core_dispatch` denies `Denied`; `extension_access` denies a name outside `VISIBLE_EXTENSIONS`; `extension_dispatch` denies that and `Denied`; `fail_with_status` is `DeniedWithStatus`.

Visible: Generic Event Extension, BIG-REQUESTS, XC-MISC, RENDER, SHAPE, XFIXES, SYNC, XKEYBOARD, XInputExtension, RANDR, XINERAMA, GLX, Present, Composite.

Core, everything not listed being Own:

| Class | Requests |
|---|---|
| Static | 16 `InternAtom`, 17 `GetAtomName`, 49 `ListFonts`, 50 `ListFontsWithInfo`, 52 `GetFontPath`, 97 `QueryBestSize`, 98 `QueryExtension`, 99 `ListExtensions`, 101 `GetKeyboardMapping`, 106 `GetPointerControl`, 108 `GetScreenSaver`, 117 `GetPointerMapping`, 119 `GetModifierMapping`, 127 `NoOperation` |
| Denied with a status | 36 `GrabServer` |
| Denied | 51 `SetFontPath`, 81 `InstallColormap`, 82 `UninstallColormap`, 100 `ChangeKeyboardMapping`, 102 `ChangeKeyboardControl`, 105 `ChangePointerControl`, 107 `SetScreenSaver`, 109 `ChangeHosts`, 110 `ListHosts`, 111 `SetAccessControl`, 113 `KillClient`, 115 `ForceScreenSaver`, 116 `SetPointerMapping`, 118 `SetModifierMapping` |

Extensions, by minor. A minor in no column is Denied:

| Extension | Own | Static | Denied with a status |
|---|---|---|---|
| Generic Event (138) | | 0 | |
| BIG-REQUESTS (135) | 0 | | |
| XC-MISC (152) | 1, 2 | 0 | |
| RENDER (133) | 4-8, 10-13, 17-20, 22-28, 30-36 | 0-2, 29 | |
| SHAPE (141) | 1-8 | 0 | |
| XFIXES (140) | 1, 2, 5-24, 28, 33, 34 | 0 | |
| SYNC (142) | 2-19 | 0, 1 | |
| XKEYBOARD (136) | 1, 3, 4, 12, 15, 21, 24 | 0, 6, 8, 10, 13, 17, 19, 22 | |
| XInputExtension (137) | 3, 4, 6-10, 14, 16, 18-22, 30-32, 39-42, 44-46, 48-55, 59, 60 | 1, 2, 24, 26, 28, 34, 36, 47, 56 | 5, 11, 12, 13, 27, 29, 33, 35 |
| RANDR (128) | 4, 8, 10, 11, 15, 36, 37, 41 | 0, 5, 6, 9, 20, 22, 23, 25, 27, 28, 31-33, 42 | 2, 21, 29 |
| XINERAMA (151) | 1-3 | 0, 4, 5 | |
| GLX (148) | 1-6, 8-13, 15-17, 20, 22-35 | 7, 14, 18, 19, 21 | |
| Present (145) | 1-4 | 0 | |
| Composite (144) | 1-6 | 0 | |

An implemented minor that this table denies and the spec does not name in its "Denied" list is a mistake in the table: `denied_list_matches_the_spec` and Step 5's inventory find it. Minors yserver does not implement may be in a column; their handler still answers `BadRequest`.


`GrabServer` has no reply, so its "status" is success without a grab: the handler (`PR/misc.rs:339`) asks `denied_with_status` first and returns with nothing changed. Tk 8.6.17 grabs the server in `focus -force` outside any error handler (`unix/tkUnixFocus.c:73`), and `BadAccess` ends the program (measured 2026-12-29; with this answer `send` and `focus` work). Its `UngrabServer` is already ignored for a client that holds no grab.

Failed statuses, each answered right after the request's length check and before any operand is read:

| Request | Status |
|---|---|
| RANDR `SetScreenConfig`, `SetCrtcConfig`, `SetPanning` | `RRSetConfigFailed` (3), with the current timestamps and values, as the handlers' own failure replies |
| XI1 `GrabDevice`, `SetDeviceMode`, `SetDeviceValuators`, `ChangeDeviceControl`, `ChangeKeyboardDevice`, `ChangePointerDevice` | `AlreadyGrabbed` (1). Xorg answers `BadDevice` to the last two for every client; the reply has a status, so rule 1 applies |
| XI1 `SetDeviceModifierMapping`, `SetDeviceButtonMapping` | `MappingBusy` (1) |

The eight XI1 replies are the same 32 bytes, status 1 in byte 8, so one check in `handle_xi2_request`, after its three length checks and before the `match`, answers them all.

`SetCrtcConfig` has no length check today: a request whose fixed part is cut short is read with zeroes, and a zero mode disables the CRTC. Xorg answers `BadLength` (`randr/rrcrtc.c:1307`). The status check needs a length check before it, so this adds it for every client: fewer than 24 body bytes is `BAD_LENGTH`, minor 21.

- [ ] **Step 1: Write the failing tests**
  - `classification_covers_every_request` (`requests.rs`): against `nested::EXTENSIONS`: every name in `VISIBLE_EXTENSIONS` is registered, and exactly 10 names are hidden once SECURITY exists (9 today); every major without a visible extension is Denied for minors 0, 1 and 255; minor 255 of every visible one and XKB minor 2 are Denied.
  - `denied_list_matches_the_spec` (`requests.rs`): the spec's Denied list, one row per request, as `(name, major, minor)`; and for each visible extension the denied minors, up to its last assigned one, are exactly the spec's plus the unassigned and legacy ones the row names. Mutations: moving one request to Own; dropping RENDER 22-28 from the table.
  - `untrusted_requests_follow_the_table` (`access_client_server.rs`): an untrusted and a trusted client, one row each: `GrabServer`: no error, no owner, and another client's requests go on; `KillClient` `AllTemporary` `BAD_ACCESS`, value 0; RANDR `SetScreenSize` `BAD_REQUEST`, value 0, minor 7; DRI3 `QueryVersion` `BAD_REQUEST`; `QueryExtension` of MIT-SHM absent; `ListExtensions` exactly the 14; `InternAtom` succeeds. The trusted client's answers equal a run without the policy.
  - `denied_with_status_changes_nothing` (`access_client_server.rs`): the 11 requests of the status table with valid operands, and again naming an unknown device or CRTC: the failed reply both times, no backend call, no event; one unit short: `BAD_LENGTH`.
  - `short_set_crtc_config_is_bad_length` (`randr_crtc.rs`): no policy, 20 body bytes with mode 0: `BAD_LENGTH`, minor 21, the CRTC still lit, no backend call.
- [ ] **Step 2:** `cargo test -p yserver-core --lib -- classification denied_ untrusted_requests short_set_crtc` — Expected: do not compile, then FAIL.
- [ ] **Step 3:** Add `SetCrtcConfig`'s length check alone, then commit: `fix(randr): SetCrtcConfig checks its length, as Xorg`. Then the table and the hooks. The three RANDR handlers ask `denied_with_status` right after their length check and answer with their own encoder.
- [ ] **Step 4:** Same command, then the crate's suite — Expected: PASS.
- [ ] **Step 5:** Inventory, in the task report: every core opcode and every minor the handlers dispatch, with its class, and for each Own request the plan (S2b, S2c, S3, S4) whose rule decides it. A request nobody decides is a finding.
- [ ] **Step 6:** Gate, then commit: `feat(security): classify every request for untrusted clients`.

### Task 4: documents and full gate

**Files:**
- Modify: `docs/superpowers/specs/2026-10-30-access-control-layer-design.md` (`:321-351`, `:1028-1035`, and the hook list), the HLD's access-control section

- [ ] **Step 1:** Amendments 1, 2, 14 and 15 written into the layer spec where each rule lives, and the three hooks into the HLD, whose count of nine checks (`docs/high-level-design.md:269`) becomes ten with `core_dispatch`. No mention of SECURITY as a working feature.
- [ ] **Step 2:** Every `tests/*.rs`, the CI command `cargo test --workspace --features xdmcp -- --ignored` on lavapipe, `just man`, the FreeBSD clippy, and `cargo build --bin yserver` alone. Expected: PASS.
- [ ] **Step 3:** Commit: `docs(access): policy activity, core dispatch and denial as a status`.
