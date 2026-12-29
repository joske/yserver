# SECURITY S1: new-resource IDs and MIT-SHM Attach permissions

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** For every client, a request that creates a resource answers `BadIDChoice` unless the ID is in the client's range and unused, and MIT-SHM `Attach` refuses a segment the client may not access.

**Architecture:** One predicate, `new_xid_is_legal`, replaces the several copies in the creation handlers and is added where there is none. `Attach` keeps its `shmat` and `shmctl` calls and gains a pure permission check between them and the insertion. No policy, no extension change.

**Tech Stack:** Rust, `yserver-core`.

**Spec:** `docs/superpowers/specs/2026-12-20-security-extension-design.md`, section "Existing bugs fixed here (plan S1)", in PR #426 (not on master). The maintainer approved S1 as its own PR on 2026-12-29.

**Base:** master 34f7f07d3; line numbers are to it. `PR/` = `crates/yserver-core/src/core_loop/process_request/`.

## Global Constraints

- Reference: Xorg `LegalNewID` (`dix/resource.c:1174`), `LEGAL_NEW_RESOURCE` (`include/dix.h:95`: `BadIDChoice`, value the ID).
- The check is for every client and independent of any policy. It comes before the creation access check and before any side effect: no backend call, no insertion, no fd kept.
- Reuse first: no second notion of "occupied". `ServerState::xid_occupied` (`server.rs:2967`) is the only one.
- Not in this PR: operand errors yserver does not report today (an unknown drawable in DAMAGE `Create` or SYNC `CreateFence`, an unknown window in `CreateRegionFromBorderClip`), `readOnly` values other than 0 and 1, RANDR `CreateLease` (unimplemented), truncated MIT-SHM files.
- No `YSERVER_*` variables. Signed commits (`-S`) ending with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`; no session URL.
- Test-size rule: one check per table row; tests at most 3× the task's production lines.
- Gate per task: `cargo +nightly fmt --all`; `cargo build --bin yserver`; `cargo clippy --all-targets -- -D warnings`; `cargo test -p yserver-core --lib`; `tools/check-layout.sh`.

## Review Focus

- A client that frees a resource and reuses its ID must succeed: a namespace that keeps an entry after the free now breaks it. Present `SelectInput` with mask 0 is the known case (Task 2).
- An ID used as two GLX things: Mesa and NVIDIA name a GLX window with a new ID, but `CreatePbuffer` stores a drawable and a pixmap under one ID; destroying it must free both.
- A request refused for its ID must close the descriptor it carried (`AttachFd`, DRI3).
- Server-created windows (`SERVER_OWNER`) have no client and must keep working.
- An application that wrote to a region it never created now gets `BadRegion`, as on Xorg.
- A client run as another user (`sudo -u`, `xhost`) with a 0600 segment is now refused, as on Xorg; toolkits fall back to `PutImage`. A root client keeps access.

---

### Task 1: one predicate for the handlers that already check

**Files:**
- Modify: `crates/yserver-core/src/core_loop/process_request.rs` (beside `xid_out_of_client_range`, `:1610`)
- Modify: `PR/windows.rs:974`, `PR/fonts.rs:294`, `PR/gc_pixmap_cursor.rs:144`, `:234`, `:347`, `:764`, `PR/colormaps.rs:144`, `:207`, `PR/render.rs:1058`, `PR/xshm.rs:382`, `PR/dri3.rs:532`, `:718`, `PR/glx.rs:18`, `:828`, `:937`, `PR/shape_xfixes.rs:1173`, `:1272`, `:1416`, `:1485`, `:1547`, `:2219`, `core_loop/record.rs:738`
- Test: `PR/tests/new_resource_ids.rs` (new, registered in `PR/tests/mod.rs`)

**Interfaces:**
- Produces: `pub(crate) fn new_xid_is_legal(state: &ServerState, client_id: ClientId, xid: u32) -> bool` — in the client's range (`xid_out_of_client_range`) and not `xid_occupied`.
- Produces: test helper `fn tight_client(state: &mut ServerState, id: u32, base: u32) -> UnixStream`, a client whose range is `base..=base|0x000f_ffff` (the default fixture's range accepts every ID).

What changes for a client:

| Request | Today | After |
|---|---|---|
| `CreateColormap`, `CopyColormapAndFree`, `CreateCursor`, RENDER `CreateAnimCursor` | ignore IDs used by an extension object | `BadIDChoice` |
| XFIXES `CreateRegion`, `…FromBitmap`, `…FromGC`, `…FromWindow`, `…FromPicture` | ignore extension objects other than regions | `BadIDChoice` |
| XFIXES `CreatePointerBarrier` | ID checked last, `BadAlloc` when occupied | `BadIDChoice` before any other check (`xfixes/cursor.c:999`) |
| the others listed | complete | same bytes, one predicate |

The `BadIDChoice` of the five `CreateRegion*` requests and of `CreatePointerBarrier` carries its minor opcode (`emit_x11_error_with_minor`); today it is 0. The barrier order comment at `shape_xfixes.rs:1196` is updated.

- [ ] **Step 1: Write the failing tests** in `new_resource_ids.rs`:
  - `partial_checks_see_extension_ids`: for each of the nine requests of the first two rows, with valid operands and an ID already used by a SYNC counter of the same client: exactly one error, code `BAD_ID_CHOICE`, value the ID, the request's opcodes; the counter is still there; the ID names no new object.
  - `barrier_id_is_checked_first`: an occupied ID, and an ID of another client's range, each with invalid geometry (`x1 != x2 && y1 != y2`): `BAD_ID_CHOICE`, value the ID, the request's opcodes.
- [ ] **Step 2:** `cargo test -p yserver-core --lib new_resource_ids` — Expected: both FAIL (no error; `BadValue`).
- [ ] **Step 3:** Implement `new_xid_is_legal`, use it at every listed site, and delete `glx_new_resource_id_is_available`, `xfixes_region_xid_already_taken` and the inline copies. `CreateWindow` keeps its `SERVER_OWNER` exemption, `CreatePixmap` its log line.
- [ ] **Step 4:** Same command — Expected: PASS. `git grep -n "resources.xid_in_use" crates/yserver-core/src/core_loop/process_request/*.rs` — Expected: no creation handler.
- [ ] **Step 5:** Gate, then commit: `refactor(core): one check for new resource IDs`.

### Task 2: the handlers that do not check

**Files:**
- Modify: `PR/xshm.rs`, `PR/dri3.rs`, `PR/composite_damage.rs`, `PR/sync_ext.rs`, `PR/render.rs`, `PR/glx.rs`, `PR/present_ext.rs`
- Test: `PR/tests/new_resource_ids.rs`

**Interfaces:**
- Consumes: `new_xid_is_legal`, `tight_client`.

Where each check goes:

| Request | Place | Xorg |
|---|---|---|
| MIT-SHM `Attach` (`xshm.rs:164`), `AttachFd` (`:203`), `CreateSegment` (`:914`) | after the length; before the missing-fd and zero-size errors | `Xext/shm.c:381`, `:1156`, `:1275` |
| DRI3 `PixmapFromBuffer` (`dri3.rs:136`), `PixmapFromBuffers` | after the length, before the drawable | `dri3/dri3_request.c:191`, `:434` |
| DAMAGE `Create` (`composite_damage.rs:630`) | first | `damageext/damageext.c:304` |
| SYNC `CreateCounter` (`sync_ext.rs:191`) | first | `Xext/sync.c:1461` |
| SYNC `CreateAlarm` (`:415`) | after the minimum length, before the value-list length | `Xext/sync.c:1751` |
| SYNC `CreateFence` (`:658`) | after the drawable's access check | `Xext/sync.c:1957` |
| RENDER `CreatePicture` (`render.rs:250`), `CreateGlyphSet` (`:608`), `ReferenceGlyphSet` (`:624`), `CreateCursor` (`:900`), `CreateSolidFill` (`:972`), the three gradients (`:993`, `:1015`, `:1199`) | first | `render/render.c:574`, `:901`, `:953`, `:1477`, `:1857`, `:1887`, `:1928`, `:1970` |
| GLX `CreateContext`, `CreateNewContext`, `CreateContextAttribsARB` (`glx.rs:544`), vendor `CreateContextWithConfigSGIX` (`:1453`) | after the length, before the config and share list | `glx/vnd_dispatch_stubs.c:53`, `:269`, `:377`; vendor `glx/glxext.c:437` |
| GLX `CreateWindow`, `CreatePixmap` (`:711`), vendor `CreateGLXPixmapWithConfigSGIX` (`:1512`) | first, before the pixmap lookup | `glx/vnd_dispatch_stubs.c:350`, `:323`; vendor `glx/glxext.c:437` |
| Composite `CreateRegionFromBorderClip` (`composite_damage.rs:246`) | after the window's access check | `composite/compext.c:207` |
| Composite `NameWindowPixmap` (`:258`) | in Xorg's order: `BadWindow`, the window's `GET_ATTR` check (moved up from `:360`), not viewable, the ID, not redirected, then the `BadAlloc` cases | `composite/compext.c:236-248` |
| Present `SelectInput` (`present_ext.rs:1801`) | only when `eid` names no selection and the mask is not 0 | `present/present_event.c:210-239` |

Three neighbours of the same defect:

- **Present `SelectInput`, mask 0.** On an existing selection, after its owner and window checks, it removes the entry, so the ID is free again; on an unknown `eid` it succeeds at once, before the ID check and the `CREATE` check. Today it stores an entry in both cases.
- **DAMAGE `Subtract`** (`composite_damage.rs:783`), in Xorg's order (`damageext/damageext.c:409-411`), before the damage is flushed or consumed: the damage's check; for a nonzero `repair`, `XFIXES_BAD_REGION` (value the ID) if it names no region, then its `WRITE` check; the same for `parts`. Zero is not checked. Today a missing `parts` creates a region.
- **XFIXES destination regions.** `SetRegion`, `CopyRegion`, `UnionRegion`, `IntersectRegion`, `SubtractRegion`, `InvertRegion` and `RegionExtents` create their destination when it does not exist, under any ID (`store_xfixes_region`, `shape_xfixes.rs:796`). Xorg requires it (`VERIFY_REGION`, `xfixes/region.c`). A destination that names no region answers `XFIXES_BAD_REGION`, value the ID, with the request's opcodes, before its `WRITE` check; `store_xfixes_region` only updates. Missing sources stay as they are.

- [ ] **Step 1: Write the failing tests:**
  - `missing_checks_reject_bad_ids`: one row per request of the table (27), with valid operands, each run twice: ID in another client's range; ID already used by the caller's SYNC counter. Expected each time: one error, `BAD_ID_CHOICE`, value the ID, the request's opcodes; the counter kept; nothing created; the recording backend got no creating call.
  - `operand_errors_before_the_id`: `NameWindowPixmap` with a bad ID on an unknown window answers `BAD_WINDOW`, on a window the policy denies the policy's error, on an unmapped one `BAD_MATCH`, on a viewable unredirected one `BAD_ID_CHOICE`.
  - `id_before_operands`: a bad ID with an unknown pixmap in GLX `CreatePixmap`, and with an unknown drawable in RENDER `CreatePicture`, answers `BAD_ID_CHOICE`.
  - `refused_request_closes_its_fd`: `AttachFd` with a bad ID and the write end of a pipe; the error is `BAD_ID_CHOICE` and reading the other end returns end of file.
  - `present_select_input_mask_zero_frees_the_id`: select, select with 0, then `CreatePixmap` with the same ID succeeds; mask 0 on an unknown `eid` leaves `present_event_selections` empty.
  - `freed_pbuffer_id_is_reusable`: `CreatePbuffer`, `DestroyPbuffer`, `CreatePbuffer` with the same ID, no error.
  - `damage_subtract_needs_existing_regions`: unknown `parts`, unknown `repair`, and both unknown (`repair` wins): `XFIXES_BAD_REGION`, value the ID; the damage's rectangles unchanged; no region created.
  - `xfixes_destination_must_exist`: the seven requests, with a destination naming another client's window: `XFIXES_BAD_REGION`, value the ID; no region created.
- [ ] **Step 2:** `cargo test -p yserver-core --lib new_resource_ids` — Expected: all FAIL except `freed_pbuffer_id_is_reusable`, which guards Review Focus and may already pass.
- [ ] **Step 3:** Add the checks at the places of the table and the two neighbours. Existing tests that reuse an ID by accident get a fresh one; list each in the commit message.
- [ ] **Step 4:** Same command, then the crate's whole suite — Expected: PASS.
- [ ] **Step 5:** For each `remove` and `retain` on the maps of `xid_occupied` (`server.rs:2967`), confirm that every destroy request and the client's disconnect free the ID; and for each `check_creation!`, `check_region_creation!` and creation `ResourceTarget` in `process_request/` and `record.rs`, that `new_xid_is_legal` runs before it (`git grep -n "creation: Some\|check_creation!\|check_region_creation!"`), and put the resulting list in the task report. Expected exceptions: none but server-created objects.
- [ ] **Step 6:** Gate, then commit: `fix(core): every new resource ID is checked, as Xorg`.

### Task 3: MIT-SHM Attach permissions

**Files:**
- Modify: `crates/yserver-core/src/server/mit_shm.rs:94`, `PR/xshm.rs:185`
- Test: `crates/yserver-core/src/server/mit_shm.rs` (unit), `PR/tests/access_shm.rs`

**Interfaces:**
- Produces: `fn shm_access_allowed(perm: &ShmPerm, cred: Option<PeerCred>, read_only: bool) -> bool`, pure, with `struct ShmPerm { uid: u32, gid: u32, cuid: u32, cgid: u32, mode: u32 }` filled from `shmid_ds.shm_perm`.
- Changes: `MitShmSegment::from_shmid(owner, shmid, read_only, cred: Option<PeerCred>) -> Result<Self, ShmAttachError>`, with `enum ShmAttachError { Access, ZeroSize }`; the permission check runs before the size test. The caller passes `state.clients[..].peer.cred` (`peer.rs:33`, `server.rs:3362`).

Order, as Xorg (`Xext/shm.c:398-425`): `shmat`, `shmctl(IPC_STAT)`, permission check, `shmdt` on refusal. Checking the segment already attached leaves no gap in which another segment could take its ID. Any failure of the three answers `BAD_ACCESS`, value 0; today a failed `shmat` answers `BadValue`. A zero-length segment keeps `BadValue`. The `CREATE` check stays before `shmat`.

One deliberate difference: Xorg skips the check when any client already attached the segment. yserver checks every attach, since otherwise one client's attach would open the segment to all.

| Credential | Segment | `read_only` | Result |
|---|---|---|---|
| uid 0 | 0000, other owner | no | allowed |
| uid = `uid` | 0600 | no | allowed |
| uid = `cuid` only | 0400 | no | refused |
| uid = `cuid` only | 0400 | yes | allowed |
| uid = `uid` | 0066 | no | refused (the owner's bits decide) |
| gid = `gid` | 0060 | no | allowed |
| gid = `cgid` only | 0046 | no | refused (no fall-through to the others' bits) |
| neither | 0004 | yes | allowed |
| neither | 0004 | no | refused |
| none | 0660 | yes | refused |
| none | 0666 | no | allowed |

- [ ] **Step 1: Write the failing tests:**
  - `shm_access_matches_xorg` (unit): the table, one assertion per row.
  - `attach_refuses_a_segment_the_peer_cannot_read`: a real `shmget(IPC_PRIVATE, 4096, 0600)` removed with `IPC_RMID` after the test; the same `Attach` body from a client whose `peer.cred` is `None`, then from the default client. Expected: `BAD_ACCESS`, value 0, no segment, and `shm_nattch` back to 0; then success.
  - `attach_unknown_shmid_is_bad_access`: `shmid` −1 answers `BAD_ACCESS`, value 0.
- [ ] **Step 2:** `cargo test -p yserver-core --lib shm` — Expected: the new tests FAIL to compile, then fail.
- [ ] **Step 3:** Implement the function and thread the credential through.
- [ ] **Step 4:** Same command — Expected: PASS.
- [ ] **Step 5:** Gate, plus `cargo clippy --target x86_64-unknown-freebsd` with the local sysroot (`ipc_perm` field types differ per system). Commit: `fix(shm): Attach checks the segment's permissions, as Xorg`.

### Task 4: full gate

- [ ] **Step 1:** `cargo test --workspace --features xdmcp`; the lavapipe `-- --ignored` suite; `render_acceptance -- --ignored`; workspace clippy with `xdmcp`; `just man`. Expected: all green.
- [ ] **Step 2:** `cargo test -p yserver-core --lib` ten times under CPU load. Expected: ten greens.
- [ ] **Step 3:** In vng, with a compositing window manager: `x11perf -shmput100`, `glxgears`, a GTK 3 application and Firefox. Expected: no `BadIDChoice`, `BadRegion` or `BadAccess` in the server log. A new error here means a namespace that keeps freed IDs: fix that namespace, not the check.
- [ ] **Step 4:** Report. The PR is opened only on the user's word.
