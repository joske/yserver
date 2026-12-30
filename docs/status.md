# Status — KMS render backend

Working doc for the KMS render backend. The governing spec still
lives at `docs/superpowers/specs/2026-05-15-rendering-model-v2.md`;
that filename is historical, and this file tracks execution
against it.

Historical sections below still mention `v2` where they quote old
branch names, plan/spec filenames, file paths, test names, env vars,
or log strings from the migration period.

Earlier program docs are archived:

- `status-archive-2026-05-21.md` — Stage 4 close diagnosis chain
  on `cow-authoritative-mode` (Phase 1+2 plan + correctness
  fix-chain narrative + 4d.8 reverted pragmatic-floor attempt +
  4d open-investigation items that closed by the cow-authoritative
  branch).
- `status-archive-2026-05-15.md` — the v1 rendering re-architecture
  (Phases 3A–3F-2, sync rework, pixmap pool, GPU traps, the paused
  timeline-semaphore migration, the abandoned convolution filter +
  Manual-redirect work). Re-read it for context on what's already
  in tree, what was tried and reverted, and what was deliberately
  paused.
- `status-archive-2026-05-13.md` — pre-rework history (Phases 1–6
  + host-X11 era).

Cross-cutting bugs and followups that don't fit a stage live in
[`known-issues.md`](known-issues.md).

The repository-wide code-quality and technical-debt review from 2026-07-26
lives in [`code-quality-audit-2026-07-26.md`](code-quality-audit-2026-07-26.md).

---

- **2026-12-29 SECURITY, S2a and S2b (#431):** what an untrusted client may request and which objects it may touch. `SecurityPolicy` is installed in production but inactive: nothing can create an untrusted client until S6. Every core request, and every request of the 14 extensions an untrusted client can see, is classified in one table that denies what it does not list; the other extensions look absent. The owner of an object decides, a table lists what may name the root, and event selections on trusted windows are filtered before they are stored. The access layer gains `core_dispatch`, `is_active`, `fail_with_status` and `filter_selection`, which allow by default. For today's clients, RANDR `SetCrtcConfig` checks its length, and a request over TCP to a local-only extension is checked for length before it is refused. Known gap until S2c: a client cannot query the window manager's frame around its own window, so GTK 4, Firefox and LibreOffice exit when untrusted. Remaining: S2c (invisibility and reply filters), S3 (events and sending), S4 (grabs and focus), S5a and S5b (pixels), S6 (protocol and credentials), S7 (the other platforms). Spec: `docs/superpowers/specs/2026-12-20-security-extension-design.md`. Gate: workspace 5,445 passed / 0 failed; ignored suite 804 passed / 0 failed; Clippy, FreeBSD Clippy and `just man` pass. Not run on KMS hardware.

- **2026-12-29 SECURITY, S1 (#430):** two existing bugs, fixed for every client before the policy exists. 27 requests that create a resource accepted an ID of another client's range or one already in use; they answer `BadIDChoice`, as Xorg. MIT-SHM `Attach` checks the segment's owner, group and mode against the client's credentials and answers `BadAccess`. The PR also carries the design of the series.

- **2026-12-18 Access control layer, PR 5 plan 3b:** X-Resource queries check `READ` for the clients they report, omitting denied entries and returning the policy error for denied singleton targets after the existing range lookup. RECORD checks explicit clients before changing a context, filters denied clients from `CurrentClients`/`AllClients` expansion while retaining `FutureClients`, and checks `FutureClients` expansion at admission to decide whether RECORD adds the already-admitted client to the context (and, for an enabled context that selected it, emits `ClientStarted`), using the live client that registered `FutureClients`; the no-policy admission path does no snapshot work. The HLD now describes the access layer and requires new protocol paths to be designed with their access sites. This closes the access-control layer series. No production policy is installed yet; SECURITY, first planned as PR 6, becomes its own series, which decides extension by extension what an untrusted client may use. Gate: core lib 2,778 passed / 0 failed / 2 ignored; workspace `xdmcp` 5,409 passed / 0 failed / 804 ignored; ignored suite 804 passed / 0 failed; `render_acceptance` 210 passed / 0 failed; regular and workspace Clippy, FreeBSD Clippy, nightly fmt, plain build, layout and `just man` pass.

- **2026-12-16 Access control layer, PR 5 plan 3a:** XKB requests use exact lengths where Xorg uses `REQUEST_SIZE_MATCH`; keyboard, Bell and LED core-pointer selectors check pointer 2 then answer `BadKeyboard`/`XkbErr_BadClass` with Xorg’s error value, while `SelectEvents`, `GetDeviceInfo` and `SetDeviceInfo` continue on pointer 2. Local `PerClientFlags` uses Xorg’s `0xff`/`0xfe` error reasons and keeps its selector order. The XI2 grab existence checks share one helper. `AccessPolicy::client` checks `KillClient`, `XISetClientPointer`, `XIGetClientPointer`, and SYNC priority operands after resource checks, using the operand client's owner; absent targets and server-owned targets are skipped, as is `KillClient(AllTemporary)`, while a retained temporary zombie named by a resource is checked. `SetCloseDownMode` checks its requester with `MANAGE` before validating the mode. `GrabServer` asks `GRAB` on every request, including an owner's re-grab (`os/connection.c:872`); `ListFonts` and `ListFontsWithInfo` ask `GET_ATTR` before their backend proxies (`dix/dixfonts.c:811,1064`); `SetFontPath` rejects Xorg’s four-or-more surplus-byte framing with `BadLength` before asking `MANAGE`, while one-to-three padding bytes remain accepted (`dix/dispatch.c:3375-3392`, `dix/dixfonts.c:1687`); and `GetFontPath` asks `GET_ATTR` before reading the path (`dix/dixfonts.c:1776`). With no policy, access checks preserve client-visible behavior; the no-policy wire changes are XKB wrong-length `BadLength`, local `PerClientFlags`’ Xorg `0xff`/`0xfe` reason bytes, core-pointer keyboard/Bell/LED `BadKeyboard` with `XkbErr_BadClass`, SetFontPath's surplus-byte `BadLength`, and a `SelectEvents` subscription on `XkbUseCorePtr` receiving no keyboard interest-list notifications, matching Xorg where the core pointer has no XKB state. Gate: core lib 2,768 passed / 0 failed / 2 ignored; workspace `xdmcp` 5,395 passed / 0 failed / 804 ignored; ignored suite 804 passed / 0 failed; `render_acceptance` 210 passed / 0 failed; regular and workspace Clippy, FreeBSD Clippy, nightly fmt, plain build, layout and `just man` pass.

- **2026-12-16 Access control layer, PR 5 plan 2:** XKB device-bearing requests check master keyboard 3 with each minor's Xorg mode; core-keyboard, core-pointer and default-XI selectors, XKB id 1 and concrete ids (slaves included) all resolve to keyboard 3, with XKB id 1 kept distinct from XI's selector 1. The local `PerClientFlags` path keeps its length, initialization and selector errors ahead of its `GET_ATTR | SET_ATTR` check; forwarded requests use the shared admission check, so device denial precedes host selector validation. In the shared handler minimum-length and initialization errors precede the check, while exact-length `LatchLockState` and `SetControls` tests follow it (a yserver rule). Nested XKB checks run before forwarding. XI2 active grabs now report `BadWindow(window)` before `BadCursor(cursor)` (cursor None remains valid); passive grabs report `BadCursor(cursor)` before `BadWindow(window)` for every grab type, including Enter and FocusIn. Both errors retain their request minor and XI2 major opcode and precede the device check and grab mutation. Test gate: core lib 2,751 passed / 0 failed / 2 ignored; workspace `xdmcp` 5,378 passed / 0 failed / 804 ignored; ignored suite 804 passed / 0 failed; `render_acceptance` 210 passed / 0 failed; regular and workspace Clippy, FreeBSD Clippy, nightly fmt, plain build, layout and `just man` pass.

- **2026-12-15 Access control layer, PR 5 plan 1b:** Core pointer grabs check device 2 and core keyboard grabs device 3; active checks follow existing request validation and precede status evaluation. Passive ordering follows Xorg by request: core `GrabButton` checks after cursor validation and before foreign-conflict detection; XI1 `GrabDeviceKey` and `GrabDeviceButton` check before conflict; core `GrabKey` checks after conflict and before insertion; `XIPassiveGrabDevice` checks before its first removal. Core `FREEZE` follows either synchronous wire mode; `FORCE` applies to `GrabPointer` with a cursor and to `GrabButton` when its request carries a cursor, even though yserver discards the passive cursor. XI1 active/passive grabs use the concrete wire device and `FREEZE` when either stored mode is synchronous; XI1 has no `FORCE`. XI2 active grabs use the concrete device, `FREEZE` when `grab_mode` is synchronous or a master’s paired mode is synchronous, and `FORCE` only for a pointer-class device with a cursor. XI2 passive button grabs store paired mode as async, key grabs store both modes, `FREEZE` follows stored modes, and passive XI2 grabs have no `FORCE`. Device checks run in the request-specific order above before status or grab mutation; ungrab/allow checks follow device lookup/role validation. Passive XI2 wildcard targets follow the stored grab target (`XIAllDevices` 0 stays 0; `XIAllMasterDevices` maps to pointer 2 or keyboard 3). XI1 class `USE` is interleaved with validation for classes that contribute to the grab. `ChangeDeviceDontPropagateList` asks `USE` once per distinct validated device, including devices named only by zero-mask classes, not once per class.

  Barrier create checks pointer 2 `READ` once at the first valid entry for a nonempty list; XI barrier release checks pointer 2 `READ` for each entry, aliases 0/1 included, before barrier lookup/write. `XIChangeHierarchy` checks valid `RemoveMaster` operands with `DESTROY` after `return_mode` validation, and valid `AttachSlave`/`DetachSlave` operands with `MANAGE`; `AddMaster` asks nothing. Excluded sites: core `UngrabPointer`/`UngrabKeyboard`/`UngrabButton`/`UngrabKey`, `AllowEvents`, and `ChangeActivePointerGrab`; activation, release, replay and thaw; XI2 passive grab types other than button/key; XI1 modifier operands discarded by key/button grabs and ungrabs; `XIPassiveUngrabDevice` ids 0/1; and `XFixesDeletePointerBarrier` (resource check only). No-policy bytes/state remain unchanged. Gate: core lib 2,746 passed / 0 failed / 2 ignored; workspace `xdmcp` 5,373 passed / 0 failed / 804 ignored; ignored suite 804 passed / 0 failed; `render_acceptance` 210 passed / 0 failed; regular and workspace Clippy, FreeBSD Clippy, nightly fmt, plain build, layout and `just man` pass.

- **2026-12-11 Access control layer, PR 5 plan 1a:** `AccessPolicy::device` checks requests that read, change, select, focus or warp input-device state. Plan 1a modes are `READ`, `GET_ATTR`, `MANAGE`, `SET_ATTR`, `LIST_PROP`, `GET_PROP`, `SET_PROP`, `USE`, `WRITE`, `GET_FOCUS`, `SET_FOCUS` and `BELL`. Core requests use the master device they act on (pointer 2 or keyboard 3); requests operating on a store shared by a master and its slaves check the owning master; XI requests selecting per-device state check the concrete device; an ignored wire id never becomes the target. Whole-request denials preserve the policy error code and value. `QueryKeymap` and core `QueryPointer` redact only `BadAccess`; `GetModifierMapping` returns an empty map; wildcard `XIQueryDevice`, `ListInputDevices` and `XIGetSelectedEvents` omit denied devices, and `XIQueryDevice` `READ` denial retains class metadata while clearing held buttons and setting valuators to advertised minima. Core `SetInputFocus` denial returns `Success` with focus unchanged; XI focus denials return the policy error. With no policy, replies, errors, events, frame order and backend calls are unchanged. Out of scope: grabs, ungrabs, allow-events, barriers and hierarchy (plan 1b), plus XKB, client checks, `XISetClientPointer` device checks, and XTEST `CompareCursor` (no Xorg device hook, 21.1.24 `Xext/xtest.c:109`). Gate: core lib 2,703 passed / 0 failed / 2 ignored; workspace `xdmcp` 5,322 passed / 0 failed / 804 ignored; lavapipe ignored suite 804 passed / 0 failed; `render_acceptance` 210 passed; regular and workspace Clippy, FreeBSD Clippy, fmt, build, layout and `just man` pass.

- **2026-12-10 Access control layer, PR 4e:** Receive checks each RANDR notification copy (`ScreenChangeNotify` and every `RRNotify` subtype) for the client that made the `RRSelectInput` selection, with the selection window as subject; a denial skips only that copy, not the selection's other copies. Deferred `SetCrtcConfig`/`SetScreenConfig` completions check their notifications under the parking request's opcodes and restore the previous scope. The emitters moved verbatim from `run.rs` to `core_loop/randr_notify.rs`. RECORD checks each device-event copy for the client that enabled its context, with the master device as subject (keyboard 3 for events 2–3; pointer 2 for 4–6); matching RCAP copies stay independent, StartOfData, ClientStarted, ClientDied and EndOfData stay unchecked, and denial does not mark the recorder failed. No-policy bytes are unchanged.
  Gate (on `aec84c7b`): workspace `xdmcp` 5,297 passed / 0 failed / 804 ignored; lavapipe `--ignored` 804 passed; `render_acceptance` 210 passed; all Clippy gates, FreeBSD and Windows checks, fmt, layout and `just man` pass. Hardware parity with no policy against `2622d868` on NVIDIA (DP) and AMD (HDMI): RANDR/RECORD probe, Cinnamon smoke and `glxgears` identical.

- **2026-12-08 Access control layer, PR 4d (plans A and B):** Plan A
  checks SHAPE (`Window(changed)`), XFIXES (`Window(subscriber)`;
  rootless owner bridge `Global`), DAMAGE (`Drawable(event)`), SYNC
  Alarm (`Global`), ScreenSaver (`Window(ROOT_WINDOW)`) and DPMSInfo
  (`Global`).
  Plan B checks Present copies against `Window(event window)`.
  Exempt direct results: SHM `Completion` to its `ShmPutImage` issuer;
  SYNC `CounterNotify` to the unblocked `Await` client; Present
  Pixmap/PixmapSynced Idle/Complete and NotifyMSC Complete to their
  issuer. Present ConfigureNotify copies are checked. With a policy,
  shared fanout skips `gone` recipients. Out of scope:
  SetWindowShapeRegion ShapeNotify, SHAPE purge on destroy, Present `notifies` windows,
  NotifyMSC byte order, and the two pre-existing DPMS comments.

- **RandR output DPI (#362):** Each output starts with a writable `DPI`
  property (`INTEGER`, format 32). Defaults to 96 (1×); `-dpi` sets the
  startup value. Edits survive topology rebuilds for existing output IDs;
  a server reset restores the startup value. This is a client scaling hint,
  not a change to physical dimensions or rendering.

- **2026-12-02 Access control layer, PR 4c part 2: Receive checks on pointer, keyboard and replay delivery (`feat/access-control-pr4c-input`):** every input copy is checked at its write, with the window it is written to as subject, and Receive decides each delivery attempt, whose writer reuses the result: a denied copy is a non-delivery, the walk goes on to the next selector or the grab window as it would with no selector, a denied candidate cannot take an implicit grab, and passive grab activation and its sync freeze are unchanged. Keyboard: the focused key walk, XI2 form shadowing, grabbed key delivery, and raw key copies with the master raw-key grab leg (owner's root selection first, then the grab window). Pointer: the natural walks, grabbed and owner-events delivery, the slave press protocol, raw pointer and smooth-scroll copies, and XI1 device events through the XI1 router. Replay and thaw: AllowEvents/XIAllowEvents/AllowDeviceEvents replay and thawed queued events are checked again at each write; queue bookkeeping, the replay choice and passive grab matching are not checked, and the XI1 thaw filter asks for no XI2 copy the thaw never writes. yserver rules from the spec: the activating write of a passive grab is checked for the grab owner, and a denial drops only those bytes (the grab activates, a sync grab freezes and stores the event, replay works); the two-event scroll stop is one batch; in key repeat the legacy release and the repeated press are checked separately and keep their order and detectable-repeat eligibility. Removed: the test-only `emit_xi2_device_changed_slave_pointer` and its tests, and `xi2_stamp_deviceid_for_source`. The input tests are table rows (`access_key_input`, `access_pointer_input`, `access_replay_input`) run through production entries, with no-policy and allow-all bytes, grab and freeze state compared for every row. Known and left for a separate change: core `AllowEvents(SyncPointer/SyncKeyboard)` does not refreeze on the next event. With no policy installed, bytes and state are unchanged.

- **2026-12-01 Access control layer, PR 4c part 1: Receive checks on input notifications (#389, merged as 3e09d8a9):** three areas. XI device notifications: XI1 and XI2 device notifications check each recipient before encoding, and a notification that is once per client uses the device as its subject. Crossings, focus, barriers and root/COW ConfigureNotify: the crossing, focus and barrier sites and the root and composite-overlay ConfigureNotify copies check their selectors, and a denied copy is a non-delivery that leaves the walk, the grab and the pointer state as allow-all left them. Native XKB: XKB notifications check their recipients with the XKB event as the description and device 1 as the subject. With no policy installed, bytes and state are unchanged. Pointer, keyboard and replay delivery follow in the next PR.
- **2026-11-24 PR #379 review round 2 (`feat/passive-grab-activation`):** rebased on master; the maintainer's second-round items. (1) A slave Motion's `child` is taken toward its pre-move target in the event-window shortcut too. (2) XI1 classes 0-6 and 8 replace the device's selection as Xorg's `CreateMaskFromList` does; classes 0-6 keep private aggregate bits 19-25. (3) DeviceOwnerGrabButton (8) shares DeviceButtonGrab's bit: exclusive per window and device, owner priority. (4) DeviceButtonGrab on a buttonless device is accepted again. (5) Core AllowEvents, XIAllowEvents and paired modes share one `AllowSome` routine (Xorg 21.1.24 `dix/events.c:1825-1926`): admission is `(thisGrabbed && frozen) || thisSynced`, the time bound comes only from the requester's own grabs, Sync from a synced-only client is a no-op, paired modes act on masters only and need `othersFrozen`, Replay on a `FrozenNoEvent` slave is a no-op. A hardware run (marco click-to-focus) found a stuck master button after `ReplayPointer` when only the master was frozen (from the per-device freeze): the replay set the already-released slave bit again, so the queued master release was refused; the replay now takes the master-only transition (Xvfb-measured regression). XTest's axis-slot guard is restored and the branch's Xorg citations are pinned to 21.1.24. Sequences measured on Xvfb 21.1.24 are request-driven regressions. Gate: workspace `xdmcp` 5223/0, lavapipe `--ignored` 778/0, `just man`, rule F 5/5. Follow-ups: XI2 recipient order and implicit owner among equal selections (Xorg: selection order, once per matching InputClients entry; yserver: hash order), slave-keyboard/XI1 grabs carry no grab time (no lower bound), XI1 AllowDeviceEvents AsyncAll over several slave grabs, XI2 slave motion coordinates, projection cost of `refresh_xi_client_selection_projection`.
- **2026-11-23 PR #379 review fixes (`feat/passive-grab-activation`):** the maintainer's five before-merge items. (1) AllowEvents(ReplayPointer/ReplayKeyboard) replays only for the client whose grab froze the device in `FrozenWithEvent`, checked before any state change (Xorg `AllowSome`); a synced-only client no longer panics the server, and a sync passive key grab now enters `FrozenWithEvent` as the pointer path does. (2) A slave Motion's `child` comes from the pre-move target it was routed from. (3) XTest DeviceValuator chunks are validated in `ProcXTestFakeInput`'s order (type, contiguity, 1..6, axis sum, detail); eight error rows match Xvfb. (4) A press the master already holds activates no master-pass grab (`UpdateDeviceState`). (5) The XI1 implicit grab owner follows Xorg's window InputClients list, now modelled explicitly per window (newest first, duplicate nodes, sticky XI1 aggregate, dont-propagate masks, server-owned node), created and freed at Xorg's request paths; DeviceButtonGrab is accepted and exclusive per window and device. 33 sequences measured on Xvfb 21.1.24 (raw client) are request-driven regressions. Oracles P1-P5, PR1-PR2, C1-C20, X1-X3 unchanged or matching Xvfb. Gate: workspace `xdmcp` 5194/0, lavapipe `--ignored` 774/0, `pointer_fanout` 5 runs under load. Follow-ups (user scope ruling): other XI1 classes creating positions, ClassFromMask aliases in GetSelectedExtensionEvents, device fields above 255, RetainPermanent/RetainTemporary close-down, duplicate nodes on XI2 and DeviceStateNotify paths, resource-hash freeing order; plus the maintainer's listed follow-ups (`host_x11` `as i16` wrap, `master_sprite_root` on macOS/Windows, UngrabButton vs AnyButton, XIPassiveGrabDevice conflicts) and post-move XI2 slave coordinates.
- **2026-11-23 Shaped siblings in shared redirect backings (Tasks 1–3, `fix/shaped-sibling-clip`):** G1 subtracts each mapped higher sibling's bounding shape clipped to its border-inclusive outer rect, while unshaped siblings keep the full rect; G2 clips pixmap-background realization through the same `ClipByChildren` shape, sibling, and mapped-child regions as solid backgrounds while preserving tile phase and 32-bit rectangles. Lavapipe regressions cover T1/T2/T6 (shape, empty-shape, unshaped, border, and move-carry cases), T3/T4/T7/T8 (shape, child, leaf, and large-coordinate clears), and end-to-end T5. T5 passes before and after remap; reverting Task 1 alone fails the client-draw hole assertion at `(10,52)`, and reverting Task 2 alone fails the post-remap hole assertion there. Gate: workspace `xdmcp` 5,089 passed / 0 failed; lavapipe ignored suite 782 passed / 0 failed; fmt, all-target Clippy with `-D warnings`, `tools/check-layout.sh` and `just man` pass; the `paint_target` lavapipe tests passed five runs under 16 busy loops. Measured against Xvfb 21.1.24: a pixmap-background parent grown over a mapped child now leaves the child alone (Xvfb `0000ff`; before: `ff0000`).
- **2026-11-23 CTM homogeneous division (branch `input-transform-matrix`):** the
  `Coordinate Transformation Matrix` now performs the same homogeneous
  divide as Pixman/XLibre's `pixman_f_transform_point` in
  `dix/getevents.c` — the full bottom row forms `w` and divides `x`/`y`,
  so `130/130/100` is equivalent to `1.3/1.3/1`; a zero `w` preserves the
  input, matching the failed pixman call. Relative motion zeroes only the
  translation column; absolute uses the full matrix. Host feel
  comparison still unmeasured.
- **2026-11-22 Async Present with a future target flips in sync (`fix/async-present-target`, #23):** Xorg's `present_vblank_create` makes a flip-capable request whose target is in the future a synced flip whatever its options, keeps that decision through re-execution and executes it one frame early (`present_vblank.c:110-122`, `present_scmd.c:232,579,770-771`). yserver executed on the same schedule but kept `PresentOptionAsync` on the scanout candidate, so Mesa adaptive vsync (swap interval −1) and Vulkan `FIFO_RELAXED` frames flipped up to a refresh early, tore, and completed one msc below their target; Mesa then aimed the next swap at the same vblank (craftfever's SuperTuxKart log, presents 2001-2008; reproduced on AMD at ~83 async flips/s on a 60 Hz output). `PendingPresentPixmap::future_target_sync` is now decided at arrival with the msc that computes the effective target and survives every deferral; `execute_present_pixmap_copy` clears Async on the scanout candidate only. Requests that arrive late or for the current msc still flip async. Scheduling, supersession, completion stamping, VRR and the KMS backend are unchanged (KMS recording-scene tests pin the synced commit, the tearing exit and VRR). Gate: workspace 5099/0, lavapipe `--ignored` 777/0, `just man`, rule F 5/5. Hardware check with SuperTuxKart on AMD and craftfever's HD 4000 pending.
- **2026-11-22 Legacy DRI3 AMD tiling (branch `fix/dri3-amdgpu-tiling`):** a
  DRI3 1.0 `PixmapFromBuffer` carries no modifier, and `gbm_bo_get_modifier`
  returns `DRM_FORMAT_MOD_INVALID` for an implicitly imported amdgpu buffer.
  yserver therefore built the Vulkan image as `LINEAR`; a client that handed
  over a legacy 2D-tiled buffer (e.g. a GPU-composited Chromium window) was
  sampled with the wrong layout and showed tiles/banding. The new
  `kms/render/backend/kms/amdgpu_import` module issues the four render-node
  ioctls directly (`PRIME_FD_TO_HANDLE`, `AMDGPU_GEM_METADATA`,
  `AMDGPU_INFO_DEV_INFO`, `GEM_CLOSE`) with nix request codes, so it builds
  on Linux, FreeBSD and OpenBSD and adds no libdrm_amdgpu runtime
  dependency. It maps the legacy GFX8 (VI/CZ) tiling fields to the matching
  `AMD_FMT_MOD` (Mesa's `gfx6_calc_modifier` encoding). The resolved
  modifier is used only when `dri3::supported_modifiers` advertises it for
  the import format/usage; otherwise the old unknown-layout path stays.
  The server still reports `DRM_FORMAT_MOD_INVALID` to clients for an
  implicit import, and `implicit_layout` stays set so direct scanout
  refuses these buffers until the resolved legacy layout is hardware-tested
  on Polaris. Tests: the new unit tests cover GFX8 2D tiling, linear, and
  unsupported families; `cargo build --release --locked --bin yserver` and
  the targeted `cargo test -p yserver --lib --release amdgpu_import` pass.
  Hardware (RX 580/Polaris, family 130): tiling `0x7406c4` resolves to
  `0x02000001d0d80400`, the Vulkan import succeeds, and a GPU-composited
  Chromium window renders correctly.
- **2026-11-22 Imported dma-buf starts in `GENERAL` (same branch, second
  commit):** `Storage::from_imported_drawable_image` tracked every DRI3
  import as `UNDEFINED`, so the first server-side transition could let the
  driver discard or re-tile content the client had already written. The
  imported storage now starts in `GENERAL`; this is independent of the
  amdgpu tiling resolution above and applies to every imported dma-buf.
- **2026-11-22 Passive grab activation, XI1 implicit grabs, XTest device motion, per-device pointer freeze (`feat/passive-grab-activation`, on #374):** passive button grabs follow Xorg's `CheckDeviceGrabs`/`ActivatePassiveGrab`. The slave pass runs over the whole window chain before the master pass; on one window the newest grab wins; core GrabButton/UngrabButton leave XI2 grabs alone. The activating press is delivered once, in the winning grab's protocol, so xfwm4 gets one XI2 press and sends one ReplayPointer. A slave activation leaves the master untouched. Replay reprocesses only the frozen device below the grab window, and the C19 guard is gone. XI1 DeviceButtonPress deliveries create per-device implicit grabs with a mask snapshot, as Xorg has done since MPX, so XTS XSelectExtensionEvent 5 now fails as on Xorg. XTest DeviceMotionNotify moves the sprite through the pointer path, with Xorg's valuator copy. The pointer freeze is per device: with only the master frozen, the slave's forms are delivered and the master part waits. Slave motion forms route from the pre-move sprite window (measured on Xvfb). Window destroy removes passive grabs before grab deactivation replays queued input. Oracle P1-P5, I1-I8 and X1-X3 match Xvfb, with C1-C20 unchanged; XTS has no regressions against master, and six purposes now match Xvfb. Gate: workspace 5150/0, `--ignored` 774/0. Follow-ups: XI2 slave event coordinates are still post-move; idle/DPMS and barrier preprocessing repeat at thaw; the XI2 passive grab mask is stored as 0xFFFFFFFF.
- **2026-11-21 GLX single-buffered visual (#375):** GLX 1.0 `glXChooseVisual` defaults `doubleBufferMode` to `False`, unlike `glXChooseFBConfig` (`GLX_DONT_CARE`); yserver only advertised double-buffered, visual-backed GLX configurations, so a GLXPixmap client that did not request `GLX_DOUBLEBUFFER` could not select a visual. Choosing a double-buffered visual instead sends Mesa's rendering to a private back buffer, and `glXSwapBuffers` is a protocol-mandated no-op for GLXPixmaps, so the X pixmap stayed black. Pixel sharing itself was already correct: GLX 1.3 `glXCreatePixmap` with the visual-less single-buffered FBConfig `0x104` updates the X pixmap (`XGetImage` saw the cleared colour). The fix adds `SINGLE_BUFFER_VISUAL` (`0x109`) and FBConfig `0x106`, a single-buffered depth-24 TrueColor visual whose attributes mirror the root config; keeping it on its own visual preserves the #96 rule that one visual maps to exactly one config. The setup reply and RENDER `QueryPictFormats` advertise the third depth-24 visual, `GetVisualConfigs` returns the single-buffered entry, and `GetFBConfigs` keeps the visual-less `0x104` native-pixmap config ahead of it so QtWebEngine's existing choice is unchanged. Tests: `cargo test --all-targets --locked`, `cargo clippy --all-targets -- -D warnings`, and `cargo +nightly fmt -- --check` pass. HW (RX 580, i3): `glXChooseVisual` with the wallpaper's single-buffer attributes selects the new visual `0x109`, and `spectrum-wallpaper` now renders into its GLXPixmap/root pixmap instead of the invisible back buffer. The client's per-frame `_XROOTPMAP_ID` swaps make fastcompmgr log `root background pixmap is valid.` and repaint the whole screen every frame, which flickers; that is a separate client/compositor interaction, not a GLX pixel-sharing failure, and the static `feh` wallpaper is stable.
- **2026-11-20 Per-device implicit pointer grabs (`feat/per-device-implicit-grabs`, on #373):** each pointer device now holds its own implicit grab, as Xorg's `ActivateImplicitGrab` does. The master grab comes only from core and XI2 master-form deliveries. An XI2 slave-form press installs an implicit entry in `xi2_pointer_grabs` without detaching the slave, and it ends on the release that empties that slave's own buttons. Each grab snapshots the XI2 mask of its own device. Wheel button suppression follows the grab of the form being encoded. Ending a slave implicit grab (release, XIUngrabDevice, destroy, disconnect, device removal, unmap) is a bare removal that leaves other grabs' freeze holds, cursor and attachment alone. UnmapWindow and UnmapSubwindows now end slave grabs on unviewable windows, and replay input queued under a torn-down explicit or passive slave grab (`ComputeFreezes`). XI1 GrabDevice answers AlreadyGrabbed over an XI2 slave grab. Disconnect force-thaws only when no grab is live in any slot (a pre-existing defect). Measured: I1-I4 and I6-I8 match Xvfb 21.1.24, and C1-C20 are unchanged from #373 (`docs/superpowers/findings/2026-11-19-per-device-implicit-grabs-measurements.md`). Gate: workspace `xdmcp` 5,089 passed / 774 ignored; lavapipe ignored suite 774 passed; `pointer_fanout`, `grab` and `xi2_grabs` passed 5 runs under 16 busy loops. Still pending: XI1 implicit grabs (I5, their own PR), the C19 replay gate and XI2 passive activation (next stacked PR), and hardware acceptance (Enlightenment and Qt6 drags).
- **2026-11-18 Pointer routing aligned with Xorg (`feat/pointer-routing-xorg`):** under an owner-events grab, pointer delivery is decided per window in XI2, XI1, core order, only the grab client receives, and the event falls back to the grab window with the child toward the sprite when nothing was delivered naturally. The slave and master forms use the grab on exactly their own device; smooth-scroll Motion and scroll-stop share one per-form decision with no core form; a foreign XI2 selector gets no Motion during a core implicit grab; XI1 device events keep MORE_EVENTS when a DeviceValuator follows. The fixed branch matches 23 client cases measured on Xvfb 21.1.24, plus C15's named Rust regression (`docs/superpowers/findings/2026-11-16-pointer-routing-xorg-measurements.md`); scroll expectations cite `../xserver`. The final review fixes synchronous XI2 passive-grab activation/replay and sibling-window form routing (C19/C20). Known differences: Enter/Leave crossings (out of scope) and C18, where direct XTest device motion does not move the sprite in yserver. Per-device implicit grabs for slave forms (a slave release after the pointer moves to another client's window follows the pointer, unchanged from master) go to their own PR. A second master device stays unreachable (AddMaster answers BadAlloc).
- **2026-11-17 RANDR user modes (#360):** CreateMode, DestroyMode, AddOutputMode and DeleteOutputMode follow Xorg 21.1.24 (check order, errors, errorValues, events; measured on Xvfb). User modes are server-owned and live in `ServerState`, outside the backend-rebuilt `RandrState`; one `RandrView` projection feeds replies, events, checks and the RANDR 1.0 view. The CRTC's current mode is matched by full timing as `xf86RandRModeMatches` (backend lists first). KMS programs a user mode from its timing as `drmmode_ConvertToKMode`; change detection compares full timing; the mode survives rescans, VT switches and DPMS. Surface hosts resize; nested and rootless answer `RRSetConfigFailed`. Side fixes: KMS RANDR ids moved out of the fixed server XIDs (the counter's 256th id was the root window), `RRScreenChangeNotify` now carries the RANDR 1.0 `sizeID`, mode replies carry hskew and all 14 mode flags. Plan: [`plans/2026-11-17-randr-user-modes.md`](superpowers/plans/2026-11-17-randr-user-modes.md). HW (RX 6800, XFCE, two DP/HDMI outputs): a new 1600x900@50 mode programmed and reported under its user id, kept across VT switch and DPMS; a 2000 MHz mode refused with `RRSetConfigFailed`, output kept lit. Not yet run: a user mode with a listed mode's exact timing (unit-tested only), a two-GPU box, and the reporter's EDID-less VGA output. Seen at VT resume, not specific to user modes (also on the output without one; not compared against master): "hidden cursor plane detach failed … EINVAL" (#249 path).
- **2026-11-11 Access control layer, PR 4a: event send and receive checks:** `AccessPolicy::send` and `receive` expose the sender/recipient, subject window or object, optional device, and borrowed `EventBatch`; the batch carries core type codes without the send-event bit and extension/XI event metadata. Core `SendEvent` and XI1 `SendExtensionEvent` check the sender at each candidate and check selected recipients, with receive-denied propagation following the documented Xorg delivery results. With no policy installed, existing client-visible bytes and errors are preserved. **Open Xorg validation findings:** yserver's XI1 validation accepts any nonzero `propagate` value and omits Xorg's event-range check and zero-event early return (`Xi/sendexev.c:145-166`); its XI resolver has no effective-focus stop (`Xi/exevents.c:2962-2971`). Core `SendEvent` checks `propagate` in the dispatcher before destination resolution, while Xorg checks it after resolution (`dix/events.c:5563-5569`). These differences remain unchanged. Gate: default workspace 4,819 passed / 769 ignored; `xdmcp` workspace 4,933 passed / 769 ignored; ignored suite 769 passed. `access_*` tests passed five runs under 16 busy-loop workers (255 passed, 1 ignored per run); all Clippy variants, Windows GNU and FreeBSD checks, layout, and man generation passed.
- **2026-11-15 Access control layer, PR 4b: Receive checks on core notifications (#369):** Create, Map, Unmap, Reparent, Configure, Gravity, MapSubwindows, UnmapSubwindows and Circulate notifications now check each existing recipient against its delivery window before encoding; the 47 existing core notification delivery/interception sites are covered. Cross-parent reparent retains its three-target event order; denials suppress only the selected delivery and leave resource/backend operations intact. `GraphicsExpose`/`NoExpose` (13/14), core `MappingNotify` (34, including forms emitted by XI/XKB mapping changes), and direct `SelectionNotify(None)` failure results remain exempt. These paths retain their existing direct writers; no generic output-buffer parsing was added. **Open gap:** `ResizeRedirect` is selectable, but ConfigureWindow has no `ResizeRequest` producer or encoder, so its no-policy behavior is unchanged and it remains a separately tracked gap; when a separate fix adds the event, its subject is the resized window and a denied Receive still counts as delivered. PR 4b covers core notifications only; the remaining PR 4c–4e input, XI/XKB, extension, Present/SHM/SYNC, RANDR and RECORD work is still outstanding. This entry does not mark PR 4 complete. Follow-up: a ConvertSelection with no owner now goes to the issuing client (bridge conversions still go to the host queue), resource-access tests now fail on any unexpected policy call (including Receive, also through the SYNC wrappers), and the no-policy tests compare against independently built expected bytes and no longer call other tests.
- **2026-11-10 Access control layer, PR 3c-ii: resource checks for RANDR, Xinerama, RECORD and MIT-SCREEN-SAVER:** Xorg is the behavioral reference for these request sites and access modes. The one mode difference is RANDR output/provider property reads with delete: yserver asks `READ | WRITE`, while Xorg asks `WRITE`. ScreenSaver attributes are deferred work of the installing client; activation checks effective resource operands as that client and replaces a denied operand with its neutral value without an error. XRes and RECORD client specifiers remain deferred to PR 5. Gate: default workspace 4,791 passed / 769 ignored; `xdmcp` workspace 4,905 passed / 769 ignored; ignored suite 769 passed. All four clippy variants, Windows GNU and FreeBSD checks, layout and man generation passed. The `access_*` tests passed five loaded runs (227 passed, 1 ignored per run).
- **2026-11-10 GLX `DestroyPbuffer` and MIT-SHM `CreatePixmap` prior defects:** `DestroyPbuffer` releases the core pixmap only when the removed GLX drawable record is a pbuffer, preserving unrelated pixmaps and the existing `DestroyPixmap` / `DestroyWindow` behavior. `CreatePbuffer` validates that its XID is client-owned and unused before policy checks, returning `BadIDChoice` without creating anything when invalid. MIT-SHM `CreatePixmap` now validates the segment and its byte range before backend allocation; a missing or undersized segment therefore returns the same `BadValue` without leaking a pixmap, and the valid path allocates and uploads once. The `MakeCurrent` context-0 form with nonzero drawables is not a defect: GLVND returns success with tag 0 before Xorg's drawable `BadMatch` path, and yserver already does the same. Gate: workspace tests (4,847 passed; 769 ignored), ignored suite (769 passed), both clippy commands, FreeBSD cross-check, layout and man generation passed. GLX (43 tests) and SHM (10 tests) each passed five runs under 16 CPU load loops. Mutation and gate details are in the task report.
- **2026-11-09 Access control layer, PR 3c-i: resource checks for SYNC, Present, DRI3, MIT-SHM and GLX:** checks use the shared resource resolver and policy path, with XLibre's modes and the existing operand-validation order. With no policy installed, requests keep their existing replies, errors, events, backend calls and partial effects. System SYNC counters and RANDR CRTCs/providers are policy-visible with owner `SERVER_OWNER`; GLX context tags, screens, visuals and FBConfigs are not resources. SYNC priority and XI client-pointer operands resolve across every resource kind in deterministic order, while `KillClient` keeps `resource_owner`'s narrower lookup (a colormap or extension-only id still answers `BadValue` before an access check, unlike Xorg's `dixLookupClient`). Xorg aliases a GLXWindow under its X window id, so `MakeCurrent` / `SwapBuffers` there ask `WRITE` on the GLX drawable; yserver tracks only the GLX id, so it asks `GET_ATTR` on the core window. The `MakeCurrent` release form with context 0 asks nothing. Remaining policy-visible differences: `SetCounter` / `ChangeCounter` / `DestroyCounter` on system counters answer `BadAccess` before the policy is asked (Xorg asks first, with the same client error), and Present `SelectInput` with mask 0 and a new event id asks `CREATE` for a selection Xorg would not allocate. `ChangeAlarm` keeps fields applied before a denied counter, as it does for a missing counter; a denied Present notify window returns the policy error before anything is presented. New-object checks precede their first allocation or insertion, with MIT-SHM `CreatePixmap` freeing a successful allocation if its later segment check denies. The two remaining findings in this area at the time were fixed on 2026-11-10; see the entry above.
- **2026-11-09 DetectableAutoRepeat and XI2 key repeat (#355):** measured on the NVIDIA test server, holding Tab produced 64 `KeyPress` / 64 `KeyRelease` events without XKB DetectableAutoRepeat; enabling it returned “supported, set” but still produced 21 of each, so Proton games treated the repeat as a turbo key. KMS repeat delivery now preserves the existing release/press pair through admission, XKB, grabs and frozen replay, then filters it per recipient: a flagged core/XI1 client does not receive the synthetic release, an XI2 client receives no synthetic release and its repeat press carries `XIKeyRepeat`, and unflagged clients keep today's event bytes and order. The skipped release retains its existing server-side effects; this is the accepted divergence from Xorg's single-press model. `PerClientFlags` is stored per client and follows Xorg's validation order. Hardware follow-up is the `repeat-probe`, Marvel Rivals Tab, and MGSV check. Plan: [`plans/2026-11-09-detectable-autorepeat.md`](superpowers/plans/2026-11-09-detectable-autorepeat.md).
- **2026-11-09 Access control layer, PR 3c-i: resource checks for SYNC, Present, DRI3, MIT-SHM and GLX:** checks use the shared resource resolver and policy path, with XLibre's modes and the existing operand-validation order. With no policy installed, requests keep their existing replies, errors, events, backend calls and partial effects. System SYNC counters and RANDR CRTCs/providers are policy-visible with owner `SERVER_OWNER`; GLX context tags, screens, visuals and FBConfigs are not resources. SYNC priority and XI client-pointer operands resolve across every resource kind in deterministic order, while `KillClient` keeps `resource_owner`'s narrower lookup (a colormap or extension-only id still answers `BadValue` before an access check, unlike Xorg's `dixLookupClient`). Xorg aliases a GLXWindow under its X window id, so `MakeCurrent` / `SwapBuffers` there ask `WRITE` on the GLX drawable; yserver tracks only the GLX id, so it asks `GET_ATTR` on the core window. The `MakeCurrent` release form with context 0 asks nothing. Remaining policy-visible differences: `SetCounter` / `ChangeCounter` / `DestroyCounter` on system counters answer `BadAccess` before the policy is asked (Xorg asks first, with the same client error), and Present `SelectInput` with mask 0 and a new event id asks `CREATE` for a selection Xorg would not allocate. `ChangeAlarm` keeps fields applied before a denied counter, as it does for a missing counter; a denied Present notify window returns the policy error before anything is presented. New-object checks precede their first allocation or insertion, with MIT-SHM `CreatePixmap` freeing a successful allocation if its later segment check denies. Existing findings retained: a missing-segment `BadValue` in MIT-SHM `CreatePixmap` leaks its allocation, and `DestroyPbuffer` can free a same-XID core pixmap without a GLX record.
- **2026-11-09 solid fills as one instanced draw (#155, branch `feat/instanced-solid-fill`):** spec `docs/superpowers/specs/2026-11-08-instanced-solid-fill-design.md`, plan `docs/superpowers/plans/2026-11-08-instanced-solid-fill.md`. A `RecordedFillRect` (normal full-plane-mask GXcopy fills such as `PolyFillRectangle`, and the spans core text is drawn with) was emitted with `vkCmdClearAttachments`, one clear rectangle per rectangle. On Ivy Bridge, hasvk runs a full BLORP operation per clear rectangle; without batch chaining on gen7 it grows one batch buffer past its 128 MiB pool classes and crashes (`x11perf -rect10`, `-ftext`, `-fitext`), and the same per-rectangle cost was the core-font stutter. The fill now uploads its rectangles to the frame upload arena as instances and draws them with one `vkCmdDraw(4, N)` through a per-format pipeline without logic op or blending (new `solid_fill.vert`, the existing `logic_fill.frag` and push layout). Pixels are unchanged. Every `logic_fill` case (depth-1 GXcopy included), the CPU fallbacks and the scene background clear are unchanged. The bottom-left vertex is moved 1/16 px: coverage stays exact, and it keeps llvmpipe off its linear rasterizer path, which reads the push-constant colour from the wrong offset for a full 1x1 destination (Mesa issue https://gitlab.freedesktop.org/mesa/mesa/-/work_items/16828). x11perf `-repeat 2 -time 3`, master `68fa4be2` → this branch: AMD Raphael (RADV) `-rect1` 3.98M → 28.0M/s, `-rect10` 3.98M → 27.7M/s, `-ftext` 365k → 2.55M/s, `-fitext` 363k → 2.52M/s (×7), `-rect100` 1.56M → 1.46M/s, `-rect500` 69.2k → 67.4k/s (GPU-bound in both); NVIDIA RTX 5060 Ti `-rect1`/`-rect10`/`-ftext`/`-fitext` +6 to +11%, `-rect100` 8.53M → 7.37M/s and `-rect500` 615k → 329k/s: NVIDIA resolves attachment clears on a path that does not use the shader (154 Gpix/s at 55% GPU busy), and a shaded draw tops out at about 80 Gpix/s, so only fills of very large total area lose, by microseconds per full-screen fill.
- **2026-11-08 VRR cursor hold lifts while the direct client is idle (branch `feat/vrr-cursor-idle`):** spec `docs/superpowers/specs/2026-11-08-vrr-cursor-idle-design.md`, plan `docs/superpowers/plans/2026-11-08-vrr-cursor-idle.md`. With VRR on, a cursor move is held for the next direct frame (or the 33 ms deadline) only while the direct-scanout owner on that output presented within the last 100 ms. Once the client is idle a move is committed on its own, and the next Present brings the hold back. Before this, the cursor moved at about 30 Hz over a still Steam image or a paused Discord video. VRR itself, the property retry and the gamma path are unchanged. On the spike build `87af70d6` (48–240 Hz panel): NVIDIA RTX 5060 Ti with `--vrr all`, smooth cursor over a still Steam image and a paused Discord video, 48 Hz while still and 240 Hz while moving, no brightness change; AMD Raphael with `--vrr`, a paused fullscreen mpv gave 238–240 cursor-only commits/s while moving with motion-to-visible p99 4.5–5.4 ms.
- **2026-11-06 Access control layer, PR 3b: resource checks for RENDER, SHAPE, XFIXES, Composite, DAMAGE and input operands (#343, by ariel3259):** second part of the series' PR 3, after #342; plan `docs/superpowers/plans/2026-11-06-access-control-pr3b.md`. Only check sites on #342's helpers (`check_resource`, `AccessContext::owner`, `RequestOpcodes::for_request`, the shared `return_on_access_denial!`), with #342's rules: each check right after its operand's own validation, `SERVER_OWNER` unchecked, an operand we never validated checked only when its id resolves. Covers every RENDER, SHAPE, XFIXES, Composite and DAMAGE request, and the window, cursor and barrier operands of XInput, XKB `Bell` and XTEST (device operands are PR 5). Modes are XLibre's; PictFormats are not checked (a static server table with no owner). Retained cursors: `free_cursor` keeps a host cursor a window still shows and its name keeps matching (d746bc3c), so the resource table now records, per host cursor, the XID and owner it was first bound under (a `ChangeCursor` alias does not replace it) until the backend releases it; because a disconnected owner's XID base can be recycled while its cursor is still shown, the owner belongs to the instance: `ResourceTarget` gains `owner` (`None` everywhere else) and policies read `AccessContext::target_owner`. `GetCursorImage`, `GetCursorImageAndName` and `ChangeCursorByName` use it; a server cursor is not checked. Derived targets, each checked and skipped on denial while the request succeeds: the children of `RedirectSubwindows`/`UnredirectSubwindows` (the parent's rule for future children is unchanged), each Damage `DAMAGE Add` would accumulate into, each cursor `ChangeCursorByName` matches. `XIBarrierReleasePointer` keeps XLibre's sequential shape: a denied entry reports the policy's error after earlier releases took effect. Built on #347 (CompositeGlyphs glyphset switches and CreatePicture's alpha map and clip mask now reach the renderer as backend handles), split out of this PR: each glyph switch is validated and access-checked in stream order in the same translation pass; an invalid looked-up switch returns `BadGlyphSet`, and no drawing occurs. Tests: split by area as #342 asked, in `process_request/tests/access_{render,cursors,composite_damage,input}.rs` plus the SHAPE/XFIXES and RENDER files; review round 1 compacted every row to at most three lines and moved the colormap and GC/font/pixmap/cursor groups to `access_colormap.rs` and `access_gc_font.rs` (`access_resources.rs` 4,150 lines). Review round 1 also: the retained-cursor record lives until the backend destroys the cursor (`Backend::cursor_alive`; KMS: while `cursor_records` holds it, so a grab, root or animation-frame cursor keeps its owner; host handles are monotonic), six sites moved to XLibre's check order (ExpandRegion, CompareCursor, XIWarpPointer, XFIXES SelectSelectionInput/SelectCursorInput, Composite (Un)Redirect*, CreatePicture), and `XISetClientPointer` asks `MANAGE`. `RecordingBackend` now records the RENDER, `xkb_proxy` and `query_pointer` calls these sites can make, so a denial row sees a premature backend effect. Hardware (AMD Raphael, NVIDIA 5060 Ti): identical to the #342 binary, including `x11perf -aa10text -rgb24text` within 1%. Open, not caused here: x11perf's antialiased text draws as dark cells with light strokes and squeezed `rgb24` rows on both GPUs, identically with the #342 binary; desktop text looks right, so something specific to that case differs, still unmeasured. Not yet: 3c (SYNC, Present, MIT-SHM, DRI3, GLX, RANDR, RECORD, …), send/receive (PR 4), device and client hooks (PR 5), the selection hook.
- **2026-11-06 Access control layer, PR 3a: resource and property checks for core requests (#342, by ariel3259):** third PR of the series designed in #320 (spec `docs/superpowers/specs/2026-10-30-access-control-layer-design.md`), after #328 (interface, admission, lifecycle, server hook) and #334 (extension access and dispatch checks); plan `docs/superpowers/plans/2026-11-05-access-control-pr3a.md`. `AccessPolicy` gains `resource(ctx, client, target, mode)` and `property(ctx, client, window, property, mode)`, both allow by default; `ResourceTarget` carries id, `ResourceKind` (24 kinds, extensions included) and, for a creation, the parent and owner. `AccessContext` gains `owner(id, kind)` (server objects answer `SERVER_OWNER`; `resource_owner` is unchanged), `is_root` and `atom_name`. Modes are XLibre's per site; policies see a core request's minor opcode as 0 (`RequestOpcodes::for_request`, as Xorg's `client->minorOp`). Each check sits right after its operand's existing validation, so a denied operand reports with a missing one's precedence; a creation is asked after all validation and before the first allocation; an operand we never validated is checked only when its id resolves (no new validity errors). Calls made as `SERVER_OWNER` (screensaver) are not checked. Denials that are not errors: a denied `MapWindow` `Show` maps nothing and answers `Success` (XLibre); `DestroySubwindows` stops at a denied child without an error; `MapSubwindows`/`UnmapSubwindows` skip it; `CirculateWindow` does not restack it; `ListProperties` leaves out a denied property. Not yet: extension sites (3b: RENDER, SHAPE, XFIXES, Composite, DAMAGE, XI/XKB/XTEST operands; 3c: SYNC, Present, MIT-SHM, DRI3, GLX, RANDR, RECORD, …), send/receive (PR 4), device and client hooks (PR 5), the selection hook. Bug fix in the same PR: a write into another client's existing XFIXES region or DAMAGE parts region made the writer its owner, so the region vanished when the writer disconnected; owners are now kept. Present `SelectInput` on another client's or another window's event id answers `BadMatch` (`present_select_input`, `present/present_event.c:221`). Still divergent: XFIXES writes to a nonexistent destination create it (Xorg: `BadRegion`); Present mask-0 removal. No policy ships yet, so nothing changes for clients; an allow-all policy costs nothing measurable on a `PolyPoint` loop (`bench_poly_point_with_and_without_policy`, ignored). Tests: `process_request/tests/access_{resources,grabs,properties}.rs`, one deny row and one record row per site; `access_resources.rs` is 5,919 lines against the 6,000 test-file ceiling (`tools/check-layout.sh`) — 3b is asked to use one-line rows and split by area.
- **2026-11-05 VidMode gamma writes (#263, by SetZero):** supersedes the read-only VidMode policy of the 2026-07-28 entry. A local client's `SetGamma`, `SetGammaRamp` and `LockModeSwitch` now apply, as on Xorg's modesetting server (Wine calls `XF86VidModeSetGamma` with no error handler, so the old `ClientNotLocal` ended it); mode setting (ModModeLine, SwitchMode, AddModeLine, DeleteModeLine, SwitchToMode, SetViewPort) keeps `ClientNotLocal`, and remote clients are still refused. VidMode's gamma is a per-screen 1024-entry table (`backend::gamma::VidModeGammaTable`, Xorg's `ComputeGamma`/`ComputeGammaRamp`); the KMS backend loads every live output's LUT with the output's RandR ramp on top of it (`xf86RandR12CrtcComputeGamma`), on every path that reloads gamma, so `RRGetCrtcGamma` still reports the RandR ramp. A RandR ramp of another size is resampled to 1024 entries first (within one 8-bit step of Xorg). `GetGammaRampSize` is 1024 and `GetGammaRamp` returns the table. Gamma values survive a server reset, as `pScrn->gamma` does. Hardware-checked with `xgamma` and `xrandr --gamma` on two outputs (AMD 6900HX): both outputs change (a busy output gets the LUT in its next scene commit, so only the idle one logs `kind=gamma-only`), and the correction survives a VT switch. Follow-up: report a RandR gamma size of 1024 like modesetting.
- **2026-11-04 Windows DPI awareness (branch `feat/windows-dpi`):** yserver.exe's manifest (`yserver.rc`, RT_MANIFEST 1) makes it per-monitor DPI aware v2 (and pulls in common controls v6); `windows/scale.rs` falls back to `SetProcessDpiAwarenessContext` without it. Every Win32 coordinate is now a device pixel: a logical pixel (96 DPI) plays the macOS point, DPI/96 the backing scale, and `surface/resize.rs` `PixelScale` reuses macOS's `copy_factor`/`x_per_point` unchanged, so Auto rounds the backing (125% → 1, 150%/175% → 2, the same as macOS at backing 1.5) and the copy factor stays an integer (NEAREST, sharp). X size = client device pixels / factor (floored); pointer = device / factor; cursor images are blown up by the factor; rootless swapchains blit at the factor (`RootlessHost::copy_scale`, 1 on macOS). Rooted `WM_DPICHANGED` takes the suggested rect (same logical size, as macOS keeps points) and posts the new size/factor/mm at once; rootless uses one global factor from the primary (D2) and answers `WM_GETDPISCALEDSIZE` with the same client size, so X geometry survives a DPI change. Output mm: the monitor's EDID (`QueryDisplayConfig` target path → SetupAPI `EDID`, parsed by `surface/edid.rs`), else device pixels at the effective DPI; the core screen keeps 96 DPI as on macOS. The Settings dialog lays out at its DPI (rebuilt on `WM_DPICHANGED`) and has the Scale list back (applies at restart, as on macOS). Measured on the Win11 VM (1600x1200, no EDID) at 100/150/200%, rooted and rootless: sizes, menu clicks and `xrandr` mm as computed. Not covered: two monitors of different DPI, a real EDID.
- **2026-11-04 Windows clipboard (branch `feat/windows-clipboard`):** the macOS bridge (`surface/clipboard`) now runs on Windows too; `windows/clipboard.rs` is only the `Pasteboard` shim over `CF_UNICODETEXT`, rooted and rootless. Windows has no `socketpair`, so `Message::InternalClient` carries a `Transport` and the bridge's pair there is loopback TCP from a one-shot listener (accepted peer checked against our connect; fd passing off). `GetClipboardSequenceNumber` is the change count the bridge polls, so no `WM_CLIPBOARDUPDATE` listener and no delayed rendering. Line endings and UTF-16 live in `surface/clipboard/text.rs`. Measured on the Win11 VM: another process (clipboard history, presumably) often holds the clipboard open >200 ms right after a change; a busy read bumps the change count's high half so the next poll retries, but the bridge drops CLIPBOARD for that one poll. Still CLIPBOARD only, no PRIMARY.
- **2026-10-31 xhost host access control (#305, branch `feat/xhost-access-control`):** spec `docs/superpowers/specs/2026-10-30-xhost-access-control-design.md`, plan `docs/superpowers/plans/2026-10-30-xhost-access-control-plan.md`. ChangeHosts, ListHosts and SetAccessControl act on real state. The host list is consulted only after the cookie fails, and only for Unix clients: `si:localuser`/`si:localgroup` match the peer's uid / primary gid (`SO_PEERCRED`, `getpeereid`), `local:` opens local access, `xhost +` disables the check. TCP is never admitted by the list (Xorg admits it after `xhost +`); `si:hostname`/`si:ipv6` entries, and `inet:` entries that are not one of our own addresses, are stored and listed but admit nobody, with one warning; with `-listen tcp`, an entry for one of our own addresses (or an empty `local:`) admits Unix clients, as Xorg's `selfhosts` do. Each client keeps its peer uid/gid/pid (`ClientState.peer`). `local_open` and the list are generation-tagged: a reset closes local access and reloads the auth file, and an older generation's connection cannot write. Deliberate differences from Xorg: `#<num>` ids are not truncated to `int` (`#4294967296` never matches root); `AddLocalHosts` is not mirrored; ListHosts stops at 65535 entries so the count and data agree; `-ac` stays ignored. A reset also drops every loaded cookie before the forced reload, as Xorg's `MitResetCookie` does (`os/mitauth.c:87-97`); reloads within a generation stay additive (branch `fix/cookies-reset`, 2026-11-03). The read and manage access checks (`may_read_access`, `may_manage_access` in `process_request/misc.rs`) are the hook points for SECURITY. vng scenario `xhost` (nightly) passes on yserver and Xorg; hardware-checked under `starty` on an AMD 6900HX. The non-Linux credential code is compiled only by CI.
- **2026-10-31 Present event-space and frozen CRTC clock (branch `fix/present-event-space`):** Present uses one tagged next-vblank wake per CRTC for future work, in addition to its idle wake: two arms in steady operation. A same-CRTC modeset can clear the local watch while an old kernel event remains unread, so repeated modesets have no strict upper bound. A CRTC whose accepted kernel vblank arm stays silent for one second switches to a software clock at the mode refresh rate, keeping Present completion and buffer retirement moving. Measured NVIDIA 615.78.08: DP-3 froze after i3's `xrandr` sequence; no `ENOMEM`, Alacritty/Firefox/Steam without lag, glxgears at 240 fps, smooth mpv, a completed CS2 match, and a 46-minute session. Without `xrandr`, frozen detection did not occur. AMD Raphael with two outputs, VRR, and picom GLX: no frozen detection and no `ENOMEM`.

- **2026-10-29 direct scanout of a compositor's server-created Present pixmaps (branch `feat/server-pixmap-scanout`):** spec `docs/superpowers/specs/2026-10-29-server-pixmap-direct-scanout.md`, plan `docs/superpowers/plans/2026-10-29-server-pixmap-direct-scanout-plan.md`. Marco's XRender compositor `PresentPixmap`s an `XCreatePixmap`'d root-sized buffer to the COW; Xorg flips it (`tools/present-watch.c`: 301 flips / 10 s on fuji), we copied it and recomposed the whole screen. Now a root-sized depth-24 source Presented to the COW (or an eligible descendant) is promoted once to linear exportable storage (allocate → export → AddFB2 → TEST_ONLY, swap only on success) when its A/B rotation is identified, and then flips through the M2 path as a Root owner with an explicit `IN_FENCE_FD` from our own writes. An external export (DRI3/GLX) disqualifies the pixmap permanently; a DRI3 reply for an on-screen buffer is deferred until every plane left it (250 ms deadline → safe teardown). Caps: 4 failures per topology epoch, success token bucket (burst 8, +1 per 30 s, reserved per rotation), 4 live promoted drawables. Hardware, fullscreen 1080p YouTube under MATE: fuji (i5-7200U, anv) GPU Render/3D 63.8% @655 MHz → 43.3% @467 MHz (Xorg 38.8% @392 MHz), server CPU 15.7% → 9.5%, 0 dropped frames; vaio (Haswell, hasvk) GPU ~4.6x → ~2.5x Xorg busy×clock, CPU 12.8% → 8.8%; silence (RX 6800, two outputs, one 5120x1440 buffer on both CRTCs) flips, re-promotes after `xrandr` output off/on and a compositing toggle; Asahi (apple_drm, no cursor plane) flips, unflips when the pointer shows. Promotion is synchronous: 6–8 ms per buffer on fuji/vaio, 0.4–1.9 ms on RADV/Asahi (one 14.8 ms outlier); `server_promote_present_us_max` is declared but not filled. Fence: no CPU-wait fallback warning on i915, hasvk, RADV or apple_drm. NVIDIA: never a candidate in the tested session (`candidates=0`). Not covered: depth-32 sources, tiled modifiers, NVIDIA/GBM allocation, unredirected client windows.

- **2026-10-29 Present completions on devices without vblank ioctls (master `89cb14be`):** nvidia-drm 580 returns `EOPNOTSUPP` for `CRTC_GET/QUEUE_SEQUENCE` and for legacy `WAIT_VBLANK` (`tools/vblank-probe.c`), and reports `frame=0` in flip events. With two monitors, marco's Present bound to the idle output held its CompleteNotify forever (that output never flipped, so its software MSC never advanced) and MATE froze 1–2 s after start, since v1.8.0 at least. Arming now tries `QUEUE_SEQUENCE`, then `WAIT_VBLANK` (Xorg `modesetting/vblank.c` order), then a per-CRTC software vblank at the mode's refresh interval. Xorg instead completes immediately on `EOPNOTSUPP` (`present_scmd.c`); we pace. HW-verified on the GTX 1050 with two outputs.

- **2026-10-30 per-output VRR:** Each output with a capable connector independently enables VRR while its own fullscreen client scans out directly and asks for it. Several monitors can use VRR at once; others keep their fixed refresh.

- **2026-10-25 VRR adaptive sync (branch `feat/vrr`):** off by default; `--vrr` honors `_VARIABLE_REFRESH` format 32, one item, nonzero for client-owned direct scanout on one capable output, including live changes. In design revision 2.1, an idle clear uses only the live direct frame and is skipped when there is none. `--vrr all` ignores the property on `nvidia-drm` and applies the NVIDIA and Mesa application lists; on other drivers it behaves like `--vrr`. Animated cursors commit each image change, which starts a refresh (Adwaita's watch over a 100 fps video: 100–240 Hz); cursor moves otherwise wait for a direct frame or the 33 ms deadline while the client draws (since 2026-11-08, not once it has been idle for 100 ms). Hardware-validated on AMD Raphael and NVIDIA RTX 5060 Ti (48–240 Hz panel). `starty` passes arguments after `--` to the server.

- **2026-10-27 per-output direct scanout:** a client covering exactly one monitor can scan out on that output while all other outputs continue composing at their own rates; there is no monitor-count limit. A whole-screen window retains grouped direct scanout when every output is on the primary device and refresh rates are within 0.5%. A Present selecting another monitor's CRTC is composed. Tearing has one direct owner at a time and may belong to a fullscreen client on one monitor while other monitors are on. A second client asking to tear stays direct with synchronized flips until the current owner releases tearing; a paused owner keeps tearing. Under a compositing desktop, direct scanout and VRR require the compositor to unredirect fullscreen windows. On Cinnamon, enable `org.cinnamon.muffin unredirect-fullscreen-windows` (`true`) in System Settings → General → “disable compositing for full-screen windows”; it is off by default, and while off Muffin composites the game and the monitor stays at maximum refresh. A measured Cinnamon limitation, also seen on Xorg and reported in [linuxmint/cinnamon#12687](https://github.com/linuxmint/cinnamon/issues/12687), is that a system-tray icon (such as Steam's, present when a game is launched through Steam) creates an override-redirect window above the fullscreen game, preventing Muffin from unredirecting it and keeping VRR off. Desktops without a compositor, such as i3, are unaffected.

- **2026-10-23 PRIME probe helper without `DISPLAY` (branch `fix/probe-helper-display`):** the disposable
  probe helper inherited the server's `DISPLAY`. The NVIDIA Vulkan ICD connects to it, so a server started with
  `DISPLAY` set to itself deadlocked a copied-route `RRSetCrtcConfig` under xrandr's `GrabServer` until the 30 s
  watchdog (measured, RTX 5060 Ti + Raphael). The helper now runs without `DISPLAY`: the same run enables HDMI-1 in
  0.83 s with no X connection from the helper (master: 30 s, watchdog, `Configure crtc failed`). Plan:
  [`plans/2026-10-23-probe-helper-no-display.md`](superpowers/plans/2026-10-23-probe-helper-no-display.md).
- **2026-10-23 gamma through atomic `GAMMA_LUT` (branch `feat/gamma-atomic-lut`):** the gamma LUT moves from the
  legacy `SETGAMMA` ioctl (a blocking atomic commit the kernel builds itself, which also clears `DEGAMMA_LUT`/`CTM`) to
  a `GAMMA_LUT` blob of the legacy size on the CRTC's next vsync commit, or its own nonblocking commit when nothing is
  in flight. `SETGAMMA` is removed (no target driver has legacy-only gamma; nvidia-drm got both in 545); a CRTC without
  `GAMMA_LUT` reports gamma size 0. On an active CRTC (a page-flip event received within two refresh periods; the
  receipt time, because nvidia-drm 615's flip UST is ~0.97 s behind `CLOCK_MONOTONIC`) the LUT waits up to one
  refresh period for the next frame commit; a LUT that cannot go out at once gets the same deadline on an idle CRTC.
  The RANDR gamma size does not change (#263 territory). Review round (#293): while DPMS is off a LUT only stays
  pending and goes out on wake; `EINVAL` disables gamma on a CRTC only when the same frame then succeeds without the
  LUT; a CRTC whose legacy gamma size is 0 uses `GAMMA_LUT_SIZE`. Measured, 30 gamma changes ~45 ms apart, mpv
  60 fps, one output, skipped vblanks from flip events: NVIDIA RTX 5060 Ti master 33 → branch 0; AMD Raphael 34 → 23 (on
  kernel 7.2.11 amdgpu delivers the event of a frame with a colour change one refresh late, on direct and composed
  alike, and a standalone LUT commit holds the CRTC as long; a kernel-version matter, not bisected: the candidates
  move DCN flip events to VUPDATE_NO_LOCK and hold them while the flip is pending, mainline 7.2, stable 7.1.6/7.1.8).
  Known stall, amdgpu with two or more outputs on one device: a commit that changes the colour state takes a global
  lock that waits, inside the ioctl and even with NONBLOCK, for the last commit of every CRTC to be done and flipped.
  LUT commit ioctl p50 on Raphael, two outputs: 15 ms idle, 12 ms with mpv, max 34 ms (one output 0.6 ms; commits
  without a colour change 0.02 ms); NVIDIA 0.07 ms. The server loop pays it once per LUT commit. A device-wide gate
  (a LUT only while no other CRTC is in flight) took it to 0.58 ms but was dropped in review: with two outputs whose
  commits alternate, the LUT can wait indefinitely; revisit only if normal use shows the stall matters. 0 `SETGAMMA`;
  kernel LUT readback correct on every CRTC; colour and VT switch checked by eye on both cards.
  (The earlier "8 → 0" for AMD came from mpv's drop counter, which counts only a late vo thread.) Revises the transport
  decision of `specs/2026-06-18-randr-gamma-design.md`. Plan:
  [`plans/2026-10-23-gamma-atomic-lut.md`](superpowers/plans/2026-10-23-gamma-atomic-lut.md).

- **2026-10-23 macOS Settings window (branch `feat/macos-settings`, spec
  `specs/2026-10-23-macos-settings-design.md`):** app menu with About, Settings… (Cmd-,), Hide/Hide Others/Show All,
  Quit (Cmd-Q). Settings live in `NSUserDefaults` (`io.github.joske.yserver`) and apply only from the bundle; argv
  wins per run and is never written back (`launch::apply_settings`, `settings.rs`). Live: click emulation, key
  equivalents (a Cmd KeyDown is offered once to `performKeyEquivalent:`), clipboard sync (off: the bridge drops
  CLIPBOARD at once, finishes an INCR send already started, refuses queued requests once). Next launch: mode,
  scale, with Restart: the normal quit path, then `applicationWillTerminate:` leaves a `/bin/sh` helper that waits
  for our PID and runs `open -n` on the bundle without arguments (`app_bundle::relaunch_command`). Launch at login
  = `SMAppService.mainApp` (`objc2-service-management` 0.3.2), re-read whenever the window becomes key. Non-bundle
  runs disable Restart and launch at login. eiger smoke (bundle): Settings in both modes, register/unregister,
  restart rootless→window on the same display, restart with `--scale 2` drops it, restart confirm/cancel with an
  xterm connected. Not run: launch at login across a logout, the requires-approval state.

- **2026-10-23 cursor error attribution and legacy cursor removal (branch `fix/cursor-error-attribution`):** only EINVAL
  is attributed to the cursor (ENOMEM/EIO no longer trigger cursor recovery; EBUSY unchanged). The legacy cursor
  executors (`set_cursor2`/`move_cursor`, shared legacy buffer, probe, telemetry) are removed; every device whose
  static path decision is not Atomic uses the software cursor through the existing `permanently_disabled` latch, and
  partial plane coverage stays with the refresh-recomputed `topology_blocked`. Review follow-up: a non-EINVAL
  direct-scanout cursor hide/show failure retries on a 50 ms `next_wakeup` deadline through the existing
  `CursorHideRecovery` record (no new frame or CRTC event needed) and unflips after 3 failed attempts; EBUSY keeps
  the event-driven retry. The former Legacy-fixture policy tests run on atomic fixtures, and the software fallback
  is checked by pixels. Production +650/−1567, tests +2782/−4366. NVIDIA RTX 5060 Ti and AMD Raphael:
  `atomic reason=qualified`, 0 legacy cursor ioctls under strace.
  Plan: [`plans/2026-10-23-cursor-error-attribution-and-legacy-removal.md`](superpowers/plans/2026-10-23-cursor-error-attribution-and-legacy-removal.md).

- **2026-10-20 monitor disconnect = Xorg modesetting (branch `fix/273-monitor-disconnect`, issue #273):** a
  physical disconnect issues no KMS commit and runs no global quiesce. The output keeps its `platform.outputs` row,
  scanout pool and CRTC (still scanning out); RANDR reports it Disconnected with an empty mode list and no EDID, while
  its CRTC keeps mode, position and output, and the mode stays in the screen's mode table. Clients get
  RRScreenChangeNotify plus RROutputChangeNotify (crtc + mode), no CrtcChangeNotify, no root resize. Reconnect
  re-probes the modes and commits nothing (the CRTC never went off). Only a connected connector with no usable mode
  still retires its route. DPMS on and VT resume attempt a disconnected route's commit and log a refusal at debug
  instead of failing the others. Accepted cost: the absent output's scanout BOs (about 44 MB at 2560x1440) stay
  pinned, as on Xorg. This supersedes the 2026-09-17 P1b remember/relight design (see its spec note): its
  `last_enabled`/reserved-slot machinery was then removed as dead code. Not done: link-status BAD one-CRTC
  re-commit (Xorg drmmode_display.c:3995-4009) needs a per-CRTC modeset path, which today only exists as the global
  quiesce (#275). With atomic cursor state (#276): a disconnect keeps the cursor owned by the kept CRTC, and the
  shutdown device-wide clear settles every CRTC of a cleared device (it skips their per-output detach). Hardware
  validation pending.

- **2026-10-20 atomic cursor state (branch `feat/cursor-sprite-state`, P2):** each KMS device selects its cursor state
  path once from static capability and plane facts. On qualifying devices, cursor image, hotspot, attach and detach
  changes are full-state atomic commits on the existing per-CRTC commit stream. A per-device pool supplies
  full-capacity ARGB sprite framebuffers; a replaced sprite is reusable only after the event for its replacing commit
  ID, or after a successful blocking detach. Position deltas continue to travel with scene, direct, copied and unflip
  commits. VT, DPMS and output lifecycle paths detach with a separate blocking commit and retain release ownership
  until the detach is safe. The hotspot client capability is requested at KMS open. Devices that do not qualify retain
  the legacy ioctls and software-cursor fallback unchanged. Each image or state change occupies that CRTC's commit
  slot for a vblank; the expected P2 cost is up to one scene frame per animation frame, with repeated unflips possible
  during animated cursors over held direct scanout. CI runs the ignored suite on lavapipe; capability-dependent
  fixtures may report skips. Hardware: AMD Raphael and NVIDIA RTX 5060 Ti both qualify for the atomic path and match
  master in `tools/cursor-bench`; DPMS, `xrandr` off/on, VT switch (NVIDIA), physical hot-unplug and shutdown leave
  no cursor ghost and no unreleased sprite. An animated cursor over held direct scanout unflips once per animation
  frame (no dropped client frames; P3 removes it). Not run: dual-head, a paravirtualized driver, Intel, Asahi. Record:
  [`plans/2026-10-20-cursor-sprite-state-validation.md`](superpowers/plans/2026-10-20-cursor-sprite-state-validation.md).

- **2026-10-19 DRM commit identity (branch `feat/drm-commit-identity`, plan
  `plans/2026-10-19-drm-commit-identity.md`):** every event-requesting atomic commit the server submits carries a
  commit ID as its event cookie, allocated before submission and recorded only when the kernel accepts the commit.
  A flip event retires the pending entry for its device and CRTC whose ID it carries; a stale, duplicate, unknown
  or other-device ID retires nothing, so it cannot release a scene buffer, a direct-scanout pin or a degraded-unflip requirement. A
  zero cookie keeps the old first-in-first-out match. A copied frame gets its ID only when the sink accepts it in KMS.
  While any degraded-unflip replacement is outstanding, direct admission stays closed. KMS setup now requires
  `DRM_CAP_CRTC_IN_VBLANK_EVENT` (Linux 4.12+), and a flip event with CRTC 0 is dropped instead of reading the cookie
  as a CRTC. No cursor behavior changes. CI runs the ignored suite on lavapipe. Hardware: AMD Raphael and NVIDIA RTX
  5060 Ti match master in `tools/cursor-bench` (NVIDIA direct and async tearing included; AMD direct scanout is not
  reached, `add_fb2` rejects mpv's linear buffer on both builds), with no unmatched events. Not run: dual-head, a
  physical copied display, VT switch, Intel, Asahi. Record:
  [`plans/2026-10-19-drm-commit-identity-validation.md`](superpowers/plans/2026-10-19-drm-commit-identity-validation.md).
- **2026-10-20 rootless RL2, macOS (branch `feat/rootless-rl2`, draft PR #274, plan
  `plans/2026-10-20-rootless-rl2-macos.md`):** the app bundle starts rootless (`--rooted`/`--rootless` win; KMS and
  `--headless` default rooted), `just macos-rootless`; one NSWindow + CAMetalLayer swapchain per top-level
  (`macos/rootless/`), the window-system-neutral half in `rootless/native/` (GlobalSpace, GeometrySync,
  style/NetStateSync, seat trackers, XStacking, FramePacer; Linux-tested) and `surface::server::run_rootless` (zero
  outputs, the platform clock for Present MSC, cursor flushed without a cursor plane, RandR configuration refused).
  Decisions D1-D13 in the plan; follow-ups F1-F13 there. Fixes found on the way: Mesa before 26.0 calls a null
  `release_images` from vkReleaseSwapchainImagesEXT on headless/Metal surfaces (CI's Ubuntu lavapipe 25.2.8
  segfaulted), so an abandoned image rebuilds the swapchain instead; title bars under the menu bar made X place
  menus too high (content now below it, reported to X); XTEST motion moves the Mac pointer
  (`resync_input_position`); animated cursors wake the loop without an output; Option/Command-click are buttons 2/3
  (rooted too). Eiger (M2, KosmicKrisp Mesa 27.0-devel, maintenance1 on) smoked Tasks 9-12; Task 13 (stacking,
  transients, popups) awaits it. Known gaps: SHAPE (F4), motion outside our windows (F5), resize via
  `_NET_WM_MOVERESIZE` (F8), root reads (RL1b).
- **2026-10-20 rootless core RL1 (branch `feat/rootless-rl0`, plan `plans/2026-10-19-rootless-rl1.md`):**
  `yserver::rootless` (built where `surface` is: `any(not(kms), test)`), a `Presenter` in `SurfaceBackendState`
  installed only by `rootless::start`; the one seam hook `Platform::on_rootless_events` (no-op default, KMS
  untouched). Frame events ride a second `ShellLink` queue. CPU path: async `begin_readback` (yserver-render, never a
  fence wait; `core_thread_fence_waits` counts waits), canonical image, pool of 3 filled from each buffer's own seq,
  snapshots acked on `Delivered` only, stale generations discarded. GPU path: per-window swapchain on the shared
  `surface::swapchain::chain::Chain`, full-extent copy (D5), the copy ticket is the backing's render ticket, old
  swapchains retire on present fences (`VK_EXT_swapchain_maintenance1`, now enabled on presenting contexts) or one
  queue-idle without it; `surface_released` after the last chain. `next_wakeup`: now for a frame the tick would
  start, 1 ms while a readback is in flight or a swapchain retires (D6), none while Busy; `frame_wanted` once per Busy
  period (D7); the tick flushes recorded paint before deciding. Rooted fix (7b): `SurfaceOutput` rebuilds no longer
  queue-idle when maintenance1 is there. Task 9 (approved): `surface` and `rootless` are built on every target,
  `--headless` runs the surface platform on KMS builds too (no DRM, no input; nothing changes without it), and
  `--headless --rootless [--rootless-record DIR]` installs a recording host (`rootless/record.rs`: events.log,
  frames.log, one `<id>-<seq>.bgra` per frame). vng `rootless-headless` (xterm -bw 3, xmessage, xeyes when
  installed, a popup and a SHAPEd window from `rootless-clients.py`) checks each top-level's newest frame, cropped
  by its border, against GetImage of the window (`rootless-check.py`). Error paths after review: every present
  error retires its swapchain with a queue-idle (its fence may never signal), and an allocation failure after an
  acquire consumes the semaphore and gives the image back. Dmabuf answered with CPU frames (D4); root reads are
  RL1b (D8). Measured: store damage is recorded at paint-record time (fill and RENDER composite), so the
  tick's flush matters for GPU ordering, not for the damage snapshot. Lavapipe validation does not flag destroying
  a swapchain right after its replacement; the retirement tests assert the queue-idle count instead.

- **2026-10-19 rootless core RL0 (branch `feat/rootless-rl0`, plan `plans/2026-10-19-rootless-rl0.md`, spec
  `specs/2026-10-19-rootless-core-design.md`):** `yserver-core::rootless`, inert until an embedder calls
  `rootless::enable` (nothing does yet; RL1 adds `run_headless --rootless`, RL2 macOS). In it: server-owned Manual
  redirect of every root child; a per-tail reconcile (after the Present drain, before `maybe_composite`) into
  `RootlessEvent`s with a fresh `ToplevelId` (u64) per mapped lifetime, `Unmapped` retiring it, `ParentChanged` for
  popups; the `WindowInfo` parser with a property dirty set; the built-in WM (EWMH announce on server window 0x107,
  `WM_S0`, `WM_STATE`, client lists, root ClientMessages → `WmRequest`, SubstructureRedirect on root = BadAccess);
  `Message::Rootless(HostRequest)` with serial acks (spec §4.2.1) through `configure_window_apply`; local-coordinate
  pointer input with a scoped hit test, activation; transient centring under the Global policy. Decisions D1-D8 as
  in the plan: P1 byte order merged first; P2 (AtMostOneClient) still open, RL0 refuses SubstructureRedirect on the
  root itself; no `--rootless` flag; `next_wakeup` is RL1's; screensaver window excluded; a close never kills, only
  `ForceKill`; `ScreenLayout` takes exactly one output; `PopupDismissed` left out. Review follow-ups: transients
  re-resolve when the parent maps or goes away; the WM check window is excluded by identity.

- **2026-10-19 property byte order (branch `fix/property-byte-order`, RL0 prerequisite P1):** oracle
  `tools/vng-scenarios/prop-order-probe.py` (`prop-order`, stored golden from Xorg 21.1.24), a raw `B` and a raw `l`
  client on one window. Before: a BE writer's CARDINAL [0x01020304, 5] read as [0x04030201, 0x05000000] to LE
  clients (and the reverse), ListProperties sent LE atoms to BE clients, a BE client read its own RandR output
  property reversed, and a type-mismatch GetProperty returned bytes_after in bytes (20) where Xorg returns the item
  count (5). Fixed: ChangeProperty swaps format-16/32 data in the reader (`request_swap.rs`
  `swap_property_data_tail`, shared with RRChangeOutputProperty), GetProperty/GetOutputProperty swap per item for BE
  readers (`x11::swap_property_items`). Internal readers all decoded LE already and are now right for BE writers too
  (`_XKB_RULES_NAMES` is format 8; the clipboard bridge is an `l` client). Open: XI device properties diverge from
  Xorg, which leaves a BE writer's data unswapped on input but swaps it on output (`Xi/xiproperty.c`
  `SProcXIChangeProperty` vs :1229; XI1 the same at :1027 vs :988; XI2 measured), so on Xorg a BE client reads its
  own value reversed; yserver swaps
  both ways (`canonicalize_xi_property_data`) and was left so; `PROBE_FULL=1` prints it. RotateProperties (opcode
  114) was BadRequest for every client; now `handle_rotate_properties` follows `ProcRotateProperties`
  (`dix/property.c:133-200`), measured in the same golden: property `(i+delta) mod n` takes property i's
  type/format/data, one NewValue per listed atom in list order, no events for `delta mod n == 0`; errors atom by
  atom (BadAtom, BadMatch for a later duplicate with Xorg's leftover errorValue = window or previous atom, BadMatch
  for a missing property).
- **2026-10-18 redirected backing geometry (branch `fix/redirected-backing-geometry`, plan
  `plans/2026-10-18-redirected-backing-geometry.md`):** a redirected window's backing now holds what Xorg's pixmap
  holds. Oracle: `tools/vng-scenarios/redirected-backing-probe.c` (`redirected-backing`, `golden=live`), Xorg 21.1.24
  vs yserver in vng. Fixed: **D** core draws/reads name the window, not its backing pixmap, so the backend applies the
  content offset `bw` and ClipByChildren (PutImage, text, CopyPlane, fills, GetImage, SHM); Present completions still
  fence on the backing (`present_completion_host`). **D2** damage reaches a parent at `x + bw`. **G**
  `reallocate_redirected_backing` = `compReallocPixmap`: parent seed, no leaf release/restore round trip; the core
  copies W's content NW from OLD, then `move_subwindows_for_gravity` carries gravity children out of OLD (sources
  captured at the old positions, copied bottom to top); OLD is retained until then and a failed realloc keeps W on
  OLD. **C/CF/U** `clip_list` computes `borderExposed` (`border_ring_clip`, `Exposure.border`) and every exposure
  site paints it (`paint_window_border_rects`, `PW_BORDER`) before the window's exposures. **M/MB** rings painted into
  an ancestor's backing are clipped to the parent's content and minus higher siblings. **N** a nested redirect seeds
  from the ancestor backing only (no leaf overlay under a redirected ancestor; `debug_assert`). Measured, kept: a
  resized redirected bordered window reports its ring once; Xorg twice (`borderExposed` + the `compRepaintBorder` work
  proc). Out of scope / open: raw damage rect granularity (Xorg `extents ∩ clip` per op; the probe gates coverage,
  raw rects in `damage-raw.log`); nested unredirect restores leaves, Xorg writes the parent pixmap; tiled or
  ParentRelative borders of a moved+resized window are not exposed whole as Xorg does; UnmapGravity children are not
  unmapped; ForgetGravity still copies W's own content. A border-damage probe A/B is byte-identical to master.

- **2026-10-15 macOS M3: window, scale, clipboard, bundle (branch `feat/macos-m0`, plan
  `plans/2026-10-14-macos-m3-window.md`):** the X screen follows the window. Resizes are coalesced per frame-clock
  tick (`surface/resize.rs` `ResizeCoalescer`); the root and the output size are separate, so RRSetScreenSize and a
  RandR mode switch resize the window (`ShellUi` window request with a token), and a host resize goes through the
  core's `host_screen_resized`. Root storage is resized as prepare/commit (`render` backend), shared with the KMS
  `xrandr --fb` path. `--scale auto|1|2`: X pixels per point (`auto` = one per point) and a NEAREST slot→swapchain
  blit at the copy factor; the factor and the WINDOW-0 millimetres (CGDisplayScreenSize) are posted with every
  `Resized` and passed in `WindowSpec` at startup; the screen keeps 96 DPI. CLIPBOARD is bridged to NSPasteboard by
  an internal X client on a socketpair (`surface/clipboard/`, flagged `internal`: not counted, no auth, no XDMCP);
  UTF8_STRING/STRING/TEXT/TARGETS/TIMESTAMP/MULTIPLE, INCR both ways, keeps the text when the X owner exits.
  Quitting with X clients connected asks first (internal clients excluded). `just macos-bundle` builds
  `target/yserver.app` (Homebrew Mesa via `VK_DRIVER_FILES`, lowest free display from `:1` in the title, log in
  `~/Library/Logs/yserver.log`). The core thread flushes Core Animation after each swapchain build (KosmicKrisp sets
  layer properties there). Verified on eiger: scale, resize at scale 2, mm (ruler), clipboard (589 KB / 969 KB
  byte-identical, owner gone), bundle, quit dialog. Black startup frames and full-screen black/stale frames are a Mesa
  26.2.x KosmicKrisp bug, fixed on Mesa main (51ffe555 suspected); HEAD fixes both. Homebrew xterm in Latin-1
  ("locale not supported by Xlib") is the `libx11` bottle's misnamed locale modules (Homebrew/homebrew-core#318717),
  not the server. Open: moving the window to a screen with another backing scale (no second screen yet); PRIMARY,
  clipboard images/files (M4).

- **2026-10-14 macOS M2: input and cursor (branch `feat/macos-m0`, plan `plans/2026-10-14-macos-m2-input.md`):**
  keyboard, mouse, scroll and the X cursor in the rooted window. A local key monitor sends every key to X (Cmd =
  Super_L/R on Mod4, Option = Alt on Mod1, Cmd-Q = Super+Q; quit is the close button, the menu's Quit without a
  shortcut, or SIGTERM). The OS-neutral translator (`src/surface/input/`: kVK→evdev table, sided modifiers from
  device bits, Caps Lock toggles, dropped autorepeat, releases on focus loss, pointer/scroll front-end over the
  shared `src/scroll_v120.rs`) feeds `Message::HostInput` from two XI slaves ("macOS keyboard"/"macOS pointer", no
  Device Node). Key repeat is the core's (XKB controls); Num Lock starts locked; Caps Lock is re-synced when the
  window becomes key. The cursor is an `NSCursor`: the surface platform is the scene's cursor plane and hands the
  shown image to the shell; XWarpPointer warps the host pointer (`Platform::host_pointer_warped`). Linux tests the
  translator (unit) and the backend side (lavapipe); `src/macos/` is compiled on macOS only. Unverified constants
  (some kVK, the NX device masks) are listed in the plan's implementation notes.

- **2026-10-14 macOS M1: rooted window (branch `feat/macos-m0`, plan
  `plans/2026-10-14-macos-m0-m1.md`):** the default macOS invocation opens one AppKit window
  (`--geometry WxH` X pixels, CAMetalLayer) and runs the core loop on a worker thread; `--headless` stays a test
  mode. The surface platform (`src/surface/`, OS-neutral) presents through a per-surface Vulkan swapchain: the scene
  composes into one of two offscreen slots, then a non-blocking acquire, a slot→image copy and `vkQueuePresentKHR`;
  a frame retires on the first frame-clock tick after its copy fence. Present is Copy-only, paced by the clock
  (CVDisplayLink on macOS), which wakes the core only for a pending frame or an armed MSC target. RandR shows one
  `WINDOW-0` output. Linux covers all of it on lavapipe through `VK_EXT_headless_surface`
  (`surface::tests`); the AppKit layer (`src/macos/`) is compiled and run on macOS only. No input yet (M2).
  Recipe: `just macos-run [display] [geometry] [log]`.

- **2026-10-14 tearing-on-demand Task 1:** Each opened KMS device now records
  `DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP`; Present `Async` capability follows the
  device owning a window's selected CRTC. `AsyncMayTear` remains unset and no
  page-flip behavior changes in this task. Protocol and encoding tests cover
  the advertisement; hardware validation remains in Task 6.

- **2026-10-14 tearing-on-demand Task 2:** Atomic direct and composed requests
  can now carry `PAGE_FLIP_ASYNC` without cursor properties or `OUT_FENCE_PTR`.
  An async `EINVAL` retries the same frame with Vsync and records consecutive
  failures by stream and shape; two failures suspend that shape. Production
  callers still select Vsync until Task 3 wires the Present request policy.
  Recording-sink and Vulkan-backed scene fixtures cover both submit routes;
  hardware validation remains in Task 6.

- **2026-10-14 tearing-on-demand Task 3:** Present `Async` requests can enter
  tearing after probation when the full-root gate passes with the cursor term
  ignored. The owner is the paint destination host window; exits clear the
  async ledger and restore normal cursor policy. Tearing suppresses hardware
  cursor planes, while direct async scanout remains available when no plane is
  visible. Hardware validation remains in Task 6.

- **2026-10-14 tearing-on-demand Task 4:** Composed scene passes use async only
  after the shared gate revalidates the owner. Visible-cursor transitions from
  held direct scanout hand off through a composed pass; the cursor plane is
  hidden at unflip retirement, and Copy fallback sources are registered for
  safe replacement. Hardware validation remains in Task 6.

- **2026-10-14 tearing-on-demand Task 5:** Visible software-cursor motion while
  tearing is on recomposes at most once per shortest output refresh interval.
  The core-loop deadline triggers the deferred pass; client Copy damage remains
  immediate, and composed submits or tearing exits clear the timer state. Exit
  tests cover HW, transformed-output SW, XFIXES-hidden, DPMS-off, and owner
  destruction. Hardware validation remains in Task 6.

- **2026-10-14 tearing-on-demand Amendment A, item 1:** Cursor records cache
  whether every final BGRA alpha byte is zero; an animated cursor is hidden
  only when all its snapshotted frames are transparent. The effective-hidden
  predicate combines XFIXES state, missing cursor images, and image transparency
  across scene visibility, direct scanout, tearing handoff, pointer motion, and
  VT/DPMS rearm. Cursor tests cover core, glyph, RENDER, recolor, animation, and
  transparent-to-opaque handoff. The segfault seen in
  `entry_waits_for_queued_show_on_retire` was a real defect: the unflip shadow
  copy read a null Vulkan image. It now rejects an unavailable image before
  copying.

- **2026-10-15 tearing-on-demand Task 6 (telemetry and bench):** loop telemetry
  adds `tearing_summary` (async/vsync submits, EINVAL fallbacks, suspensions,
  entries and exits) and `present_latency_summary`. In the latter,
  `async_flip_turnaround` is ioctl to event receipt. `present_to_flip_event`
  maps the kernel flip timestamp into the submit clock and prints `n/a` when it
  cannot detect the clock domain (nvidia-drm today).
  `tools/cursor-bench/tests/tearing.sh` runs mpv (Vulkan immediate/mailbox/fifo)
  and GL interval 0 with the cursor visible and XFIXES-hidden. `aggregate.sh`
  summarises the logs and skips unavailable windows. The cursor-only
  recomposition cap now also covers `run_core`'s `mark_dirty` wake: `build_scene`
  fell from about 5.7k/s to about 405/s with a moving visible cursor.

- **2026-10-15 tearing-on-demand Amendment B (core supersession parity with
  Xorg, spec §1b):** the core scraps a pending Present only while it is parked
  for a future MSC (whether or not its fence has signalled). A due Present waiting
  for its acquire/source fence is never scrapped; it executes
  when the fence signals, in arrival order. It completes as Skip if a newer
  same-window, same-target Present has already executed. This applies to every
  Present, not only while tearing; Vsync stays paced by vblank. Before this, an
  explicit-sync Vulkan client that presents before the GPU finishes (NVIDIA WSI,
  radv, DXVK, CS2) had almost every frame scrapped: CS2 sent 330–360 Presents/s
  with 300–340/s scrapped and stuttered. A `run_core`-driven regression with late
  acquire points covers it.

  Hardware (Xid 0 throughout):
  - NVIDIA RTX 5060 Ti (driver 615), mpv Vulkan immediate with XFIXES-hidden
    cursor: 519–549 direct async flips/s, every Present shown, 0 core skips
    (about 77/s before Amendment B). Present→submit p50 about 43 µs (p99
    about 140 µs); Present→flip is `n/a` on nvidia-drm (see below). GL interval 0: 155 flips/s for 164–186 Presents/s.
  - NVIDIA, CS2 for about 8 minutes: median 312 direct flips/s (p10 231, max 413),
    1.0 flip per Present, no second below 60. Menus (composed, cursor visible):
    median 199/s. The user's verdict: smooth, low-latency play.
  - AMD iGPU (card0), mpv Vulkan immediate with XFIXES-hidden cursor, after
    Amendment B: 507–536 direct async flips/s, 1.0 per Present, 0 core skips
    (7/s before Amendment B). Present→submit p50/p99 10/34 µs, async
    turnaround p50/p99 41/87 µs. Present→flip reads about 0 µs: amdgpu stamps
    async flips with the last vblank, so that metric is not meaningful there.
  - AMD iGPU (card0), GL: 329 direct async flips/s (0.999 per Present),
    present_to_submit 10 µs, async turnaround 58 µs. Composed path with a visible
    cursor: 474/s at 0.47 ms composite GPU time.
  - Controls: mpv mailbox and fifo never entered tearing.
  - Known gaps: `present_to_flip_event` is `n/a` on NVIDIA. AMD fifo with a
    moving cursor runs at about 30 flips/s (pre-existing, also on master).

- **2026-10-13 hardware cursor in the wlroots model (branch `feat/atomic-cursor`):** on every device whose
  cursor planes expose `CRTC_X`/`CRTC_Y`, the cursor is driven through atomic commits. Each CRTC has one commit
  stream with at most one commit in flight:
  - the cursor position rides the scene's commits (shared and copied flips, direct scanout, composed unflip);
  - a cursor-only `NONBLOCK | PAGE_FLIP_EVENT` commit goes out from the scheduling pass when the CRTC is idle;
  - the scene and direct scanout wait for it like for their own flip.

  This removes the NVIDIA stall. nvidia-drm has no `atomic_async_check`/`atomic_async_update`, and its own
  `nv_drm_atomic_commit` ignores `legacy_cursor_update`, so every legacy cursor ioctl was a blocking commit costing
  about a vblank. The NVIDIA software-cursor policy is deleted, so direct scanout now engages on NVIDIA.

  Also: a cursor hidden on every output (XFIXES `HideCursor`) no longer counts as a software cursor, so direct scanout
  engages when a game hides the cursor before going fullscreen (on every GPU).

  Rejections:
  - after an EBUSY, the CRTC waits for its next flip event before another cursor-only attempt;
  - other errors hide the plane through the legacy ioctl and fall back to the software cursor;
  - accepted cursor-only commits join the old-event drain on topology changes, DPMS and VT release.

  Measured on NVIDIA (card1), branch vs. master's software cursor and master's legacy hardware cursor:
  - 0 core round trips over 8 ms on pure motion, drag and animation plus motion (legacy: 900–1200);
  - drag lag p99 12 px (legacy 13–19);
  - 2066 direct submits in fullscreen with motion;
  - with the cursor hidden before fullscreen: 863 direct submits, where master gets 0;
  - EBUSY 0, NONBLOCK ioctl p99 under 0.4 ms, motion-to-visible about 20 ms;
  - a MATE session through 5 DPMS cycles while moving.

  amdgpu and i915 now use the same model: their cursor can be up to a frame later than with the immediate legacy
  move. `tools/cursor-bench/` measures this on a given card. On an AMD integrated GPU (amdgpu) every bench row matches master's legacy cursor and
  motion-to-visible p99 stays at 20–30 ms. i915 and the VT switch are not yet validated on hardware. Plan: `docs/superpowers/plans/2026-10-13-atomic-cursor-wlroots-model.md`.

- **2026-10-13 phase 3b, scene compositor in `yserver-render` (branch
  `refactor/phase3b-scene-split`):** the scene (`kms::render::scene`, with
  its tests) and `WindowGeometry`/`WindowsMap` (`kms::render::window_geometry`)
  now live in `yserver-render`, and `yserver` re-exports them at the old
  paths. The scene reads core state and output geometry from a borrowed
  `SceneInput`, and drives outputs only through `&mut dyn OutputSink`
  (frame slots, `finish_frame`, flip retirement, the copied route) and
  `CursorPlaneSink`. Their KMS implementation, including the scanout
  `ComposeRenderTarget` impls, is in `yserver`'s `platform/scene_sink.rs`.
  **The scene's log target is now `yserver_render::kms::render::scene…`.**
  Details: `docs/superpowers/plans/2026-10-13-phase3b-scene-split.md`
  ("Execution").

- **2026-10-13 phase 3a, `yserver-render` crate (branch
  `refactor/phase3a-render-crate`):** `crates/yserver-render` holds the
  renderer: `kms::vk` (device, pipelines, ops, dri3; not `scanout`) and
  `kms::render::{engine, store, frame_builder, gpu, …}`, with the glslc
  `build.rs`. It depends on ash/libc/log/thiserror/yserver-protocol only (no
  drm/gbm/input/udev/core). `yserver` re-exports the modules at the old
  `kms::{vk, render}` paths. Seams: `GpuCore` (the GPU half of
  `PlatformBackend`, engine/store take `&mut GpuCore`), `Box<dyn
  PresentCompletionEntry>` for Present completions, a `test-support` feature
  for the fixtures `yserver`'s tests use. Timings on silence: release/32
  −11%, dev/4 −11%, test/4 −4%, release/4 −2%. **Log targets of the moved
  modules are now `yserver_render::kms::…`** (`RUST_LOG=yserver_render=debug`,
  or `yserver_render::kms::render::telemetry=info`); explicit targets such as
  `yserver::kms::render::store` are unchanged. Details:
  `docs/superpowers/plans/2026-10-13-phase3-render-crate.md` ("Execution
  (3a)").

- **2026-10-13 server-reset test race:** `an_old_setup_completion_cannot_create_a_client_in_the_new_generation`
  wrote its GetInputFocus after sending the stale completion; when the core
  had already discarded it (dropping the socket) the write failed with EPIPE.
  The request is now queued first. Reproduced with a 100 ms delay after the
  send; a disabled generation filter still fails the test.

- **2026-10-13 FreeBSD setup documentation:** replace GhostBSD development
  packages with FreeBSD's base-system bzip2/zlib, list graphics/input build
  dependencies explicitly, and document the separate Vulkan/kernel drivers.

- **2026-10-13 X-Resource test portability:** retain the Linux PID identity
  assertions and check an empty PID identity reply on non-Linux targets,
  matching the current implementation. XID identities remain tested everywhere.

- **2026-10-13 FreeBSD GetImage test hang:** use the capture transport for
  the redirected off-screen window test. Its 120 KB reply could fill the
  blocking Unix socket before the test began reading it.

- **2026-10-13 FreeBSD probe test portability:** use `/usr/bin/true` in
  supervisor fixtures; `/bin/true` is absent on FreeBSD and caused the
  post-spawn exchange test to fail before spawning. Assertion failures now
  include the actual supervisor error.

- **2026-10-12 explicit imports (branch `refactor/explicit-imports`):** the
  121 non-test `use super::*` globs from the phase-1/2 splits and the
  dispatcher roots' private downward globs are explicit `crate::` imports;
  `clippy::wildcard_imports` is on. 173 split-tree items narrowed to private
  / `pub(super)`. Tools: `split globs`, `tools/split/prune-unused-imports.py`,
  `tools/use-only-diff.py`, `split verify` `[[sibling_moves]]`. Details and
  deviations: `docs/superpowers/plans/2026-10-12-explicit-imports.md`
  ("Execution"). FreeBSD check pending (jos).

- **2026-10-12 FreeBSD dependency build workaround:** pin `libc` to
  `0.2.189`; `0.2.190` removed `NOTE_PCTRLMASK` on FreeBSD, which
  `nix 0.31.3` still requires. Revisit the pin when upstream compatibility
  is restored.

- **2026-10-11 copied PRIME transport (#235):** the copied transport prefers
  a compatible non-`DEVICE_LOCAL` memory type on the renderer (an iGPU sink
  cannot read a dGPU's VRAM); same-device exports keep `DEVICE_LOCAL`. Only
  the transport is padded to a 64-pixel width so RADV GFX9+ can import
  NVIDIA's 128-byte-aligned linear pitch; the render target, copy regions and
  digests keep the logical extent. The `*_two_gpu` tests need an NVIDIA + AMD
  pair. On silence (RX 6800 + i915) the shared route qualifies first, so the
  copied path is not exercised there.

- **2026-10-07 #100 fix:** submit paint before
  DamageSubtract consumes coalesced damage and before XFixes FetchRegion
  publishes it. The KMS boundary drains render batches, open frames and queued
  submissions. HW-confirmed (jos, silence, upstream Plasma X11): the stale
  Dolphin hover highlight reproduces on master and is gone with this change.

- **2026-10-02 dynamic XI device registry implemented (branch
  `feat/xi-dynamic-registry-implementation`):** KMS/libinput publishes
  source-owned keyboard, pointer, and touchpad facets with independent
  properties; recognized property writes commit only after libinput confirms
  them. XI1 and XI2 expose hotplug through presence and hierarchy notifications.
  VT continuation preserves proven source identities and settings, and server
  reset replays the current enabled and suspended inventory into a fresh XI
  registry. Direct touch and a server-wide acceleration default are not
  provided. `xinput set-prop 4 ...` targets the virtual XTEST pointer and
  configures no physical device; use each physical device's own ID, as in the
  [per-device acceleration loop](superpowers/specs/2026-09-29-dynamic-xinput-device-registry-design.md#mouse-acceleration-configuration).
  Each physical device has its own `Device Enabled` state for `xinput disable`
  and `xinput enable`. Hardware verification: see PR.

- **2026-09-29 RANDR CRTC rotation and reflection (branch
  `feat/randr-rotation`):** SetCrtcConfig accepts modesetting's
  `rotations = 0x3f`; GetCrtcInfo and the three RANDR events carry the
  rotation. The rotation is combined with the client transform as
  `RRTransformCompute` (`randr::crtc_matrix`, fixed point) and runs through
  #185's intermediate + scale pass (now a full affine pass, pixman-exact
  nearest), SW cursor, confinement and framebuffer-space GetImage.
  SetScreenSize's crop box swaps for 90/270 (measured). Client matrices stay
  pure scale (D2). RANDR 1.0 (`xrandr -o`) is real now: GetScreenInfo lists
  the first output's mode sizes and `RRVerticalRefresh` rates (rate lists
  only for a ≥ 1.1 client, per-client QueryVersion kept), SetScreenConfig
  follows `ProcRRSetScreenConfig` (size-by-version BadLength, statuses
  InvalidConfigTime/InvalidTime/Failed, lastSetTime moves on every success,
  other CRTCs off + screen resized when the size changes, CRTC at 0,0) over
  the SetCrtcConfig path. vng A/B (`xrandr-rotate*.sh`,
  `xrandr-orientation.sh`, `pointer-rotate*.sh`): geometry, root captures,
  scanout-vs-matrix and pointer deltas identical to Xorg. Divergences: Xorg
  keeps a rotated HW cursor for rotation without a client transform (we use
  the SW cursor); SetScreenConfig reconfigures the first CRTC in place, so
  Xorg's intermediate disable notifies (Screen/Crtc off/Output) are not
  sent; an in-place rotation also sends OutputChangeNotify (Xorg: Crtc
  only); yserver's initial `lastSetTime` is 1, not server start, so a stale
  client time before the first set is not InvalidTime; screen mm at startup
  round (339×212) where Xorg truncates (338×211). Two-output vng runs hang in
  the known blocking DRM read when a CRTC is re-enabled (not this branch).
  Spec addendum in the #185 design doc.

- **2026-09-29 RANDR CRTC transforms / fractional scaling, partial (#185,
  branch `feat/185-crtc-transform`):** `hasTransforms = 1`; SetCrtcTransform
  / GetCrtcTransform with Xorg's validation order and pending→current on
  SetCrtcConfig; footprint = `pixman_transform_bounds` port
  (`randr/transform.rs`). Accepted: pure scale, filters nearest/bilinear
  (+ fast/good/best); client matrices with translation, rotation, shear,
  reflection or projection, and convolution → BadMatch on purpose (CRTC
  rotation/reflection through SetCrtcConfig is supported, see the entry
  above). A transformed output composites into a
  footprint-sized intermediate, then a scale pass writes the mode-sized
  scanout; direct scanout off and SW cursor on every output while any CRTC is
  transformed; root reads in framebuffer space with the SW cursor removed
  (save-under, as misprite). SetScreenSize's crop check stays on the
  untransformed box (measured). Design + measurements:
  `docs/superpowers/specs/2026-09-29-randr-crtc-transform-design.md`; probes
  `tools/vng-scenarios/xrandr-scale*.sh`, `pointer-scale*.sh`. ★ RANDR
  timestamps: muffin compares `timestamp` with its last SetCrtcConfig reply
  (`meta-monitor-manager-xrandr.c:1427`) and rebuilds its config on a
  mismatch (Cinnamon came back at 200%); only SetCrtcConfig/SetScreenConfig
  may move `timestamp`, never SetScreenSize or output-property writes, as
  Xorg. Also: GetMonitors/GetScreenResources replies now honour the client's
  byte order. HW: silence, two 2560×1440, Cinnamon scale-down 100/125/150%
  and back, screenshot without pointer.

- **2026-09-28 RECORD 1.13, partial (#180, branch `feat/180-record`):**
  advertised (major 154, first error 189) so python-xlib/pynput find it.
  All eight requests with Xorg's validation order and GetContext range
  rebuild (`core_loop/record.rs`, wire in `x11::record`). Recorded: core
  device events KeyPress..MotionNotify (once, before grabs, not on replay;
  autorepeat as a press with the sequence field set, no release),
  ClientStarted (the setup bytes the client got) and ClientDied. Request,
  reply, error and delivered-event ranges are accepted, validated, stored and
  returned by GetContext but NOT recorded yet; XI1 device events neither. The
  enabling client is suspended via `client_runnable`; a data connection whose
  write fails (incl. `OUTBOUND_CAP`) stops recording and is disconnected from
  the core loop (`take_failed_recorders`). Ground truth:
  `tools/record-probe.c` on Xvfb 21.1.24; vng A/B
  (`tools/vng-scenarios/record-host.sh yserver|xorg`) matches apart from the
  items below. Deviations: one reply per element (Xorg batches), zeroed pads,
  stale Xorg error values sent as 0, ClientDied rec seq is the 16-bit client
  sequence, retained clients' contexts are freed, the nested backend records
  host autorepeat as release+press pairs. Pre-existing, not RECORD: XTEST-held
  keys do not autorepeat on yserver (XTEST bypasses the repeat timer). Xorg
  and Xvfb 21.1 abort (`free(): invalid pointer`) in the server reset after
  the probe's `basic` scenario, so run Xvfb with `-noreset`.
- **2026-09-26 XI2 raw key events (#173, branch `fix/173-xi2-raw-keys`):**
  `XI_RawKeyPress` / `XI_RawKeyRelease` were never generated (only the pointer
  path had raw events), so global-hotkey clients selecting them on the root
  saw nothing. Keys from the device path (libinput and XTEST) now produce them
  the way Xorg's `GetKeyboardEvents` + `DeliverRawEvent` do: generated before
  the #168 duplicate guard (a stray release still yields a raw release; a
  press while down yields one only for an auto-repeating non-modifier),
  sharing the device event's timestamp and delivered ahead of it; a slave form
  (deviceid 5) then a master form (deviceid 3), both sourceid 5, 40 bytes with
  an empty two-word valuator mask; the master form queued behind a frozen
  keyboard and delivered on thaw; `FilterRawEvents` under a grab (XI 2.0
  clients lose the master form, the owner of a root grab is skipped) and
  `DeliverGrabbedEvent` for XI2 grabs (owner_events, then the grab's own mask
  — `XIGrabDevice` / XI2 passive key grabs now keep their event mask). Software
  auto-repeat arrives as `HostInputEvent::KeyRepeat` and makes none, like XKB
  soft repeat. XIQueryVersion now records each client's version with Xorg's
  storage rules (replies unchanged). Ground truth: Xvfb captures with
  `tools/vng-scenarios/xi2-raw-keys-probe.c`; vng A/B
  (`tools/vng-scenarios/xi2-raw-keys-host.sh yserver|xorg`) matches Xorg on
  every raw event, XTEST and physical PS/2 keys, auto-repeat included; the
  physical keyboard's slave id differs (Xorg 7, yserver 5). Divergences seen
  in the same run, not addressed: the pointer raw path has no slave form and
  no grab filtering; auto-repeat reaches XI2 clients as release+press pairs
  instead of a press with `XIKeyRepeat`; `XIGrabDevice(keyboard)` sends the
  grabber unselected XI_FocusIn/Out; XIQueryVersion replies do not follow
  Xorg's stored version / BadValue.
- **2026-09-26 GLX 1.0 pixmaps, QueryContext and IsDirect as Xorg answers
  them (extension audit §6):** `CreateGLXPixmap` (13) and `DestroyGLXPixmap`
  (15) used to fall into the `GLXBadRenderRequest` catch-all, so an app
  calling `glXCreateGLXPixmap` (mesa sends 13 even for direct contexts) was
  killed by Xlib's default error handler. Both now follow Xorg's GLXVND stub
  and `DoCreateGLXPixmap` / `DoDestroyDrawable`: the same errors, bad values
  and check order as Xvfb 21.1.24, and the same GLXPixmap record and export
  ref as GLX 1.3 `CreatePixmap`, so TFP is untouched. A GLX 1.0 pixmap
  reports `GLX_TEXTURE_RECTANGLE_EXT`, as on Xorg. `QueryContext` answers
  Xorg's five attributes from a context record that now keeps the screen,
  visual, FBConfig, render type, share list and isDirect (CreateNewContext
  used to store the screen as the render type). `IsDirect` answers the
  recorded flag, and both answer GLXBadContext for an XID that is not a
  context. `GLX_EXT_import_context` is no longer advertised: Xorg lists it
  only with `+iglx`, and yserver has no indirect GLX. Open, not changed
  here: yserver accepts `isDirect=0` contexts, which Xorg refuses with
  BadValue by default. It always reports `GLX_TEXTURE_2D_EXT` for windows,
  pbuffers, SGIX pixmaps and NPOT GLX 1.3 pixmaps, where Xorg says
  RECTANGLE; left alone because Compiz picks its TFP target from this
  reply. A GLX pixmap whose X pixmap was freed reports 0×0, where Xorg
  still reports the pixmap's size. GLX requests from big-endian clients are
  not byte-swapped.
- **2026-09-26 reply byte order: GE, MIT-SHM, XKB (extension audit §7/§8):**
  GE QueryVersion writes major/minor in the client's byte order (a big-endian
  client read 256.0). MIT-SHM QueryVersion reports the server's euid/egid and
  pixmapFormat 0 without shared pixmaps, as `ProcShmQueryVersion`. XKB stays
  little-endian only (request parsers and reply encoders), so big-endian
  clients are now refused the Xorg way instead of getting little-endian
  replies with a mangled sequence number: XkbUseExtension answers
  supported=False in the client's byte order (byte-for-byte Xvfb's
  big-endian refusal), and every other XKB request is then BadAccess, as for
  any client that isn't XKB-initialised; Xlib and xkbcommon-x11 fall back to
  the core keyboard protocol. The UseExtension reply is built by the core
  loop; backend XKB replies get their sequence number in the client's byte
  order. Still little-endian only for big-endian clients: the XI
  XIQueryDevice/DeviceChanged class blocks and the XTEST/DPMS/
  MIT-SCREEN-SAVER/X-Resource request parsers (audit §8 project).

- **2026-09-26 XI 2.0 XIWarpPointer / XISetFocus / XIChangeHierarchy (extension
  audit §1):** the three XI minors that fell into a silent catch-all now
  answer as Xorg does, and the catch-all is gone — every minor outside 1..=61
  is BadRequest, like `ProcIDispatch`. **XIWarpPointer** runs the core warp
  path (now shared: dst-before-src BadWindow, Xorg's source-rectangle test
  with inclusive edges and `PointInWindowIsVisible`, clamp to the screen,
  barrier bypass, `warp_pointer_root` motion/crossing) for the master pointer
  only (anything else BadDevice, errorValue = id); FP16.16 coordinates
  truncate toward zero, and the XI source test keeps Xorg's slip (right edge
  compared against 0). Core WarpPointer picked up the same Xorg-exact source
  test (it had exclusive right/bottom edges and no visibility check).
  **XISetFocus** on the master keyboard is core SetInputFocus with
  RevertToParent (core + XI2 focus events); on the slave keyboard it sets
  that device's own focus; pointers/unknown ids BadDevice (errorValue 0).
  FollowKeyboard on the master keyboard → BadValue (Xvfb segfaults on it).
  **XIGetFocus(3)** now reads the core focus; pointers are BadDevice.
  **XIChangeHierarchy** walks the change list like Xorg (length checks,
  unknown types skipped) and gives Xorg's answer for the fixed devices:
  RemoveMaster/Attach/Detach → BadDevice/BadValue exactly as Xvfb answers for
  its fixed XTest slaves at the same ids, AddMaster → BadAlloc; no change
  succeeds, so no HierarchyChanged. **XISelectEvents** keeps bit 32 (masks
  are u64), rejects bits past XI2LASTEVENT with BadValue(bit) before applying
  anything; XIGetSelectedEvents writes masks in device order, trimmed to 1 or
  2 words, header fields in client byte order. All expected values are Xvfb
  21.1.24 captures. Known gaps kept: XI1 Set/GetDeviceFocus(3) still use
  their own record rather than the core focus, and slave-keyboard focus
  changes emit XI1 DeviceFocus events but no XI2 FocusIn/Out.
- **2026-09-26 SYNC Await / AwaitFence suspend the client (extension audit
  §2):** an Await or AwaitFence now suspends the client the way Xorg's
  `IgnoreClient` does: the fair request queue treats a client with an entry
  in `ServerState::sync_awaits` as not runnable (the same predicate that
  parks a client behind an asynchronous CRTC configuration), so its later
  requests stay queued in order while every other client runs, and the poll
  does not spin on it. `core_loop/sync_await.rs` ports
  `SyncAwaitEpilogue` / `SyncAwaitTriggerFired`: a trigger that already
  holds fires at once; firing sends the CounterNotify events (threshold
  rule, contiguous with descending `count`, `destroyed` for a destroyed
  counter or fence) and resumes the client. Triggers: Set/ChangeCounter,
  DestroyCounter and a counter owner's disconnect (which also deactivate
  alarms on the counter with an AlarmNotify), TriggerFence, Present idle
  fences, DestroyFence / fence owner disconnect, and the SERVERTIME and
  IDLETIME system counters (post-poll evaluation plus a poll deadline;
  SERVERTIME alarms now fire too). Await/AwaitFence/counter/fence requests
  raise Xorg's errors (BadCounter, BadFence, BadAccess on system counters,
  BadValue, BadMatch for resetting an untriggered fence); Initialize always
  answers 3.1. Ground truth: Xvfb 21.1.24 with a two-connection xcb probe.
  Deliberate deviation: a PositiveTransition on SERVERTIME fires when the
  clock crosses it; Xorg never wakes for it (`SyncComputeBracketValues`
  skips positive transitions on a never-decreasing counter), which only
  ever hangs the client. DRI3 FenceFromFD xshmfences are read from their
  shared memory, as Xorg's `misyncshm.c`: QueryFence, the AwaitFence
  check and ResetFence's BadMatch test see the client's own
  `xshmfence_trigger` / `xshmfence_reset`; ResetFence resets the memory and
  DestroyFence (or the owner's disconnect) triggers it before unmapping.
  As in Xorg nothing watches the memory, so an AwaitFence already suspended
  on such a fence resumes on a TriggerFence request or the fence's
  destruction, not on the client's in-memory trigger. ChangeAlarm / QueryAlarm / DestroyAlarm on a missing
  alarm answer BadAlarm in Xorg's check order (size, lookup, then the value
  list against the mask). Alarms keep Xorg's event-client list: any client
  may ChangeAlarm (events selects AlarmNotify for it; the owner's flag is
  separate) or DestroyAlarm; every AlarmNotify — fired, Inactive on counter
  destruction, Destroyed on DestroyAlarm or the owner's disconnect — goes
  to the owner (if selected) and each selecting client; CreateAlarm uses
  Xorg's defaults and counterless alarms behave as Xorg's. CreateAlarm /
  ChangeAlarm port `SyncChangeAlarmAttributes` + `SyncInitTrigger`: BadValue
  (events, unknown mask bits, value type, INT64 overflow, test type),
  BadMatch (delta sign, Relative without a counter), BadCounter, in Xorg's
  order, with Xorg's partial effects on a failing ChangeAlarm (the event
  selection, delta, value type, raw value and test type stick; a stored bad
  test type is what QueryAlarm reports while the alarm keeps its old test).
  One bound Xorg lacks: after that quirk a wrong-sign delta can reach the
  re-arm loop, which on Xorg steps toward INT64 overflow (a hung Xvfb);
  yserver caps it.

- **2026-09-26 XFIXES 5.0 completed (extension audit §5):** QueryVersion
  now follows Xorg's rule (the client's minor below 5.0, capped at 5.0,
  sticky per-client major) and gates requests on the negotiated major
  (`ProcXFixesDispatch`: before QueryVersion only QueryVersion is legal).
  HideCursor/ShowCursor keep per-client counts; the KMS sprite blanks on the
  first hide anywhere and returns on the last show or the hider's
  disconnect (scene cursor entry dropped; under direct scanout the legacy
  plane is detached in place). CursorNotify is sent per (client, window)
  selection whenever the effective cursor switches, with the serial
  GetCursorImage reports and the cursor's name; selections die with their
  window. ChangeCursor/ChangeCursorByName retarget every XID of the old
  cursor and the backend replaces window, root-default and grab uses
  (names are kept per host cursor, so a freed-but-displayed cursor still
  matches); ExpandRegion is real; GetCursorImageAndName reports the name;
  SetCursorName/GetCursorName/ChangeCursor raise BadCursor. Ground truth:
  Xvfb 21.1.24 captures with an xcb probe. Known limit: a hidden cursor
  reads as a software/hidden cursor mode, so fullscreen direct scanout is
  not entered while a client hides the cursor (content stays correct).

- **2026-09-26 XKB SetNames + SetGeometry on the model (#171 phase 4e,
  branch `feat/171-phase4-xkbcomp`):** `kms::xkb_desc::set_names` ports
  `ProcXkbSetNames` / `_XkbSetNamesCheck` / `_XkbSetNames` literally (the
  one-more-word bounds check before every component name, sent or not; atom
  validation through the core loop's atom table → BadAtom; type, level,
  indicator, vmod, group, key, alias and radio-group names; `XkbAllocNames`'
  level-name arrays and counts) with Xorg's NamesNotify field slips
  (`nLevelNames` = the request's nTypes, `changedVirtualMods` overwritten by
  the group mask, `changedGroupNames` never set) and the IndicatorNames
  ExtensionDeviceNotify. `set_geometry` ports `_CheckSetGeom`'s whole walk
  (counted strings, colors/shapes/sections/rows/keys/doodads/overlays/aliases
  with the allocators' name lookups) but keeps only the geometry **name**
  (review decision): NamesNotify(GeometryName) when it changes, then
  NewKeyboardNotify(Geometry); GetGeometry still answers found=False. The
  keyboard LEDs now follow the indicators by index (as Xorg's drivers do), so
  a renamed indicator keeps its LED; duplicate indicator names are written
  apart in the cooking keymap. New `XkbNamesNotify` encoder; the probe's
  GetNames parser had bits 9–12 permuted (harmless while all were present).
  Goldens: all 5 steps of all 9 xkbcomp uploads on one server, 58 new
  SetNames/SetGeometry vectors in `xorg-xkb-setmap-errors.txt` (incl. 3 odd
  requests Xorg accepts), new `xorg-xkb-setnames.txt` (11 behaviour cases).
  One captured deviation from the 21.1.22 source: Xvfb 21.1.24 refuses an
  overlay row over row == num_rows. vng A/B `tools/vng-scenarios/
  xkbcomp-upload.sh` (dump → upload → dump round trip, then swapped
  <AC01>/<AC02> + Caps as Control, keys through Xlib-XKB and xkbcommon-x11)
  matches Xorg. Open: HW gate.

- **2026-09-26 XKB SetCompatMap + SetIndicatorMap on the model (#171 phase
  4d, branch `feat/171-phase4-xkbcomp`):** `kms::xkb_desc::set_compat` ports
  `_XkbSetCompatMap` (dry-run checks, interprets stored from firstSI with the
  broken `Any+AnyOfOrNone(all)->Private` interpret skipped and the tail closed
  up, truncateSI, group compat maps, `recomputeActions` →
  `XkbUpdateActions` over the whole range) and `ProcXkbSetIndicatorMap` /
  `_XkbSetIndicatorMap` (which=0 no-op, `CHK_MASK_LEGAL`, the wire realMods
  byte ignored) with `XkbApplyLedMapChanges`' lit-state rules; the keyboard
  LEDs follow the new maps. New encoders `XkbCompatMapNotify` /
  `XkbExtensionDeviceNotify`; IndicatorMapNotify / IndicatorStateNotify /
  ExtensionDeviceNotify / CompatMapNotify filtered on the per-device
  interests; `XkbSendNotification`'s CompatMapNotify for group compat masks a
  virtual modifier change altered (also after ChangeKeyboardMapping /
  SetModifierMapping). Fixes on the way: `XkbApplyCompatMapToKey` only sets
  the type of an unmatched slot to NoAction (its bytes stay, as Xorg), and a
  fresh cooking state computes its LEDs (xkbcommon leaves them off until the
  first update). Goldens: steps 1–3 of all 9 xkbcomp uploads replayed on one
  server (cumulative state + events), 13 new SetCompatMap/SetIndicatorMap
  error vectors in `xorg-xkb-setmap-errors.txt`, new `xorg-xkb-setcompat.txt`
  (13 behaviour cases), from `tools/xkb-mutation-goldens.sh errors|setcompat`.
  SetNames / SetGeometry are still accepted no-ops (4e).

- **2026-09-26 XKB SetMap on the model (#171 phase 4c, branch
  `feat/171-phase4-xkbcomp`):** `kms::xkb_desc::set_map` ports Xorg's
  `ProcXkbSetMap` literally: `_XkbSetMapCheckLength`, `_XkbSetMapChecks`
  (with its request-bounds checks and request edits) and `_XkbSetMap`
  (`XkbChangeKeycodeRange` + NewKeyboardNotify, `SetKeyTypes` with
  `XkbResizeKeyType`'s level names and key-width resizing, `SetKeySyms`,
  `SetKeyActions`, `SetKeyBehaviors`, `SetVirtualMods`, the
  explicit/modmap/vmodmap parts that set a range but no `changed` bit, the
  RecomputeActions recompute), through the one mutation path. New
  `Backend::xkb_set` returns the error or Xorg's ordered events; the core loop
  now keeps Xorg's per-client XKB state (`core_loop::xkb_select`: the
  UseExtension flag, a `ProcXkbSelectEvents` port into per-client map/NKN and
  per-device detail masks), answers BadAccess to every XKB request but
  UseExtension without it, filters MapNotify/NewKeyboardNotify/ControlsNotify/
  IndicatorMapNotify on the detail masks and sends the legacy core
  MappingNotify as `XkbSendLegacyMapNotify` (also for ChangeKeyboardMapping /
  SetModifierMapping). Goldens: step 1 of all 9 recorded xkbcomp uploads
  (state + events), new `xorg-xkb-setmap-errors.txt` (31 error vectors incl.
  BadAccess) and `xorg-xkb-setmap-resize.txt` (key-width resizing), all from
  `tools/xkb-mutation-goldens.sh errors|resize`. SetCompatMap / SetIndicatorMap
  / SetNames / SetGeometry are still accepted no-ops (4d/4e).

- **2026-09-26 the keyboard is an Xorg `XkbDesc` model (#171 phase 4a+4b,
  branch `feat/171-phase4-xkbcomp`):** new `kms::xkb_desc` holds Xorg's
  server-side keyboard description (types by index with vmods/preserve/level
  names, per-key syms/acts/behaviors/explicit/modmap/vmodmap, vmods, compat
  SIs, indicator maps, names, num_groups, per-key repeat) and is authoritative
  for GetMap / GetCompatMap (real SIs) / GetNames / GetIndicatorMap /
  GetNamedIndicator / GetControls numGroups / GetKbdByName's blocks /
  GetKeyboardMapping / GetModifierMapping, all encoded as Xorg's
  `ProcXkbGet*`/`XkbSend*` do (request parts and ranges, BadValue/BadMatch).
  It is seeded from xkbcommon's compile on every by-name load (xkbcomp's type
  normalisation incl. its `DeleteLevel1MapEntries` and preserve-vmod bugs,
  libX11 `XConvertCase` for automatic types, identical-group collapse), then
  Xorg's `XkbUpdateDescActions` over all keys. xkbcommon only cooks: the model
  is written as V1 text (resolved real modifiers, per-key actions, explicit
  types and repeat, no interprets) and compiled after every mutation
  (`KmsCore::install_desc`). ChangeKeyboardMapping / SetModifierMapping are
  literal ports on the model (`XkbUpdateKeyTypesFromCore`,
  `XkbChangeTypesOfKey`, `XkbApplyCompatMapToKey`, `XkbUpdateDescActions`,
  `XkbApplyVirtualModChanges`); `xkb_edit`, `xkb_derive`, the explicit-type /
  stale-vmodmap side tables, the vmod pin re-install and the type probes are
  gone. Goldens: `xorg-xkb-pristine.txt` (us/gb/de/us,ru, listed seed
  tolerances), CKM/SMM goldens now compared exactly by type index incl.
  explicit/behaviors/all actions, and a cooking gate (press/release on fresh
  `xkb_state`s) after every golden mutation and on all 45 captured xkbcomp
  states. SetMap & co (4c–4e) next.

- **2026-09-25 SetModifierMapping edits the real keymap (#171 phase 3,
  branch `feat/171-xkb-keymap-mutation`):** core `SetModifierMapping` and XI1
  `SetDeviceModifierMapping` share Xorg's `change_modmap` in the core loop
  (BadValue for a duplicate keycode, value 0, or a keycode < 8, the lowest;
  MappingBusy when a new or old modifier key is held, Xorg's off-by-one on 255
  kept), then `Backend::set_modifier_mapping` rewrites the keymap's
  `modifier_map` and reinstalls it. `modifier_mapping_override` /
  `xi1_modifier_map` stay only as the fallback for backends without an XKB
  keymap. New `kms::xkb_derive` replays Xorg's `XkbApplyCompatMapToKey` /
  `XkbUpdateDescActions` / `XkbApplyVirtualModChanges` over the V1 dump: GetMap
  now sends Xorg's per-key modifier actions and vmodmap and the vmod table in
  Xorg's indices (was guessed from keysym names; the IndicatorMap/NamedIndicator
  vmod divergence is gone), and MapNotify carries Xorg's exact action / vmodmap /
  type / vmod ranges, quirks included, for SetModifierMapping and now also
  ChangeKeyboardMapping (was a fixed `0x0012` over the requested keys, wrong for
  mixed keys). Xorg keeps the mapping of a vmod no key names any more; the edit
  pins it in `virtual_modifiers` so cooking matches. The vmodmap Xorg keeps on
  keys no interpret matches lives in `KmsCore::xkb_stale_vmodmap`.
  IndicatorMapNotify encoder added. Per-key repeat is derived with Xorg's rule
  (fixes the startup bits of `<ALT>`/`<META>`/`<SUPR>`, golden
  `xorg-per-key-repeat.txt`); a keymap load keeps it, as Xorg's
  `XkbCopyControls` does (captured). Found on the way: libxkbcommon ≥ 1.12
  drops unused interprets/types from `get_as_string`, which lost e.g.
  `Any+Exactly(Lock)` on every edit; edits now dump with
  `XKB_KEYMAP_SERIALIZE_KEEP_UNUSED` (`xkb_edit::keymap_text`). GetModifierMapping
  reports kpm 0 for an empty map. Golden: `xorg-xkb-set-modifier-mapping.txt`
  (40 cases), test `xkb_view_of_set_modifier_mapping_matches_xorg`; caps-as-control
  end to end in `xmodmap_caps_as_control_reaches_key_cooking`. Phase 4 (XKB
  SetMap & co) next.

- **2026-09-25 ChangeKeyboardMapping edits the real keymap (#171 phase 2,
  branch `feat/171-xkb-keymap-mutation`):** core `ChangeKeyboardMapping` and
  XI1 `ChangeDeviceKeyMapping` no longer write the `core_map_overrides`
  overlay (removed). `xkb::core_mapping_change` (the `XkbUpdateKeyTypesFromCore`
  port) yields each changed key's groups with explicit type names;
  `xkb_edit::set_key` writes them into the live keymap text, which is
  recompiled and installed. Cooking, XKB GetMap and GetKeyboardMapping read
  the one keymap. Xorg's explicit-type mask lives in `KmsCore` (taken from
  the loaded keymap, kept across edits); implicitly typed protected groups
  get their type name from a probe compile. XKB `MapNotify(0x0012)` →
  core `MappingNotify` → `ControlsNotify(PerKeyRepeat)` in Xorg's order; the
  per-key repeat is seeded from the keymap at startup (Xorg
  `XkbFinishInit`), re-derived for changed keys, and GetControls reports it.
  The XKB keycode range is 8..=255 (was xkbcommon's lowest named keycode, 9).
  Golden: `xorg-xkb-change-keyboard-mapping.txt`, test
  `xkb_view_of_change_keyboard_mapping_matches_xorg`. Phase 3
  (SetModifierMapping) next.

- **2026-09-17 on-screen reads follow the directly-flipped buffer:** while a
  CRTC scans out a client buffer directly, the compositor's pool BOs are not
  painted at all (`retire_direct_output` calls `invalidate_all_scanout_damage`
  on the way back for exactly that reason), but every scanout READ still went
  to the pool. A measured session: the Ctrl-Alt-Enter dumps matched the COW
  storage 100.00% and the live direct source only 7.68%, with the direct
  source holding what was actually on screen; direct scanout had been up ~65s
  with zero composed-unflip events. `select_scanout_bo_for_rect` is now
  `select_scanout_read_route`, which asks `direct_scanout_frame_for_output`
  first and reads the flipped source drawable via
  `engine.get_image(Src::server_internal(source_id), …)` — the same read
  `do_dump_drawables` uses for its `present-src` targets. This is protocol-
  visible: root `GetImage`, root-source `CopyArea(IncludeInferiors)` and the
  root screenshot pixmap all go through `read_root_scanout_assembled`.
  Per-output, because a direct flip and the composed unflip both retire
  per-CRTC: `direct_frame_slot_on_output` picks pending/current/composed from
  `pending.awaiting_outputs` + `unflip_awaiting_outputs`. The rect maps into
  the source by subtracting `candidate.x_off/y_off` — the identity today,
  since M2 eligibility pins a direct source to the whole root at the root
  origin, but derived rather than assumed. An unresolvable direct source is an
  ERROR, never a fall-through to the pool: the dump writes
  `yserver-scanout-<run>-out<i>-UNREADABLE.txt` and the protocol path keeps
  the existing zero-fill/skip degradation, now with a warn naming the rect.
  Dump filenames gained the buffer they came from —
  `yserver-scanout-<run>-out<i>-{composed-pool<p>-bo<b>|direct-src-0x<xid>}.ppm`
  — so a stale artifact can never be mistaken for the screen again; every
  in-tree consumer (`tools/vng-shot.sh`, `tools/e16-hover-repro.sh`,
  `tools/ppm-regions.py`) globs `yserver-scanout-*.ppm` and is unaffected.
  NOT touched: the unflip policy itself. Note for test work —
  `for_tests_with_vk_live_scene` cannot allocate a scanout BO pool on
  lavapipe, so every lib test built on it (including the pre-existing
  `root_get_image_reads_scanout_pixels_not_root_storage`) skips vacuously
  there; the new pixel test uses `for_tests_with_vk` instead, where the
  composed route has no pool and can only zero-fill, which is what makes the
  direct assertion bite.

- **2026-09-16 #143 follow-up, awesome borders on bee:** the drawable dump
  exposed two separate failures. The frame backing already contained title-bar
  pixels in its top/left border: core `CopyArea` substituted the redirect
  pixmap before dispatch, bypassing KMS's window content offset and clip.
  `CopyArea` now preserves window identity for both source and destination;
  named pixmaps still address the whole backing, including the border.

  The menu's content backing was correct at 100x30, but awesome added a 2-pixel
  border after mapping and the backing stayed 100x30 instead of 104x34.
  Configure now rotates redirected storage on border-width changes as well
  as resizes, copying content from the old inset to the new one. This also
  handles a combined resize/border change whose outer extent is unchanged.
  The internal preservation copy resets the last client's drawing state;
  a preceding GXnoop/zero-plane-mask draw otherwise lost edge pixels.

  Both failures reproduced through protocol requests against the real KMS
  backend before the fixes. All 163 Vulkan render acceptance tests and 1357
  core unit tests pass, including pixel checks for border growth, shrink,
  removal, unchanged outer extent, and CopyArea in both directions.
  Live awesome/picom visual confirmation is still pending.

- **2026-09-16 #143 "already open windows get broken rendering" is the RESIZE,
  not the redirect:** the reporter's symptom, and jos's HW A/B on nothing but
  launch order (awesome + picom: terminals spawned before picom lost their
  content, the same terminals spawned after it kept it), attribute to
  `configure_subwindow`'s leaf realloc — not to the redirect seed.

  Measured, through `ProtoFixture` on lavapipe, replaying the sequence as
  protocol requests:

  - the redirect seed is CLEAN. Paint a window, then
    `RedirectSubwindows(root, Manual)`, and the backing comes up holding the
    pixels — for a root child, for a reparented client inside a WM frame, at
    depth 24 and 32, with and without a border. `seed_backing_from_parent` +
    `overlay_backing_inferiors` reproduce `compNewPixmap`'s
    `CopyArea(parent, …, IncludeInferiors)`
    (`composite/compalloc.c:562-571`) faithfully enough for every shape
    tried. Four separate attempts to make it drop content all came back
    green.
  - the unredirected resize WIPES. `sync_window_leaf_storage_to_geometry`
    reallocated at the new extent and background-filled, discarding what the
    client had painted. So by the time picom starts, the leaf the seed copies
    is already blank, and an idle client never repaints it.
  - and on a SHRINK we emit **no Expose at all** (measured off the client
    socket: 0 events for 200x100 → 100x100, a full-window Expose for the
    grow). Xorg exposes "the entire window ... unless bitGravity recovers
    portions of it" (`mi/miwindow.c:466-472`). So we took the worst of both
    gravities: we discarded the pixels like `ForgetGravity` and stayed silent
    like `NorthWestGravity`. Nothing could ever bring the content back.

  Fix: a resize of a window with NO background now migrates its content
  across the realloc (`LeafContent::Migrate`, the machinery the border-width
  path already used), which is X11's own rule for the default gravity — "the
  window is tiled with its background. If no background is defined, the
  existing screen contents are not altered", which Xorg implements by
  returning from the paint untouched (`switch (pWin->backgroundState) { case
  None: return; }`, `mi/miexpose.c:438-440`). A window WITH a background is
  still discarded and re-tiled: that is the same rule's other half, and it is
  what the xeyes-resize regression needs. Closes the background-None half of
  [[project_resize_black_window_storage]].

  **Still open**, both pre-existing and both now pinned by a test that says so
  when they change: (a) a non-`ForgetGravity` `bit_gravity` should retain the
  pixels of a window that HAS a background too — the attribute is tracked in
  `resources.rs` but never reaches the render backend, neither at CreateWindow
  nor through `change_subwindow_attributes`; (b) the missing shrink Expose,
  which is the only recovery path left for those windows. Whether the HW
  xterm that lost its fish banner is fixed depends on which of the two it
  needs — xterm's background and bit gravity were not measured.

- **2026-09-09 COMPOSITE overlay claim ownership:** the overlay claim is now a
  per-client thing owned by core, as it is in Xorg. `ServerState.cow_claims`
  holds one entry per `GetOverlayWindow` recording the owning `ClientId`, and
  `KmsCore.cow_refcount` is **gone** — the backend counts nothing, which is the
  point: two counters that can disagree is what leaked the overlay when a
  compositor crashed. `Backend::get_overlay_window` /
  `release_overlay_window` are now strictly the 0 → 1 and 1 → 0 edges; non-final
  Gets and Releases never reach a backend. (This supersedes the Stage 4d
  section further down that introduced `cow_refcount`.)

  Three defects fixed, all pre-existing on master and none of them reset-related.
  A client that disconnected without releasing leaked its claim forever —
  `Backend::client_disconnected` clears the scene's `root_overlay` contribution,
  a different concept with a confusingly similar name, and finding that call is
  what made the leak look handled. Any client could release any claim, including
  tearing the overlay out from under another compositor; that is now `BadMatch`
  per `compFindOverlayClient`, and `process_disconnect` (not
  `disconnect_with_pending_cleanup`, which `KillClient` bypasses) releases a
  departing client's claims whatever its close-down mode. And a failed backend
  teardown was swallowed into `Ok(false)` and reported as protocol success; the
  protocol path now keeps the caller's claim and answers `BadAlloc`, while the
  disconnect path — where nobody is left to retry — releases the claims anyway
  and sets the sticky `ServerState.cow_teardown_failed`, under which
  `GetOverlayWindow` answers `BadAlloc` for the life of the process.

  Design and plan:
  `docs/superpowers/specs/2026-09-09-composite-overlay-claim-ownership-design.md`.
  Reset integration (step 4) and hardware verification (step 5) are not in this
  change.

- **2026-08-28 direct-scanout desktop-transition regression:** map, unmap, and
  destroy notifications for ordinary client windows no longer force Cinnamon's
  authoritative root-stage Present out of grouped direct scanout. PR #95 had
  made all three notifications expose the retained pre-direct compositor BO;
  that produced a mapping flicker and, after the configure-only mitigation,
  a stale image of a closed window at its former location. As with configure,
  yserver now requests the composed replacement only when the mutated host
  drawable is the active direct source, paint destination, or pinned fallback.
  Unrelated desktop changes remain direct until the compositor supplies its
  next root Present. Direct-drawable lifetime tests and separate unrelated
  map/unmap/destroy regression tests cover both sides of the gate.

- **2026-08-18 process-isolated runtime PRIME route qualification:** a runtime
  `RRSetCrtcConfig` that needs a different-device or relationship-unknown
  allocation no longer executes its compatibility search on the core thread.
  The core parks only the requesting client's FIFO behind a monotonic request
  token; input, VT handling, rendering, and requests from other clients remain
  serviceable. The KMS backend runs qualification as a deterministic global
  FIFO with a single active helper. This initial cap of one is intentional:
  route probes are not yet parallel because topology validity still uses one
  global epoch. Resource-scoped epochs plus ordered admission are future work.

  The helper reexecutes the exact running yserver image, builds a fresh
  disposable Vulkan/GBM object graph, and receives a duplicate of the parent's
  KMS DRM fd. That duplicate shares the same open file description, so the
  child uses it only for atomic `TEST_ONLY`; it never performs a live modeset.
  A normal `Compatible` or `Rejected` response is valid only after strict
  cleanup has removed every helper-created mode blob, framebuffer, and GEM
  handle. Any uncertain submitted fence, helper/IPC/watchdog state that may
  have started child work, or uncertain KMS cleanup returns `Indeterminate`
  and poisons the involved resources instead of converting uncertainty into
  incompatibility. A failure proven to occur before child creation does not
  poison resources. Every
  submitted disposable fence retains its own fresh 200 ms wait window. A
  full copied qualification can therefore perform twelve independent waits
  (three slots, two cycles, A plus B). A separate 30 s whole-helper watchdog
  bounds synchronous Vulkan and other host calls that cannot themselves be
  preempted, and a parent-death signal kills a helper that outlives yserver.

  The first deployed `6bdcf8b8529b` AMD Radeon 780M-to-NVIDIA RTX 4070 HDMI
  run exposed a validation-cost bug rather than a fence stall. At 1600x1200,
  A and B completed their first probe fences in 0 ms and 2 ms and the content
  matched, but the old post-fence validation phase took 15,149 ms. That phase
  also includes semaphore bookkeeping and cycle recovery, but its scale is
  consistent with the full scan of two uncached mapped images; the allocator
  preference on both devices selects
  `DEVICE_LOCAL|HOST_VISIBLE|HOST_COHERENT` memory without `HOST_CACHED`; the
  next cycle consequently reached the 30 s whole-helper watchdog before the
  required three-slot/two-cycle probe finished. The resulting
  `Indeterminate` was a false route timeout from CPU validation overhead, not
  evidence that the HDMI route was incompatible.

  The old KMS topology stays lit throughout helper search and throughout the
  parent's exact live allocation plus full-pool `TEST_ONLY`. After the result
  and topology epoch are revalidated, yserver quiesces only immediately before
  installing the prepared plan, keeping the dark interval to the final handoff.
  Connector/topology changes, VT transitions, provider-output-source changes,
  effective DPMS transitions, and logical-screen-size changes immediately
  retire a parked request as `Interrupted`; the client FIFO resumes, and any
  late helper result is suppressed (while an uncertain late result still
  poisons its resources internally). Same-device and no-reallocation requests
  remain synchronous. Startup qualification also remains synchronous, as do
  the parent's final exact live allocation, `TEST_ONLY`, quiesce, and install;
  those are explicit remaining blocking boundaries, although runtime live
  preparation leaves the old display active until the short install stage.
- **2026-08-18 copied reverse-PRIME scanout:** a different-device or
  relationship-unknown output now falls back to GPU copy transport only after
  every exact copy-free allocation plan fails. `OutputScanout` keeps the
  ordinary shared pool distinct from a copied pool pairing renderer-A optimal
  targets and explicit DRM-modifier external transports with a truthful renderer-B-local
  destination pool and the outer A-to-KMS route. Renderer B is accepted only
  when exactly one inventoried `RenderDevice` advertises the sink KMS primary
  node; disposable and live
  contexts select A and B by exact Vulkan device plus driver UUID, so
  display-only and ambiguous sinks are never guessed or rescored. Every copied
  candidate requires `VK_EXT_queue_family_foreign` on both contexts, allocates
  all three target/transport/destination slots on fresh A/B logical devices,
  and runs two real render/copy cycles per slot with separate local-layout and
  `VK_QUEUE_FAMILY_FOREIGN_EXT` barriers. Cycle two consumes a retained B-to-A
  completion through a fresh temporary semaphore; because atomic `TEST_ONLY`
  does not provide a KMS ownership return, its destination full-discards from
  `UNDEFINED`, while real `GENERAL` KMS-to-B reuse remains a live two-flip
  hardware-smoke gate. Every destination framebuffer passes full atomic
  `TEST_ONLY` before the exact source/destination plans are replayed live. Full
  three-slot allocation at the requested output extent and atomic `TEST_ONLY`
  remain outside the timed region and are unchanged. GPU liveness timing begins
  only after disposable work is submitted: every copy-free BO fence and every
  copied A or B fence receives its own fresh 200 ms monotonic completion
  window. The budget resets for each submitted fence; it is not a global
  cold-probe or exact-plan deadline. Context/pipeline creation, allocation,
  `TEST_ONLY`, and compact CPU verdict parsing remain outside it, while each
  device's block reduction and compact result write are covered by its existing
  fence. The selected A and B queues qualify independently: each must support
  compute, and that endpoint's reducer input must fit its
  `maxStorageBufferRange`. Vulkan cannot preempt a driver host call that returns
  late, so a fence that reports successful completion remains authoritative
  even if total elapsed wall time has passed 200 ms. Each disposable copied
  cycle renders a token-distinct full-extent radial color-ray pattern that
  desaturates smoothly toward the rectangular edges and embeds coordinate bits,
  edge rails, and exact asymmetric corner fiducials. After A copies its
  renderer-local target into the selected transport and B imports/copies the
  DMA-BUF, A and B each make
  every full-extent pixel contribute to compact positional, multi-lane
  per-block digests. They copy only those digests and exact tokenized corner
  words into small host-visible result buffers before their fences signal,
  preferring `HOST_CACHED` memory when the endpoint exposes it.
  Both fences must report completion before CPU access. The CPU then requires
  the expected corner words, equality of every corresponding digest block and
  lane, and cross-cycle freshness. This admission is probabilistic rather than
  collision-free; the multiple lanes and position-bound blocks make accidental
  admission negligible but do not preserve the old mathematical exact-byte
  guarantee. Full tightly packed readback and exact CPU comparison remain the
  correctness-preserving fallback when either selected queue lacks compute,
  either input exceeds that endpoint's `maxStorageBufferRange`, or reducer
  infrastructure cannot safely be prepared before submission. Such a fallback
  is not route incompatibility; if it exceeds the outer helper watchdog, its
  result is `Indeterminate`. A reducer failure after submission that leaves GPU
  state uncertain is likewise `Indeterminate`, never an incompatible-route
  verdict. Content mismatches after proven fence completion reject only that
  plan and continue candidate order. Once every submitted fence is proven
  complete, the disposable contexts are marked
  quiescent so pool, pipeline, and final context teardown skip their otherwise
  defensive `vkDeviceWaitIdle`; live contexts never receive that exemption.
  Only a timeout or other post-submit failure that leaves an outstanding fence
  incomplete or uncertain terminally stops exact-plan search. During runtime,
  that attempt belongs to the isolated helper, which terminates without normal
  Drop or `vkDeviceWaitIdle`; the parent receives `Indeterminate`, poisons the
  involved resources, and tries no later exact plan. Because the helper never
  changes the live topology and parent-side preparation also keeps the old
  topology installed, runtime failure needs no framebuffer restoration.
  Startup probing is still synchronous: a terminal startup probe retains its
  complete disposable attempt plus partially constructed live GPU owners and
  aborts later outputs so constructor unwinding cannot re-enter an idle wait.
  This setup-only compact readback, or eligibility/setup exact CPU fallback,
  is not a live CPU transport fallback. It validates the Vulkan-visible
  render/transport/import/copy chain but cannot prove
  the display engine's interpretation of GBM/KMS pitch, offset, and modifier
  metadata, so the live two-flip visual/writeback/CRTC-CRC smoke remains
  pending alongside the ownership-return smoke.
  Startup fallback remains under the dumb-scanout rollback guard; runtime
  enable commits and marks the exact destination front before installing it.
  A stable backend completion poller carries monotonic job id, device-qualified
  `OutputKey`, and BO index from A render readiness to B copy submission.
  Vulkan's valid already-signalled `SYNC_FD` (`fd=-1`) bypasses polling but is
  still imported into a temporary B semaphore and waited. B's exported
  completion is duplicated for KMS `IN_FENCE_FD` and A's next FOREIGN acquire
  (or retained as an explicit `fd=-1` sentinel); temporary waits live until
  their consuming submission's fence completes. Damage,
  generation, cursor, descriptor, and paired A-source retirement wait for the
  matching page-flip completion. A composes into an optimal renderer-local
  target, copies it into an explicit one-plane `TRANSFER_DST` transport, and
  releases only that transport to FOREIGN. A enumerates its native nonzero
  `B8G8R8A8_UNORM` modifiers and retains only exact A-exportable/B-importable
  `TRANSFER_DST`/`TRANSFER_SRC` pairs; explicit modifier 0 is appended as the
  final fallback. All native transport pairs are exhausted before any LINEAR
  pair, while the established sink-destination order remains intact within
  each tier. Every source is created with
  `VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT` and a singleton modifier list; B
  imports the same explicit modifier, offset, and row pitch with `TRANSFER_SRC`
  usage. The intermediate transport is not filtered by KMS plane modifiers
  because it is never scanned out. The same recorder is
  exercised in live submission and both disposable-probe cycles; cycle two
  acquires the returned external transport while the optimal target remains
  local. Readback uses A's optimal target after a successful compose and does
  not consume B's retained completion or mutate transport ownership, while
  framebuffer retention, direct-scanout bookkeeping, and KMS retirement use
  B's destination. Destination state distinguishes B-produced `GENERAL`
  contents from a fresh synchronous-modeset image whose Vulkan layout remains
  uninitialized, so retirement selects `GENERAL` acquire versus `UNDEFINED`
  discard correctly. A separate local-pixel-valid state is cleared initially,
  after failed-cycle recovery, and across lifecycle reset. DMA-BUF import
  intersects Vulkan image and fd memory-type masks. Post-review hardware
  validation showed that an implicit
  linear import cannot safely express a foreign pitch on affected older sink
  drivers, so both A and B must expose `VK_EXT_image_drm_format_modifier`;
  copied scanout rejects the route before foreign allocation when explicit
  modifier/layout export or import is unavailable. A live RADV/NVIDIA probe
  confirmed why explicit modifier 0 must remain the fallback rather than an
  implicit-linear spelling: RADV rejected the
  implicit `VK_IMAGE_TILING_LINEAR + TRANSFER_DST + DMA_BUF` query but exposed
  exportable explicit modifier 0, while NVIDIA exposed the matching import.
  Native common modifiers are preferred, while explicit
  `DRM_FORMAT_MOD_LINEAR` remains the compatibility representation when A and
  B share no nonzero modifier. The same implicit-layout limitation affects
  legacy DRI3 imports: without the modifier extension, DRI3 remains available for a proven single
  renderer (including verified display-only KMS splits), but is hidden when a
  second Vulkan renderer may supply a PRIME buffer whose padded stride cannot
  be expressed. Clients then select their software fallback instead of
  displaying empty window interiors. An unverified selected renderer retains
  the historical one-KMS allowance and fails closed when multiple KMS devices
  prevent proving that topology.
  Installed copied-scanout topology, VT, DPMS, and shutdown paths unregister
  live frame jobs and quiesce both devices before reset/drop. Separately,
  topology/VT/provider/DPMS/logical-size changes promptly interrupt a pending
  route-qualification request without waiting for its helper. Failed A-fence
  waits retain BO/descriptor
  ledgers; post-submit export failures rearm binary semaphores only after the
  corresponding queue is proven complete. Successful KMS-off plus A/B idle
  clears temporary waits/retained fds and normalizes ownership to full-discard
  states; failed quiescence quarantines and leaks uncertain resources rather
  than reusing them, and live A/B device loss is fatal. Live B-copy or atomic
  failure recovery still uses synchronous sink `device_wait_idle`, so it is safe
  but may block on a wedged driver; that live recovery boundary is separate from
  disposable-probe timeout quarantine. The compatibility path remains
  full-frame two-stage GPU copy with no CPU fallback. Validation: focused
  scanout, target, and scene state suites; full workspace tests; workspace
  all-target Clippy with warnings denied; nightly formatting and diff checks.
  Live mixed-GPU and FreeBSD hardware smoke remain pending.
- **2026-08-18 connector-handle mode resolution:** RANDR requests for a
  non-preferred mode now query the exact typed DRM connector handle carried by
  the freshly discovered `Output` on its owning KMS device. Protocol-facing
  names remain presentation data and are never reinterpreted as kernel object
  identity, fixing the Xorg-style `HDMI-1` versus drm-rs `HDMI-A-1` mismatch.
  Equal raw connector handles on different DRM devices remain isolated by the
  device-qualified `OutputKey`. The requested kernel mode is still selected by the
  existing width, height, and integer-refresh tuple. Global RANDR mode XIDs now
  distinguish exact client-visible timings across outputs and monitor
  replacements, while connector-local same-tuple timings remain nominally
  collapsed because the request path cannot select between them yet. Focused
  tests cover name-independent handle lookup, device-local raw-handle
  collisions, and query-error propagation.
- **2026-08-18 authoritative RANDR connector metadata:** the stable,
  device-qualified connector registry now owns full advertised DRM modes,
  EDID, physical dimensions, and connector type. Startup keeps a lightweight
  all-connector inventory for disconnected output XIDs, then a forced heavy
  snapshot authoritatively seeds connection and monitor identity; debounced
  hotplug and VT resume use the same heavy snapshot. Heavy metadata-only
  changes preserve `lastSetTime`, update only the dirty Output resources, and
  do not emit CRTC events. Connection or mode-list changes advance only
  `lastConfigTime`; asynchronous topology handling never advances
  `lastSetTime`.

  Forced `GetScreenResources` deliberately retains the later lightweight
  connector query (`get_connector(..., false)`), so it updates connection and
  modes without full assignment/property discovery. It may invalidate stale
  EDID/dimensions, immediately publishes Screen plus only dirty Output events,
  and never detaches a live CRTC or clears client layout policy. Thus a light
  disconnect reports `RR_Disconnected` while retaining the current CRTC/mode
  until the heavy physical boundary turns it Off and emits the scoped CRTC
  transition. *(Superseded 2026-10-20, #273: the heavy boundary also keeps the
  CRTC, and a disconnected output lists no modes.)* A same-mode EDID-only replacement remains intentionally
  undetectable until that heavy boundary. Output/CRTC XIDs stay stable,
  disconnected notifications carry the real connection byte, and a programmed
  timing omitted by a replacement monitor remains in ScreenResources until it
  is replaced. Per-connector mode exposure still collapses the nominal
  `(width,height,integer refresh)` tuple because `SetCrtcConfig` has not yet
  grown an exact-timing selector. Validation covers focused connector-registry,
  exact-mode, notification-order, timestamp, and light/heavy lifecycle
  regressions plus the full workspace test suite, strict all-target Clippy,
  nightly formatting, and diff checks; live hotplug/EDID-replacement hardware
  smoke remains pending.
- **2026-08-18 ordered multi-KMS override:** `YSERVER_DRM_DEVICES` accepts a
  comma-separated list of KMS primary-node paths and takes precedence over the
  compatible singular `YSERVER_DRM_DEVICE`. Commas preserve the colons in
  stable udev by-path PCI names. Empty entries, repeated paths, non-Unicode
  plural values, and distinct paths that resolve to the same DRM major/minor
  identity fail explicitly; alias detection completes before the first
  modeset. The first entry that opens successfully owns startup scanout and is
  the default anchor for render-node resolution, while later entries remain
  secondary KMS/provider inventory. This ordering does not conflate the first
  KMS device with the selected `RenderDevice`: split display/render systems may
  select a distinct renderer, and `YSERVER_DRI_RENDER_NODE` remains the direct
  renderer override. Machine-specific device profiles stay outside yserver.
- **2026-08-18 endpoint-qualified PRIME Output Source policy:** the selected
  operational renderer now advertises RANDR `SourceOutput`; each distinct KMS
  provider with known connector inventory advertises `SinkOutput`. Provider
  policy is stored by KMS sink and canonical tagged renderer endpoint rather
  than by protocol XID or a guessed primary DRM node, so a coalesced ordinary
  GPU, a distinct Asahi-shaped render provider, and the unverified Vulkan
  fallback remain distinguishable. Associations are projected symmetrically
  and deterministically through `GetProviderInfo` and survive every RANDR
  rebuild, connector disconnect/reconnect, and VT resume. Same-device scanout
  is implicit. Construction now applies Xorg's default `AutoBindGPU`-shaped
  policy once: every opened KMS endpoint distinct from the selected renderer is
  associated with that renderer, including inactive or temporarily
  inventory-less sinks. A later explicit `SetProviderOutputSource` detach or
  override remains persistent across provider rebuild, connector
  disconnect/reconnect, and VT resume; disables remain unconditional, and an
  active sink cannot be detached or rebound even while DPMS-dark or
  VT-suspended. Already-live startup routes are validated against the selected
  renderer before automatic policy is installed, while coalesced ordinary
  render/KMS providers never receive a self-association. Relationship-only
  rebuilds preserve both lastSetTime and configTimestamp.
- **2026-08-18 real-operation copy-free PRIME probing:** advertised PRIME,
  modifier, linear-layout, and external-memory evidence remains recorded as
  `Compatible`, `Incompatible`, or `Unknown` for diagnostics, but no metadata
  verdict now suppresses a real allocation attempt. Same-device outputs retain
  the established GBM-first allocator. Every different-device or
  relationship-unknown route—including a split first output during startup—is
  validated on a fresh disposable logical device selected by the live
  renderer's exact Vulkan device and driver UUIDs. Runtime validation builds
  that disposable device in the isolated probe helper; startup validation
  still builds it synchronously in the server process. Each candidate must
  allocate one complete three-BO pool with a single exact representation, pass
  a full connector/CRTC/primary-plane atomic `TEST_ONLY` for every framebuffer,
  render a real color-attachment clear into every BO, and complete its probe
  fence.
  The exact winner is then reallocated on the live renderer and all three live
  framebuffers are tested again before a runtime modeset may install the first
  front buffer. Candidate order remains output-owned GBM modifiers first, then
  renderer-owned padded-linear, Vulkan-modifier, explicit-linear, and
  legacy-linear plans; modifier candidates independently require Vulkan import
  support for GBM ownership and export support for renderer ownership. A safely
  rejected disposable device is torn down and the next exact candidate gets a
  fresh device; an uncertain helper result instead poisons the route resources,
  while loss of the live renderer is fatal. Startup probes remain
  under the initial dumb-scanout rollback guard, and a successful runtime
  commit marks its exact BO `OnScreen` before ownership leaves the candidate
  loop. Shutdown disarm deliberately retains output-owned GBM storage if KMS
  could not be disabled. Both ownership directions remain zero-copy shared
  DMA-BUF paths; only after this complete candidate sequence fails does the
  copied reverse-PRIME layer described above run.
- **2026-08-18 PRIME renderer-to-KMS scanout-route qualification:** every
  live output and `ScanoutBoPool` now records one `ScanoutRoute` from the
  selected `RenderDeviceId` to the output's DRM-primary `DrmDeviceKey`.
  Same-device, different-device, and unknown relationships remain distinct
  and are derived only from Vulkan's optional advertised primary-node
  identity; render-node and primary-node major/minor values are never compared
  directly. Startup dumb-scanout outputs remain deliberately unqualified while
  Vulkan selects the operational renderer, so the initial modeset rollback
  guard stays armed across every fallible renderer and pool-allocation step;
  only the infallible final handoff produces `ActiveOutput`s. Runtime RANDR
  enable/reconfigure parks cross-device qualification without changing the
  installed output. Once a resource-free exact plan is qualified, the parent
  rebuilds and `TEST_ONLY`s the live pool while the old topology remains lit,
  revalidates the topology epoch, then performs the short quiesce/install
  handoff. A pool is rebuilt when either the output route or its existing pool
  route differs, even at an unchanged mode, and the live route changes only
  after a successful modeset. Pool creation also records
  direction-specific advertised evidence for output-owned GBM allocation (KMS
  PRIME export plus Vulkan import) and renderer-owned Vulkan allocation
  (Vulkan export plus KMS PRIME import), including explicit-modifier and linear
  paths. Missing/failed metadata remains `Unknown`; these observations do not
  filter, reorder, or skip allocation attempts, whose real ioctls remain the
  source of truth. Focused tests cover ordinary, Asahi-shaped split, and
  unverified endpoint relationships, init-time rollback/qualification, stale
  pool-route replacement, asymmetric PRIME directions, and explicit versus
  legacy-linear evidence. Mixed-GPU and FreeBSD hardware smoke remain pending.
- **2026-08-18 PRIME renderer/display endpoint separation:** renderer
  topology is no longer stored under `KmsDevice`. `KmsDevice` now owns only a
  DRM primary node, KMS state, and its device-local cursor manager, while an
  immutable `RenderDevice` inventory records every graphics+transfer
  queue-capable same-instance `VkPhysicalDevice` that advertises a DRM render
  node through `VK_EXT_physical_device_drm`. Verified renderer IDs use that
  advertised render-node major/minor identity. Only the selected renderer owns
  the operational render-node fd/path, DRI3 syncobj device, and cached
  timeline capability. DRI3 resolves through that renderer rather than the
  primary KMS card. Vulkan selection matches the resolved render node first
  and permits a different advertised primary node, preserving split hardware
  such as Asahi (`asahi` render versus `apple-drm` display).
  `YSERVER_DRI_RENDER_NODE` therefore selects both the DRI3 endpoint and the
  compositor Vulkan device when a verified identity is available. The
  advertised render identity is rechecked before operational DRI3 resources
  attach to a verified inventory record; only `UnverifiedFallback` may attach
  without claiming that Vulkan advertised the node. The optional advertised
  primary identity is retained as same-device/diagnostic metadata and never
  selects a renderer or implies KMS support. Duplicate Vulkan claims for one
  render node, a same-primary conflicting render claim, and an
  extension-present topology with no matching render identity are
  errors rather than guesses. On the KMS/render-targeted path, generic
  discrete/integrated scoring survives only when no suitable Vulkan candidate
  exposes the DRM extension at all; that selected endpoint is explicitly
  `UnverifiedFallback`. A genuinely zero-card headless start has no endpoint
  to match, so it keeps the generic renderer choice even when identities are
  advertised and creates no false KMS relationship. On FreeBSD, a verified
  inventory is likewise available only when the Vulkan ICD advertises this
  extension; otherwise yserver retains one unverified selected renderer but
  cannot yet construct a verified multi-renderer inventory.
  Focused selector tests
  cover Asahi-style primary mismatch, primary-only metadata,
  extension-presence gating, duplicate and conflicting claims, and the
  extension-absent fallback. Live mixed-GPU and FreeBSD hardware smoke remain
  pending.
- **2026-08-17 PRIME per-card hardware cursor manager:** every opened DRM
  device with an active startup CRTC now owns an independent cursor plane,
  pending EBUSY position, topology-coverage state, and fallback policy.
  Output operations resolve the stable device key before using a raw CRTC
  handle; sprite upload/show is committed per output/device, while pointer
  motion fans out across all currently visible hardware planes. Universal
  cursor-plane masks require a distinct-plane matching for every simultaneous
  CRTC; drivers exposing no universal planes retain the optimistic legacy
  ioctl probe. `ENXIO`/`ENODEV`/`EOPNOTSUPP` latch only their card. `EINVAL`
  forces an output-local, non-sticky SW interval with own-output exponential
  retirement backoff and clears on topology/resume or cursor geometry/hotspot
  change; EBUSY is latest-wins and drains only on the retiring card. Show and
  hide transitions record actual kernel ownership: failed move rolls the bind
  back before SW is allowed, while a failed show/rollback retains HW mode and
  schedules a version-qualified full-show retry. Hw→Sw is two-phase: the
  retiring hide frame is cursorless, failed hide retains the sole HW sprite and
  retries hide, and successful hide permits SW only on the following frame (a
  one-frame cursor gap). Old retirements cannot clear a newer sprite request.
  NVIDIA policy and cursor-size fit are evaluated per owning
  card, allowing persistent mixed HW/SW layouts; mixed motion still moves every
  live HW plane and wakes composition for SW outputs. Any fallback/rebind while
  grouped direct scanout is active requests an unflip. A transient plane-init
  failure on an active startup card retries only at explicit topology/resume
  boundaries; a device that starts without an active CRTC deliberately remains
  uninitialized for the following standalone `ed8fcad4` successor.
- **2026-08-17 PRIME headless cursor first-output initialization:** an opened
  DRM card that had no active startup CRTC now constructs its device-local
  cursor plane only after an explicit RANDR enable has committed its modeset,
  installed the first `ActiveOutput`, and refreshed the post-insertion
  topology. The factory receives every active CRTC on that card before scene
  and RANDR rebuild observe eligibility; a fresh plane starts with no uploaded
  sprite version, so the first retired HW assignment performs the normal
  output-qualified upload. Connected-Off probes, failed mode/pool/modeset
  paths, ordinary frames, and zero-card startup never invoke the factory.
  Permanent construction errors latch only that card; transient failures retry
  at a later topology/resume boundary, never twice in the first-enable
  boundary. The allocation persists when the card's last output is disabled
  and is reused on a later enable.
- **2026-08-17 Present requests now own one RANDR CRTC clock domain:** every
  Pixmap, PixmapSynced, NotifyMSC, completion gate, and backend scanout
  candidate carries a RANDR CRTC XID plus a physical-route epoch. Explicit
  targets validate the CRTC resource; an Off CRTC is accepted but unpaced,
  while a genuinely headless implicit request uses synthetic domain 0.
  Implicit Pixmap requests choose the enabled output with greatest window
  overlap (RANDR primary wins equal-area ties), and NotifyMSC reuses the
  window's prior selection. Per-window MSC offsets preserve a continuous wire
  clock when a window moves between unrelated CRTC/device counters, while an
  epoch change prevents queued work from being reinterpreted against a new
  physical route behind the same stable XID. The core groups relative,
  completion-idle, and absolute arms by domain; KMS resolves each XID through
  its device-qualified output key to the owning fd. Grouped whole-root direct
  scanout still waits for every participating CRTC to retire, but stamps the
  completion with the selected reference CRTC's exact sample, matching Xorg.
  Destroying a window purges every core-visible Present population and its
  per-window clock state; non-reusable generation tags suppress completions
  that were still hidden in the backend when the numeric XID is reused. An
  active direct frame is first materialized and scheduled for composed
  replacement, with its source and COW storage pinned until retirement.
  Historical clock samples remain cached per physical-route epoch because a
  completion can likewise remain backend-hidden after core queues drain; each
  route change adds one small entry until backend epoch-reference accounting
  permits safe compaction.
- **2026-08-18 PRIME RANDR provider-topology semantic replay:** RANDR now
  exposes a stable, zero-capability provider union of every opened KMS device
  and the selected operational `RenderDevice`. Provider XIDs use tagged
  endpoint identities, so a render-node key cannot alias a primary-node KMS
  key accidentally. The renderer coalesces with a KMS provider only when its
  Vulkan-advertised primary node exactly matches that KMS device; unselected
  metadata-only render inventory is not exposed. KMS providers are named from
  the opened DRM primary-node basename and own exactly that device's
  connector-registry output/CRTC XIDs, including disconnected connectors;
  a distinct renderer owns no display resources. Thus a conventional
  same-device pipeline advertises one provider, an Asahi-shaped AGX renderer
  plus `apple-drm` display pipeline advertises two, headless startup with a
  selected renderer advertises one, and a topology with neither KMS nor a
  selected renderer advertises none. The provider projection is restored on
  every RANDR state rebuild, so hotplug and resume cannot silently erase it.
  `GetProviders` and `GetProviderInfo` return the stable descriptors and
  complete variable-length topology; provider
  relationship requests validate provider IDs and role capabilities in
  Xorg-compatible order. All capability and association fields intentionally
  remain empty until yserver implements cross-device source/sink transport,
  so clients cannot configure a PRIME route that the backend cannot execute.
  Provider properties, provider-qualified DRI3 routing, and transport remain
  future layers.
- **2026-08-17 PRIME device-qualified lifecycle semantic replay:** connector
  inventory, hotplug probing, and VT-resume probing now cover every
  opened DRM device and reconcile a complete `(device key, connector name)`
  connection/mode snapshot without recomputing live plane assignments.
  Physical hotplug/resume snapshots also refresh authoritative size, EDID,
  connector type, and exact mode identity for both live and connected-Off
  outputs. Forced RANDR queries remain lightweight and update only
  connection/modes while invalidating monitor identity when needed. Connected
  secondary-card connectors are advertised off until a RANDR client enables
  them; target-only discovery reserves every same-card survivor
  encoder/CRTC/primary plane. Equal
  connector names on different cards retain independent stable output/CRTC
  XIDs, modes, and connection state. A probe
  failure is an error rather than an inferred disconnect: startup fails,
  forced `RRGetScreenResources` returns `BadAlloc`, resume requests shutdown,
  and asynchronous hotplug logs the error while leaving the prior snapshot
  untouched. A more tolerant retain/warn/retry policy for transient secondary
  failures is documented but deferred. Present UST/MSC clocks, software-MSC
  fallbacks, relative/absolute vblank arms, sequence-event routing, and
  lifecycle pruning are keyed by `(device key, CRTC handle)`; unsupported
  `DRM_IOCTL_CRTC_QUEUE_SEQUENCE` is latched per device. The subsequent
  per-Present adaptation now selects and carries one RANDR CRTC/device clock
  domain per request, with per-window MSC continuity across domain changes.
  RANDR/XF86VidMode gamma calls
  route by CRTC XID to a device-qualified LUT and DRM fd. Whole-root grouped
  direct scanout is now
  limited to active outputs on the primary DRM device with identical effective
  refresh timings; mixed-device, heterogeneous-refresh, and secondary-only
  layouts retain ordinary per-output composition and independent flips.
  Best-effort hardware-cursor ownership per card is now provided by the
  incremental adaptation above, including device-local plane/CRTC coverage
  and non-sticky `EINVAL` handling.
  Decision record:
  [`2026-08-17-prime-bb4-semantic-replay.md`](superpowers/notes/2026-08-17-prime-bb4-semantic-replay.md).
- **2026-08-16 portable DRM node-discovery boundary:** stable `st_rdev`
  device identities, `/dev/dri` enumeration, KMS-card selection, and safe
  render-node choice now live in `platform::drm`. Linux sysfs is an optional
  relationship mechanism in `platform::drm_linux`; FreeBSD continues through
  the shared node and DRM-control paths. Connector/CRTC/plane discovery and
  modesetting remain in the portable `drm::modeset` implementation and are
  exposed to higher KMS/RANDR layers through the `platform::drm` topology
  façade. The sibling-first, sole-node fallback, ambiguity error, and both
  explicit device overrides are preserved.
- **2026-08-16 device-qualified RANDR topology groundwork:** active outputs
  and the persistent connector registry are now keyed by `(DRM device key,
  connector name)`, so equal names on different cards receive distinct,
  stable output and CRTC XIDs. Provider IDs reserve entries from the same
  monotonic RANDR XID source, and `SetCrtcConfig` carries the output XID back
  into the backend instead of treating a connector name as globally unique.
  Startup now opens every KMS-capable primary node and gives every KMS poll
  source a distinct core-loop token so completion events drain from the exact
  ready fd. Render-node and syncobj resources no longer live on those display
  records: the separate selected `RenderDevice` owns the operational DRI3
  endpoint, while same-instance Vulkan render identities form their own PRIME
  inventory. Initial scanout remains deliberately limited to the first opened
  KMS device; later KMS entries are provider/topology inventory for subsequent
  PRIME routing.
  Both zero opened cards and an opened card with zero connected outputs are
  valid headless states. Software Vulkan is permitted only while no output is
  active; a later RANDR enable refuses software-to-KMS scanout unless the
  explicit override is set. Every opened card is identity-qualified before the
  first modeset, and a construction-wide rollback disables initial scanout if
  any later Vulkan, pool, poller, core, engine, or compositor step fails. The
  current lightweight forced-probe path, mode deduplication, output-change
  notifications, DRI3 syncobj handling, and direct-scanout behavior remain
  intact.
- **2026-08-14 render-node resolution on split display/render SoCs (Asahi):**
  cinnamon flashed and rendered unstably on Apple Silicon (`air`) while
  MATE/XFCE looked fine; bisected to `bbc9d30f` (the FreeBSD render-node
  fallback above). That commit made the `/dev/dri` walk return `Ok(None)`
  when the card's sysfs parent *is* readable but no render node shares it.
  On Asahi that is the only reachable branch and it can never match: the
  scanout card hangs off `soc:display-subsystem` while `renderD128` hangs
  off `<addr>.gpu`. `open_for_card` therefore failed, `platform_init`
  logged `DRI3 render node unavailable` and continued with no render fd,
  and every GL client dropped to llvmpipe — invisible on non-composited
  desktops, fatal for muffin's per-frame GL compositing. The choice now
  lives in a pure `select_render_node`: sysfs-sibling match first, then
  the *sole* candidate if exactly one exists, and still a hard error
  (naming `YSERVER_DRI_RENDER_NODE`) when several candidates exist and
  none match. FreeBSD is unchanged — no `/sys` means no card parent, so
  it lands on the same lone-candidate/ambiguous rules as before.
  Regression coverage includes a live-hardware test asserting that on a
  host with exactly one render node *every* card node resolves to it.
- **2026-08-12 DRI3 syncobj identity and XID lifetime follow-up:** accepted
  `PresentPixmapSynced` requests now pin the exact release syncobj handle instead
  of resolving its numeric XID when the Present eventually completes. Freeing and
  reusing an XID while a Present is parked therefore cannot signal the replacement
  object. DRI3 syncobjs are also registered as ordinary core X resources, so they
  participate in global XID collision checks, XC-MISC allocation, resource-owner
  lookup, `KillClient`, and `DestroyAll`/`RetainPermanent`/`RetainTemporary`
  close-down semantics. Backend destruction follows removal of the core resource
  row; a Present-held `Arc` may intentionally outlive that row, matching Xorg's
  reference-counted resource behavior. Regressions cover reverse XID collision,
  parked-Present identity across free/reimport, all three close-down modes, zombie
  cleanup, and the 19-namespace XC-MISC occupancy audit. Design/implementation plan:
  [`2026-08-12-dri3-syncobj-identity.md`](superpowers/plans/2026-08-12-dri3-syncobj-identity.md).

## Where we are

- **2026-09-10 #138 Chrome hardware-decoded video scrambled — FIXED, hardware
  confirmed:** ads, video and fullscreen all correct on silence (RX 6800,
  Mesa 26.2.2, Chromium, AV1 via `VaapiVideoDecoder`). Two server-side lies,
  both ours, on the legacy `DRI3::PixmapFromBuffer` path.

  *The layout claim.* DRI3 1.0 carries no modifier, which means the layout is
  **implicit**, not linear. We passed a hardcoded `0` — an explicit
  `DRM_FORMAT_MOD_LINEAR` — for every such import. `Dri3ImportModifier` now
  makes the two requests structurally distinct: `Explicit(m)` for
  `PixmapFromBuffers`, `Implicit` for the legacy request, so they cannot be
  conflated again.

  *The export.* `export_dmabuf` re-exported via `vkGetMemoryFdKHR` from a
  VkImage we had to *describe* as LINEAR in order to create at all, so the
  client got back a re-export of our wrong description of its own buffer. An
  imported pixmap now exports a dup of the **client's original fd** with the
  client's own stride/offset, never routed through our Vulkan view. The
  buffer keeps its own layout metadata, which is what lets the client resolve
  the real tiling — the thing glamor gets for free by staying implicit end to
  end. This is more correct independently of #138: an imported pixmap *is* the
  client's buffer.

  *Why the obvious repairs do not work, measured so nobody retries them.*
  gbm cannot resolve an implicit layout on amdgpu: `gbm_bo_get_modifier`
  returns `DRM_FORMAT_MOD_INVALID` for an implicitly imported buffer **and for
  gbm's own fresh allocation**. i915 does report a concrete modifier, so a
  probe run against the wrong render node looks like success — silence is
  dual-GPU and `renderD128` is the i915, `renderD129` the RX 6800. Vulkan has
  no implicit-import path, unlike EGL. Reporting `DRM_FORMAT_MOD_INVALID`
  instead of LINEAR is *not* sufficient on its own — tried, still garbled;
  the fd is the part that matters.

  *Diagnosis path, since inference from the corruption pattern failed three
  times:* an `LD_PRELOAD` interposer on `vaExportSurfaceHandle` read the real
  descriptor — tiled `0x0200000020801b03`, NV12/ARGB. It has to interpose
  `dlsym`, because Chromium `dlopen`s libva and a plain symbol override never
  fires. Kept at `target/diag138/va_trace.c` (gitignored); needs
  `chromium --disable-gpu-sandbox`.

  *Also fixed on the way, separate contract bug:* `dri3_supported_modifiers`
  returned a LINEAR-only **window** list. Widening it to the full screen list
  blanks every GL client — Mesa picks a DCC modifier needing 2–3 planes, our
  dispatcher rejects `num_buffers != 1`, and Mesa logs
  `dri3_alloc_render_buffer ... failed`. The window list is now the
  single-plane subset, filtered on `drmFormatModifierPlaneCount` rather than
  on decoded modifier bits. Verified NOT to be the #138 fix: Chrome then took
  tiled `0x200000020801b03` for its window pixmap and the video was still
  scrambled.

  *Scope, stated precisely (codex, and it is the right framing):* this fixes
  **Chrome's round trip**, not "legacy implicit DRI3 imports". Our own Vulkan
  view of such a pixmap is still built as if the buffer were linear, because
  Vulkan cannot import implicitly and gbm cannot resolve the layout on
  amdgpu. Chrome never makes the server sample those pixmaps — the log shows
  zero server-side draw ops against them — but `CopyArea`, RENDER, a
  compositor redirect or a screenshot involving one would still render
  garbage. Making the view itself right needs an EGL implicit-import path or
  a driver-specific layout resolver.

  Two consequences of that are now handled rather than left latent, both
  found by codex on review:
  - The legacy request carries `size` on the wire and it is now preserved and
    reported verbatim. The first version measured it with `lseek(SEEK_END)`,
    which is wrong twice over: a failure silently reports 0, and the fd
    shares its open-file description with the client's, so probing it moves
    the client's file offset.
  - `ImportedDmabufMetadata::implicit_layout` marks a guessed layout, and the
    **M1 direct-scanout probe refuses such a pixmap**. Without that, a tiled
    buffer described as linear could be handed to `add_fb2`, which may well
    accept it and put garbage on the display. The refusal accounts as
    `m1_gate_reject_import`, so it is visible in telemetry.

  Multi-plane `PixmapFromBuffers` also remains unimplemented.
- **2026-09-10 the reset boundary inherits the overlay release (#121 step 4):**
  the claim-ownership fix landed on master as `2248b352`, so
  `reset_generation` no longer carries the "NOT handled here" note and adds no
  COW-specific cleanup: `force_destroy_all_clients` routes every client
  through `process_disconnect`, which releases its claims. Note the rebase put
  master's call inside `process_disconnect_reporting`, the shared body, not the
  `process_disconnect` wrapper — reset calls the reporting variant, so had it
  landed in the wrapper the forced teardown would have silently skipped it.
  What the boundary *does* add is a **refusal**: between the forced teardown
  and the state swap it returns `None`, and the caller shuts down the way
  `-terminate` does, if `cow_teardown_failed` holds or a claim somehow remains.
  Both halves are tested because a failed teardown releases the claim anyway,
  so a claim-only check would see nothing; and the placement is asserted, not
  trusted, because the flag lives in `ServerState` and a check after the swap
  would read a fresh state with it clear — destroying the evidence and then
  proceeding on the strength of its absence. Verified by disabling the guard
  and watching the refusal test fail on that assertion.

- **2026-09-10 composite overlay claim ownership validated on hardware:**
  awesome + picom on silence, **A/B against master on the same hardware**:

  | | after `pkill -9 picom` |
  |---|---|
  | master | **desktop unusable**, and a second picom cannot start — the screen never redraws. The claim stays pinned with nothing drawing into the overlay. |
  | with the fix | desktop stays usable, and a second picom takes the overlay and composites again |

  So the leak is a user-visible failure, not merely incorrect bookkeeping.
  Until this run the "before" side was inferred from reading
  `release_overlay_window`'s call sites rather than observed. This is the first execution of the
  1 → 0 teardown edge (`materialize_direct_shadow_for_unflip`), which touches
  live pinned scanout buffers and no test can reach: everything else on the
  branch is proven only against the recording backend.
  **Open, and PRE-EXISTING, not caused or exposed by this fix: the screen
  takes a few SECONDS to come up after a compositor starts.** Too long for
  picom's own startup repaint — and jos confirms it happens on the *initial*
  start too, not only on a restart. So it is a property of the 0 → 1
  materialise edge that any first compositor start already hits; the fix
  neither introduced it nor made it reachable. (I claimed the latter, reasoning
  from the release-then-rematerialise path being new, without checking the
  simpler case.)

  Likely mechanism, unverified: after the 0 → 1 materialise nothing marks the
  screen damaged, so whatever the freshly materialised overlay contains is
  scanned out until the new compositor's own painting happens to cover it.
  That is the same family as [[project_resize_black_window_storage]] — newly
  allocated storage that nothing initialises — and the cheap fix is the same
  shape: force a full repaint at the materialise edge. Worth confirming
  against Xorg, where killing and restarting a compositor recovers promptly.
- **2026-09-10 XDMCP validated on hardware, cross-machine (#121 stage 4):**
  eiger (aarch64) as the display, silence (x86_64) running LightDM's XDMCP
  daemon and the session. Query → Willing → Request → Accept → Manage, a MATE
  session, logout, reset, re-query, an XFCE session, logout — the full loop
  twice in one run, with a **fresh 16-byte session cookie installed per
  generation**, and every client that established did so over TCP with fd
  passing off. This is the first exercise of `FamilyInternet` cookie
  selection: loopback cannot reach it, because xtrans rewrites `127.0.0.1` to
  FamilyLocal before the lookup. Both hardware checks the reset work still
  owed are covered by the same run.

  **The log is a CLOBBERED file, and no per-client count may be taken from
  it.** An earlier revision of this note claimed "59 clients established in
  the second generation"; that number is withdrawn. The run predates
  `b634bb56`, so the recipe still wrote a fixed `yserver-hw-xdmcp.log` with
  `>`: two runs opened the same path with independent write offsets and the
  later one's bytes landed inside the earlier one's file. The evidence, in
  case a future log looks like this: timestamps run backwards at one point
  (09:04:03 → 08:54:24), there is only one startup banner for two runs, and a
  block of `KeepAlive`/`Alive` targets `127.0.0.1:177` in a run configured for
  `192.168.1.40:177` — which `XdmcpService` cannot emit, because `manager` is
  resolved once at construction and never reassigned, and `restart()` only
  feeds `Start`. Client ids being monotonic in file order is **not** evidence
  of a single writer here: two id sequences interleave by offset, not by value.

  What does survive attribution is the part that matters: a single process
  logged `Generation(1)` and then `Generation(2)`, which no second process
  could produce, and both boundaries ran the full
  Query → Willing → Request → Accept → Manage to `192.168.1.40` on display 2
  with a fresh cookie. Counts need a re-run under the timestamped recipe.
  *Six clients refused* at the logout boundary for presenting no authorization
  at all — after the new cookie was installed, so not the fail-closed window;
  old-session components reconnecting during teardown. Nothing was lost.
  *Open, not reproduced:* applying a display-scaling change in MATE killed
  caja and the panel. Not the outbound cap (zero cap disconnects in the log
  covering the other runs) and not auth rejection; the run that showed it was
  overwritten before it could be read, which is why both hardware recipes now
  write timestamped logs.
  *Also seen:* resizing wezterm exposes the lightdm greeter's background
  through the uninitialised strip — the known resize bug, but showing
  recycled content rather than black, which makes it stale content disclosure
  between clients rather than a cosmetic fault.

- **2026-09-09 TCP transport and server reset (#121 stages 1 and 3, branch
  `feat/121-server-reset`):** groundwork for XDMCP on HPC login nodes.
  *Transport* — a `Transport`/`Listener` enum replaces the concrete
  `UnixStream` at the six production seams, and `-listen tcp` binds
  `0.0.0.0:6000+N`, off by default per Xorg's `defaultNoListenList`.
  Authorization was **fail-open** before this (`check` returned `Allow` with no
  `-auth`, and `local_open` started true) which was harmless while every
  connection was AF_UNIX; it is now transport-aware and fail-closed, and
  `-listen tcp` is a startup error when auth cannot satisfy a TCP client. Two
  per-client capability flags, deliberately distinct: `fd_passing` gates
  `SCM_RIGHTS`, `is_local` gates extension policy. Extensions stay advertised
  and are refused at dispatch exactly as Xorg does — DRI3 `BadMatch`
  (`dri3_request.c:662`), MIT-SHM `BadRequest` except `QueryVersion`
  (`shm.c:1346`), vidmode's mutating half only
  (`VidModeErrorBase + ClientNotLocal`); Present is **not** gated, having no
  `client->local` anywhere in Xorg. Verified against a real remote client
  (`bee:2`), not just loopback — loopback proves nothing about
  FamilyInternet selection, because xtrans rewrites `127.0.0.1` to FamilyLocal
  before the cookie lookup.
  *Reset* — a generation quarantine, not a `ServerState` swap: setup threads,
  reader threads, queued messages, the parked-CRTC maps, both deferred-request
  queues and the telemetry rows all live outside `ServerState` and are cleared
  or generation-tagged. The tag is bound to the **producer**, not read at send
  time: `CoreSender::bind` is called at accept, the setup thread forwards that
  binding to its reader thread through `ClientSetupComplete`, and both keep
  stamping the accepting generation however long after the boundary they wake.
  The first implementation read the shared counter inside `CoreSender::send`,
  which had the opposite effect — a producer of the destroyed session that woke
  after the bump stamped its message with the *new* generation and the
  dispatcher accepted it, so an old client's `ClientSetupComplete` could still
  be inserted into the fresh session. Shutting the setup sockets down at the
  boundary narrows that window but cannot close it: a producer may already hold
  a fully decoded message. Process-lifetime producers (libinput, signalfd,
  backend completions) keep the unbound `CoreSender`; their messages dispatch
  whatever their tag. Only `start_instant` survives a generation literally
  (timestamps must not go backwards); topology and devices are re-seeded from
  the backend and from a new process-lifetime `InputInventory`, which exists
  because `probe_input_devices` is a no-op in Direct mode and libinput's
  `DeviceAdded` burst is one-shot at process start. Forced teardown ignores
  close-down mode and releases backend-side objects, with a whole-session
  re-sweep because the orphan gate is per-*reference*: a GC tile named by
  another client is deferred and never reported again once that client also
  dies. Trigger is armed, never inferred — set only after registration *and*
  reader spawn succeed, mirroring `ClientStateRunning`
  (`dix/dispatch.c:3762`), so a port scan, a bad cookie or a failed setup arms
  nothing. Default `-noreset`, opposite to Xorg, because a stray reset in a
  desktop session is indistinguishable from a crash.
  *First hardware run (bee, 2026-09-09):* the server survived **four** real
  resets, kept its outputs, and shut down cleanly on SIGTERM — no errors, only
  the pre-existing Vulkan validation-layer and dma-buf warnings from startup.
  **Input worked in the second session**, which is the load-bearing result:
  Direct mode's `probe_input_devices` is a no-op and libinput's `DeviceAdded`
  burst is one-shot at process start, so XI state can only come from the
  `InputInventory`, and by session 2 it had been rebuilt three times. Note a
  re-seed does not re-emit `DeviceAdded`, so the absence of further
  `xi-device: added` lines in the log is expected and proves nothing either
  way — only a client receiving events does.
  The run also surfaced a semantic sharp edge, now in the man page: under
  `-reset` **any** one-shot client that is the last one resets the session, so
  running `xprop` against an idle `-reset` server destroys it. That invalidated
  the first version of the `yserver-reset-hw` probe, whose own `xprop -set`
  reset away the property it had just written — it could only ever report
  "not found". Fixed by holding session 1's xterm open across the stamp.
  *Still unverified on hardware:* the root-property leak check (the probe was
  vacuous on the first run), and whether the boundary clears the screen
  without blinking or changing mode.
  *Not done:* stage 2 (`xhost`) is specified and deferred. The
  composite-overlay claim prerequisite is **done** — it became a per-client
  resource on master (`2248b352`), so the boundary inherits the release
  through `force_destroy_all_clients` and adds no COW-specific code, only a
  refusal to install a generation while `cow_teardown_failed` holds. Stage 4 (XDMCP)
  is under way on `feat/121-xdmcp`: steps 1 and 2 of
  [the plan](superpowers/plans/2026-09-09-xdmcp-plan.md) are in —
  `yserver-protocol`'s `xdmcp::codec` (the thirteen display-side messages over
  the `ARRAY8`/`ARRAY16`/`ARRAY32`/`ARRAYofARRAY8` primitives, with the
  declared-length arithmetic every `xdmcp.c` receiver checks by hand) and
  `xdmcp::state` (the `(state, event) -> (state, actions)` transition
  function). Both are pure and unwired. Step 3 added `launch::XdmcpOptions`
  (`-query`/`-broadcast`/`-indirect`/`-port`/`-from`/`-class`/`-displayID`/
  `-once`, ordered and last-wins; `-cookie` rejected), still only a
  configuration source. Step 4 is the auth integration, and the one place in
  this stage where a mistake is cross-user access rather than a hang:
  `AuthState` now holds one **session credential** beside the file cookies —
  the cookie an `Accept` carries — installed by
  `install_session_cookie(generation, name, data)` and dropped by
  `clear_session_cookie()`. `check` takes the *calling setup thread's own*
  `BoundSender` generation, so a reset invalidates the previous session's
  cookie by **mismatch**, with no clear call at the boundary to miss or race;
  the explicit clear covers the case the binding cannot, an offer abandoned
  inside one generation (`Refuse` → `StartConnection`, same generation). In
  XDMCP mode TCP setup accepts that credential *only* — file cookies no longer
  authorize a TCP client, Unix is untouched — an XDMCP option satisfies the
  stage-1 `-listen tcp` startup check in place of `-auth`, and TCP fails
  closed until the first `Accept`. An empty or non-MIT credential is never
  installed (`ct_eq(&[], &[])` is true, so an empty one would match any client
  presenting an empty cookie). Steps 5 and 6 wire it up. An XDMCP option now
  implies `-reset` and `-once` implies `-terminate` (overriding an explicit
  flag, with a warning: under XDMCP the protocol decides what happens at
  session end), and `core_loop::xdmcp::XdmcpService` puts one **UDP socket in
  the core poll set** (`XDMCP_TOKEN`) with its retransmission deadline joining
  the loop's existing per-iteration poll-timeout computation — **no new
  thread**, because the machine has to see the generation boundary directly.
  Backoff is `XDM_MIN_RTX << timeOutRtx` capped at `XDM_MAX_RTX` (2 s → 32 s),
  giving up at `XDM_RTX_LIMIT` 7 (`XDM_KA_RTX_LIMIT` 4 awaiting `Alive`), all
  from `X11/Xdmcp.h`. The class default (`MIT-unspecified`) is applied where
  the packet is built, not in the parser; the generation for
  `install_session_cookie` is read *as the `Accept` is processed*; the machine
  emits the session-client lifecycle, so a `Refuse` racing an authenticated
  setup leaves the loser disconnected rather than running on a cleared cookie
  — and that loser arms nothing, because arming the reset trigger belongs to
  the caller, *after* XDMCP admission: an orphan that armed would have its own
  disconnect drain the session and, under XDMCP's implied `-reset`, cross a
  generation boundary in the middle of the negotiation's own `Request` retry;
  and the re-query hook runs **after** the new generation is installed. Two
  deliberate hardening divergences from `os/xdmcp.c`, both decided 2026-09-10:
  **(A)** `Unwilling` acts only in `CollectQuery` and only from the configured
  manager — Xorg's `case UNWILLING:` (`xdmcp.c:741`) is unguarded, so one
  datagram kills a running desktop — and never aborts a broadcast/indirect
  collection; **(B)** only a packet *accepted for the current state* resets
  the retry budget, where Xorg clears `timeOutRtx` at `xdmcp.c:729` before the
  header is even parsed, which made `XDM_RTX_LIMIT` unreachable against a peer
  answering rubbish and `-once` unable to terminate. Both have fake-manager
  tests over loopback UDP, alongside the happy path (Query → Willing → Request
  → Accept → Manage → session → session end → reset → re-query), a silent
  manager backing off to the limit, and `-once` on both exits. *Not done:*
  steps 7 (docs/man page) and 8 (hardware against LightDM). Nothing changes
  for a server without an XDMCP option: no socket, no timer, no policy change.
- **2026-08-24 direct-scanout fallback-target fix:** a `CowDescendant` root
  Present's pinned redirected paint target need not be the Composite Overlay
  Window itself. Lazy fallback now copies into that exact pinned paint target
  instead of aborting the server when its drawable ID differs from the current
  overlay-window ID. This fixes the Cinnamon startup failure exposed by the
  PRIME branch.
- **2026-08-13 Present 1.4 release fences now publish submitted GPU work:**
  synced Copy presents immediately import the still-pending Vulkan completion
  `sync_file` into the client's release timeline instead of host-signalling
  the release point only after completion. This matches Xorg/Xwayland
  semantics: clients can queue dependent work while buffer reuse remains
  fenced until yserver's GPU read retires. Both ordinary and COW-batched
  copies are covered, with the previous host-signal path retained as a safe
  fallback if fence publication fails. A real DRM syncobj round-trip passed on
  renderD129. In live Warframe testing the demanding steady phase improved
  from roughly 11–13 presents/s and 240–280 ms request-to-completion to
  roughly 22–23 presents/s and 129–134 ms, with no visual or interaction
  regressions observed. The RADV modifier-order experiment is not included.
- **2026-08-12 No-vsync fullscreen present flood — deferred Presents, target-scoped supersession, fullscreen direct scanout, and the late-materialization store ref (branch `fix/fullscreen-novsync-stutter`):** a no-vsync fullscreen game (CS2) kept `page_flip/s` collapsing from refresh to 27–47 Hz because every Present re-composed. Phase A parks eligible async Presents while a flip is in flight; supersession remains scoped to the same CRTC and known effective target MSC, matching Xorg. Phase B treats fullscreen Unredirected windows as authoritative root: such Presents become direct-scanout eligible, fullscreen explicit-sync Presents are accepted on the direct path, and fullscreen sources are pre-probed before admission. A composed unflip while a game holds direct scanout now materializes the presented source into the frame's actual fallback target and, if the synchronized atomic unflip fails, degrades to per-output composed flips without releasing the still-scanned dma-buf or exiting. Also on this branch: a deferred store ref recorded for Pictures whose backing materializes late, fixing the game-start transparency bug where `free_pixmap` destroyed a drawable under a live Picture. **Hardware validation (2026-08-12, NVIDIA, CS2 no-vsync, Cinnamon): the stutter is fixed** — `page_flip/s` holds 59.8–61.0 through the flood (was 27–47), with `present_skips/s` coalescing at a 266/s median. The original finding's `options=0x8`=async premise was wrong: 0x8 is `PresentOptionSuboptimal` (synced), so the observed fix comes from pre-existing synced supersession plus the merged DRI3 syncobj fixes (PR #122). Direct scanout did not engage in that run because the hardware-cursor precondition was unmet.

- **2026-08-28 Direct successor queue after MATE hardware feedback (branch `fix/fullscreen-novsync-stutter`):** MATE with compositing disabled exposed the unredirected path repeatedly transitioning direct → composed unflip → direct at only 42–48 visible frames/s. The cause was `try_present_direct` requesting an unflip before checking whether an eligible authoritative-root successor had arrived during an in-flight direct transaction. The backend now follows Xorg's `flip_pending`/`flip_ready` retirement boundary and wlroots' `frame_pending` discipline: exactly one hardware flip remains in flight, one eligible successor is retained in a bounded latest-wins slot, and that successor is submitted only after predecessor retirement. Replaced successors become ordered `Skip` completions after the predecessor's `Flip` completion; their source and fallback pins are released without Copy or composed unflip. A regression test floods an in-flight direct flip with multiple successors and verifies the one-slot bound, no unflip, `Flip` → `Skip` ordering, and continued direct submission after both retirements. A first NVIDIA/CS2/MATE no-compositor capture reproduced the perceived refresh-rate lag, but did **not** exercise this fix: CS2's fullscreen imported Presents carried `options=0x8` (`Suboptimal`, not an async option), the server stayed on the composed Copy path at roughly 60 page flips/s, and the direct-submit, direct-retire, successor-queue, and unflip counters all remained zero. Follow-up telemetry proved that every candidate passed CRTC, VT, output, overlay, and source checks while failing only `cursor=Sw`: the NVIDIA cursor plane initialized successfully, but an unconditional NVIDIA policy latch forced software composition. Temporarily enabling that plane produced a fluid diagnostic run with every M1 gate open, successful TEST_ONLY admission, and 6,674 live direct submits and retirements. There were no successor-queue events because CS2's stream was synced; the sole composed unflip was the expected `unmap_direct_frame_drawable` transition when the direct drawable disappeared. After the hardware capture, the NVIDIA-specific software-cursor policy was restored; hardware cursor use remains capability/failure driven on other drivers. A purpose-built uncapped async Present client is still required for protocol-controlled successor-queue hardware validation.

- **2026-08-31 Warframe async direct-scanout validation and Xorg target-identity correction (branch `fix/fullscreen-novsync-stutter`):** Warframe's actual uncapped async stream kept direct scanout stable with no Copy/unflip churn and exactly 60 retirements/s, but the game itself collapsed from roughly 200 FPS to exactly 60 while `present_skips` remained zero. Core had erased an immediate async request's computed current-MSC target into `effective_target_msc=None`, then parked every successor behind the in-flight flip; target-scoped supersession could not prove `None`/`None` equivalence, so the client exhausted its buffers before the backend's correct one-slot successor queue could see them. Clocked Presents now retain Xorg's target identity, including `Some(current_msc)` for immediate async requests; `None` is reserved for genuinely unclocked domains and always executes immediately. Ready async successors therefore reach the backend latest-wins slot during the current flip, while acquire/source-deferred same-target requests remain eligible for core supersession. Unit coverage drives both target calculation and a real `PresentPixmap` arrival with a flip in flight. The final temporary-policy CS2 capture held direct scanout for about 218 seconds: 52,800 Present requests, 39,832 superseded/skipped requests, and 12,956 direct submits matched by 12,956 retirements (about 59.4/s), with one expected unflip on drawable removal and no Copy/unflip thrash. That stream used `options=0x8` (`Suboptimal`) and was synced, so it validates stable direct scanout and supersession but not the new async target-identity path. The NVIDIA software-cursor policy was restored after this diagnostic capture; hardware revalidation of the async correction remains pending.

- **2026-08-12 FreeBSD console takeover now suppresses host-tty Ctrl-C:** the
  KMS startup path used `ConsoleGuard` only on Linux, so on FreeBSD the kernel
  still treated physical *Ctrl-C* on `ttyv*` as `VINTR` on the host VT and
  shut the server down while the user was typing inside an X client. The guard
  now builds on both Linux and FreeBSD, opens explicit `vtN` arguments as
  `/dev/ttyN` vs `/dev/ttyv%x` per platform, uses FreeBSD's real
  `KDGKBMODE`/`KDSKBMODE`/`KDSETMODE`/`VT_*` ioctl numbers instead of Linux
  hardcodes, and switches the FreeBSD console to `K_RAW` + `KD_GRAPHICS` for
  the server lifetime. The previous Linux-specific `libc::Ioctl` request alias
  is gone; request typing now stays valid on Linux glibc, Linux musl, and
  FreeBSD.
- **2026-08-12 FreeBSD VT switch signal delivery fixed:** the first FreeBSD
  console-takeover pass reused Linux's signalfd rule and blocked
  `SIGUSR1`/`SIGUSR2`. That is wrong for `EVFILT_SIGNAL`: kqueue reports
  signals after normal delivery processing, so blocked VT signals stayed
  pending and the core never received `VtRelease`/`VtAcquire`. FreeBSD now
  installs `SIG_IGN` for the kqueue-consumed signals instead, preserving
  default-action safety while allowing kqueue to observe delivery attempts.
- **2026-08-12 FreeBSD DRI3 render-node fallback actually runs:** GhostBSD
  hardware logs showed `DRI3 render node unavailable: sysfs path missing:
  /sys/dev/char/0:175/device/drm`, followed by clients seeing
  `QueryExtension "DRI3" -> absent` despite `/dev/dri/renderD*` existing. The
  render-node resolver documented a `/dev/dri/renderD*` fallback, but returned
  `Err(NotFound)` for missing Linux sysfs and `open_for_card` propagated it
  before the fallback scan. Missing sysfs now means `Ok(None)`, so the
  `/dev/dri` walk can choose the render node on FreeBSD. The fallback now
  refuses to guess when multiple render nodes exist without parent metadata;
  `YSERVER_DRI_RENDER_NODE=/dev/dri/renderDN` is the explicit override for
  that case.
- **2026-08-12 FreeBSD VT_PROCESS arming handles syscons validation:** after a
  GhostBSD package upgrade/reboot, DRI3 came up correctly
  (`/dev/dri/renderD128` opened), but VT switching still logged
  `kms: arm VT_PROCESS failed: Invalid argument`. The ioctl number and
  `struct vt_mode` layout matched `/usr/include/sys/consio.h`; the remaining
  mismatch was legacy syscons rejecting `frsig=0` even though the field is
  marked "not implemented yet". FreeBSD now passes the release signal as
  `frsig` as well, which satisfies syscons while remaining acceptable to
  vt(4).

- **2026-08-07 GLX extension string is space-terminated, as Xorg's is:**
  `glx_extension_string` joined tokens with separating spaces and ended
  the string at the last token. Xorg writes `' '` then `'\0'` after
  *every* enabled extension (`glx/extension_string.c:144-145`), so its
  string always ends with a space. `libGLX_nvidia` loses the final token
  of an unterminated list — which silently cost us the
  `GLX_SGIX_fbconfig` we do advertise — and additionally withholds
  `GLX_ARB_get_proc_address` from the client extension string, so
  libepoxy aborts and `kwin_x11` dies with SIGABRT. Mesa's libGLX
  tokenises correctly and never noticed, which is why this read as an
  NVIDIA problem for four days. The builder now terminates every chunk,
  so the invariant survives future extensions. Design (rev 3, two Opus
  review rounds) at
  `docs/superpowers/specs/2026-08-07-glx-extension-string-terminator-design.md`;
  evidence, six controlled rows with preserved artifacts, in
  `~/yserver-glx-logs/2026-08-07-terminator-evidence/`. **Defect B, the
  `GLX_EXT_texture_from_pixmap` suppression on NVIDIA, remains open** —
  KWin may now reach `glXBindTexImageEXT` and fail there instead.

- **2026-08-06 `GLX_VENDOR_NAMES_EXT` answered from server state, `YSERVER_GLX_VENDOR`
  override:** the `QueryServerString` arm for `VENDOR_NAMES_EXT` now returns
  `ServerState::glx_vendor_names` instead of the hardcoded `VENDOR_NAMES`
  constant, so libglvnd is told which `libGLX_<vendor>.so` actually drives
  the screen — on NVIDIA hardware that is `"nvidia mesa"`, derived from
  `vk.driver_id` at startup (see the `BackendCapabilities` entry below).
  `YSERVER_GLX_VENDOR` overrides the derived value: the accepted value is
  the vendor string verbatim, e.g. `nvidia`, `mesa`, or `nvidia mesa` (a
  space-separated libglvnd fallback list). Precedence is env var > driver
  derivation > `"mesa"`. Setting the variable to an empty or whitespace-only
  value does not ship an empty list: it warns and falls back to the derived
  value, the same as leaving the variable unset — clearing it to "turn the
  override off" behaves as expected rather than sending libglvnd
  nothing to try. Because the value is read once by the server at
  startup and baked into `ServerState`, changing `YSERVER_GLX_VENDOR`
  requires restarting the display server — unlike Mesa/libglvnd's own
  `__GLX_VENDOR_LIBRARY_NAME`, which is read by the client and takes effect
  on the next client launch with no server restart needed. Regression test
  verified failing first against the previous commit (wire reply carried
  `"mesa"` where the test expected `"nvidia mesa"`).
- **2026-08-06 `BackendCapabilities` — backend→state snapshot required, not
  hand-maintained:** `yserver::run` and `yserver_core::nested::run` each used
  to assign `state.dpms` and `state.glx_tfp_supported` by hand after
  constructing `ServerState`, in two blocks no test could call (one needs a
  DRM device and a VT, the other a host X server) — a missed
  `glx_tfp_supported` assignment at either site compiled, passed every unit
  test, and silently shipped the default. `ServerState::with_randr_outputs`
  and `with_randr_outputs_and_modes` now take a `BackendCapabilities` by
  value, built only by `BackendCapabilities::from_backend(&dyn Backend)`, so
  a `ServerState` built by either entry point cannot exist without the
  snapshot. `ServerState::new` and its 617 call sites are untouched. Landed
  as one step of the broader work to derive GLX vendor names from the
  render driver, severable and independently mergeable from the rest of
  it — `BackendCapabilities` went on to gain the `glx_vendor_names` field
  described above.
- **2026-08-06 direct-scanout idle paint starvation:** Hardware testing found
  gkrellm updates remained invisible until unrelated screen activity. While M2
  held direct scanout, `maybe_composite` returned before the frame-builder's
  16 ms timeout close, and `next_wakeup` did not include that deadline. A final
  client paint batch could therefore remain unsubmitted indefinitely. The
  frame timeout is now a core-loop wake deadline and is serviced before every
  M2 early-return gate; direct scanout may suppress scene composition, but not
  client rendering into redirected pixmaps. A follow-up run made gkrellm
  advance but exposed stale/new oscillation across Cinnamon's three root
  buffers. The remaining ordering hole was DamageNotify becoming observable
  before a deferred paint frame had even been submitted, allowing Muffin to
  sample stale backing content into one swapchain member. Core now records
  when a real DamageNotify was queued and KMS closes/submits the accumulated
  paint at that external-observer boundary; batching remains intact between
  compositor notifications.

- **2026-08-05 compositor-final-stage direct-scanout M0 (branch
  `feat/direct-scanout-scope`, measurement only):** The Cinnamon/Warframe
  residual is now scoped against the post-#117 Present architecture. The
  primary candidate is Muffin's compositor-authoritative final-stage DRI3
  pixmap, not the still-redirected game buffer. A measurement-only M0 must
  identify the live Present graph, buffer rotation, format/modifier, and
  dual-head source crops before any DRM probe or real flip is added. M0 is now
  implemented: DRI3 imports retain immutable fourcc/Vulkan-format, modifier,
  plane-layout, size/depth/bpp metadata; an execution-time observer classifies
  COW, COW-descendant, and unredirected Present targets; and change-deduplicated
  `scanout_m0` plus once-per-second `scanout_m0_summary` lines report geometry,
  rejection reasons, source-buffer rotation, and whole-root per-output crops.
  The hook is read-only, runs before the existing Copy, and neither consumes a
  pin nor submits work. M0 itself issues no DRM probe or flip ioctl. Draft design:
  [`2026-08-05-present-direct-scanout-design.md`](superpowers/specs/2026-08-05-present-direct-scanout-design.md).
  The first M0 hardware capture identified exactly one compositor-authoritative
  root shape: Muffin Presents a linear XRGB8888 5120×1440 dma-buf to a COW
  descendant, with 2560×1440 source crops at x=0 and x=2560. During fullscreen
  Warframe, the redirected game independently rotates four output-0-sized
  buffers at roughly 22--24 Presents/s while Muffin's root-stage cadence falls
  to 6--10/s and yserver produces roughly twice that many output flips. This
  confirms the redirected game buffer is not a safe candidate and advances the
  measured root-stage buffer to M1. On the direct-scanout feature branch, M1
  PRIME-imports each new eligible stable
  drawable once, retains one modifier-aware framebuffer, and issues one exact
  atomic `TEST_ONLY` request spanning both primary planes with the measured
  crops. Pass/reject results are cached, and accepted FB/GEM records tear down
  on drawable retirement, topology change, VT suspend, DPMS off, or shutdown.
  M1 never changes live scanout or advertised protocol capability by itself;
  M2 consumes accepted probes directly, with no environment-variable gates on
  this experimental branch. The first M1 hardware run reached each
  eligible stable source exactly once, but AMDGPU rejected explicit-modifier
  `ADDFB2` for the declared linear buffer with `EINVAL`, before atomic
  `TEST_ONLY`. M1 now retries legacy `ADDFB2` only for that exact LINEAR/EINVAL
  case, allowing the driver to use imported-BO layout metadata; non-linear
  modifiers are never discarded. The second silence run passed all seven
  distinct exact dual-head `TEST_ONLY` transactions with no rejects/errors and
  one probe per stable source. Eiger exposed an eligible 2560x1600 root source
  but correctly abstained because apple_drm forced software cursor composition.
  M2a is now a live atomic path which retains the COW Copy as
  an immediate-fallback shadow while eliminating the per-output scene
  compositions; direct completion and prior-buffer Idle retirement remain
  separate ownership events. The first live
  dual-head run found that the normal cursor-membership fast path left the
  hardware cursor bound only to its entry CRTC while M2 suppressed the seam
  repaint; M2 now binds the uploaded cursor on all direct CRTCs once per entry
  and relies on per-CRTC coordinates/kernel clipping. The next run showed AMD
  permanently rejecting a mixed direct/composed per-CRTC unflip with `ENOSPC`;
  an all-CRTC disable/re-enable unflip avoided that mixed state but visibly
  blacked the outputs whenever pointer activity requested composition. M2a now
  keeps every CRTC active and replaces all primary planes with their retained
  per-output composed framebuffers in one atomic page-flip transaction. The
  direct source remains pinned until every replacement event retires; only then
  does the normal scene repaint the current COW shadow. Direct re-entry remains
  blocked until that repaint has submitted on every output, preventing a fast
  Muffin Present stream from starving the composed transition. The first test
  of this path exposed two throughput bugs: the submission tick fell through
  into per-output scene flips before replacement retirement (`EBUSY` twice per
  transition), and non-root video/game Presents unnecessarily requested an
  unflip at 14--16 cycles/s. The tick now returns at the atomic ownership
  boundary, and only an ineligible compositor-authoritative whole-root Present
  invalidates the current direct frame; child Presents continue updating the
  shadow until Muffin supplies its next root frame. That retest eliminated
  YouTube drops and left Warframe cursor latency only slightly above Xorg, with
  zero scene compositions, missed flips, or cursor `EBUSY` during the captured
  game interval. M2b now removes the remaining steady-state whole-root shadow
  Copy: core attempts direct ownership before recording Copy, while every
  decline/error preserves the old Copy path. A direct frame pins both its
  source and COW target; an actual non-Present unflip lazily copies the retained
  source into COW once, submits that GPU work, and only then starts the atomic
  composed replacement. An ineligible authoritative successor uses its normal
  Copy as the already-current fallback. MATE and Cinnamon hardware retests
  passed desktop, video, dual-head cursor, and cross-output fullscreen
  transitions. E27 exposed a different compositor pattern: short bursts of
  eligible root Presents alternate with authoritative region-limited Presents,
  causing repeated direct/unflip cycles. Direct entry now requires eight
  consecutive eligible authoritative root frames; an ineligible authoritative
  frame resets that probation, leaving unstable streams composed. Hardware
  retest of that hysteresis is pending.
  M1 implementation plan:
  [`2026-08-05-present-direct-scanout-m1.md`](superpowers/plans/2026-08-05-present-direct-scanout-m1.md).
  M2 implementation plan:
  [`2026-08-05-present-direct-scanout-m2.md`](superpowers/plans/2026-08-05-present-direct-scanout-m2.md).

- **2026-08-05 asynchronous GLX-TFP destination waits (branch
  `fix/glx-tfp-destination-wait`, hardware-validated on silence/RX 580):**
  Cinnamon/Muffin plus fullscreen Warframe exposed the other
  half of the dma-buf implicit-sync bridge. Every Present write to a pixmap
  exported for GLX texture-from-pixmap synchronously polled the dma-buf's
  WRITE-scope fence for 50 ms; repeated timeouts made opcode 145 consume up
  to 99% of request time and stalled the single-threaded input loop. The same
  workload on MATE/Marco produced no WRITE-wait timeouts and remained usable,
  while a pre-#117 build reproduced the Cinnamon failure, ruling out Present
  supersession as its cause. The branch now follows the original GLX-TFP
  design: export the destination's WRITE-access sync-file, import it as a
  temporary Vulkan semaphore, and wait in `vkQueueSubmit2` instead of on the
  CPU. Imported semaphore handles share the submission `FenceTicket` lifetime
  and are destroyed only after retirement. Workspace tests, the exact CI
  clippy command, and the live-Vulkan fresh-WRITE-sync-file integration test
  pass. The first Cinnamon/Warframe hardware run became usable: the 50 ms
  `PresentPixmap` tail disappeared, opcode 145 stayed sub-millisecond, and
  input continued flowing. Steady rendering nevertheless remained at only
  15--20 flips/s despite sub-millisecond Present dispatch: moving an
  external-reader wait onto yserver's sole graphics queue had exchanged CPU
  head-of-line blocking for GPU queue head-of-line blocking. The follow-up
  folds the destination WRITE fence into the existing deferred Present gate
  alongside the source fence. A ready, immediately-due Present marks its
  resolved redirected destination as pre-waited; the next submit still
  publishes yserver's new WRITE fence but does not import that old reader
  fence onto the graphics queue. MSC-parked Presents and submit groups
  containing an earlier write conservatively retain the queue wait. Multi-fd
  readiness is all-of, each fd is registered with the stable completion
  poller, and the one-shot authorization survives an open COW batch until its
  real flush. The follow-up hardware run did not improve the residual
  15--20-flip/s Cinnamon result, but it also showed no growing Present, fence,
  or Vulkan queue backlog: Present dispatch remained sub-millisecond,
  submitted queue depth stayed bounded at 1--6, and there were no CPU fence
  waits. The same fullscreen slowdown reproduced on the pre-branch baseline,
  while MATE was usable and Xorg smoother, so that residual is not a
  regression from the destination-wait work. Avoiding Cinnamon's extra
  fullscreen composition remains separate work.

- **2026-08-05 lightweight forced RANDR connector probe
  (hardware-validated on silence/RX 580):** Cinnamon's short-lived RANDR
  polls made forced `GetScreenResources` refreshes call full
  `discover_outputs`, redundantly enumerating planes, properties, modifiers,
  and hypothetical assignments. The forced refresh now uses a connector-only
  connection/mode probe and retains last-known modes across disconnect
  (no longer: since #273 a disconnected output lists no modes, like Xorg).
  Hardware testing showed no regression, but under GPU load the connector
  ioctl itself still produced an 89--94 ms opcode-128 stall, so this removes
  redundant work without fixing that kernel-facing latency.

- **2026-08-04 GLX reply parity with Xorg (D1–D6 + error arm):**
  `GetDrawableAttributes` and `MakeCurrent` now match Xorg's observable
  behaviour. D1: geometry resolves from the *backing* X drawable — the
  GLXWindow/GLXPixmap XID is a fresh client-allocated id with no X
  resource behind it, so the old lookup always missed and reported 0×0
  (a live defect against Mesa's `loader_dri3`, which sizes its buffer
  from these fields). D2–D5: the attribute set mirrors
  `glxcmds.c:1863-1914` exactly — a naked X window no longer gets a
  bogus `GLX_FBCONFIG_ID = 0` (the attribute is now absent, as Xorg);
  `GLX_DRAWABLE_TYPE` is always sent; `GLX_RENDER_TYPE` is dropped;
  `GLX_EVENT_MASK` / `GLX_STEREO_TREE_EXT` are sent; the generic
  `ChangeDrawableAttributes` echo is gone (Xorg records only
  `GLX_EVENT_MASK`). The error arm now emits Xorg's two distinct codes
  instead of a silent Success: a naked X pixmap gets `GLXBadDrawable`,
  an XID that is not a drawable at all gets core `BadDrawable`. D6: the
  `MakeCurrent` release form returns `contextTag = 0` instead of
  allocating a fresh monotonic tag. **This does not claim to fix the
  NVIDIA `BadAlloc` on `X_GLXMakeCurrent`** — that investigation
  remains open; landing D1–D5 is what makes the A/B rerun
  (`~/yserver-glx-probes/run-probe-ab.sh`) interpretable. Two further
  defects were found and are **deliberately deferred** (both cut
  against the indirect-GLX non-goal): D7 `QueryContext` replies with
  zero attributes, and D8 `CreateContext` misparses all three request
  layouts — D8 is a real misparse but currently inert, since nothing in
  production reads the mis-stored fields. Both are recorded with their
  verified traps in the design's "Deferred" section so they are not
  rediscovered from scratch. Design:
  [`2026-08-03-glx-reply-xorg-alignment-design.md`](superpowers/specs/2026-08-03-glx-reply-xorg-alignment-design.md).

- **2026-08-02 Present deferred execution + same-target supersession
  (branch `present-deferred-supersession`, software-validated, not yet
  merged):** vsync-off clients were capped at `swapchain_images ×
  refresh` — CS2 measured 180–200 fps against ~400 on Xorg — because the
  2026-07-27 vblank-pacing gate held buffer release until the next MSC,
  so a 3–4-image swapchain could only recycle 3–4 buffers per 60 Hz
  vblank. The fix defers Copy execution toward the target MSC and
  scraps covered same-window/same-target pending presents with
  `CompleteNotify{Skip}`, which is Xorg's own mechanism
  (`present_scmd.c:802`). It adds six `Backend` capabilities
  (flip-in-flight, display-idle, absolute-arm support, absolute vblank
  arm, scanout blackout, source pin/release), hoists the completion
  drain above `maybe_composite` so an entry executed in the due-pass
  reaches the same iteration's compose, replaces the wait-keyed pending
  map with a `present_id`-keyed store whose entries pin their source
  behind an opaque token, and rewrites completion delivery as
  per-window `present_id` order with hold-back across the three
  unresolved states — required because a Copy enters the queue at
  GPU-fence retirement while a Skip enters at request arrival, so raw
  insertion order is not serial order and Mesa's `loader_dri3` treats a
  backward serial as a real hazard. A follow-up amendment relaxes the
  successor gate from Xorg's literal "no update region" to "a region
  containing the full source extent": the first hardware capture showed
  `present_skips/s` at zero for an entire session because NVIDIA's WSI
  attaches a full-extent single-rect region to every present (95,119 of
  95,119), which the literal gate declined silently. Hardware results
  on the nvidia box: CS2's copies-per-compose lattice collapsed from
  mode 4 to mode 1 and total `copy_area` fell 299,307 → 31,945 while
  presents only fell 378,872 → 150,111; a vsync-off Hollow Knight
  free-running at ~1000 presents/s had 87.8 % superseded with executed
  copies landing at 120–121/s, exactly twice the 60 Hz flip rate, while
  marco held exactly 60/s every minute — direct evidence the deferral
  does not accelerate the vsync-paced population; mpv held 58–60 fps
  effective pacing across windowed and fullscreen with compositing on
  and off, with no early-frame fast-forward; and `xset dpms force off`
  drove 264 `trigger=blackout` executions with 1481 presents and 1481
  completions delivered during 13 s of frozen clock, plus an unplanned
  confirmation of the arm-failure rung when the kernel returned
  `EOPNOTSUPP` from `CRTC_QUEUE_SEQUENCE` and the affected entry
  executed under `trigger=idle_fallback` instead of hanging. Ordering
  and lifecycle held at scale: zero backward serials in 480,997
  deliveries and completion accounting balancing exactly. Marco never
  enters a supersession situation at all (zero scraps, zero declines),
  which answers the spec's open question about sliver collisions — a
  refresh-paced compositor never has two presents outstanding on one
  effective target. Still unvalidated on hardware: `ksplashqml`
  specifically (its mechanism is covered by the marco result), the
  `PixmapSynced` explicit-sync path (structurally untestable on this
  box until the DRI3 syncobj cap moved off the `NVIDIA_PROPRIETARY`
  driver branch — it now derives from `DRM_CAP_SYNCOBJ_TIMELINE` on the
  render node, so DRI3 1.4 is advertised and the request is exercisable;
  **validated 2026-08-10**, see the full-Mesa entry below), dual-head, and the
  legacy 1050 Ti. The residual gap to Xorg's ~400 fps is flip-path
  territory and out of scope. Design:
  [`2026-07-31-present-deferred-execution-supersession-design.md`](superpowers/specs/2026-07-31-present-deferred-execution-supersession-design.md).
- **2026-08-01 XInput short property writes + a client-reachable server
  crash (branch `fix-accel-profile-prop-width`, HW confirmed):** setting
  a flat pointer-acceleration profile in MATE never reached libinput, with
  no error surfacing anywhere. `mate-settings-daemon` writes exactly two
  items to `libinput Accel Profile Enabled` — the historical
  `xf86-input-libinput` width, since the third "custom" slot only exists
  with libinput ≥ 1.23 — while yserver declared the property
  `OneHotOrNone { n: 3 }` and rejected any other length with `BadValue`;
  the client wraps the write in `gdk_x11_display_error_trap_push` /
  `..._pop_ignored`, which is why the rejection was completely silent.
  GNOME's `gsd-mouse-manager` shares that code lineage, so this was never
  MATE-specific. `validate_value` now accepts `1 <= len <= n` for the
  multi-slot kinds and a new `normalize_value` zero-pads the value once,
  between validation and decode, so every decoder and the stored property
  always see exactly `n` bytes — including the custom-slot rejection,
  which a short write therefore cannot reach. This is deliberately more
  permissive than Xorg, whose own length check is strict but paired with
  a width matching what its driver advertises: accepting a prefix is a
  strict superset of Xorg's accept-set. Two further defects fell out of
  the review. `dispatch_change_property` validated using the **request's**
  `format` rather than the descriptor's, and `validate_value`'s `Scalar`
  arm derives its expected length from it, so
  `XIChangeProperty(format=8, num_items=1)` against `libinput Accel Speed`
  (a `Scalar` **format 32** property) passed validation with one byte and
  then panicked indexing `b[1]` in the `f32` decoder — with no
  `catch_unwind` in the workspace and request handling not isolated per
  client, **any client on the display could terminate the server and
  every other session with a single request**; the four regression tests
  were confirmed to panic before the fix and now assert `BadMatch`,
  matching `xf86-input-libinput`. Separately, the width relaxation made
  short Prepend/Append *fragments* pass validation, which would have let
  `Append [1]` silently reprogram libinput and let delete-then-append
  store a sub-`n` property, permanently breaking msd's own
  `nitems_ret >= 2` precondition; that is fixed by merging before
  validating, which is what xserver's `XIChangeDeviceProperty` does.
  Verified on hardware: a fresh MATE session applies the flat profile
  with no manual `xinput set-prop`, confirmed through a full CS2 session
  with no pointer acceleration, and the other libinput settings MATE
  manages still apply. Design:
  [`2026-08-01-xi-onehot-property-short-write-design.md`](superpowers/specs/2026-08-01-xi-onehot-property-short-write-design.md).

  **Review follow-up (2026-08-03): the relaxation is now per-descriptor.**
  Read against a local clone of `xf86-input-libinput`, the driver gates
  every 8-bit multi-slot property on an *exact* `val->size` — and accepts
  a range for exactly one:

  | `src/xf86libinput.c` | property | gate |
  |---|---|---|
  | :4516 | TapButtonmap | `size != 2` |
  | **:4622** | **AccelProfile** | **`size < 2 \|\| size > 3`** |
  | :4791 | SendEvents | `size != 2` |
  | :4884 | ScrollMethods | `size != 3` |
  | :4988 | ClickMethod | `size != 2` |
  | :5029 | ClickfingerButtonmap | `size != 2` |

  `Accel Profile Enabled` is the exception because it is the only
  property whose width *grew* upstream (the custom slot arrived with
  libinput 1.23), so the driver kept accepting the two-slot form the
  client ecosystem still emits — which is precisely why MATE's write
  lands on Xorg and did not here. The blanket `1 <= len <= n` for all of
  `OneHot`/`OneHotOrNone`/`BitFlags` was therefore wider than upstream in
  both directions: it accepted short writes to exact-width properties
  (a one-byte `Scroll Method Enabled` would zero-pad to "two-finger on,
  edge off, button off" — a configuration the client never expressed,
  and `BadMatch` on Xorg), and its floor of 1 was below the driver's 2
  even for AccelProfile itself. `ValueKind::OneHotOrNone` now carries
  `min` alongside `n`; `OneHot`/`BitFlags` are exact-width again. The
  only row with `min != n` is `Accel Profile Enabled` (`n: 3, min: 2`),
  and `accel_profile_enabled_is_three_wide` asserts every *other*
  `OneHotOrNone` row keeps `min == n` so a future row cannot quietly
  widen its accept-set. This also makes the sub-`n` Append hazard
  structurally impossible rather than merely handled.

  Also confirmed while reading the driver, against the review's own
  earlier doubt: `BadMatch` is the right answer for the format-mismatch
  crash gate. `LibinputSetPropertyAccel` (:4589) returns `BadMatch` for
  format/size/type and reserves `BadValue` for an out-of-range value
  (:4596). xserver's generic `XIPropToInt`/`XIPropToFloat` helpers split
  those differently (`BadValue` for format), but this driver does not use
  them for these properties.
- **2026-07-30 issue #99 KMS pointer-confinement ordering (HW confirmed):**
  vkQuake's SDL3 X11 backend correctly requests a successful core
  pointer grab with `confine_to` set to the game window. On dwm, motion past
  the window edge exposed a KMS ordering bug: the core fanout clamped the
  delivered `MotionNotify`, but KMS had already hit-tested the unconfined
  coordinate and queued `LeaveNotify(game)` / `EnterNotify(window below)`.
  dwm's focus-follows-mouse handling focused the underlying `st`; SDL reacted
  to `FocusOut` by releasing the grab and visible cursor, then reacquired both
  on `FocusIn`, producing the observed flicker and apparent escape loop. XFCE,
  FVWM3, and Cinnamon did not react to the stray crossing and therefore hid
  the bug. KMS now applies active confinement before pointer-window selection,
  crossing generation, and hardware-cursor movement, and resynchronizes the
  input-thread accumulator to the confined coordinate. A regression pins that
  out-of-bounds motion cannot cross into an overlapping lower window. Hardware
  retesting works without cursor escape or flicker across dwm, XFCE, FVWM3, and
  Cinnamon.
- **2026-07-28 Tk `FreeColors` compatibility:** core opcode 88 is now
  dispatched instead of falling through to `BadRequest`. The handler validates
  the colormap plus Xorg's statelessly detectable `BadValue` cases for pixels
  and plane masks, including the depth-32 alpha mask. yserver's fixed TrueColor
  model does not yet retain per-client read-only color allocation references,
  so unallocated and repeated frees are deliberately accepted instead of
  returning Xorg's `BadAccess`. Wire regressions cover successful Tk-style and
  masked requests, the zero-pixel edge, ARGB, `BadValue`, and `BadColormap`.
- **2026-07-28 PresentPixmapSynced acquire wait (bee + silence passed):**
  yserver now follows Xorg's non-blocking Copy-path ordering: it does not copy
  or damage a synced Present source until `acquire_syncobj@acquire_value`
  signals. DRI3 syncobj import retains both Vulkan and DRM views of the same
  object; the DRM handle supplies a timeline eventfd, with non-blocking Vulkan
  counter polling as a driver fallback. The existing deferred-source path now
  carries both `Pixmap` request variants and pins the source plus acquire
  syncobj while parked. `present_pace` reports ready/deferred/signalled acquire
  stages. Core Present and DRI3/source-wait tests plus exact CI clippy are
  green. Bee/Plasma fullscreen mpv is now smooth. The successful run carried
  2,221 synced requests: 473 (21.3%) arrived before their acquire point and
  were deferred, all 473 subsequently signalled, with 0.87 ms mean and 6 ms
  maximum wait. No DRM-eventfd fallback warning occurred. This confirms that
  copying those not-yet-ready frames was the playback bug. Silence then passed
  dual-head playback under MATE, XFCE, and Plasma, with very low CPU and GPU
  load. The fix is therefore validated across both bee and silence, including
  single- and dual-head operation and three desktop environments. Design:
  [`2026-07-28-present-synced-acquire-wait-design.md`](superpowers/specs/2026-07-28-present-synced-acquire-wait-design.md).
- **2026-08-10 DRI3 1.4 syncobj via DRM signal (nvidia box, full-Mesa, validated):**
  DRI3 syncobjs are served through `DRM_IOCTL_SYNCOBJ_*` on the retained render
  node (`ImportedSyncobj`), and `PresentPixmapSynced` is advertised on every
  driver whose kernel reports `DRM_CAP_SYNCOBJ_TIMELINE` — the NVIDIA
  `supports_dri3_syncobj()` blacklist is deleted. Validated on the Raphael iGPU
  (`card1`, RADV, `renderD129`): yserver on `card1` with the mandatory
  `YSERVER_DRM_DEVICE`/`VK_ICD_FILENAMES` overrides, mpv Vulkan X11 WSI
  (`--gpu-context=x11vk`) reproducing a 1280x720@60 testsrc for 15 s, exit 0.
  Wire counts: `DRI3::QueryVersion -> 1.4` (1), `ImportSyncobj -> imported`
  (6), 192 synced presents of which 1 arrived before its acquire point and was
  deferred then signalled (`stage=acquire_deferred`=1, `stage=acquire_ready`=191),
   0 `unknown syncobj`, and 0 `DRM eventfd unavailable` fallback warnings — the
   spec's merge gate (non-zero deferrals, no fallback) is satisfied. IGT: the
   full `syncobj_*` suite passes **212/212 (0 SKIP)** on nvidia-drm
   (`syncobj_basic` 12, `syncobj_eventfd` 10, `syncobj_wait` 69,
   `syncobj_timeline` 121) with `CONFIG_SW_SYNC` exposed via
   `/sys/kernel/debug/sync/sw_sync` (symlinked to `/dev/sw_sync` for IGT 2.3);
   amdgpu coverage comes from the yserver `imported_syncobj` tests (3/3 on
   `renderD129`) — IGT's device filter does not match cards here. Design:
  [`2026-08-08-dri3-syncobj-drm-signal-design.md`](superpowers/specs/2026-08-08-dri3-syncobj-drm-signal-design.md).
- **2026-07-28 Present completion clock provenance (not the mpv fix):**
  the target-MSC pacing follow-up now preserves whether a completion clock
  sample came from pageflip retirement or an idle CRTC sequence. General
  vblank time still accepts both sources for `NotifyMSC`; paced Pixmap
  completions use pageflip time while scanout/compose work is active and
  accept a sequence event only when the display is genuinely idle at event
  consumption. Gate due-checks use the completion watermark, closing the
  late-GPU-completion bypass where a newer general sequence MSC could release
  immediately. NotifyMSC and completion-idle arming are split, and diagnostic
  logs carry the releasing source. Targeted Present and KMS backend tests are
  green. Bee hardware validation showed **zero visible improvement** in
  fullscreen mpv, so this was a real clock-provenance correction but not the
  cause of the playback regression. In the 25.93-second mpv request interval,
  mpv submitted 651 frames (25.07/s); 648 completions used `PageFlip` and only
  three used an idle sequence. The server suppressed 180 active sequence
  samples from the completion clock in that interval, proving the new split
  was exercised. The subsequent acquire-syncobj fix confirmed that omission,
  rather than completion-clock provenance, as the playback cause on
  bee/Plasma. Design:
  [`2026-07-28-present-completion-clock-provenance-design.md`](superpowers/specs/2026-07-28-present-completion-clock-provenance-design.md).
- **2026-07-28 Flatpak/ANGLE `GLX_OML_sync_control`:** session logs showed
  `eglGetMscRateANGLE` failing specifically because Mesa's
  `glXGetMscRateOML()` could not query the missing
  `XFree86-VidModeExtension`. Mesa performs this operation client-side rather
  than through a GLX vendor-private request. Yserver now advertises a
  read-only, Xorg-compatible VidMode 2.2 surface: `QueryVersion`,
  `SetClientVersion`, `GetModeLine`, `GetMonitor`, `GetAllModeLines`,
  `ValidateModeLine`, `GetViewPort`, `GetDotClocks`, `GetGamma`,
  `GetGammaRamp`, `GetGammaRampSize` and `GetPermissions`, including
  legacy/v2 reply layouts, swapped-client request handling, screen validation,
  and per-client version lifetime. The mode and monitor ranges come from the
  same selected active output and effective DRM/RANDR timing; `GetMonitor`
  also uses its EDID identity when available. `GetDotClocks` mirrors Xorg's
  KMS modesetting driver by advertising a programmable clock rather than a
  legacy fixed-clock table. `ValidateModeLine` returns `MODE_OK` only for that
  advertised active timing and `MODE_BAD` for invalid or other modes. VidMode
  gamma-ramp reads resolve the same selected RANDR CRTC and backend LUT, while
  the independent per-screen `GetGamma` scalar stays at the unmodified Xorg
  default of 1.0.
  RANDR remains the only display-configuration interface:
  `GetPermissions` reports `XF86VM_READ_PERMISSION` without WRITE, and every
  known mode/gamma write returns VidMode `ClientNotLocal`, matching Xorg's
  coherent non-local/read-only branch instead of returning `BadRequest`.
  Yserver is Unix-socket-only, so this deliberately applies a read-only product
  policy to physically local clients rather than fully emulating Xorg's local
  WRITE permission.
  RANDR's `ModeInfo` and VidMode's mode line now resolve their blanking
  through one shared `EffectiveTiming` helper, so the two extensions cannot
  drift into describing the same hardware mode differently. Protocol encoders
  and end-to-end dispatcher regressions cover both mode layouts, every read
  family, real gamma data, `ClientNotLocal`, the
  `BadLength`/`BadValue`/`BadRequest` paths, big-endian clients, and per-client
  version cleanup on disconnect.
  Live validation against a freshly built ynest confirmed the advertised
  opcode/error base, a valid `xvidtune -show` modeline, and a successful Mesa
  `glXGetMscRateOML()` call returning the derived refresh fraction.
- **2026-07-26 protocol silent-success audit:** the first two phases and the
  core-request classification portion of Phase 3 are complete on
  `quality/protocol-stub-audit`. Reserved/unknown major opcodes and unknown
  minor opcodes across every locally dispatched extension now return the same
  `BadRequest` class as Xorg instead of logging and reporting success. GLX
  retains its intentional extension-specific error. Wire regressions cover
  error code, sequence, major opcode, and minor opcode. Defined request
  numbers with partial/no-op implementations are deliberately separated from
  unknown-request correctness. `GrabServer` now blocks other clients until
  ungrab/disconnect, and `GetMotionEvents` validates its window before the
  intentional empty-history reply. `RecolorCursor` rejects invalid cursor ids,
  retains monochrome pixel roles for correct KMS recoloring, refreshes active
  sprites, forwards through ynest, and leaves ARGB cursors unchanged as Xorg
  does. Phase 3 is complete. Phase 4 has started: RANDR provider requests now
  return `BadProvider` consistently with the empty advertised provider list,
  eliminating four reply hangs, and `FreeLease` returns `BadLease` while no
  leases can be created. RANDR reply paths now validate window/output/CRTC
  resources with Xorg's error classes, and `SetOutputPrimary` updates tracked
  state instead of silently succeeding. X-Resource now reports real
  per-client pixmap storage and ClientXID identities rather than zero/empty
  stubs; PID and recursive resource-size accounting remain open. XI1
  `GetSelectedExtensionEvents` now returns real per-window this-client and
  all-client class lists. Window teardown clears core, XI1, and XI2 masks
  together, and the old blanket XI1 zero-stub marker has been replaced by
  explicit follow-ups. `DeviceBell` now rejects yserver's bell-less feedbacks
  with Xorg's `BadValue` instead of silently succeeding.
  `ChangeFeedbackControl` now updates shared keyboard/pointer state for both
  byte orders. Xorg confirms the synthetic relative axes' `0/0/0` resolution
  range is correct; zero-resolution round trips and big-endian control changes
  are covered. A bounded 256-sample history is recorded once after pointer
  translation/confinement and serves both window-filtered core queries and
  four-axis XI1 pointer queries. The XI1 audit subgroup is complete. XTEST
  `CompareCursor` also uses real inherited/current cursor state instead of its
  former hardcoded true reply. Plan:
  [`2026-07-26-protocol-silent-success-audit.md`](superpowers/plans/2026-07-26-protocol-silent-success-audit.md).
- **2026-07-25 asynchronous Present source waits (Warframe HW result):**
  Warframe fullscreen testing showed that the old bounded CPU wait was not a
  viable implicit-sync bridge: 50 ms stalled the single-threaded server, 1 ms
  happened to work on one machine, and both 0 ms and 2 ms could copy a stale
  frame. With compositing disabled the game image froze while input dispatch,
  KMS flips, and Present copies continued, and every source wait timed out.
  `PresentPixmap` now exports the imported dma-buf's READ sync-file, retains
  the exact source drawable, and parks the copy until the fd is readable via
  the existing Present-completion poller. The core then records the copy,
  damage, and completion without ever blocking request/input dispatch. A 1 ms
  timer remains only as a degraded fallback if poller registration fails.
  Unit coverage pins both sync-file readiness and copy-after-readiness order.
  Silence/RX580 fullscreen with Marco compositing both disabled and enabled
  keeps unrelated game animations moving, but Warframe's drawn cursor and
  pointer-driven parallax remain completely stationary. The 2026-07-25 trace
  disproved an input-thread stall: fullscreen motion reached 100--125 events/s
  with non-zero relative deltas, and RawMotion fanout included Warframe's
  `steam_app_230410` client. Comparison with the saved Xorg Steam trace found
  one concrete wire mismatch: Xorg's mieq master copy sends RawMotion with the
  master pointer as `deviceid` and the physical slave as `sourceid`, while
  yserver sent slave/slave. Yserver now sends master/slave. Live hardware
  validation confirmed that this fixes Warframe's cursor completely: motion
  and pointer-driven parallax track normally in fullscreen. A subsequent
  workspace investigation initially looked like issue #98: after Marco hid the
  game, Warframe sent `UnmapWindow` plus a synthetic root `UnmapNotify`, then
  remapped; Marco therefore withdrew and re-managed it on the currently active
  desktop. Alt-Tab on that desktop always recovered the game. An identical
  right/left workspace test under Xorg produced the same behavior, so this is
  Warframe/Marco parity and not evidence for a yserver visibility bug. Issue
  #98 remains separate and needs a reproduction that differs from Xorg. The
  captured lifecycle/EWMH/UnmapNotify/SendEvent sequence establishes the Xorg
  comparison baseline without retaining the temporary server tracing. The
  final capture also exposed 1,676 failed idle-syncobj signals across several
  destroyed Vulkan child surfaces. The unused informational Present scheduler
  retains historical, already-completed frames and teardown later treats them
  as pending after their syncobjs have been freed; this is a separate
  bookkeeping/lifetime bug. The dark rectangular line around Plank is also
  tracked separately. Wezterm/Firefox still need live KMS revalidation of the
  new source-wait path.
- **2026-07-24 Raspberry Pi 4/400 bring-up:** raw Vulkan scanout remains
  unsupported because v3d rendering and vc4 display expose no mutually usable
  buffer path. The investigation produced three general improvements:
  optional Vulkan features are selected from the physical-device feature
  mask, modifier probes use the image's actual render-and-transfer usage, and
  startup fails clearly when every connected output fails scanout allocation.
  The retained behavior was smoke-tested on air, bee, and silence. The
  hardware limitation and deferred CPU-copy fallback are documented in
  [`known-issues.md`](known-issues.md).
- Baseline branch: `graphics-followups` (working — xfce + mate
  verified 2026-05-15). HEAD includes five cherry-picks from the
  abandoned `render-convolution-filter` branch: QueryFilters
  standard list, NameWindowPixmap diagnosis docs, Justfile xtrace
  `rm`, picom validation harness.
- Active dev branch: `fix/idle-compositor` (off `master`). All
  render-backend work (Stages 1–4 + Stage 5 Task 3 + Task 4 layer 1)
  has been
  fast-forwarded from `rendering-model-v2` →
  `cow-authoritative-mode` → `perf` into `master`; `master`
  remains the integration branch. **v1 retired 2026-05-26** after
  Phase B.3 closed
  across the hardware matrix (bee/yoga/silence/air/M2-Asahi/nvidia). The
  v1 `KmsBackend` struct + all its impl blocks, the `KmsBackendKind`
  dispatcher, the `YSERVER_RENDER_MODEL` env knob, and the
  4 stub modules (compositor / render / event / fonts) were
  deleted: 14,596 lines removed across 14 files. What remains in
  `kms/backend.rs` is ~650 lines of shared helpers (rasterisers,
  wire-byte readers, `ClipMaskCache`, `OutputLayout`, `platform_init`,
  `parse_add_glyphs`) still consumed by the render backend. The
  `kms/scheduler/` subdir survives the deletion because the render
  backend still uses
  `damage::OutputDamageState` (as a dead-stored field on
  `OutputLayout`) and `paint_batch::BatchResource` (the render
  backend's frame
  builder's retire-pin trait); a follow-up cleanup can fold those
  into `kms/render` proper.
- 2026-06-19 gitk/Cinnamon follow-up: the remaining title-strip /
  grey-window investigation produced a concrete v2 resolver fix.
  `resolve_paint_target` now keeps walking the window hierarchy
  even when a descendant window has temporarily lost its
  xid→DrawableId mapping, so paint can still route into the
  nearest redirected ancestor backing. This matches the observed
  `CompositeGlyphs` + `PolyFillRectangle` failures on gitk's
  frame-child window `0x400637`. A second follow-up from the same
  day fixed a distinct lifetime bug in Drawable-backed RENDER
  Pictures: `render_free_picture` now releases the exact
  `DrawableId` retained at `CreatePicture` time instead of
  re-looking it up by host xid after a window storage rebind. The
  new regression covers the observed Cinnamon hover/blanking
  pattern on host window `0x400230`; HW revalidation is still
  pending.
- 2026-06-19 later gitk/Cinnamon follow-up: the remaining
  bottom-right diff-pane blanking narrowed to sibling overlap in a
  shared redirected backing, not whole-window loss. Tk repaints a
  lower sibling window and then `CopyArea`s that full rect into the
  shared backing even while higher sibling panes still occupy part
  of that space; v2 now subtracts mapped higher siblings that
  resolve to the same paint target before dispatching `copy_area`.
  Regression `copy_area_into_lower_sibling_excludes_higher_sibling_
  in_shared_backing` pins the two-band split that matches the live
  hover trace. HW revalidation is still pending.
- 2026-06-21 clip-mask follow-up: the GPU-side masked `CopyArea`
  route landed, but HW telemetry showed the shared clip install path
  still doing a synchronous CPU `read_clip_mask_bytes` on live pixmap
  clip misses, so gkrellm kept paying the old readback cost from
  inside op62. v2 now splits the clip cache in two: install keeps
  identity/origin metadata current and eagerly refreshes the GPU
  snapshot, while the CPU bytes stay deferred until a run-based clip
  consumer (`PolyFillRectangle`, glyph spans, non-masked copy
  fallbacks) actually needs them. To preserve X11 retain-after-free,
  `free_pixmap` captures pending clip bytes before the source drawable
  disappears. New coverage pins "install does not read clip bytes" and
  the previously-missing "free before first CPU clip use still gates
  fill" case.
- **2026-07-06 root-window CopyArea screenshot support**: Qt5
  `QScreen::grabWindow` screenshots (e.g. flameshot 0.10) do
  `CopyArea(src=root, dst=pixmap)` with a GC whose subwindow-mode is
  `IncludeInferiors`. v2 `copy_area` had no root special-case, so the
  source resolved to root storage (background only) and captures came
  back as wallpaper-only. `copy_area` now mirrors the root `GetImage`
  path: for a root source under `IncludeInferiors` it reads the
  composited on-screen scanout and uploads it into the destination
  (splitting each surviving sub-rect per output so partially off-screen
  / cross-output reads succeed), instead of re-walking the window tree.
  `ClipByChildren` root sources keep the background-only path. Coverage
  pins the per-output rect splitting with unit tests; the composited
  end-to-end path has a live-Vulkan integration test and is confirmed
  by flameshot smoke on real KMS. Supersedes the tree-re-walk approach
  in PR #76.
- **2026-07-07 RandR COW resize notifications**: Plasma/KWin on real
  KMS exposed a shrink-then-grow failure where RandR/input returned to
  the full screen but the composited desktop stayed at the smaller size
  in the upper-left corner. `RRSetScreenSize` already resized root/COW
  storage, but it bypassed the normal `ConfigureWindow` path and did
  not emit core `ConfigureNotify` or `Present::ConfigureNotify` for a
  materialized Composite Overlay Window. The resize side-effects now
  notify both root and COW, including Present configure events so
  DRI3/Present compositors reallocate full-size swap buffers; the same
  notify is re-emitted after a real `RRSetCrtcConfig` once the output bbox
  matches the logical screen, covering Plasma's SetScreenSize-before-
  SetCrtcConfig grow order. Regression
  `screen_resize_notifies_materialized_cow_present_subscriber` pins the COW
  wire events.
- **2026-07-13 RENDER ARGB visual mapping**: real-KMS testing with KiCad/GTK
  exposed opaque black rectangles around otherwise correct popup menus. The
  server advertised the same depth-32 ARGB visual twice in
  `QueryPictFormats`, first as ARGB32 and then as XRGB32. Xorg maps each
  VisualID once; clients retaining the last association consequently treated
  transparent popup pixels as opaque. The visual now maps only to ARGB32,
  while XRGB32 remains in the global format list for explicit Picture use. A
  wire-reply regression test pins the format counts and depth associations.
- **2026-06-17 XFIXES pointer barriers**: `PointerBarrier` storage,
  XFIXES barrier wire parsing, `CreatePointerBarrier` /
  `DeletePointerBarrier` dispatch, client-disconnect cleanup, XID
  namespace coverage, the phase-2 motion clamp / bypass gate, and the
  phase-3 XI2 `BarrierHit` / `BarrierLeave` / `XIBarrierReleasePointer`
  path are now in-tree in `yserver-core` and `yserver-protocol`. Phase
  4 KMS input-thread resync is still pending.
- **2026-07-08 FreeBSD build regression fix**: `drm/page_flip.rs`
  now uses a local ioctl-request type alias so
  `DRM_IOCTL_CRTC_QUEUE_SEQUENCE` stays correctly typed on Linux
  (`libc::Ioctl`) and still compiles on FreeBSD libc (which does not
  export that alias). `cargo check --locked` is green again on the
  GhostBSD host.
- Abandoned branch: `render-convolution-filter`. Left untouched
  as historical reference for T1-T4 of the Manual-redirect work,
  convolution Phase 1+2, the rotate fix, and the
  parallel-implementation lessons. Don't ship anything from there.
- **Stage 4 closed 2026-05-21** on `cow-authoritative-mode`
  (since merged into `master` via the perf-branch FF).
  Two-phase plan
  (`docs/superpowers/plans/2026-05-20-cow-authoritative-mode.md`)
  + a long correctness fix chain. Phase 1 (`19ed354`) gates
  `build_scene` on COW registration: when a compositor has
  registered to paint COW, scene emit = `root + COW + cursor` only.
  Phase 2 (`1065c50` + supporting commits) mirrors Xorg's
  `compRedirectOneSubwindow` / `compUnredirectOneSubwindow` to
  reconcile redirect status on `ReparentWindow`. The fix chain
  (~35 commits) closed the compositor-update bug class: Present
  Copy `x_off/y_off` direction matching Xorg
  `present_copy_region()`, DAMAGE Subtract canonicalization +
  remaining-region re-report (matching `ProcDamageSubtract`),
  `ConfigureNotify.above_sibling` direction (lower-neighbor
  `pSib`), `XDamageCreate(viewable_window)` immediate seed (matching
  `DamageExtRegister`), ConfigureWindow stack-only no-damage,
  `MapWindow` idempotency on already-mapped (Xorg
  `dix/window.c:2661`), `MapWindow` damage seed for descendants
  transitioning Unviewable→Viewable, ClipByChildren exemption for
  manually-redirected children, reparent-time redirect
  reconciliation, rotate-redirected-backing release-then-allocate
  OLD-storage retention across release→copy, MapNotify-before-
  DamageNotify ordering on the wire, Marco compositor visibility
  restoration under MATE. Plus an input-stack chain that finally
  made GTK3 popup menus work end-to-end across MATE+marco /
  XFCE+xfwm4: XI2 grab opcodes 51-55 wired into core grab state
  (were no-op stubs), synthesized grab-activation crossings
  (NotifyGrab + FocusIn/Out NotifyNonlinear pairs), natural
  Enter/Leave under active grabs no longer suppressed,
  `owner_events=true` honoured. Cursor stack: XIChangeCursor
  routed to backend `define_cursor` (GTK4 I-beam), CWA cursor=None
  propagates clear (marco resize-cursor reset), v2
  `window_under_cursor` descends into sub-window tree (xfwm4
  resize-edge sub-windows), XFixes SetCursorName/GetCursorName
  round-trip and hardware/software cursor split (now capability-driven,
  with the former environment opt-in removed). RANDR `Set{Screen,Crtc}Config`
  now validates against `state.randr.modes`.
- Full narrative of the diagnosis chain that drove the Stage 4
  close is archived at
  [`status-archive-2026-05-21.md`](status-archive-2026-05-21.md).
  Stage 4 sub-stage history (4a through 4d.7) still lives below
  under the now-`[x]` Stage 4 sections.
- **Next live work**: Stage 5 — make the render backend fast. Plan at
  `docs/superpowers/plans/2026-05-20-stage-5-make-v2-fast.md`
  (historical filename).
  Phase A closed 2026-05-24; Phase B sub-phases B.1, B.2, B.3
  all CLOSED by 2026-05-26 — bee MATE drag is lag-free across
  the chain, silence dual-output passes, yoga and air (Apple M1
  / Asahi) green, M2 Asahi (ALARM, first M2 capture) green,
  nvidia bootstraps. Three correctness fixes
  during B.3 closure: trap-emit α-loss on depth-32 backings
  (`b0b57f8`), SHAPE Input region not mirrored to backend
  (`ae480a2` — fixed adapta-nokto menu hover + click), graceful
  drop of X11 requests from already-disconnected clients
  (`932c34e`). `feature/frame-builder-submit-rate` HEAD is at
  `0c08568`; merged into master 2026-05-26. Next phase is B.4
  / B.5 work to retire SubmitGroup entirely and fold scene
  compose into the frame builder.
- **2026-06-16 DRM display hotplug**: `feat/drm-hotplug`
  implements udev-backed DRM hotplug monitoring for KMS, debounced
  output reprobe on connect/remove/change events, stable RANDR
  output/mode ids across disconnect/reconnect, and RANDR screen
  change fanout on topology updates. Validation so far:
  `cargo test -p yserver-core --locked randr` and
  `cargo check -p yserver --locked`.
- **2026-06-18 RANDR CRTC gamma**: `GetCrtcGammaSize`,
  `GetCrtcGamma`, and `SetCrtcGamma` are now wired through
  `yserver-core` into new `Backend` gamma hooks, the protocol crate
  emits full RGB LUT replies and swaps `RR_SET_CRTC_GAMMA` for
  big-endian clients, and the KMS backend now keeps a connector-keyed
  gamma cache applied through the legacy DRM `set_gamma` ioctl and
  re-applied after output re-light / modeset paths. `RecordingBackend`
  and KMS unit coverage exercise identity seeding, round-trip cache
  updates, and RANDR request validation. Hardware smoke for
  `redshift`/VT-switch persistence is still pending.
- **2026-06-08 COW architectural reset**: the active Cinnamon blocker
  is now treated as a structural COW/model bug, not another
  scene-assembly edge case. Replacement design doc:
  `docs/superpowers/specs/2026-06-08-cow-structural-design.md`.
  Direction: make the Composite Overlay Window a real backend/window
  node, remove the missing-parent reparent fallback, and make Manual
  redirects suppress direct scanout unconditionally. Further
  `cow_authoritative` surgery is no longer the primary path.
- **2026-06-12 XINERAMA landed in-tree**: yserver now advertises the
  `XINERAMA` extension and serves all six PanoramiX/Xinerama requests
  from the same shared monitor list as RANDR `GetMonitors`. That keeps
  the Xinerama screen count and the RANDR monitor count identical by
  construction, which is the compatibility invariant needed for
  dual-head mutter/muffin. Wire encoder unit tests are in
  `yserver-protocol`; core wiring/build validation is green. Hardware
  Cinnamon smoke on real dual-head is still the remaining proof gate.
- **2026-06-13 root-window GetImage screenshot support**: the root
  `GetImage` hang is fixed end-to-end for the generic screenshot path.
  The outbound cap now allows a single large reply to buffer when the
  queue is empty, disconnect teardown actively `shutdown(Both)`s the
  socket so peers see EOF, `GetImage` reply headers are patched in the
  client byte order, and the render backend routes root-window
  `GetImage` through on-screen scanout readback instead of root
  storage. The new
  root screenshot path is covered by unit tests and a backend
  compile-time smoke; live `xwd -root` desktop smoke still needs a real
  KMS session.
- **2026-06-14 idle compositor / VT-away wake suppression fix**:
  implementation is on `fix/idle-compositor`, following
  `docs/superpowers/specs/2026-06-14-idle-compositor-cursor-damage.md`.
  `build_scene` now reports cursor footprint facts instead of
  unconditionally dirtying the frame; `tick_one_output` gates cursor
  damage on actual footprint/mode/sprite changes using transactional
  `last_present_cursor_{rect,version}` state; `scene_structure_dirty`
  clears after all-empty ticks instead of hot-spinning on bare wakes;
  and `next_wakeup()` suppresses KMS-only scene/cursor-anim timers
  while scanout is disallowed or DPMS is off, while preserving
  `PresentBatchWait::Poll` wakeups. Coverage includes stationary HW/SW
  cursor idle, moved SW cursor old∪new damage, stationary sprite swaps,
  pure HW hide pokes, dirty-clear gating, present-poll survival under
  DPMS-off, and scanout-disallowed timer suppression. Validation:
  `cargo test -p yserver --lib`, `cargo clippy -p yserver --lib --tests`,
  `cargo +nightly fmt`.
- **2026-06-12 HW text-cursor offset diagnosed/fixed**: `silence` was
  selecting text above the visible I-beam only on the hardware-cursor path;
  `eiger`/Asahi looked correct because the
  driver disables the HW cursor path and falls back to SW composition.
  Root cause: the steady-state `cursor_plane_move` fast path advanced
  the DRM cursor plane in root/CRTC coordinates without subtracting the
  active cursor hotspot, while the SW path and HW bind/rearm paths did.
  Fixed by threading hotspot-aware root→CRTC translation through show,
  move, rebind, and pending-move retry so the logical pointer and
  visible cursor stay aligned.
- **Bugfixing kicked off 2026-05-26 PM** with Cinnamon validation.
  First live issue: clicks inside `cinnamon-settings` were not
  taking effect even though XI2 ButtonPress/Release reached the
  app. Final root cause was the XI2 passive-grab path as a whole:
  `XIPassiveGrabDevice` requests were being recorded as async
  regardless of the requested `grab_mode`, so muffin's sync
  click-to-focus grabs never froze the ButtonPress. yserver then
  delivered the XI2 press to `cinnamon-settings` before focus
  activation, `XIAllowEvents(mode=ReplayDevice)` had nothing
  meaningful to replay, and GTK never treated the click as an
  activation inside the now-focused window. Fixed 2026-05-26 PM by
  (1) preserving the requested XI2 passive-grab modes, (2)
  withholding the initial XI2 ButtonPress from non-grab-owner
  clients when the passive grab is synchronous, and (3) replaying
  the XI2 press to the natural target on `XIAllowEvents(mode=2)`.
  Added a regression test that models the Cinnamon sequence
  directly. The earlier XI2 device topology cleanup (attached slave
  ids / non-XTEST naming / slave-first XI2 mask fallback) remains
  in-tree as Cinnamon/GTK compatibility hardening, but it was not
  the blocker for `cinnamon-settings` activation clicks. Rust
  validation: `cargo check` green, `cargo test -p yserver-core
  --lib` 392/392 green. A second live trace immediately after that
  showed why Cinnamon still looked broken: muffin focused the
  toplevel, then `cinnamon-settings` moved focus into its internal
  child window, and yserver encoded that transition as a generic
  top-level `FocusOut(detail=NotifyAncestor)` plus child
  `FocusIn(detail=NotifyAncestor)`. Cinnamon treated the top-level
  `FocusOut` as a real deactivation and cleared
  `_NET_ACTIVE_WINDOW`, making the window appear to lose focus under
  the pointer while being clicked. Fixed 2026-05-26 PM by switching
  `SetInputFocus` fanout to the real ancestor-chain crossing
  semantics for both core and XI2 focus events, so parent-to-child
  transitions now emit `NotifyInferior` on the parent and preserve
  the child as the actual keyboard focus. Added a regression test
  that models the Cinnamon top-level -> child focus move directly.
  Rust validation after the focus fix: `cargo check` green, `cargo
  test -p yserver-core --lib` 393/393 green. `cargo clippy
  --all-targets --all-features -- -D warnings` is still blocked by
  pre-existing `doc_lazy_continuation` warnings in
  `crates/yserver/src/kms/render/engine.rs:118`. A working Xorg
  `x11trace` for the same `cinnamon-settings applets` repro then
  showed the remaining live click path was much closer than
  expected: ButtonPress / replayed ButtonPress / ButtonRelease hit
  the same target window on both servers, muffin sends the same
  `SetInputFocus` + `XIAllowEvents(mode=ReplayDevice)` sequence,
  and the app performs the same immediate `_NET_WM_USER_TIME`,
  `XIQueryPointer`, and `XIChangeCursor` follow-up. The clearest
  remaining protocol mismatch in the traces was `XIQueryVersion`:
  yserver was hardcoded to advertise XI 2.2 while Xorg negotiated
  up to XI 2.4 for these clients. Fixed 2026-05-26 PM by making
  `XIQueryVersion` negotiate like Xorg for a 2.4-capable server
  (return `min(requested, 2.4)`, keep `BadValue` for major < 2, and
  encode the reply in the client's byte order). Added a focused
  regression test covering 2.4 and 2.3 negotiation. Rust validation
  after the protocol fix: `cargo +nightly fmt` green, `cargo check`
  green, `cargo test -p yserver-core --lib` 394/394 green.
  Another live Cinnamon retest still failed, and the next Xorg delta
  turned out to be device-metadata bootstrap rather than click
  routing: GTK selects `XI_DeviceChangedMask` on the root window and
  Xorg immediately supplies a master-pointer `XI_DeviceChanged`
  description with labeled button/valuator classes. yserver had been
  sending no `XI_DeviceChanged` events at all and its `XIQueryDevice`
  pointer classes were still unlabeled. Fixed 2026-05-26 PM by
  enriching the virtual pointer classes with Xorg-style label atoms
  (`Button Left`, `Rel X`, `Rel Vert Scroll`, etc.) and by emitting a
  bootstrap `XI_DeviceChanged` for the master pointer when a client
  selects that mask on the root window. Added a regression test for
  the bootstrap event; Rust validation after this step: `cargo
  +nightly fmt` green, `cargo check` green, `cargo test -p
  yserver-core --lib` 395/395 green.
  `cargo clippy --all-targets --all-features -- -D warnings`
  remains blocked only by the same unrelated `engine.rs`
  doc-comment warnings. Runtime Cinnamon re-validation still
  pending against the XI 2.4 advertisement. 2026-05-27 PM
  follow-up: drawable-dump instrumentation was widened for the
  live Cinnamon menu regression. The previous dump only tracked
  recent `PresentPixmap` sources when the destination was the
  COW/overlay path, which meant a Muffin menu visible on screen
  via a fullscreen stage pixmap could be absent from the dump.
  `KmsBackendV2::note_present_pixmap` now records a general
  recent-Present ring for any destination window and resolves
  COW-targeted presents through the backend drawable map instead of
  assuming the protocol overlay XID survives unchanged on KMS.
  2026-05-27 follow-up: the overlay-registration race was closed
  by retroactively arming COW when the first `PresentPixmap → COW`
  lands before `GetOverlayWindow` finishes wiring the backend
  storage. This keeps the scene authoritative once the compositor
  is actually presenting, even if the allocation/compositor startup
  ordering flips under Cinnamon's startup timing. 2026-05-27 PM
  follow-up: the remaining keyring-dialog click regression was in
  the legacy `server.rs` passive-grab path, which was still
  redirecting owned-window clicks to the grab owner even when
  `owner_events=true`. That wrapper now mirrors the newer
  state-borrowing fanout logic, preserves passive-grab
  `owner_events` from both core `GrabButton` and XI2
  `XIPassiveGrabDevice`, and lets owned-child clicks continue
  through normal propagation while still activating the grab.
  2026-05-27 later follow-up: Cinnamon's keyring trace also issues
  `XIGrabDevice` followed by `XIAllowEvents(ReplayDevice)` on the
  pointer side. `XIAllowEvents` now releases active pointer grabs as
  well as passive ones, so the server no longer leaves the dialog in
  a stuck grabbed state after the client believes it has thawed the
  device. Added a regression test for the `owner_events=true`
  passive-grab release path on `ButtonRelease`. Follow-up: the
  `owner_events` check now keys off the grab window's descendant
  chain, not just client ownership, so descendant dialog widgets
  still receive clicks even when another client owns them. The
  legacy `server.rs` fanout now matches that descendant rule too.
2026-05-27 final follow-up: v2 now re-evaluates
`_NET_WM_WINDOW_TYPE`, `_NET_WM_STATE`, and `WM_TRANSIENT_FOR`
when window properties change and when a window re-enters
top-level status. Desktop windows are forced to the bottom of
`core.top_level_order`, while dialog/menu-like toplevels are
raised back to the top. This is the stacking fix exposed by the
sync-timing change.
2026-05-27 focus follow-up: viewable windows now also promote
keyboard focus when `WM_HINTS.input` is set, even if they do not
select key events yet. That matches the Cinnamon keyring dialog
case where the window is mapped and then advertises input later.
2026-05-27 stack-hint follow-up: the v2 property / top-level hooks
were being called with nested protocol XIDs in production, while the
stack-hint logic expects the resolved host XID. That mismatch meant
desktop/dialog restacks could silently no-op until the caller was
fixed to translate through `state.resources.window(...).host_xid`.
2026-05-27 drag follow-up: window moves under Cinnamon were broken —
dragging cinnamon-settings by its titlebar lagged, stuck after a little
movement, and on release the button read as still-held (window glued to
the cursor, move-cursor stuck). Root-caused from the bee hw trace
(`yserver-hw-cinnamon.log`): muffin drives the move via an active
`XIGrabDevice` on the master pointer, but the XI2 event fanout routed
purely by window mask-selection and ignored the active grab. Once the
drag pulled the pointer off muffin's grab window, `XI_Motion` /
`XI_ButtonRelease` went to whatever client selected XI2 masks on the
window under the cursor (nemo-desktop) instead of the grab owner — so
muffin never saw the release and never ended its move loop. The log shows
the release delivered to `xi2_targets=[37]` (nemo) while client 27
(muffin) held the grab. Fixed by mirroring the core Step-2 active-grab
redirect into the XI2 device-event path (`pointer_fanout.rs`): grabbed
device events funnel to the grab owner, reported against the grab window,
honoring `owner_events` (so GTK menu hover-tracking still flows naturally
inside the grab-window subtree); raw events and crossings untouched. Same
redirect covers motion, so the lag/stuck and the stuck-button are one fix.
Added regression test
`xi_active_device_grab_funnels_button_release_to_grab_owner_not_window_under_cursor`.
Validated on bee hardware (drag now works). `cargo test -p yserver-core
--lib` 410/410 green; nightly fmt + plain clippy clean.
2026-05-27 first Cinnamon telemetry run (bee, release build,
`RUST_LOG=warn YSERVER_LOOP_TELEMETRY=1`, ~30 s while dragging a window
fast across the whole screen): clean across every correctness gate.
`vk_queue_wait_idle/s=0`, `missed_pageflips/s=0`,
`full_redraw_fallback/s=0` (steady state; 2 at cold boot),
`submit_group_aborts/s=0`, frame-builder `aborts=0` every window — no
EBUSY / atomic-commit-failed / BO-invalidated / panic (only WARNs are
the Ctrl-Alt-Backspace zap shutdown). Throughput: `composite_submits/s`
≈ 55–61 with `frame_present_count/s` matching 1:1 → vsync-locked
~58–60 fps held under a full Cinnamon desktop. Cost: avg compose-CB
record ≈ 200–250 µs steady (1.29 ms cold-start spike), ~1.5% of a
16.6 ms frame budget. `damage_fraction` rode at ~1.000 for the back half
— honest full-screen damage from the fast drag (worst-case compositing
workload), not a fallback, and compose cost stayed flat through it.
Frame-builder close reasons still split `legacy_sc` ≈ `present_completion`
(~half each), i.e. the legacy scene-compose path is still in use as
expected pre-B.4. Net: Cinnamon runs vsync-locked at 60 fps with zero
stalls/misses/aborts on bee, even under a screen-spanning drag.

---

### What runs on v2 today (after 3f.15 + hardware-smoke fixes)

- xeyes pupils render correctly (post-`dae5769` MaskScratch
  IDENTITY attachment view).
- xeyes eye whites render without horizontal stripes (post-
  `e76a6f6` trap-shader AA off-by-0.5).
- Cairo / GTK gradient widget backgrounds render with actual
  ramps, not first-stop flat colour (3f.13).
- Fresh pixmaps read back as zero (3f.14 + `fcd2521` —
  Vk DEVICE_LOCAL no longer surfaces recycled GPU memory
  through SHAPE-clipped client drawing).
- xeyes resize-UP renders cleanly (post-`3afa5bd` xid-detach
  + `fcd2521` pixmap clear).
- xeyes resize-DOWN still shows artefacts — see
  [`known-issues.md`](known-issues.md) under "Drawing /
  rendering artifacts".

### What runs on v2 today (after 3b)

- Core paint ops via Stage 2: `xsetroot -solid <color>` cycles
  colours on bee (verified 2026-05-16).
- Core text via Stage 3a: `image_text8`/`image_text16`/
  `poly_text8`/`poly_text16` against any drawable; glyph atlas
  + FenceTicket discipline live; back-to-back upload race test
  passes under lavapipe. **No real app exercises this in
  isolation** — Core-text-only clients (twm window labels,
  pre-Xrender `xsetroot -name`) are the only path; xclock /
  xeyes / xterm / Cairo / Pango all reach for RENDER first.
- Picture-record protocol via Stage 3b: every
  `RenderCreatePicture` / `RenderChangePicture` /
  `RenderCreateSolidFill` / gradient lifecycle / clip / filter /
  transform op stores its record correctly. **No paint side
  effect** — Stage 3c is the substage where these records start
  driving draws.

**RENDER-painting apps stay black on v2 until 3c–3e land.** A
`just yserver-xclock-only-hw` smoke on 2026-05-16 confirmed this
shape: clean v2 boot + RADV ready + first pageflip + xclock
connects + `render_create_picture` / `render_create_solid_fill`
/ `render_trapezoids` gap-logs fire on first paint — i.e.
expected. No crash, no atomic-commit failure.

## VT switching (branch `vt-switch`, 2026-05-28)

Ctrl-Alt-F<N> switching away from a running yserver and back, ported
from the wlroots model. Spec:
`docs/superpowers/specs/2026-05-27-vt-switching-design.md`; plan:
`docs/superpowers/plans/2026-05-28-vt-switching.md` (converged after 3
codex rounds).

**Two modes**, chosen at startup by whether `libseat_open_seat`
succeeds:

- **Libseat mode** (logind/seatd present): `libseat::Seat` lives in
  `KmsBackendV2` on the core-loop thread as a new poll source
  (`BackendFdKind::Seat`). libinput moves onto the core loop (the
  reserved `LIBINPUT_TOKEN` hook) and opens its evdev fds through
  `seat.open_device`; VT switching is enabled.
- **Direct mode** (no seat manager — e.g. the bwrap sandbox): separate
  libinput thread, direct device opens, and `VT_PROCESS` arming on a
  real controlling console so `Ctrl-Alt-F<n>` switching works there too.
  When no real console is present the VT fallback stays silent.

**What's implemented + unit-tested (no hardware):** the `SeatState`
machine (`seat/state.rs`, exhaustive); Ctrl-Alt-F<N> detection via the
shared `HotkeyDetector`; held-key/button release synthesis on suspend;
`seat_state` gating of modeset/pageflip/submit; the suspend sequence
(deterministic libinput drain → synth releases → GPU wait → libinput
suspend → libseat `disable()` ack) and the resume driver + no-blink
double-switch boundary (stub-driven via `inject_seat_event_for_test`).

**wlroots-aligned deviations from the spec** (documented in the plan's
"Deviations" section): libinput on the core thread (no input-quiesce
barrier); the DRM fd is opened once and kept stable across switches
(NOT reopened, NO `drmSetMaster`/`drmDropMaster` — libseat/logind owns
master); on resume we only re-scan connectors + re-modeset the existing
device.

**MVP non-goals / known follow-ups:**
- Hardware validation pending (Task 14): bee / yoga / silence / iMac
  19,2 — Ctrl-Alt-F2 → getty → Ctrl-Alt-F1 → desktop restored, zero
  `vk_device_lost` / `missed_pageflips` once Active; plus bee
  rapid-double-switch. The sandbox can't acquire DRM master/seat0, so
  these are user-run.
- `wait_idle_bounded` is not truly timeout-bounded (relies on the
  driver returning `DEVICE_LOST`); fence-timeout bounding deferred.
- Resume repaint currently uses `scene.wake_for_damage()` rather than
  explicit full-output damage — verify on hardware that switch-back
  fully repaints; post explicit full damage if not.
- Dynamic RandR change-events on hot-unplug-while-suspended are a stub
  (logs dropped connectors) — that hot-plug path is an explicit
  non-goal.
- `YSERVER_SIMULATE_VT_SWITCH` live knob deferred (stub test covers the
  logic deterministically).
- No real-libseat container CI yet (CI is unit + lint).

## DPMS + MIT-SCREEN-SAVER (branch `feat/mit-screen-saver`, 2026-05-30)

DPMS (major opcode 134) shipped earlier on `feat/dpms`; MIT-SCREEN-SAVER
(major opcode 150, first_event 162) layers on top. Both extensions are
implemented end-to-end on yserver-hw — protocol, state machines, idle
timer, input-driven wake, and Xorg-faithful coupling.

Specs: [`2026-05-30-dpms-design.md`](superpowers/specs/2026-05-30-dpms-design.md) +
[`2026-05-30-mit-screen-saver-design.md`](superpowers/specs/2026-05-30-mit-screen-saver-design.md).
Plans: [`2026-05-30-dpms.md`](superpowers/plans/2026-05-30-dpms.md) +
[`2026-05-30-mit-screen-saver.md`](superpowers/plans/2026-05-30-mit-screen-saver.md)
(both converged with codex review).

**What DPMS ships:** 8 requests (GetVersion / Capable / GetTimeouts /
SetTimeouts / Enable / Disable / ForceLevel / Info — opcodes 0–7),
DPMS power levels On/Standby/Suspend/Off (0–3), per-output
`set_dpms_power` KMS hook, page-flip gating on `kms_outputs_active`
so suspended outputs don't get blits, input-driven wake to On,
idle-cascade evaluation in the poll loop, VT-leave reset + VT-return
cache restore, and `dpms_capable` snapshotted onto `ServerState` on
both KMS and ynest paths. Wake/notify hot path is allocation-free.
Error replies emit real `bad_value` (matching Xorg) rather than
generic zeros. **Post-landing EINVAL fix chain (2026-05-30,
`feat/dpms` `0b9221d`/`797e32a`/`bf4f0d8`):** the DPMS path missed
VT-switching's drain+rearm sequence AND `maybe_composite` had no
`kms_outputs_active` gate, which produced an atomic-commit EINVAL
storm that wedged bee/MATE on the wake path. Fix mirrors
`run_suspend`/`run_resume` drain+rearm around `set_dpms_power`,
always rearms the cursor on wake (restoring the retry-via-reissue
path), and gates `maybe_composite` on `kms_outputs_active` so a
suspended cycle no longer races a queued atomic. 8 verification
cycles on bee/MATE post-fix, zero EINVAL.

**What MIT-SCREEN-SAVER ships:** 6 requests (QueryVersion/QueryInfo/
SelectInput/SetAttributes/UnsetAttributes/Suspend), one sequential
event `ScreenSaverNotify` at first_event=162, per-client subscriber
masks (NOTIFY_MASK + CYCLE_MASK), per-client `Suspend` refcount,
idle activation, periodic Cycle re-fire, real handlers for the core
opcodes 107/108/115 (replacing the prior `log_void` stubs), Xorg-
faithful DPMS↔SS coupling (DPMS-non-On→SS-On forced=true; DPMS-On→
SS-Off forced=false; SS notify fires BEFORE DPMS notify on the wire),
and Xorg's unified-timer rule (`XScreenSaverSuspend` inhibits both
SS and DPMS firing — the Firefox/mpv/vlc fullscreen-video-inhibit
path). `SetAttributes` returns BadAccess unconditionally (documented
deviation — xscreensaver falls back to its own override-redirect
saver window).

**Bug this fixes:** mate-screensaver's lockscreen never activated on
yserver because there was no MIT-SCREEN-SAVER extension. With this
landing, the default-config mate-screensaver "blank screen after N"
fires its lockscreen as expected.

**Visible smoke matrix is user-driven** (per the spec; `xset s 60`
+ `xev -event screensaver`, mate-screensaver default config, mpv
fullscreen + `xset dpms 60 60 60` no-blank, etc.). Test coverage is
40 new unit tests across protocol/server/process_request/run/
disconnect modules — invariants only; the smoke is in the spec.

**IDLETIME counter + SYNC alarm firing (2026-05-31):** smoke testing
the MIT-SCREEN-SAVER landing revealed that MATE doesn't actually use
the X SS/DPMS timers — it uses XSync IDLETIME counter alarms for
idle detection, then calls `DPMSForceLevel` from its own logic. The
xtrace showed `mate-power-manager` calling `SetTimeouts(0,0,0)`
(explicit disable) and creating IDLETIME alarms at value=59999.
yserver's IDLETIME counter was stubbed to return SERVERTIME (server
uptime), AND `evaluate_alarms_for_counter` had a pre-existing bug
where `delta=0` alarms went Inactive regardless of test type
(Xorg `sync.c:548-555` only does this for Comparison types).

The IDLETIME fix landed across 5 implementation commits (plus 1
follow-up review-fix) on `feat/mit-screen-saver`:

- Real `IDLETIME` counter values (`now - last_activity` instead of
  server uptime); per-master-device IDLETIME counters (VCP=0x108,
  VCK=0x109) advertised in `ListSystemCounters`.
- Fixed `delta=0+Transition→Inactive` bug; switched re-arm to
  `checked_add` with overflow→Inactive.
- `ServerState::idletime_alarm_deadline()` chained into poll-min,
  with quiescent-state skip and unified-timer suspend gate.
- `evaluate_idletime_alarms_post_poll()` evaluator + create-time fire
  + Relative-value resolution for IDLETIME counters.
- Fanout-prologue `evaluate_idletime_negative_alarms_on_input_wake`
  for input-driven Negative-* alarm firing; per-device prior idle
  falls back to global when no per-device entry exists.
- `reset_idletime_state_after_suspend_release` at both SS suspend-
  drain sites to prevent stale-high cache values from missing
  post-resume crossings.

Spec: [`2026-05-31-idletime-sync-alarms-design.md`](superpowers/specs/2026-05-31-idletime-sync-alarms-design.md).
Plan: [`2026-05-31-idletime-sync-alarms.md`](superpowers/plans/2026-05-31-idletime-sync-alarms.md)
(converged after 4 codex rounds). +20 new unit tests. After this
the visible-smoke matrix that DPMS + MIT-SCREEN-SAVER alone could
not deliver (`mate-screensaver` lockscreen at N min; `mate-power-
manager` blanks display via `DPMSForceLevel` at N min) actually
works.

**MapWindow(root) phantom MapRequest fix (2026-05-31):** first hardware
smoke of the IDLETIME branch on bee/MATE blanked the screen but left it
with a moving cursor and no visible saver — the dialog never appeared
and the session was unrecoverable. Root cause was a latent v1 bug
unmasked by IDLETIME finally making mate-screensaver activate for the
first time: yserver's `handle_map_window` had the spec-required
"already mapped → no-op" guard positioned AFTER the SubstructureRedirect-
on-parent MapRequest dispatch, and yserver's root window has
`parent == self` (`resources.rs:194`). When mate-screensaver activates
it calls `MapWindow(root)`; that combination fanned a phantom
`MapRequest(parent=root, window=root)` to marco. Marco panic-
responded by GrabServer + ChangeWindowAttributes(root) DROPPING
SubstructureNotify+SubstructureRedirect from its event mask (visible
on the wire at xtrace seq `0x35e5a`), then UngrabServer. After that
marco no longer received MapNotify for new top-levels → no
`COMPOSITE::NameWindowPixmap` → the saver overlay and dialog were
invisible. Fix matches Xorg `dix/window.c:2661` exactly: hoist
`if (pWin->mapped) return Success;` above the MapRequest emission;
root (permanently `Viewable`) is naturally covered. Subsumes the
prior brisk-menu redundant-map guard. Regression test
`map_window_on_root_does_not_emit_phantom_map_request` asserts zero
MapRequest events from a non-WM client's `MapWindow(root)` against
a marco-like WM peer (pre-fix: 1; post-fix: 0). Commit `e4ef3f4`
on `feat/mit-screen-saver`. End-to-end visible smoke verified on
bee/MATE: saver appears → screen blanks → key press → DPMS wakes →
unlock dialog appears → password unlock → desktop restored. Three
loose ends surfaced during the smoke run filed in
[`known-issues.md`](known-issues.md): Vulkan
`shaderDemoteToHelperInvocation` validation error (latent, user
WIP), BadWindow teardown storm on saver/dialog destroy
(cosmetic), and 1471 leaked Vulkan objects at yserver shutdown
(pre-existing cleanup gap).

## HW cursor drag-lag fix (master, 2026-05-29)

After the VT-switch series landed, `55924b1 feat(kms/v2): flip HW cursor
strategy to default ON` (2026-05-28) made the HW cursor plane the default.
Symptom on bee/MATE drag: cursor smooth, window content trails badly;
`yserver-hw-mate.log` showed ~280 EBUSY errors in 4.7s, `frame_present_count/s`
collapsing to 0 during sustained drag, and `iter_wall_max` 80-93ms (5-6 vsync
periods per blocked iter).

**Diagnosis** (verified across two machines): cursor-plane atomic commits
and scanout-plane atomic pageflips on the same CRTC serialize in the
kernel atomic state machine, and during drag they collide repeatedly.
The kernel rejects the second with `EBUSY`; the second commit retries on
the next iter; meanwhile damage accumulates so `damage_fraction → 1.0`
and compose work grows, widening the contention window — feedback spiral
that ends with `frame_present_count/s → 0`.

**Failed architectural fix** (`bundle-cursor-atomic` branch, not merged):
bundle cursor properties into the scanout pageflip atomic so they ride
the same commit. Worked for drag (verified on yoga: drag → smooth, zero
EBUSY) but left idle cursor stranded — `scene.tick` is gated on
`scene_structure_dirty`, so on idle desktop the bundle absorb path
never fires, cursor only updates at ~5-9 Hz. A per-iter cursor flush in
`maybe_composite` was tried; produced a fresh EBUSY storm
(~200 cursor-EBUSYs/sec) because kernel cursor commits are vblank-paced
and we were spamming them.

The plan went through 4 codex review rounds on the
`bundle-cursor-atomic` branch and converged on a clean atomic-bundle
design — but the design was wrong
for an X server, regardless of correctness of the implementation.

**The fix that landed** (`0b3fd0c fix(kms/cursor): use legacy ioctls for HW cursor`):
match Xorg's modesetting driver exactly
(`hw/xfree86/drivers/modesetting/drmmode_display.c:1797` →
`drmModeMoveCursor`; `:1812` → `drmModeSetCursor2`). The legacy cursor
ioctls don't EBUSY-collide with atomic scanout commits on the same CRTC
because the kernel routes them through a separate path from the atomic
state machine. Legacy is also **immediate** (not vblank-paced) — perfect
for cursor responsiveness. ~283 LOC deleted from `cursor_plane.rs`
(`PerCrtcAtomicState`, `discover_cursor_planes`, `fb` framebuffer,
imports); `show`/`hide`/`move_to` now have only the legacy path.

Verified on yoga (2026-05-29):

| Metric                       | Original master | bundle (drag fix) | cursor-legacy-ioctl |
|------------------------------|---|---|---|
| EBUSY (over ~30s)            | 284 | 362 | **0** |
| frame_present_count/s        | 0–37 (collapses) | 7–26 | **43–60 sustained** |
| missed_pageflips/s           | 5–10 | 4–9 | **0** |
| iter_wall_max                | 80–93ms | 26–99ms | 15–22ms |
| Log WARN lines               | 280+ | 90+ | **3** |

Bundle work preserved as the `bundle-cursor-atomic` branch on origin —
documents the architectural exploration we abandoned, retained as
reference for any future pure-atomic context (e.g. kernel/driver that
deprecates legacy cursor).

**Process lesson — when designing a new KMS architecture change,
check Xorg's modesetting driver first.** Memory rule "Xorg is the de
facto spec" applies at the *design* stage, not just at the diagnosis
stage. The codex plan-review loop verified correctness against the spec
but never asked "is the whole architectural approach right for an X
server?" — that question belongs upstream of plan-writing.

**Open follow-up — MATE drag still slightly choppy on yoga.** MATE/Marco
fires ~7000 RENDER (op133) calls/sec totaling ~18.8s of CPU over a 40s
run, with at least one 27.86ms single-call outlier (a dropped frame).
This is a separate problem from cursor — Marco's compositor + Caja
RENDER traffic. Not addressed by this work. A diagnostic perf-log
attribution inside the RENDER dispatcher (mirroring `c4093fa`'s
MIT-SHM perf log) would identify the heavy subop before any
optimization attempt.

## Dogfood bring-up: Firefox + Chrome + YouTube on bee (master, 2026-05-29)

A single-day investigation that took yserver from "Firefox profile chooser
empty-shadow" to "playing YouTube in Firefox" to "Chrome scroll works
everywhere" — five concrete fixes, all driven by visible-smoke evidence
and Xorg-vs-yserver xtrace diffs.

### Fixes that landed (all on master)

1. **`85ff1e7 diag(present): PRESENT-INSTR per-Pixmap info log`** — INFO-level
   log line per `Present::Pixmap` request (src kind+size, target window,
   wait_fence triggered bit, idle_fence). Cherry-picked from the now-
   discarded dma-buf-sync branch because it was the diagnostic that
   cracked the Firefox bug below ("`src=pixmap 1x1` over an 800×800 window"
   was the smoking gun).

2. **`25af7fa fix(x11): gate ConfigureWindow grow-Expose on Viewable`** —
   `handle_configure_window` unconditionally emitted `Expose` on every
   grow-configure, including on Unmapped windows. Under marco-style
   reparenting WMs that puts a phantom Expose ~50 requests before
   MapNotify; FF would service it, paint background to transparent
   black, mark the window clean, and the real content never reached
   the compositor. Spec-correctness gate mirroring MapWindow's existing
   Viewable filter. Not the FF root cause but a real protocol fix.

3. **`df500df fix(x11): emit VisibilityNotify(Unobscured) to viewable
   descendants on Map`** — MapWindow only emitted `VisibilityNotify` for
   the directly-mapped window. Xorg emits it for every previously-
   mapped descendant that transitions Unviewable→Viewable when an
   ancestor maps (FF profile-chooser child `0x02400010`). GTK3's
   frame clock keys content paints off `VisibilityNotify`; missing
   notification left the child stuck non-paintable. New
   `emit_visibility_unobscured_subtree_to_state` helper in `fanout.rs`.

4. **`e9b7802 fix(present): emit Present::ConfigureNotify on window resize`** —
   *The actual Firefox empty-shadow root cause.* Mesa's `loader_dri3_helper`
   keys swap-buffer reallocation on `Present::ConfigureNotify`. yserver
   never emitted it. Race-determined: when Mesa's first
   `DRI3::PixmapFromBuffers` happened to land AFTER the GTK
   ConfigureWindow to 800×800, FF rendered; when it landed before
   (window still 1×1), Mesa stayed at 1×1 forever — every Present
   landed a 1×1 pixmap over an 800×800 window → blank.
   `mate.xtrace` fail-vs-pass on the same binary showed
   `src=pixmap 1x1` vs `src=pixmap 800x800` PRESENT-INSTRs — pure
   timing race that the missing event closed.

5. **`53542c9 fix(xi2): match Xorg byte-for-byte wire format on pointer events`** —
   *Chrome scroll-crash, then Caja scroll-stuck.* Release Chrome (Ozone X11)
   stack-smashed on every wheel-scroll into a yserver window. Three earlier
   hypotheses (implicit dma-buf sync; XI_POINTER_EMULATED flag alone;
   NoEmulation-on-scroll-class alone) didn't move the symptom. The
   `mate-xorg.xtrace` vs `mate.xtrace` byte diff on the same scroll event
   revealed four cumulative wire-format gaps + one latent valuator-encoding bug:
   - `flags=0` vs Xorg's `0x00010000` (XIPointerEmulated)
   - `buttons_len=1` vs Xorg's 8 (32-byte button mask)
   - `valuators_len=0` (on button events) vs Xorg's 2
   - scroll-class declared `NoEmulation` but still emitted buttons (contradiction)
   - scroll axisvalue was `delta` (±1) instead of cumulative

   Width + flag fixes were needed for Chrome's pre-sized event-struct
   reader. The cumulative-vs-delta fix was a pre-existing GDK bug
   masked by the missing XIPointerEmulated flag — once GDK correctly
   skipped the emulated buttons, the broken Motion-axis path became
   the only scroll source and Caja got "1 tick then stuck." All five
   fixed together; verified on Chrome, Caja, Firefox, video playback.

### What didn't land

- `fix/dri3-implicit-dmabuf-sync` branch (commits `4011764`, `d965c89`,
  `39bf239` of the original plan docs) — the implicit dma-buf
  sync read-side fence bridge based on a refuted hypothesis. Branch
  preserved as historical record; PRESENT-INSTR diagnostic salvaged
  into the standalone `85ff1e7` commit above. Plan docs
  (`docs/plans/2026-05-29-dri3-implicit-dmabuf-sync.md` and
  `docs/plans/2026-05-29-present-wait-fence.md`) dropped — both
  proposed fixes for what turned out to be a different bug.
- `fix/xi2` first attempt (`7b5461d`, reset from history) — XI_POINTER_EMULATED
  flag alone with a false-verification commit message. Re-landed combined
  with the width and cumulative fixes in `53542c9`.

### Methodology takeaway

For race-y intermittent bugs, **same-binary fail-vs-pass xtrace diff** is
far more informative than Xorg-vs-yserver. The cross-server diff
conflates "different code path" with "different timing"; same-server
isolates timing alone. Saved to memory
([`feedback_same_binary_fail_vs_pass_diff`](../../../.claude/projects/-home-jos-Projects-yserver/memory/feedback_same_binary_fail_vs_pass_diff.md)).

When that's not enough — and for client-specific crashes — **byte-for-byte
Xorg vs yserver event diff** is the second line of attack. Each spec-
allowed-but-different field is a candidate; cumulative pressure on a
strictly-parsing client (Chrome's Ozone X11 layer) needs all of them
matched, not just the ones spec-language calls "MUST."

## Systray applet loop — RESOLVED (2026-06-01, branch `clip-by-children`)

**Status: FIXED and HW-verified on silence.** Both symptoms — the
per-vsync mate-panel notification-area damage storm AND invisible tray
icons — were a single root cause: **yserver never applied
`ClipByChildren` to RENDER paint or the damage it emits.** Tray icons
now render (first time ever) and the loop is gone.

The fix is at the RENDER FillRectangles site
(`process_request.rs`, opcode 26) and clips BOTH halves to the
window's effective region (geometry MINUS mapped `InputOutput`
children), matching Xorg:

- **paint** — `clip_fill_rects_by_children` subtracts mapped child
  rects from the requested fill rects (`nested::subtract_regions`),
  re-encodes wire bytes; an empty result skips the whole op (no
  backend fill, no damage). This is what stops the Clear from wiping
  the embedded icon's backing → icons stay visible.
- **damage** — `accumulate_damage_clip_by_children_to_state`.

Shared child-region helper: `mapped_child_clip_rects` in
`damage_fanout.rs`. Pixmaps and childless windows pass through
unchanged.

**Measured on silence (`yserver-mate-hw-trace`), yserver before → after:**

| Metric | Before | After | Xorg |
|---|---|---|---|
| Total DAMAGE-Notify | 1486 | 146 | (29 to panel) |
| DAMAGE-Notify → panel applet | 1486 | 21 | 29 |
| FillRectangles per tray socket | ~485 | 5–8 | <14 |
| Total FillRectangles | 3114 | 521 | — |
| Trace lines (session traffic) | 91 983 | 43 294 | — |

Roughly half the session's protocol traffic was this one dead loop;
killing it also recovers idle CPU and lowers latency (the
single-threaded core was being woken ~per vsync to service a no-op).

**Open follow-ups (not blocking; the storm is fixed):**

0. **Tray icons intermittently blank / bottom-sliver** — a SECOND,
   distinct tray bug surfaced after the storm fix: COMPOSITE
   manual-redirect paint-routing race (routing set lazily in the scene
   walk, not at `RedirectWindow` time, so a plug that paints before the
   scene walk loses its content). Code-grounded; confirming probe +
   fix direction in `known-issues.md` ("Tray icons intermittently
   blank / bottom-sliver") and the `project_systray_icon_redirect_race`
   memory.


1. The other RENDER paint sites — Composite (~`1592`), CompositeGlyphs
   (~`1414`/`1488`), Trapezoids/Triangles (~`1764`) — still
   `accumulate_damage_full_to_state` with no ClipByChildren on paint.
   Same latent bug class; just not exercised by the tray. Generalize
   the shared helper across them.
2. The CopyArea "skip ClipByChildren subtraction for manually-
   redirected children" workaround at `process_request.rs:~13462` is a
   tray-specific patch reflecting the same gap — review for
   consistency now that the proper machinery exists.
3. Remove the `YSERVER_DAMAGE_BACKTRACE=1` diagnostic in
   `accumulate_damage_to_state` (its emitter-hunt is complete).

The parked `fix/applet` source-picture-redirect branch (10 commits,
tip `b76a537`) is a real Xorg-spec asymmetry but was NOT load-bearing
for either symptom; it stays parked for a future workload that
surfaces it.

---

### Investigation history (preserved)

Long-standing mate-panel notification-area-applet bug:
mate `mate-bee.xtrace` baseline (2026-05-31) — applet receives ~61
DAMAGE-Notify/s vs Xorg's 0.76/s on bee, plus tray icons render
invisible. The original codex-assisted diagnosis identified an
asymmetry: v2's `resolve_dst_picture_for_render` walks through
`KmsBackendV2::resolve_paint_target` for redirect routing, but the
SOURCE counterpart `resolve_picture_for_render` did `store.lookup`
directly and never walked the redirect chain. Hypothesis: source
pictures wrapping a redirected window sample the leaf storage
(empty under Manual redirect) instead of the backing → composite
produces empty output (icons invisible) → applet's FillRect Clear
on the same picture damages the backing → DAMAGE-Notify → applet
wakes → 60 Hz loop. One defect, two symptoms.

Plan executed on the parked `fix/applet` branch
(`docs/superpowers/findings/2026-05-31-render-source-picture-redirect.md`):
10 commits landing
`KmsBackendV2::resolve_source_picture` + Phase 2 wire-up in
`render_composite` + Phase 3 in `render_trapezoids` /
`render_triangles_op` (engine signature gained `src_offset: (i32, i32)`)
+ Phase 4 tray-shape integration test. All 13 added tests pass.
Each commit is atomic + bisectable.

**hw smoke outcome (yoga, X1E / Turnip, 2026-06-01):**

- Tray icons remained invisible.
- Total systray request rate: pre-fix 1338 req/s → post-fix
  1270 req/s. ~5% delta, well within trace-duration noise.
- Xorg-on-yoga reference (same workload, same 4 tray icons):
  7.5 req/s. **yserver is ~170× the Xorg rate** for the same
  systray workload — yoga is NOT an intrinsically hot workload;
  it's a real yserver bug.

**Subsequent code-backed diagnosis (codex, 2026-06-01):**

The actual loop driver is `crates/yserver-core/src/core_loop/process_request.rs:1622`
— RENDER FillRectangles' unconditional
`accumulate_damage_full_to_state(dst_drawable)`. When the applet's
`FillRectangles op=Clear` on `picture(proxy)` lands, yserver damages
the full proxy drawable. The applet has `DamageCreate` on those
proxy/socket drawables (the XEMBED-host pattern for noticing icon
redraws). The applet receives its own DamageNotify → Subtract +
Compose + Clear → repeat at vsync.

In Xorg, the same `Clear` on `picture(proxy)` is a true no-op:
default `subwindow-mode = ClipByChildren`
(`xserver/render/picture.c:719`) plus `miValidatePicture`'s
window-clip-list intersection (`xserver/render/mipict.c:112-118`)
make `pCompositeClip` empty when children fully cover the proxy.
`damagePolyFillRect`'s `TRIM_BOX` reduces the damage box to empty,
and the actual write is also gated by the GC clip — no damage
emitted, icon pixels in the backing preserved across cycles.

The source-picture redirect fix that landed on `fix/applet` IS a
real asymmetry per the Xorg spec, but it's NOT the load-bearing
driver of either symptom on yoga. The Risk Register on the
original plan named this exact outcome as "outcome 2" and called
out ClipByChildren as the likely follow-up. We landed there.

**Process notes worth carrying forward:**

- Multi-symptom diagnoses that elegantly explain everything with
  one defect deserve MORE skepticism, not less. The
  source-picture-fixes-both shape was clean but wrong about
  load-bearing-ness.
- yoga-Claude's mid-investigation pivot ("damage_fanout descends
  into children") was wrong about mechanism — codex's code read
  confirmed `damage_fanout` only ascends; the
  `level_drawable=0x2600011 match_ids=1` lines come from a
  separate `accumulate_damage` call at `process_request.rs:1622`,
  not from descent. The symptom observation was right, the
  mechanism interpretation was wrong.
- Branch parked at `origin/fix/applet` (tip `b76a537`), not
  merged. Source-picture fix is preserved for future workloads
  that surface it; the loop fix is a follow-up plan.
- yserver-core working-tree diagnostic block
  (`YSERVER_DAMAGE_BACKTRACE=1` gate in `damage_fanout.rs`)
  preserved on the WIP commit (`b76a537`). Re-add to working
  tree on the next branch — it's load-bearing for verifying
  the ClipByChildren fix.

**Findings doc:** `docs/superpowers/findings/2026-05-31-render-source-picture-redirect.md`
(post-mortem on the parked branch).

**Next direction (to be planned next session, probably on
silence):** ClipByChildren-aware FillRectangles in v2's
RENDER paint paths. Specifically:

1. At `process_request.rs:1622` (and the matching sites for
   `render_composite`, `render_trapezoids`, etc.): the actual
   paint AND the damage emit need to be gated by the picture's
   effective clip-by-children region. Damage-only gating stops
   the loop but leaves icons flickering (Clear still wipes the
   backing every cycle). Paint-gating preserves the icon
   pixels — both halves are needed.
2. The existing CopyArea "skip ClipByChildren subtraction for
   manually-redirected children" workaround at
   `process_request.rs:13462` is a tray-specific patch that
   probably reflects the same underlying gap. Worth reviewing
   for consistency once the proper ClipByChildren machinery
   lands.
3. Re-test on bee (the platform where the original ~80×
   divergence was measured) as the load-bearing validation.
   yoga remains the rate-canary post-fix.

## GLX texture-from-pixmap (branch `feat/glx-texture-from-pixmap`, 2026-06-10)

**Status: TFP IN USE end-to-end, HW-verified on yoga (X1E/Turnip) and bee
(6900HX/RADV).** `GLX_EXT_texture_from_pixmap` — the live-texture compositing
path Compiz / picom-glx / muffin need (no copy-upload fallback). Unblocks
`project_compiz_is_required`.

Spec/plan:
`docs/superpowers/specs/2026-06-09-glx-texture-from-pixmap-design.md`
and `docs/superpowers/plans/2026-06-09-glx-texture-from-pixmap.md`
(post-implementation findings appended to the plan). Root-cause findings:
`docs/superpowers/findings/2026-06-09-glx-tfp-radv-export-rootcause.md`.

**What landed (four components + the unlock):**
- **Phase 0 — exportable image.** `allocate_exportable` (`kms/vk/target.rs`)
  allocates a dma-buf-exportable VkImage. Tiling is **LINEAR-preferred,
  modifier-fallback**, cached per `VkContext::tfp_tiling_strategy`
  (`0eb7432`): Turnip needs LINEAR (UBWC keeps compression metadata in driver
  caches that don't reach the dma-buf on same-GPU share → frozen snapshot);
  RADV rejects LINEAR+COLOR_ATTACHMENT+dma-buf so falls through to modifier.
  (The original modifier-first default was wrong on Turnip.)
- **Phase 1 — DRI3 `BuffersFromPixmap` (op 8) export.** Un-deferred; emits
  per-plane fd/stride/offset + the driver-chosen DRM modifier, threaded
  `ExportableImage → Storage::export_modifier → reply`. op-3 delegates to it.
  Also fixed scanout's modifier-BO layout query to `MEMORY_PLANE_0` aspect.
- **Phase 2 — dma-buf sync.** `IMPORT/EXPORT_SYNC_FILE` ioctls wired + firing
  (GL-reads-while-we-write hazard); correct, but were NOT the Turnip unblocker
  (LINEAR was).
- **Phase 3/4 — GLX surface + DRI3 plumbing** (pre-existing on the branch).
- **THE UNLOCK — GLX fbconfig/visual matchability (`061aa131`).** mesa's GLX
  dri3 *screen* creation failed `No matching fbConfigs or visuals found`
  (upstream of any export — the plan's "GLX surface is correct" premise was
  wrong). `driConfigEqual` (mesa `src/glx/dri_common.c` attribMap)
  scalar-compares the server's config against the client driver's
  `__DRIconfig`; three of yserver's synthesized attrs didn't match radeonsi:
  depth-24 `alpha 0→8` / `buffer_size 24→32`, depth-24 `BIND_TO_TEXTURE_RGBA
  0→1`, and `BIND_TO_TEXTURE_TARGETS 2D|RECT → GLX_DONT_CARE` (DONT_CARE is
  the matcher's wildcard; the only portable value). Diagnosed by dumping
  radeonsi's live configs via `tools/glx-cfgdump.c`.

**Wire-level proof TFP is live (not copy-upload fallback), bee xtrace:**
6× `glXCreatePixmap` + **5× DRI3 `BuffersFromPixmap` (op 8)** + 5×
`GetSupportedModifiers` + 5× `PixmapFromBuffers`. Note `glXBindTexImageEXT`
does NOT appear in the X trace — under DRI3 it's handled client-side by mesa
(re-sampling the already-imported dma-buf), so the wire-level TFP-in-use
signal is the op-8 export count; the per-frame Bind shows only in a
client-side apitrace (yoga session: 86× Bind / 82× Release).

**Stale-frame fix was SEPARATE and upstream (master `8b93ce6`).** The
cinnamon-settings stale-pane repro was a DAMAGE-emission bug, not TFP:
`damage_fanout.rs` applied `NonEmpty`'s one-shot gate to all levels, but
muffin uses `BoundingBox` (level 2) which per the X11 DAMAGE spec + Xorg
`damageext.c:136-153` must emit on EVERY paint. TFP alone would not have
cured it.

Validation: `cargo test -p yserver-core --lib` 721/721, `-p yserver --lib`
441/441, clippy + fmt clean. **Open follow-ups (non-blocking):**
`shaderDemoteToHelperInvocation` VVL error (latent, also flagged under
MIT-SCREEN-SAVER above), and `vkDestroySemaphore`-in-use VVL errors during
the live GL-client load.

## Animated cursors (branch `feat/anim-cursor`, 2026-06-10)

**Status: RENDER `CreateAnimCursor` animates on KMS v2, HW-verified on bee
2026-06-10.** Previously the cursor was frozen on the first frame of an
animated cursor (the `XFixes::GetCursorImage` static-capture path was the
only consumer). ynest is unchanged — animated cursors degenerate correctly
to the static first frame (host X11 does not support animated cursors via
the same protocol path). Full test suite (`cargo test --locked`) and
`cargo clippy` + `cargo +nightly fmt --check` clean.

## v1 → v2 transition

The v1 model (per-window mirrors + scanout-walk) hit a structural
wall: compositing WMs (xfwm4 with compositing, picom, xcompmgr)
paint to root or COW, but yserver's scanout never displays root's
mirror. T1-T4 of the Manual-redirect plan made the
`NameWindowPixmap → BadAlloc` symptom go away but couldn't make
the compositor's paint visible — the model itself was the
blocker.

v2 replaces the rendering layer (not the protocol / input / WM /
KMS-setup layers) with a four-component core:

- `PlatformBackend` (HW + OS surface)
- `DrawableStore` (storage + lifetime + damage)
- `RenderEngine` (paint ops into storage)
- `SceneCompositor` (composed output pass with damage-clipped
  redraw + buffer-age correctness)

Ships as a **parallel implementation** `KmsBackendV2`, alongside
the existing `KmsBackend` (v1). `YSERVER_RENDER_MODEL` env var
picks at startup. Both embed a shared `KmsCore` for protocol
bookkeeping (XID maps, window/pixmap/font/cursor metadata,
COMPOSITE redirect records, SHAPE regions, picture records — no
Vk / GPU types).

End-goal: yserver flies on non-ancient hardware. v2's job is to
be the substrate that makes reaching that goal possible.

## Stages

Per the spec (`docs/superpowers/specs/2026-05-15-rendering-model-v2.md`).

### Done

- [x] **Stage 1a — `KmsCore` extraction.** Landed 2026-05-16
  (`56ad631`). ~30 protocol-bookkeeping fields moved from
  `KmsBackend` into a new `KmsCore` struct. Pure refactor; v1
  behaviour bit-identical. Hardware smoke green
  (`just yserver-xfce-hw` confirms no regression).
- [x] **Stage 1b — `KmsBackendV2` skeleton + startup selector.**
  Landed 2026-05-16 (`982f1eb`). Sibling backend embedding the
  same `KmsCore`; all 118 `Backend` trait methods stubbed with
  once-per-method `v2: <method> not yet implemented` warn.
  `YSERVER_RENDER_MODEL=v1` (default) → `KmsBackend`;
  `=v2` → `KmsBackendV2`. Wires `kms::dispatch::KmsBackendKind`
  selector + shared `platform_init` helper. Hardware smoke
  green: v1 unchanged, v2 boots through capability queries +
  logs gaps on first paint.

### Done (continued)

- [x] **Stage 2 — minimal-Vk correct baseline.** Plan landed
  2026-05-16 (`88d3f3d`) after three codex review rounds; six
  substages 2a–2f. Cross-cutting concepts: two-sync-object model
  (FenceTicket for CPU lifetime + per-ScanoutBo export semaphore
  for KMS IN_FENCE_FD), image-layout state machine per drawable,
  compose-after-paint via same-queue submit order + in-CB barrier
  (zero `vkQueueWaitIdle` on hot path), v2-native RenderBatch
  (not v1's PaintBatch), compose-read consumer tracking on
  FenceTicket Rc.
  - [x] **2a — PlatformBackend real.** Landed 2026-05-16
    (`6f3f423`). Real DRM/Vk/libinput owner replaces the flat
    field set from Stage 1b. FenceTicket + FencePool (recyclable
    VkFence allocator), per-BO BoGenerationEntry tracking
    (last_present_generation + content_invalidated) parallel to
    ScanoutBoPool's BoState, ScanoutBoToken + PageFlipRetirement
    + invalidate_bo + record_present + commit_bo_present hooks.
    KmsBackendV2 delegates fb_dimensions/randr_outputs/take_input_ctx/
    disable_output/poll_fds through it. Paint paths still log
    gaps; v1 untouched. 11 v2 unit tests + 297 yserver tests green;
    clippy clean.
  - [x] **2b — DrawableStore real.** Landed 2026-05-16
    (`4bda93d`). Real storage + lifetime + damage bookkeeping:
    DrawableId/DrawableKind, Storage (Vk image + layout tracker),
    RegionSet, Drawable with refcount + scene_participating + the
    two damage lists per I5 + presentation_damage_epoch for
    snapshot/ack + last_render_ticket for I6a retirement. allocate
    / lookup / incref / decref → RetireDecision,
    set_scene_participating (clears unpresented presentation
    damage + bumps epoch per codex round 1 point 5), damage,
    peek/ack_presentation_damage with the epoch-survival rule,
    touch_render_fence, poll_pending_retire. Storage allocation
    split from metadata so test fixtures (no VkContext) and
    production paths flow uniform. 14 new unit tests; backend
    wiring of allocation methods (create_pixmap etc.) lands
    incrementally across Stages 2c–2d.
  - [x] **2c — RenderEngine minimal (fill / put_image / get_image).**
    Landed 2026-05-16. Three Vk paint ops on the v2 path:
    `vkCmdClearAttachments`-driven fill_rect; staging-buffer
    `vkCmdCopyBufferToImage` put_image (depths 1/8/24/32 with
    MSB-first depth-1 unpack); synchronous `vkCmdCopyImageToBuffer`
    get_image. Each op self-contained — one CB + one
    FenceTicket per op (per-batch coalescing deferred to Stage 5);
    `submitted` deque retires on signal; `get_image` is the only
    `wait` path. `create_pixmap`/`free_pixmap`/`fill_rectangle`/
    `poly_fill_rectangle`/`put_image`/`get_image` wired through
    KmsBackendV2 → engine → store. Offscreen acceptance: 3
    Vk-backed roundtrip tests (depth-32 PutImage→GetImage,
    fill→GetImage, PutImage-then-fill) passing under lavapipe.
    11 logic-only unit tests for byte-stride math + clipping.
    v1 path unchanged.
  - [x] **2d — copy_area + scene graph + blit pipeline.**
    **Part 1** (`6151e34`): RenderEngine `copy_area` with
    disjoint + same-image-scratch paths. 2 Vk-backed acceptance
    tests under lavapipe.
    **Part 2 landed 2026-05-16**: SceneCompositor real with
    v1's `CompositorPipeline` reuse, per-output
    `CompositePoolRing`. Window lifecycle wired on KmsBackendV2
    — `register_top_level` / `register_subwindow` /
    `create_subwindow` / `configure_subwindow` /
    `map_subwindow` / `unmap_subwindow` / `destroy_subwindow` /
    `reparent_subwindow`, all maintaining `windows_v2` map +
    `DrawableStore` allocation/decref + `scene_participating`
    flip + scene-structure-dirty bumps. `composite_and_flip` /
    `maybe_composite` / `mark_dirty` / `on_page_flip_ready`
    wired through `scene.tick` / `scene.handle_page_flip_complete`
    + engine retirement + store retirement. Full-redraw every
    tick; bg_pixel is the compose clear color; cursor + bg_pixmap
    deferred (Stage 3/4). 36 unit tests + 5 Vk-backed
    integration tests passing under lavapipe.
    Hardware smoke for first-visible-scanout pending — Stage 2f
    user-run smoke covers it.
  - [x] **2e — Buffer-age clipping + I6b retirement + failed-flip
    recovery.** Landed 2026-05-16. `BufferAgeRing` per output,
    `pick_repaint_region` algorithm (full-redraw fallback on
    invalidated BO / fresh BO / history loss; clipped repaint
    otherwise). `OutputSceneState` tracks
    `scene_structure_damage` + `pending_repaint_after_failed_submit`
    as `RegionSet`s with the transactional snapshot/ack rule
    (codex round 2 point 2). v2-specific `record_compose_v2`
    function forks v1's `record_and_present_composite` to add
    `loadOp=LOAD` + clip-region scissor for buffer-age paths.
    9a (queue-submit failed) and 9b (atomic-commit failed)
    recovery paths share descriptor-pool slot release + repaint
    deferral; only 9b invalidates the BO's content tracking.
    `handle_page_flip_complete` subtracts submitted snapshots
    from live state (post-submit damage survives) and pushes
    output damage onto the history ring.
    6 new unit tests for ring trim / history-window math /
    repaint picker fallback cases. Stage 2f's synthetic harness
    is the load-bearing buffer-age oracle test (deferred).
  - [x] **2f — Telemetry + acceptance harness + hardware smoke.**
    **Telemetry + acceptance landed 2026-05-16**:
    `kms::v2::telemetry::Telemetry` owns per-second counter
    bucket + lifetime aggregates per spec §"Required counters".
    Counter sites wired (paint_submit on fill/put/copy success,
    one_shot_submit + fence_wait on get_image, composite_submit
    on scene tick, frame_present on page-flip retirement,
    storage_allocation + image_view_create on pixmap/window
    alloc). `YSERVER_LOOP_TELEMETRY=1` enables the per-second
    summary line via `maybe_emit` from `maybe_composite`.
    `crates/yserver/tests/v2_acceptance.rs` ships 3 Vk-backed
    acceptance tests (PutImage→GetImage byte-identical;
    fill+gradient compose oracle; CopyArea disjoint oracle;
    telemetry-lifetime assertion confirming `vk_queue_wait_idle
    == 0`), driving `KmsBackendV2` through the `Backend` trait
    surface. Functionally equivalent to the plan's "synthetic
    harness binary" minus the X11 protocol encoding layer —
    correctness is at the Backend-trait boundary, not protocol
    bytes. `KmsBackendV2::for_tests_with_vk` constructs a live-Vk
    fixture for these. 4 lib telemetry unit tests + 3 acceptance
    tests all green under lavapipe.

    **vng smoke under Venus passthrough (2026-05-16)** —
    `just yserver-v2` / `just yserver-v2-fvwm3-xterm` recipes
    added, run via `-display egl-headless,gl=on` (headless) or
    `gtk,gl=on` (when host has DISPLAY / Xwayland). Verified
    end-to-end in vng:
      - `driver_id=MESA_VENUS`, `1 scanout pools live`,
        `first pageflip complete on output 0 (bo 0)` — Stage 2d
        atomic-flip path lives on Venus-exported dma-buf scanout.
      - `xdpyinfo` (post `xkb_proxy` fix, see below) returns a
        full reply — 16 advertised extensions, depths, screen
        info.
      - `xsetroot -solid red`/`green` drives **7 composite_submits
        + 7 frame_present_count in a 1s telemetry window**,
        `vk_queue_wait_idle/s=0` holds throughout.
      - **Stage 2e 9b atomic-commit-failed recovery fires live**
        under back-to-back composes racing the vblank
        (`atomic commit failed ... Device or resource busy; BO
        invalidated`); the scene loop recovers cleanly and
        keeps going. The recovery path is verified outside the
        unit-test scaffolding.

    **`xkb_proxy` wired in v2** (`b001911`, 2026-05-16). The
    Stage-1b stub returned `Ok(None)` for every XKB minor
    opcode, which kills any Xlib-based client at the XKEYBOARD
    UseExtension handshake — verified: xterm, xeyes, xsetroot,
    xdpyinfo all disconnected silently under the old stub.
    Since `KmsCore.xkb_keymap` is shared with v1 and the
    `kms::xkb::reply_*` helpers are `pub(super)`, v2 mirrors
    v1's body verbatim. This was the hidden blocker for any
    real-client smoke: without it, hardware smoke on bee + fuji
    would have produced "boot + first pageflip" and nothing
    more, identical to the pre-fix vng result.

    **Known polish item (Stage 5 territory)**: under rapid
    back-to-back composites the scene tick can pick a Free BO
    and submit before the prior flip retires, causing KMS to
    return EBUSY on the second `present_scanout` (9b path).
    Recovery handles it correctly (BO invalidated + repaint
    deferred) but the warning is noisy. Fix is to gate
    `tick_one_output` on per-output flip-pending state so we
    only submit when we know KMS will accept; tracked for the
    perf-plans cycle on top of v2.

    **Hardware smoke on bee — green 2026-05-16.**
    `YSERVER_RENDER_MODEL=v2 just yserver-v2-xsetroot-hw` on
    bee (RDNA2 / RADV, 2560x1440) cycles through 11 solid
    colors with `xsetroot -solid <color>`. Two hardware-only
    bugs surfaced + fixed during the run:
      - `bc6718a` — **per-output flip-pending gate.** On RADV
        at 2560x1440, mate-session's connect-flurry fires
        composite-after-composite faster than vblank; KMS only
        allows one pending atomic commit per CRTC and returns
        EBUSY on each subsequent submit. The 9b recovery path
        invalidated every BO faster than they could retire, so
        no BO ever landed → frozen at the boot frame. Fix
        skips `tick_one_output` when `state.pending_acks` is
        non-empty; scene_structure_dirty stays set so the next
        tick (post page-flip-complete) picks up deferred
        damage. KMS submit rate is now structurally bounded to
        one flip per vblank per output.
      - `3d90a0c` — **empty-scene Clipped/LOAD bug.** With the
        flip-pending gate in place, compose ran cleanly (9
        composite_submits/s + 9 frame_present/s) but the
        screen stayed black after xsetroot. Buffer-age picked
        `Clipped` (loadOp=LOAD) once the history ring had
        enough generations; `scene.draws` was empty (xsetroot
        only mutates root.background_pixel — no top-level
        windows), so LOAD preserved each BO's pre-update black
        and we drew nothing on top of it. Force `Repaint::Full`
        whenever the scene has zero draw entries so loadOp=CLEAR
        paints the current `bg_color`. Stage 4's root storage
        makes the empty-scene case rare again.

    **Real client smoke** (xterm/xeyes/xdpyinfo/xsetroot)
    requires the `xkb_proxy` fix from `b001911`. Without it,
    Xlib clients abort at the XKEYBOARD UseExtension
    handshake; with it, xdpyinfo returns a full reply and
    xsetroot drives `bg_color` flips per the bee result above.

    **Stage 2 effectively closed.** mate/xfce/xfwm4 will not
    paint until Stage 3 (RENDER + glyphs + fonts) lands —
    they abort during their first open_font /
    render_create_picture calls and never reach
    set_container_background_pixel-equivalent paint paths.
    That's expected per spec; Stage 2's job was the substrate.

### In progress

- [x] **Stage 3 — RENDER + glyphs coverage.** Closed
  2026-05-17. Plan landed 2026-05-16 (`142cda8`) after four
  codex review rounds; six substages 3a–3f.

  Plan: `docs/superpowers/plans/2026-05-16-stage-3.md`.

  Cross-cutting concepts: atlas-fence ownership (drops v1's
  per-glyph `queue_wait_idle` by routing uploads through
  per-call `BatchUploadArena` slices owned by `SubmittedOp`,
  with same-graphics-queue submission ordering as the GPU
  dependency and `atlas_last_upload_ticket` cloned onto every
  consume for CPU lifetime); picture-record split between
  `KmsCore` and `RenderEngine`; clipping-domain separation
  (RENDER ops consult picture clip only; Core ops consult GC
  clip only; per-rect scissoring for multi-rect clips
  replaces v1's union-bbox); damage op-aware override for
  destructive PictOps + `GXclear`-class GC.functions;
  `drawable_view_cache` keyed on
  `(DrawableId, SamplerConfig, SwizzleClass)`.

  Acceptance gates: rendercheck parity, real-app smoke matrix
  (xterm/xclock/xeyes/gedit/MATE/xfce4/xfd + xterm-tail
  terminal-text load), bee 30-min stability run, fuji perf
  gates split into correctness-hard-fail (no
  `vk_queue_wait_idle/s` outside `get_image`,
  `composite_glyphs_dropped_unsupported == 0` across smoke
  matrix unless whitelisted, etc.) and headroom-observed-and-
  recorded (≤ 2× v1 envelope per workload).

  - [x] **3a-telemetry primer** — `atlas_intern/s`,
    `glyph_uploads/s`, `glyphs_dropped_atlas_full` (lifetime),
    `composite_glyphs_dropped_unsupported` (lifetime + per-s,
    sites wired in 3d), `disjoint_readback_count` (per-s,
    sites in 3c). Landed 2026-05-16 (`5d88295`). Counter
    storage + `record_*` hooks + emitter line additions; no
    call sites yet. Pure additions; no v1 path touched.
  - [x] **3a-atlas+text** — landed 2026-05-16 (`459da11`). New
    `kms::v2::glyph_atlas::V2GlyphAtlas` forks v1's atlas to
    drop the persistent staging buffer; each upload owns its
    own `StagingBuffer` slice for the lifetime of its
    `SubmittedOp` (`FenceTicket`-gated). `RenderEngine` grows
    `glyph_atlas` + `text_pipeline` + `atlas_last_upload_ticket`;
    every atlas-sampling op clones the latest upload ticket
    onto its own `SubmittedOp.atlas_ticket` (CPU-side lifetime
    gate; same-graphics-queue submission ordering is the GPU
    dependency). `record_text_run` generalized to a
    `TextRunTarget` trait so both v1 `DrawableImage` and v2's
    `StorageTextTarget` (a borrow over v2's `Drawable` storage
    fields) flow through the same recorder. `KmsBackendV2`
    `open_font` / `close_font` mirror v1's body (KmsCore owns
    FontLoader + fonts already); `image_text8`/`image_text16`
    parse + lower a background fill via `engine.fill_rect`
    then call `engine.image_text`; `poly_text8`/`poly_text16`
    iterate TextItem8/16 with inline `0xFF` font-change items
    rotating `core.current_font`. Telemetry sites:
    `record_atlas_intern` / `record_glyph_upload` /
    `record_glyph_dropped_atlas_full` driven from the engine's
    returned `ImageTextStats`. 5 new tests (1 logic + 4
    Vk-backed under lavapipe): back-to-back-upload-no-
    corruption (load-bearing per codex round 1),
    image_text_run_records_damage, atlas_intern_uses_fence_ticket,
    atlas_full_drops_glyph_and_increments_counter,
    v2_poly_text8_font_change_advances_current_font. All
    211 yserver lib tests + 9 ignored Vk tests pass under
    lavapipe; clippy clean. **Plan claim that 3a unlocks
    xclock/xeyes was wrong** — both of those use Xrender for
    their analog/eye geometry and won't render until 3c–3e;
    Core-text-only apps (twm labels, fvwm decorations) are the
    actual 3a smoke surface. FreeType-path real-app text
    correctness gates land at 3f via xterm + gedit.
  - [x] **3b — picture records + pipelines.** Landed
    2026-05-16 (`4a01e68`).
    `KmsCore.pictures: HashMap<u32, PictureRecord>`
    added with v2-side `PictureRecord` enum (`Drawable` +
    `SolidFill` + `LinearGradient` + `RadialGradient` variants,
    plus `PictureFilter` for nearest/bilinear/convolution) and
    `GradientStop` helper. `KmsBackendV2` promotes every
    `render_create_picture` / `render_change_picture` /
    `render_free_picture` / `render_create_solid_fill` /
    `render_create_{linear,radial}_gradient` /
    `render_create_glyphset` / `render_free_glyphset` /
    `render_add_glyphs` / `render_free_glyphs` /
    `render_set_picture_clip_rectangles` / `_filter` /
    `_transform` stub to a real record on `KmsCore.pictures`
    (or `core.glyphsets`). 13 RENDER value-mask bits (CPRepeat
    through CPComponentAlpha) flow through a shared
    `change_picture_apply_mask` helper; gradient bodies parse
    endpoints + stops; clip-rectangles pre-shift by the
    clip-origin; filter names map by ASCII (`nearest`/`fast` →
    Nearest, `bilinear`/`good`/`best` → Bilinear,
    `convolution` → Convolution). DrawableStore refcount
    raised on `render_create_picture` against a wrapped
    Drawable, dropped on `render_free_picture` — `free_pixmap`
    now survives so long as a picture still references the
    pixmap (verified). `RenderEngine` grows a
    `picture_paint: HashMap<u32, PicturePaintState>` slot with
    `Empty` placeholder; `render_free_picture` calls
    `engine.picture_paint_remove` so the teardown hook is in
    place for 3c's gradient LUT lazy-build. `parse_add_glyphs`
    promoted from v1's `pub(super)` to `pub(crate)` so v2
    reuses it verbatim. No paint side effects yet — Stage 3c
    lights up `render_composite`. 5 new unit tests: lifecycle
    (every value-mask bit), drawable-refcount blocks
    free_pixmap, solid-fill stores wire color as-is (v1-parity
    against rendercheck premul convention), linear gradient
    parsing, clip-rectangles pre-shift. 216 yserver lib tests
    + 9 Vk-backed ignored tests pass under lavapipe; clippy
    clean. Application smoke unchanged (3b doesn't draw); RENDER
    paint apps stay broken until 3c.
  - [x] **3c — `render_composite` + `render_fill_rectangles`.**
    Standard PictOps + Saturate + Disjoint/Conjoint shader
    blend; per-rect picture-clip scissoring; self-composite
    aliasing routed through alias-readback scratch.
    - **3c.1 landed 2026-05-16 (`bcca8a3`)** — foundation only.
      `RenderEngineInner` grows `render_pipelines`,
      `solid_src_image`, `solid_mask_image`, `white_mask_image`,
      `dst_readback`, `drawable_view_cache` slots (lazy);
      `ensure_render_assets` builds them on first paint;
      `notify_drawable_retired` evicts cached views;
      `SubmittedOp.descriptor_arena` retires per-op pools.
      `record_render_composite` is now generic over a new
      `CompositeTarget` trait (impl'd for v1's `DrawableImage`
      and v2's `StorageTextTarget`). No new dispatch. v1 paths
      bit-identical.
    - **3c.2 landed 2026-05-16 (`ccac8c9`)** — paint bodies +
      wiring + telemetry. `RenderEngine::render_composite` /
      `render_fill_rectangles` are real: lazy ensure-assets,
      pipeline cache lookup, view cache for src/mask, synthetic
      1×1 scratch clears, dst_readback for Disjoint/Conjoint,
      per-rect picture-clip scissor (plan §4 deviation from v1's
      union-bbox shortcut — `record_render_composite` now takes
      a scissor slice). `KmsBackendV2::render_composite` /
      `render_fill_rectangles` resolve picture records from
      `KmsCore.pictures` and dispatch; `disjoint_readback_count`
      telemetry primer wired live. Three `kms::backend` helpers
      (`repeat_to_shader_const` / `compose_affines` /
      `pixman_transform_to_affine`) promoted to `pub(crate)` so
      v2 reuses verbatim.
    - **3c.3 landed 2026-05-16** — self-alias scratch routing
      + 7 Vk-backed acceptance tests under lavapipe. New
      `RenderEngineInner.src_alias_readback: DstReadback`
      slot (sibling to `dst_readback`, same growable per-format
      scratch shape). `render_composite` detects
      `src.drawable_id() == dst_id` (or same for mask), pre-allocates
      the alias scratch + extracts its sampled view, then in the
      per-op CB issues `record_copy_from` (dst → alias scratch →
      SHADER_READ_ONLY) before `record_render_composite`. The
      composite descriptor binds the alias view as `src_tex` /
      `mask_tex` in place of dst's own drawable view; Vulkan
      can't sample an image while it's bound as a color
      attachment in the same draw, the scratch breaks the alias.
      `CompositeStats.used_src_alias_scratch` is the observable
      signal. 7 acceptance tests added — 6 in
      `kms::v2::engine::tests::` (`render_composite_over_renders
      _alpha_blended`, `_picture_clip_per_rect`,
      `_solid_fill_source_path`,
      `_disjoint_clear_uses_readback`, `_self_alias`,
      `render_fill_rectangles_src_clears_to_color`); the
      seventh, `v2_render_composite_no_gc_clip_leak`, lives in
      `tests/v2_acceptance.rs` because the "GC clip must not
      leak into RENDER paint" property is a Backend-trait
      invariant (engine has no GC-clip notion). Gradient source
      still bails to 3e. 216 lib tests + 15 ignored v2-engine Vk
      tests + 4 v2_acceptance tests all green under lavapipe;
      clippy pedantic clean for the touched lines.
  - [x] **3d — `render_composite_glyphs` + glyphsets.** Landed
    2026-05-16. v1-parity scope: PictOp Over + SolidFill source
    + A8/A1/ARGB32-as-A8 glyphsets. Fixes v1's latent
    `_clip unused` bug (`kms::backend.rs:5313`) — the dst picture
    clip is now honoured via per-rect scissoring, plan §4.

    `record_text_run` factored into a single-scissor convenience
    wrapper + `record_text_run_scissored` that takes a
    `&[vk::Rect2D]` slice. Same `cmd_begin_rendering` →
    loop `set_scissor` + glyph-draw batches → `cmd_end_rendering`
    shape; v1's existing `record_text_run` site stays at
    full-extent scissor via the wrapper. New
    `RenderEngine::composite_glyphs` mirrors `image_text`'s
    atlas-intern path (same key namespace, atlas_last_upload_ticket
    discipline, FenceTicket-gated per-glyph staging buffers); the
    new `CompositeGlyphInput` borrows pre-A8 glyph pixels from
    `KmsCore.glyphsets` or a per-call A1→A8 scratch.
    `KmsBackendV2::render_composite_glyphs` parses the items
    stream (8-byte elements + inline `0xFF 0 0 0 new_gs_xid`
    glyphset-change form, ids 1/2/4 bytes per CompositeGlyphs8/16/32
    minor), looks up each glyph from `core.glyphsets`, A1→A8
    expands per v1's MSB-first bit order, then calls into the
    engine. Two-pass parse avoids a borrow conflict on the
    A1-expansion Vec (the inner Vec<u8>'s heap buffers are stable
    through outer-Vec pushes, but the borrow checker doesn't
    track that — pass 1 fills the scratch + records indices, pass
    2 resolves slices). Gate: op != Over OR source not SolidFill
    bumps `composite_glyphs_dropped_unsupported`; stale handles
    (picture / glyphset / dst drawable) log gap + return Ok
    without bumping (protocol errors, not unsupported features).
    Telemetry sites: atlas_intern, glyph_uploads,
    glyphs_dropped_atlas_full, paint_submits — same shape as
    image_text.

    3 unit tests: `v2_composite_glyphs_unsupported_op_drops`,
    `v2_composite_glyphs_non_solidfill_source_drops` (uses a
    LinearGradient source so the gate fires at the source-type
    check, not a stale-handle path),
    `v2_composite_glyphs_inline_glyphset_change_parsed` (asserts
    Over+SolidFill stays in-envelope when the items stream
    rotates the active glyphset mid-run). 1 Vk-backed
    acceptance: `v2_composite_glyphs_clip_intersects_picture` —
    paints two 4×4 white glyphs across an 8×4 blue dst with a
    4×4 top-left clip; asserts left half white, right half blue.
    This is the v1-bug-fix gate — v1 paints both glyphs.
    219 lib tests + 15 ignored v2-engine Vk tests + 5
    v2_acceptance tests all green under lavapipe.
  - [x] **3e — trapezoids + triangles + `copy_plane`.** Landed
    2026-05-16 in two substages.

    **3e.1 — copy_plane (`dc3853d`).** GXcopy scope: pull src wire
    bytes via `engine.get_image`, classify each pixel by
    `(pixel & plane) != 0` into fg/bg rect lists, drive
    `poly_fill_rectangle` bg-first then fg. Depths 1/8/24/32
    supported via per-depth wire row-stride + pixel extraction
    (MSB-first bit unpacker for depth-1). Non-GXcopy logs a gap +
    skips (Stage 3f LogicFillPipeline). xfd/xfontsel are the
    canonical callers and both use GXcopy.

    **3e.2 — trapezoids + triangles (TrapPipeline port).** New
    `trap_pipeline: Option<TrapPipeline>` + `mask_scratch:
    Option<MaskScratch>` slots on `RenderEngineInner`, lazy-init
    via `ensure_trap_assets`. New engine method
    `render_traps_or_tris(prim_kind, instance_data, instance_count,
    bbox, ...)` ports v1's `try_vk_render_traps_or_tris`
    (kms/backend.rs:4500) into v2's per-op CB shape:
      1. Allocate per-call `StagingBuffer::new_with_usage(...,
         VERTEX_BUFFER)` (sibling to the existing `TRANSFER_*`
         constructor) sized for `instance_count × stride`; memcpy
         the wrapper-cooked instance bytes in.
      2. `mask_scratch.ensure_image_size_returning_old(bbox_w,
         bbox_h)` — retired old image currently dropped on the
         floor (same shape as `dst_readback` grow-leak; flagged
         in the `mask_scratch` doc note for Stage 5 polish).
      3. Trap rasterize phase inside the CB:
         mask → COLOR_ATTACHMENT, `begin_rendering(mask_view,
         LOAD_OP_CLEAR)` at `(0,0)..(bbox_w, bbox_h)`, bind
         trap-or-tri sibling pipeline + vertex buffer, push
         `TrapDrawPushConsts`, set viewport + scissor, draw
         `(4, instance_count)`, end_rendering, mask
         → SHADER_READ_ONLY.
      4. Composite phase: `needs_full_dst` op set (Clear/Src/etc.
         and every Disjoint/Conjoint variant) drives a full-dst
         draw with `mask_off = -bbox`; other ops draw only the
         bbox. dst_readback snapshot fires for Disjoint/Conjoint.
         Goes through the existing `record_render_composite` with
         the scratch view bound as `mask_tex`, `REPEAT_NONE` so
         out-of-bbox samples yield mask=0. Per-rect picture-clip
         scissoring (plan §4) honoured at the composite stage.
      5. Push the `SubmittedOp` with the instance buffer in
         `staging` so its retirement releases the upload buffer.

    Out-of-scope at 3e.2: gradient sources (Stage 3e gradient
    work is risk-listed for follow-up), src self-alias scratch
    (rare in trap workloads), all the broader op coverage
    Disjoint/Conjoint already accepts via the existing pipeline.

    Backend wiring: `KmsBackendV2::render_trapezoids` /
    `render_triangles_op` decode wire bytes (40 B traps; 24 B
    triangles via minor 11/12/13 dispatch), apply `(x_off, y_off)`
    in 16.16 fixed-point, compute bbox via the existing
    `trapezoid_bbox` / `triangle_bbox` helpers, pre-pack instance
    data, and call into the engine.

    Tests: 2 unit (`trapezoid_decoder_x11_wire_layout`,
    `triangle_to_trap_degenerate`) + 1 Vk-backed acceptance
    (`v2_render_trapezoids_renders_filled_rect` — axis-aligned
    4×4 trap with `Over` + SolidFill source, interior red over a
    blue dst). 221 lib + 15 ignored v2-engine Vk + 7
    v2_acceptance tests all green under lavapipe.
  - [~] **3f — Core remainder + GC.function + planemask +
    acceptance.** Substaged for incremental landing.
    - [x] **3f.1 — poly_* + fill_poly + poly_fill_arc landed
      2026-05-16.** `poly_line` / `poly_segment` /
      `poly_rectangle` / `poly_arc` / `poly_point` /
      `poly_fill_arc` / `fill_poly` all real on KmsBackendV2.
      `bresenham_segment` / `scanline_fill_polygon` /
      `clip_rects_to_image` / `read_i16_pair` / `read_rect`
      promoted from v1's free fns to `pub(crate)` and reused
      verbatim — wire-byte parsing + rasterisation is
      v1-identical, so rendercheck results carry across. v2
      grows `current_clip_rects_in_dst_space` +
      `intersect_with_current_clip` (mirrors v1) +
      `drawable_dims_v2` + `fill_solid_rects`; the latter is
      the shared "lower a list of solid rects to
      `engine.fill_rect`" lowering, with non-GXcopy
      `GcFunction` logged as a gap until 3f.2 lands
      `LogicFillPipeline`. **v1 latent bug fixed in v2 (codex
      plan §4):** v2's `fill_rectangle` + `poly_fill_rectangle`
      now intersect with `KmsCore.current_clip` before
      submitting; v1 has the same call path but bypasses the
      clip helper, so Core paint silently overflows the GC
      clip there. 3 new unit tests:
      `poly_line_origin_mode_offsets_correctly`,
      `fill_poly_scanline_correctness`,
      `poly_fill_rectangle_honours_gc_clip`. 224 lib tests +
      17 ignored v2 Vk tests + 7 v2_acceptance tests all green
      under lavapipe.
    - [x] **3f.2 — LogicFillPipeline landed 2026-05-16.**
      v1's `LogicFillPipelineCache` reused verbatim (no fork —
      the `vk::Format`-bound cache + `(GcFunction, opaque_alpha)`
      sub-key are already format-agnostic). `RenderEngineInner`
      grows `logic_fill_caches:
      HashMap<vk::Format, LogicFillPipelineCache>` (lazy,
      sharded by dst format — BGRA8 is the typical entry; R8
      enters on the rare depth-1/8 logic-fill path). New
      engine method `RenderEngine::logic_fill(target, function,
      opaque_alpha, fg, rects)` ports v1's
      `try_vk_fill_with_function` body into v2's per-op CB:
      ensure_cache → `begin_op_cb` → drawable layout
      transition COLOR_ATTACHMENT_OPTIMAL → `cmd_begin_rendering(LOAD)`
      → `bind_pipeline` → per-rect (`set_scissor` +
      `cmd_push_constants` + `cmd_draw(4, 1)`) →
      `end_rendering` → transition back to SHADER_READ_ONLY →
      `end_and_submit_op` + ticket-clone-onto-Drawable +
      damage. `opaque_alpha` derived from `Drawable.depth !=
      32` (L1 server-α invariant). `KmsBackendV2::fill_solid_rects`
      now diverts to `engine.logic_fill` when `function !=
      Copy`; `copy_plane`'s pre-3f.2 non-`GXcopy` gate dropped
      (decomposes into `poly_fill_rectangle` calls which now
      honour function). 2 new tests:
      `gxcopy_planemask_diverts_to_logic_fill` (logic, asserts
      no gap fires) + `logic_fill_xor_applies_per_pixel`
      (Vk-backed, GXxor on a 4×4 BGRA8 dst — XOR per byte +
      alpha preserved via opaque_alpha pipeline). 225 lib +
      18 ignored v2 Vk + 7 v2_acceptance tests green under
      lavapipe. **Out of 3f.2 scope (v1-parity gap, tracked
      separate):** `put_image_non_gxcopy` and `copy_area_non_gxcopy`
      stay logged-gap — v1 doesn't honour function on these
      either (put_image is a byte copy, copy_area is a Vk
      image-to-image blit; neither passes through the
      fragment-shader stage that LogicOp acts on). Real apps
      use logic-op only on fill paths; rendercheck covers it
      there.
    - [x] **3f.3 — set_clip_pixmap + set_gc_fill_tiled landed
      2026-05-16.** `set_clip_pixmap` stores `ClipState::Pixmap
      { origin, pixmap }` instead of logging a gap +
      clearing the clip (v1-parity bookkeeping; mask sampling
      itself is deferred — no real-app smoke matrix client
      drives clip-pixmap, v1 stores-but-doesn't-enforce too).
      `set_gc_fill_tiled` stores `FillState::Tiled { pixmap,
      origin }` instead of logging a gap (the dispatcher also
      pushes via `apply_fill_state`; keeping the dedicated
      entrypoint correct keeps the Backend trait uniform).
      `fill_solid_rects` split: stroke ops (`poly_line` /
      `poly_segment` / `poly_rectangle` / `poly_arc` /
      `poly_point`) still call it directly (X11 strokes are
      always solid foreground); fill ops (`fill_rectangle` /
      `poly_fill_rectangle` / `poly_fill_arc` / `fill_poly`)
      now go through new `fill_rects_honoring_fill_state`,
      which dispatches `FillState::Tiled` + GcFunction::Copy
      to `try_tiled_fill` (engine.render_composite with
      `OP_SRC` + `Repeat::Normal` + `(src_x, src_y) = (dst -
      tile_origin)`). Non-Copy + Tiled and `Stippled` /
      `OpaqueStippled` degenerate to solid (v1-parity).
      Tile aliasing (`tile_id == dst_id`) and non-BGRA8 tile
      formats fall back to solid. 2 new unit tests
      (`set_clip_pixmap_stores_pixmap_clip`,
      `set_gc_fill_tiled_stores_fill_state`) + 1 Vk-backed
      acceptance (`v2_tiled_fill_replicates_tile_pixmap` —
      4×4 dst pre-filled blue, 2×2 red tile, `apply_fill_state(Tiled)`
      + `poly_fill_rectangle` over whole dst, asserts every
      pixel reads red). 227 lib + 18 ignored v2 Vk + 8
      v2_acceptance tests green under lavapipe.
    - [x] **3f.4 — cursor + `xfixes_change_cursor_by_name`
      landed 2026-05-16.** Closes the pre-Stage-4 cursor
      stubs: `create_cursor` / `create_glyph_cursor` /
      `render_create_cursor` / `define_cursor` /
      `xfixes_change_cursor_by_name` all return without
      logging `v2:` gaps. Handles are well-formed (xid minted
      via `core.next_host_xid()` for the three create paths),
      so Cairo / GTK / Qt theme-cursor clients see a clean
      reply and don't trip on a zero handle. Pixel
      rasterisation + scene blit stays Stage 4 territory (no
      cursor scene-layer yet; cursor defaults to bare KMS HW
      cursor — see spec § scene layering "Cursor — always on
      top"). `xfixes_change_cursor_by_name` is a v1-parity
      no-op (yserver has no cursor-theme registry; the name
      hint is silently dropped). 1 unit test
      (`cursor_paths_do_not_log_gaps`) asserts the closure.
      228 lib + 18 ignored v2 Vk + 8 v2_acceptance tests green
      under lavapipe.
    - [x] **3f.6 — subwindow scene composition landed
      2026-05-16.** `WindowGeometryV2` grows `parent:
      Option<u32>` + `bg_pixel` + `bg_pixmap`.
      `create_subwindow` records the passed-in parent xid +
      bg-pixel; `reparent_subwindow` updates parent on tree
      moves. `change_subwindow_attributes` ports v1's
      `CWBackPixmap` (0x01) + `CWBackPixel` (0x02) parse —
      pre-3f.6 stub logged a `v2:` gap, now stores the values
      into `windows_v2[xid]`. `allocate_window_storage`
      (called from `create_subwindow` / `register_top_level`
      / `register_subwindow`) clears fresh storage to
      `bg_pixel` via `engine.fill_rect` so freshly-mapped
      windows have a defined initial colour. `configure_subwindow`
      re-fills bg_pixel on resize.

      `build_scene` factored: top-level iteration calls a new
      `emit_window_subtree` recurse that walks top-level →
      mapped descendants, projecting through accumulated
      parent offsets into output coords. Unmapped parents
      short-circuit the entire subtree per X11 MapWindow
      cascade semantics. Sibling z-order between children
      of the same parent is HashMap-iteration-order — proper
      stack tracking is post-3f.6 polish (most real apps have
      one child per parent so the gap rarely matters at
      Stage 3).

      4 new tests:
      `build_scene_recurses_into_mapped_children` (parent +
      child draw entries with absolute coords),
      `build_scene_unmapped_parent_hides_subtree` (cascade),
      `change_subwindow_attributes_stores_bg_state`
      (value-mask 0x03 lands both fields; bookkeeping no
      longer logs a gap),
      `create_subwindow_records_parent_and_bg_pixel` (parent
      xid + bg-pixel hint stored on the geometry record).

      232 lib + 18 ignored v2 Vk + 8 v2_acceptance tests
      green under lavapipe. Hardware smoke (xterm under no-WM,
      xclock) pending — runs at 3f.5.
    - [x] **3f.7 — input dispatch landed 2026-05-16.**
      `on_host_input` + `cook_host_key` +
      `process_pointer_absolute` + `process_pointer_button` +
      the 7-helper cluster (`serialize_modifiers`,
      `window_under_cursor`, `event_relative_coords`,
      `emit_pointer` / `emit_crossing` / `emit_motion_only`,
      `update_pointer_window`, `dispatch_motion_event`) all
      ported on `KmsBackendV2`. v1's body went over almost
      verbatim — KmsCore-only helpers (xkb_state,
      cursor_x/y, button_mask, pending_pointer_events,
      xid_map) port byte-for-byte; the three v1-specific
      touches got v2-shape substitutions:
      - `self.windows` → `self.windows_v2` (uses the parent-
        aware geometry record landed in 3f.6 for hit-testing).
      - `self.fb_w` / `self.fb_h` → `self.platform.outputs[0]`
        extent (single-output is the only path exercised;
        multi-output input mapping is risk-listed for later).
      - HW cursor calls (`hw_cursor_active` / `hw_cursor_move`
        / `hw_cursor_refresh`) → no-op + `scene.mark_scene_structure_dirty`
        per then-current spec § I7. This was later superseded by
        the v2 HW cursor implementation; Stage 5 now treats HW
        cursor as prerequisite work and focuses on perf closure.

      6 new unit tests: `serialize_modifiers_zero_on_fresh_state`,
      `cook_host_key_fills_coords_and_modifier_state`,
      `process_pointer_button_state_field_is_pre_press`
      (X11 spec pre-press `state` discipline + post-event
      `button_mask` update),
      `process_pointer_absolute_clamps_to_output`,
      `window_under_cursor_finds_topmost_mapped`
      (back-to-front walk + unmapped-skip),
      `on_host_input_does_not_log_gap`.

      238 lib + 18 ignored v2 Vk + 8 v2_acceptance tests
      green under lavapipe; clippy clean.

      Software cursor lands as 3f.8 below so hardware smoke has
      visible pointer feedback; the full theme/`define_cursor`
      pipeline stays Stage 4.
    - [x] **3f.8 — software cursor sprite landed 2026-05-16.**
      Stage-4 preview so the user has visible pointer feedback
      during 3f.5 smoke. `SceneCompositorInner` grows
      `cursor: Option<CursorEntry>`; `SceneCompositor::register_cursor`
      records a (DrawableId, extent, hotspot) tuple. `build_scene`
      grows a `cursor: Option<CursorEntry>` parameter; when
      `Some`, appends a top-of-z `CompositeDraw` at
      `(cursor_x - hot_x, cursor_y - hot_y)` with
      `alpha_passthrough=true` so the sprite's transparent
      border actually blends.

      `KmsBackendV2::init_cursor_sprite` (called from `open`)
      allocates a 16×16 BGRA8 Pixmap-kind Drawable, uploads a
      baked default-arrow sprite (12-row right-triangle, black
      fill, 1-px white diagonal outline) via `engine.put_image`,
      and registers it on the scene. Best-effort — failure
      logs + leaves the cursor invisible (no regression).

      Full theme support + per-window `define_cursor` swap-in +
      `xfixes_change_cursor_by_name` integration stays Stage 4.
      `process_pointer_absolute` already calls
      `scene.mark_scene_structure_dirty` on every motion so the
      cursor draw refreshes per tick.

      1 new unit test
      (`build_scene_appends_cursor_draw_at_top_of_z` —
      cursor draw is the last `scene.draws` entry at the
      expected position with `alpha_passthrough=true`).

      239 lib + 18 ignored v2 Vk + 8 v2_acceptance tests green
      under lavapipe; clippy clean.

      Bonus fix in the same range: v2's `get_keyboard_mapping`
      and `get_modifier_mapping` stubs were returning empty
      tables. Hardware smoke after 3f.7 showed xterm taking
      pointer events but dropping every keypress because xlib
      saw zero keysyms per code; v1's body ported verbatim
      (commit `6b0ffb6`).

      *Post-3f.8 hardware smoke surfaced two follow-up bugs
      that 3f.9 (below) fixes — the cursor trail and the
      ENOMEM → DEVICE_LOST cascade. The bare-3f.8 cursor draw
      is correct in isolation but unsound at scene level
      without root storage; the buffer-age clipped/LOAD path
      left prior cursor pixels in inter-window gaps, and the
      failed-commit path was leaking pinned resources.*
    - [x] **3f.9 — scene + commit recovery + root storage
      landed 2026-05-16 (codex review/fix).** Three root-cause
      fixes for the post-3f.8 hardware-smoke regressions, all
      under the v2 spec's invariants:

      - **Root storage promoted forward.** Spec §scene-
        layering item 1 ("Root storage — always") was deferred
        to Stage 4 in our stage plans but the cursor-trail
        diagnosis proved the deferral was unsound under
        buffer-age clipping. `KmsBackendV2::init_root_storage`
        allocates a virtual-screen-extent BGRA8 drawable as
        `DrawableKind::Root`, fills it with `bg_pixel`, and
        marks it scene-participating. `build_scene` now
        prepends a root-layer `CompositeDraw` at the bottom
        of z before walking top-levels. `set_container_background_pixel`
        / `set_container_background_pixmap` repaint root
        storage via `engine.fill_rect` /
        `engine.copy_area` instead of just mutating
        `core.bg_pixel`. The cursor trail is gone because
        there are no longer gap regions between scene draws —
        root covers everything, so the buffer-age repaint
        re-blits the area behind the prior cursor every tick.
        Means 3f.6's "trail fix" via prior-rect damage was
        the wrong layer; the right layer was the missing
        scene-layering bottom entry.

      - **`FenceTicket` false-positive leak detection.**
        `FenceTicketInner::drop` previously checked only the
        `signaled_cache` bool, which is set explicitly via
        `poll_signaled`/`update_signaled` calls. Tickets that
        dropped signaled-but-stale-cache logged
        `FenceTicket: leaked unsignaled fence ... renderer_failed
        will be set` and flipped `platform.renderer_failed =
        true` — once that happens, every engine + scene op
        returns `RendererFailed` and the screen freezes.
        Fix: drop falls back to
        `vk.device.get_fence_status(self.fence)` when the
        cache says false, and updates the cache. This was the
        proximate cause of the "screen freezes after a couple
        minutes" symptom in the post-3f.8 logs.

      - **Failed-atomic-commit BO recovery.** The pre-3f.9
        recovery path did `bo.state = BoState::default()`
        immediately after a failed flip — but the GPU had
        already executed `queue_submit2` writing into that
        BO. Next `acquire_scanout_bo` could hand back the
        same BO for recording while GPU writes were still in
        flight, and the OUT_FENCE_PTR (defensively set to
        `-1`, but some drivers/kernels do write it alongside
        an error) was never closed. Under RADV/bee this
        accumulated sync_file fds in the kernel until
        atomic-commit started returning ENOMEM, which the
        prior recovery path then busy-looped retrying, which
        eventually triggered the GPU context-lost
        (`VK_ERROR_DEVICE_LOST`).
        Fix:
        - `record_compose_v2` takes a `signal_fence` (the
          compose fence) + signals `gpu_submitted: &mut bool`
          to the caller. Stops resetting BoState on failure.
        - New `failed_submit_bos: VecDeque<FailedSubmitBo>`
          per `OutputSceneState` parks each
          (bo_idx, pool_slot, compose_ticket) so the BO + the
          descriptor-pool slot survive the failed flip.
        - New `retire_failed_submit_bos` polls each ticket
          every tick; once signaled, calls the new
          `platform.recycle_failed_submit_bo(output_idx, bo_idx)`
          helper (which resets `BoState` properly) and
          releases the pool slot.
        - `next_submit_retry_at` adds a 100 ms commit-retry
          back-off so we don't spin re-submitting in the
          failure window (with `TODO(stage-5 perf)` note for
          per-driver tuning).
        - Defensive: closes `out_fence` if the kernel returns
          one alongside the error.

      Additional polish landed in the same diff:
      - **`do_dump_scanout_v2`** (~150 LoC): real PPM
        readback via Vk staging buffer + image-to-buffer
        copy; was a `log_v2_gap` before. `yserver-scanout-<n>-out<i>.ppm`
        per dump.
      - **`drain_page_flip_events`**: drains DRM events and
        returns per-output indices; `on_page_flip_ready` only
        ticks the outputs that actually flipped (was looping
        over all outputs blindly).
      - **`SceneCompositor::wake_for_damage`** (cheap dirty
        bit) vs **`mark_scene_structure_dirty`** (full-output
        rect) split — cursor motion + `mark_dirty` use the
        cheap path; map/unmap/configure/restack/redirect/
        root-background changes use the coarse path.
      - **`add_projected_damage`** helper clips to output
        extent before adding to `RegionSet` (was missing —
        could push out-of-bounds rects into the scissor list).
      - **Compose fence threading**: `PendingAck.ticket` was
        `None` before. Now a real `FenceTicket` is stored and
        `touch_render_fence` runs against every sampled
        drawable so retire can't free them mid-compose. This
        closes a latent I6a hole.
      - **Telemetry additions**: `compose_cb_record_ns`,
        `damage_pixels`, `scene_entries`,
        `full_redraw_fallback`, `descriptor_allocations`,
        `missed_pageflip`. Most listed as "Required counters"
        in the spec's perf gates section but never wired.

      239 lib + 18 ignored v2 Vk + 8 v2_acceptance tests
      green; clippy clean. Hardware smoke green per
      user-report (cursor tracks, server no longer locks up).

      Open follow-ups:
      - **No unit tests for the failed-submit recovery
        path** — `retire_failed_submit_bos`,
        `recycle_failed_submit_bo`, the back-off gate all
        landed without coverage. Hard to test without a
        fault-injection harness, but a synthetic "atomic
        commit fails N times" test would catch regressions.
      - **100 ms back-off is hardcoded** with `TODO(stage-5
        perf)` — should become a tunable + observable via
        `commit_retry_backoff_ms` telemetry counter for
        per-driver tuning.
      - **`set_container_background_pixmap`** uses
        `copy_area` which doesn't honour X11 bg_pixmap
        tiling. v1-parity for now; proper tiling is a
        follow-up.
    - [x] **3f.10 — port v1's PixmapPool to v2 landed
      2026-05-16.** MATE hardware-smoke (post-3f.9) showed
      ~90 pixmap allocate/free cycles per second (3447
      CreatePixmap + 3422 FreePixmap over 38 s). Without a
      pool, every CreatePixmap pays a full
      `vkCreateImage` + `vkAllocateMemory` + `vkBindImageMemory`
      + `vkCreateImageView` cycle, freed symmetrically per
      `FreePixmap`. v1's `kms::vk::pixmap_pool::PixmapPool`
      already has the right shape — bucket-cap=32,
      max_pooled_dim=128, keyed by (w, h, format), thread-safe
      Mutex internals — and ported verbatim:
      - `PlatformBackend` grows
        `pixmap_pool: Option<Arc<PixmapPool>>` (None on the
        test fixture; Some on `open_with_commit`).
        `register_for_telemetry` runs so the existing
        `GLOBAL_LATEST_POOL` telemetry hook also surfaces v2
        pool stats.
      - `Storage` grows a `from_pooled` constructor that
        adopts a recycled (image, view, memory) triple +
        inherits the pool entry's tracked `current_layout`
        so the next op's barrier issues the correct
        `old_layout`.
      - `PlatformBackend::allocate_drawable_storage` tries
        `pool.try_take(key)` before falling through to fresh
        Vk allocate.
      - `Storage::destroy` tries `pool.try_return(key, entry)`
        before destroying handles; bucket-full / ineligible
        falls through to synchronous destroy.
      - `PlatformBackend::disable_output` calls `pool.drain()`
        after `device_wait_idle` so recycled triples don't
        leak across VkContext teardown.

      1 new unit test
      (`storage_from_pooled_inherits_layout_and_dims` —
      pool-take inherits SHADER_READ_ONLY_OPTIMAL not the
      fresh-alloc UNDEFINED). Pool-internal logic was already
      tested in `kms::vk::pixmap_pool::tests` from v1.

      240 lib + 18 ignored v2 Vk + 8 v2_acceptance tests
      green under lavapipe; clippy clean. Hardware smoke
      gate: pool telemetry counters (`total_takes_hit`,
      `total_takes_miss`) under MATE should show high hit
      rate after 30 s of GTK churn — Stage 3f.5 will capture.

      Out-of-scope: pool stats are not yet emitted on v2's
      per-second telemetry line. `GLOBAL_LATEST_POOL` hook is
      registered, so the existing v1 emitter sees them too;
      a v2-side per-second emitter line is post-3f.5 polish.
    - [x] **3f.11 — reparent removes from top_level_order +
      ConfigureWindow stack_mode for top-levels landed
      2026-05-16.** Two related fixes after the MATE clock-
      applet PPM dump showed a left-edge ghost of the right-
      edge clock:
      - `reparent_subwindow` now reconciles
        `core.top_level_order` with the resolved parent. Pre-
        fix, an xid registered as a top-level (parent=root)
        stayed in the order even after being reparented INTO
        another container. `build_scene` then emitted the
        same window twice — once at child-relative coords via
        the top-level walk (treated as absolute → (0,0)) and
        once at its real position via the parent's recurse.
        MATE clock-applet was the reproducer: created with
        parent=root, reparented into mate-panel's container,
        rendered at both edges. Click on the LEFT ghost hit-
        tested against the RIGHT clock's geom (since geom.x
        was correctly updated by reparent) — visual at left
        + input-route at right confirmed the same-window-
        emitted-twice diagnosis.
        Belt-and-suspenders fix: `destroy_subwindow` also
        drops from top_level_order so a destroyed top-level
        doesn't ghost-render until the next register_top_level
        fills the slot.
      - `configure_subwindow` honours `stack_mode`: caja-
        desktop occluded mate-panel because v2 dropped the
        `stack_mode` field from `HostSubwindowConfig`. marco's
        `ConfigureWindow stack_mode=Below` was a no-op in v2;
        caja-desktop (last-registered top-level) drew on top
        of everything. Ported v1's `restack_window` for the
        top-level case — Above/Below/TopIf/BottomIf/Opposite
        all route through `core.top_level_order`. Subwindow
        sibling stack order is still HashMap-iteration-order
        (post-3f.11 polish; doesn't affect caja-on-top).
      Tests: 5 new unit tests covering both bugs +
      restack-corner cases. 245 lib tests green; clippy
      clean. Hardware smoke confirmed by user:
      cursor tracks, MATE panels render correctly, caja-
      desktop stays beneath.
    - [x] **3f.12 — gradient src/mask collapses to first-stop
      SolidFill landed 2026-05-16.** MATE caja PPM dump
      revealed caja's offscreen render buffer was painted
      black-with-isolated-widget-rects. Cause: every Cairo
      widget background uses an XRender Composite op with a
      gradient source; v2's `render_composite` logged a gap
      and bailed; caja's pixmap stayed mostly UNDEFINED Vk
      content; CopyArea propagated that to the on-screen
      window.

      Stage planning miss (same shape as 3f.6 / 3f.7): a 3c.2
      comment promised "gradient src bails to 3e", but 3e's
      actual plan was trapezoids + triangles + copy_plane and
      never picked up gradients. Gradients are mentioned only
      in 3e's Risks list as "risk-listed for follow-up." Fell
      through the gap.

      Pragmatic fallback (not the real fix): in
      `resolve_picture_for_render`, collapse a LinearGradient
      / RadialGradient picture to a SolidFill of its first
      stop's premultiplied colour. The existing SolidFill
      path in `engine.render_composite` already works end-to-
      end. Most GTK gradients are mild light→lighter so flat
      first-stop colour is visually approximate. Same
      collapse benefits `render_composite_glyphs` — used to
      drop with `composite_glyphs_dropped_unsupported++`,
      now gradient glyph paints flow through.

      v1's `kms::vk::gradient::GradientPicture` (256×1 LUT
      for linear, 256×256 for radial) is fully built and in
      tree — just not wired into v2. **Real fix tracked as
      3f.13 below.**

      245 lib tests pass; clippy clean. Test renamed:
      `v2_composite_glyphs_non_solidfill_source_drops` →
      `v2_composite_glyphs_gradient_source_collapses_to_solidfill`
      (counter stays at 0 since gradient now flows through).
    - [x] **3f.13 — full gradient LUT sampling landed
      2026-05-16 (`5031e39`).** v1's `GradientPicture` (linear
      256×1, radial 256×256) wired into v2's
      `engine.render_composite` + `render_traps_or_tris`.
      `render_create_linear_gradient` /
      `render_create_radial_gradient` eagerly build a
      `GradientPicture` and store on
      `engine.picture_paint[xid]`; `ResolvedSource::Gradient`
      arms bind the gradient image_view + extent and compose
      the `axis_projection` affine with the user transform.
      `render_free_picture` drops the entry via the existing
      `picture_paint_remove` hook. `composite_glyphs` path
      keeps the 3f.12 first-stop SolidFill collapse — glyph
      pipeline is SolidFill-only — but no longer bumps
      `composite_glyphs_dropped_unsupported` (factored into
      `first_stop_premul_of_gradient` helper). 5 new tests (3
      Vk-backed: linear ramp pixel-correctness, radial centre+
      rim, missing-picture gap; 2 logic: resolve-as-gradient,
      free-drops-record). Fuji hw-smoke confirmed gradient
      rendering by user 2026-05-16.
    - [x] **3f.14 — bg_pixmap tiling + window-storage init
      landed 2026-05-16 (`408e197`).** Two fixes from post-
      3f.10 smoke:
      - `set_container_background_pixmap` routes through
        `engine.render_composite` with `OP_SRC + Repeat::Normal`
        across full root extent (single submit), not a single
        copy_area at (0,0). fvwm3 wallpaper now tiles edge-to-
        edge.
      - `default_window_init_color(depth)` paints fresh window
        storage when `bg_pixel == None` (caja drag artefact
        from 3f.10 pool-take). Depth-32 → transparent black
        (premul no-op for compositing); other depths → opaque
        black. Applied in both `allocate_window_storage` and
        the `configure_subwindow` resize path.
      3 new tests (2 Vk-backed, 1 logic).
    - [x] **3f.15 — submit aggregation for stroke ops landed
      2026-05-17.** PolySegment / PolyLine / PolyRectangle /
      PolyArc / PolyPoint fan-outs no longer pay O(N) submits.
      New `RenderEngine::fill_rect_batch(target, color, &[Rect2D])`
      records every rect into a single `cmd_clear_attachments`
      call (Vulkan natively accepts a `ClearRect` slice) inside
      one CB + one queue submit + one `SubmittedOp`. Single
      layout-transition pair per batch instead of per rect.
      `RenderEngine::fill_rect` keeps its one-rect signature for
      the create_pixmap / bg_pixel / image_text-bg / root-init
      / window-init call sites by delegating to `fill_rect_batch`
      with a 1-slice. `KmsBackendV2::fill_solid_rects` (the
      shared lowering for every solid stroke op) drops its
      per-rect for-loop in the `GcFunction::Copy` arm and calls
      `fill_rect_batch` with the full slice; `record_paint_submit`
      fires once per call, matching the non-Copy `logic_fill`
      path's shape. Zero-sized rects are filtered up-front so an
      all-empty batch never burns a CB / fence ticket. Non-Copy
      logic-op stroke ops were already coalesced by
      `logic_fill` (3f.2); no change there.

      Effect on the worst-case workload: an 8-segment
      `PolySegment` request that pre-3f.15 drove ~50 paint
      submits now drives 1. fvwm3 drag stutter + caja "hang"
      should both ease; Stage 3f.5 hardware smoke is the
      load-bearing gate.

      2 new tests: `fill_rect_batch_one_submit_for_n_rects`
      (engine-level Vk-backed: 3 disjoint rects on a 16×4 BGRA8
      pixmap pre-cleared blue, asserts `inner.submitted` grew
      by exactly 1 across the call + pixel-correct per-rect red
      + blue background); `v2_poly_segment_coalesces_to_one_submit`
      (acceptance Vk-backed: drives 8 segments via
      `Backend::poly_segment`, asserts `telemetry.lifetime
      .paint_submits` delta is 1 and `queue_submit2` delta is
      1). 249 lib + 23 ignored v2 Vk + 16 v2_acceptance tests
      green under lavapipe; clippy clean. (The 3f.15 close run
      surfaced 3 pre-existing Vk-test flakes — 2 gradient
      pixel mismatches + 1 SIGSEGV in
      `set_container_background_pixmap` — all triaged + fixed
      in the same window; see entries below.) Hardware smoke
      (fvwm3 drag,
      caja-on-mate) deferred to 3f.5.

  ### Shared-Vk and v2-storage fixes landed 2026-05-16/17
  ### (from xeyes-on-mate-marco hardware smoke)

  All Vk path; v1 and v2 share the underlying code (shaders +
  `MaskScratch` + `DrawableStore`). xeyes was the load-bearing
  reproducer — it exercises every weak point: SolidFill traps,
  shape-clipped offscreen pixmaps, Present-Pixmap, and rapid
  resize via the WM frame.

    - [x] **MaskScratch IDENTITY attachment view (`dae5769`).**
      `MaskScratch` viewed its R8 image with `a=R` swizzle for
      the composite-side mask sample. The SAME view was bound as
      a color attachment for the trap rasterize phase. Vulkan
      VUID-VkFramebufferCreateInfo-pAttachments-00891 requires
      IDENTITY swizzle on attachment views; lavapipe is lenient,
      Intel + RADV strict — the rasterize writes were undefined
      (typically zero) → mask sampled 0 → trap composite added
      nothing to dst. xeyes' pupils never appeared on hardware;
      eye whites (different geometry / coverage) sometimes did.
      Fix: two views on the same image — `view` (a=R swizzle)
      for sampling, `attachment_view` (IDENTITY) for the
      attachment binding. Wired in both v2 (`engine.rs`) and v1
      (`kms/backend.rs`). 3 new acceptance tests
      (back-to-back-trap-different-SolidFill, large-bbox, single
      trap).
    - [x] **Synthetic-1×1 `REPEAT_PAD` override in
      `render_traps_or_tris` (same commit).** Mirrors
      `render_composite`'s existing override. SolidFill sources
      with `Repeat::None` were sampling a 1×1 src image with
      shader-side `REPEAT_NONE` — UV outside `[0, 1]` returns 0
      from `apply_repeat`. Fragments at `dst_offset > 0` zeroed
      the source; the composite added nothing. Latent — only
      surfaced once the MaskScratch swizzle fix made the
      rasterized mask non-zero.
    - [x] **`trap.frag.glsl` horizontal-edge AA off-by-0.5
      (`e76a6f6`).** `c_top = clamp(p.y - top, 0, 1)` was the
      formula; should be `clamp(0.5 + (p.y - top), 0, 1)` to
      match the slanted-edge convention (pixel center on edge =
      0.5 coverage). Adjacent stacked traps sharing a non-
      integer Y boundary (xeyes' eye whites are 16 such
      trapezoids) under-covered the shared row by ~0.7. Visible
      as horizontal stripes inside the eye whites. Same shader
      shipped with v1; v1 had the bug too. Regression test
      `v2_adjacent_trapezoids_share_horizontal_boundary_cleanly`.
    - [x] **`decref → PendingFence` detaches `by_xid` (`5027cc2`).**
      When the parked drawable's xid mapping stayed alive,
      `configure_subwindow`'s `decref → alloc(same_xid)` got
      `XidInUse` → silently kept old storage. xeyes resize
      visibly broken.
    - [x] **`destroy_now` only removes `by_xid` if still mapped
      to this id (`4115fc8`).** Follow-on to 5027cc2. When the
      parked old drawable's fence finally signaled,
      `destroy_now`'s blanket `by_xid.remove(xid)` nuked the NEW
      drawable's xid mapping. Scene then couldn't find the
      resized window storage; stale prior content surfaced.
    - [x] **`detach_xid` runs unconditionally on resize
      (`3afa5bd`).** A Picture wrapping a window holds an extra
      refcount on the backing drawable; `decref` returned
      `StillReferenced` and left `by_xid` intact. Re-alloc
      failed with `XidInUse`. New `DrawableStore::detach_xid`
      removes the mapping without touching refcount;
      `configure_subwindow` calls it before the
      decref + allocate sequence. Picture's next
      `store.lookup(xid)` returns the NEW DrawableId (matches
      X11 RENDER semantics).
    - [x] **`create_pixmap` zero-fills new storage (`fcd2521`).**
      X11 leaves pixmap content "undefined" but real X servers
      get away with it because system allocators zero pages.
      Vk DEVICE_LOCAL memory is fully undefined (random
      recycled GPU bytes). xeyes uses SHAPE-clipped drawing
      into an offscreen pixmap; the non-eye-shape pixels of the
      pixmap held garbage; Present-Pixmap copied that to the
      window storage; massive visible noise around the eyes.
      Fix: `engine.fill_rect` on every `create_pixmap` with
      `default_window_init_color(depth)`. Regression test
      `v2_fresh_pixmap_reads_back_zero`.
    - [x] **Dispatch default flipped to v2 (`3afa5bd`).** Status
      doc claimed v2 was the boot default but `dispatch.rs`
      had v1 as the fallthrough. Three consecutive hardware-
      smoke sessions silently tested v1 because the `yserver-*-hw`
      Justfile recipes don't set `YSERVER_RENDER_MODEL`. Now:
      unset / empty → v2; `=v1` is the explicit fallback.

  ### Open follow-up from 2026-05-17 smoke (not yet diagnosed)

    - [ ] **xeyes resize-DOWN artefact on mate + marco.**
      Resize-UP works clean after the above fixes. Resize-DOWN
      shows xeyes with eyes drawn for a *wider* geometry than
      the current window — eye 2 visibly cut off at the right
      edge. No new v2 warnings during the shrink other than
      marco's existing COMPOSITE-related gaps (`name_window_
      pixmap` stubbed `Err`, Stage 4 territory). Two
      hypotheses, neither confirmed:
      1. xeyes internal state stale — its eye geometry trails
         the pixmap dims on rapid drag-shrink. Would be an
         xeyes-side race; verify by stopping the drag and
         waiting 2-3 seconds before dumping the scanout (if the
         eyes resolve to the correct smaller shape, it's this).
      2. v2 scene compositor blits stale storage / mismatched
         storage extent vs window geom. The `decref → detach →
         alloc` chain seems correct but might still have a
         pending-ack path that captures the old DrawableId.
      Also visible during the shrink: many `render_composite
      gap: host_src 0x40xxxx not resolvable` lines from marco's
      decoration compositing — depends on `name_window_pixmap`
      (stubbed `Err` on v2). Real fix is Stage 4; the noise
      isn't a v2 regression.
    - [ ] **MATE panel flicker on v2.** Reported during the
      same session, not yet diagnosed. Could share a root cause
      with the xeyes-shrink bug (rapid configure_subwindow on
      panel applet activity) or be its own scene-damage issue.
      Worth capturing a focused trace+log when picked up.
    - [x] **Three Vk-test flakes triaged + fixed 2026-05-17**
      (surfaced during the 3f.15 close run; all were pre-
      existing on the 3f.14 baseline, not 3f.15 regressions):
      1. `render_composite_linear_gradient_horizontal_two_stop`
         + `render_composite_radial_gradient_centred` — both
         tests passed `pos: i32::MAX` for the second stop.
         `Stop::pos` is documented as X11 16.16 fixed-point in
         [0, 1], so 1.0 = `0x10000`. `sample_stops` builds
         `target = t * 65536` and lerps in `[lo.pos, hi.pos]`;
         with `hi.pos = i32::MAX` the lerp's `local =
         (target - lo.pos) / (hi.pos - lo.pos)` ≈ 0 at every
         LUT index, so every output pixel read the first stop
         (black). Hardware-smoke worked because real clients
         send proper 16.16 positions. Fix: change `i32::MAX`
         → `0x10000` in both tests.
      2. `v2_set_container_background_pixmap_tiles_across_root`
         — SIGSEGV. `for_tests_with_vk` called `for_tests`
         first, which ran `init_root_storage` with no Vk
         attached and stamped a `for_tests_null` stub
         (`vk::ImageView::null()`) into the store. The
         second `init_root_storage` after Vk attach
         short-circuited on the existing xid mapping, leaving
         the null-view root in place. `render_composite`
         then bound the null view as a color attachment →
         segfault inside the descriptor-set bind. Fix:
         extract `for_tests_seed` (no root init), have
         `for_tests_with_vk` call seed-only, attach Vk +
         engine, then `init_root_storage`. `for_tests` still
         does the immediate init for the no-Vk path.

    - [x] **3f.5 — acceptance + Stage 3 close 2026-05-17.**

      **xts5 `Xproto`** (`just xts-yserver`, vng + virtio-gpu
      KMS): **358 PASS / 6 FAIL / 4 UNRES / 19 UNTST** out of
      389 test purposes (92%). Same v1 (forced via
      `YSERVER_RENDER_MODEL=v1`) run: **bit-identical
      358/6/4/19** — confirms the Stage 1a `KmsCore` extraction
      is faithful end-to-end on the protocol surface. Remaining
      FAILs cluster on font metadata (`pListFonts*`,
      `pSetFontPath`, `pPolyText8/16`) + `pGetImage` +
      `pBadRequest`; UNRES on `pPutImage` (×3). None touch the
      v1/v2 divergence point.

      **rendercheck**: not a Stage 3 gate. The suite enumerates
      RENDER ops through COMPOSITE-shaped flows that hit the
      still-stubbed `name_window_pixmap` (Err) on v2 — that's
      explicitly Stage 4 territory. rendercheck against v2 today
      aborts 12 of 13 categories; re-runs after Stage 4 lands
      `set_redirected_target` + real `NameWindowPixmap`. v1's
      historical 100% on rendercheck reflects v1's per-window-
      mirror path that exposes storage directly without
      compositor-style aliasing — exactly the model mismatch
      v2 rewrites.

      **Real-app hardware-smoke matrix** (bee + fuji, v2, KMS):
      xterm-under-fvwm3, xclock, xeyes (post-shader-fix), gedit,
      MATE-cc, xfce4-no-compositor, xfd all PASS. marco / xfwm4
      with compositor hit `name_window_pixmap` gaps (Stage 4).
      Later Stage 4d follow-up smokes reached MATE + XFCE
      desktop/window rendering. Cinnamon/muffin then failed early
      with `Could not initialize XSync counter`; the captured trace
      showed SYNC `Initialize` itself shaped like Xorg, but every
      affected client received an all-zero minimal XKB
      `PerClientFlags` reply immediately before SYNC setup.
      2026-05-19 fix: XKB minor 21 now returns a structured
      `xkbPerClientFlagsReply` advertising `XkbPCF_AllFlagsMask`
      and echoing changed supported flags, on both v1 and v2 KMS
      paths. A follow-up smoke still logged the same muffin XSync
      complaint, but the session advanced far enough to map
      nemo-desktop. The new trace showed nemo-desktop creating a
      full-screen depth-32 ARGB top-level, while v2 registered the
      host storage as depth 24, so its transparent desktop surface
      became an opaque black cover over the root background. KMS now
      carries a depth-only visual selector when there is no upstream
      host X server visual / colormap to translate, and v1/v2 KMS
      consume that selector directly so ARGB top-levels allocate
      depth-32 storage.
      Next Cinnamon smoke: background stayed visible and
      cinnamon-settings rendered, but without decorations. Logs show
      muffin starts as the WM, sends `SYNC::ListSystemCounters`, gets
      an empty system-counter list, prints `Could not initialize
      XSync counter`, and exits before managing the settings window.
      2026-05-19 follow-up: SYNC now advertises a Xorg-compatible
      `SERVERTIME` system counter (resolution 4 ms) and
      `QueryCounter(SERVERTIME)` returns the server timestamp. The
      follow-up trace showed muffin receiving `SERVERTIME` but still
      exiting immediately because mutter's idle monitor searches for
      the `IDLETIME` system counter during XSync startup. SYNC now
      advertises both `SERVERTIME` and `IDLETIME` with 4 ms
      resolution; `QueryCounter(IDLETIME)` currently returns the
      server timestamp as a minimal monotonic stand-in until full idle
      accounting / alarm delivery is needed.
      Next Cinnamon smoke reached Muffin's RANDR monitor setup, then
      crashed with `meta_settings_get_ui_scaling_factor:
      settings->ui_scaling_factor != 0`. The trace showed the first
      `RANDR::GetScreenResourcesCurrent` reply carrying
      `timestamp=0` / `config-timestamp=0`; Muffin's XRandR backend
      compares the resource timestamp with its own initial
      last-config timestamp (also zero) and takes a fast path that
      reads UI scaling before settings post-init has populated it.
      RANDR initialization now clamps zero resource timestamps to 1 so
      the initial server layout is not mistaken for a completed
      client-side reconfiguration. Follow-up xserver comparison also
      showed `GetMonitors` should mark active server monitors as
      `automatic=TRUE`; yserver was hardcoding that flag false, which
      could make Muffin treat the layout as manual/fallback instead of
      the live server geometry. That flag now matches Xorg. Muffin
      also probes `RANDR::QueryOutputProperty` for connector atoms
      such as `EDID`, `ConnectorType`, and `Backlight`; yserver was
      leaving that minor opcode unhandled, so it now returns a proper
      `BadName` error for unsupported output properties instead of
      silently eating the request.
      Next Cinnamon smoke uncovered muffin exiting early with
      `Window manager error: Mutter requires XFixes 5.0` in
      `cinnamon.log`. The xtrace showed muffin sending
      `XFIXES::QueryVersion major=6 minor=0` and yserver replying
      `major=2 minor=0`, which is below muffin's hardcoded
      `xfixes_major < 5` bail. XFIXES `MAJOR_VERSION` was bumped from
      2 to 5; QueryVersion already returns `min(client, server)` so
      older clients keep negotiating down. The XFIXES 5.0 opcodes
      muffin will subsequently issue (`CreatePointerBarrier` minor 31,
      `DestroyPointerBarrier` minor 32, `SetClientDisconnectMode`
      minor 33) are reply-less and fall through
      `handle_xfixes_request`'s `other` arm without blocking the
      client. A `major_version_meets_mutter_floor` const-assertion
      test was added so the floor cannot silently regress. Follow-up
      smoke advanced further but the screen turned fully white.
      Subsequent Cinnamon/Muffin fixes in progress: PRESENT
      `NotifyMSC` now emits an immediate `CompleteNotify` when the
      current MSC already satisfies the request (fixing the white
      screen), root/input hit-testing now reaches the compositor's
      overlay children (menus and desktop icons become clickable),
      and XI2 `QueryDevice` now advertises paired master/slave
      pointer+keyboard devices. Remaining Cinnamon rendering issue:
      Muffin's full-screen compositor stage surfaces are visible, but
      managed client frames were also being emitted directly through
      their Manual-redirected backings, which double-presented clients
      outside Muffin's own compositor output. 2026-05-19 correction:
      Manual redirect again removes the window subtree from normal
      scene traversal for descendants, while the redirected parent
      still emits its own backing directly into the scene. Automatic
      redirect samples the backing through W's scene entry.
      Resize-time backing rotation now
      reapplies the effective redirect mode so Manual frames do not
      become scene-visible after ConfigureWindow, and resize-time
      storage reallocation preserves the existing scene bit instead
      of blindly re-deriving it from `geom.mapped`. XFCE's previous
      "emit Manual backing directly" workaround is considered wrong
      and needs a separate compositor-output fix.

      **Stability + perf** observed positive through 3f.10 +
      3f.15 (flip-pending gate + failed-submit recovery + stroke
      aggregation). Formal bee 30-min capture + fuji v1/v2 perf
      diff deferred to Stage 4 close — until COMPOSITE flows
      land, v2's compose-pass + scene-walk is doing more
      work-per-frame than v1's per-window-mirror walk, which
      would skew an apples-to-apples comparison. Capture is
      meaningful once v2 reaches its target shape (compositor
      WMs working, damage-clipping engaged).

      Stage 3 is closed: v2 is the substrate Stage 4 builds on.

  ### Stage 3f planning-gap retrospective

  Substages landed during 3f close that were NOT in the
  original Stage 3 plan:
  - **3f.6 subwindow scene composition** — spec
    §scene-layering item 2 ("top-level + descendants") was
    deferred to Stage 4 in our stage plan; the cursor-trail
    diagnosis proved the deferral was unsound. Codex picked
    this up in 3f.9 with root storage + descendant recurse.
  - **3f.7 input dispatch** — no substage owned it; the spec
    only listed input as a `PlatformBackend` primitive.
  - **3f.13 full gradient LUT** — Stage 3c.2 comment
    promised 3e, but 3e's plan didn't include it.
  - **MaskScratch + trap-shader fixes (2026-05-17)** — the
    Vk-spec attachment-swizzle violation + AA off-by-0.5
    were latent v1+v2 bugs in shared shader/Vk code that
    lavapipe accepted but Intel/RADV rejected. Stage 3a
    landed `MaskScratch` shape verbatim from v1; no
    cross-check against the Vk spec or against multi-driver
    hardware caught the swizzle issue. xeyes was the first
    real-app that exercised the trap path enough to surface
    it.
  - **DrawableStore xid-detach semantics on PendingFence /
    refcount > 1 (2026-05-17)** — Stage 2b's `decref` was
    designed for the simple "refcount → 0 → destroy" case.
    Resize-with-Picture-refcount and resize-with-in-flight-
    fence weren't planned; both surfaced via xeyes on mate
    + marco. The fix split (5027cc2 + 4115fc8 + 3afa5bd) is
    iterative because each layer of the bug only became
    visible after the prior was addressed.

  Common pattern: spec-correct invariant got deferred / lost
  in stage planning; or Vk-spec-correct code wasn't verified
  against strict drivers because lavapipe was lenient. Future
  stages: an explicit "spec invariant coverage" checklist
  per stage (X11 + Vk both) would catch these. Lavapipe
  smoke is *necessary but not sufficient*; real-GPU smoke
  (Intel KBL or fuji minimum, RDNA2 / bee for the strictest
  driver coverage) needs to gate stage close, not be
  reserved for the final acceptance pass.
- [x] **Stage 4 — re-enable COMPOSITE + COW. Closed 2026-05-21
  on `cow-authoritative-mode`, now in `master`.** Manual-redirect
  backing routing, NameWindowPixmap, scene treats COW as
  always-on-top entry. xfce drop-shadow renders correctly. picom
  composites and updates per Damage event. The actual closure
  came from a different shape than the original plan envisioned
  (cow-authoritative scene gating + reparent reconciliation +
  long correctness fix chain — see the "Where we are" preamble
  and
  [`status-archive-2026-05-21.md`](status-archive-2026-05-21.md)).

  Plan: `docs/superpowers/plans/2026-05-17-stage-4.md` (8 codex
  review rounds; ready for impl 2026-05-17). Four substages:
  4a (`set_redirected_target` + paint resolver) → 4b
  (real `allocate_redirected_backing` / `name_window_pixmap` +
  protocol activation) → 4c (`SceneCompositor` mode-aware
  participation + Automatic-mode storage routing) → 4d (COW as
  first-class scene entry).

  - [x] **Stage 4a — `set_redirected_target` + paint resolver
    landed 2026-05-17 (`e2df0dd`).** Storage-side
    `DrawableStore::set_redirected_target(window_id,
    Some(backing_id))` plus `KmsBackendV2::resolve_paint_target(
    host_xid) -> Option<PaintTarget { id, offset }>` walking
    `windows_v2.parent` upward, accumulating descendant (x, y)
    offsets, stopping at the nearest redirected ancestor.
    Pre-loop short-circuit for non-`windows_v2` xids (pixmaps +
    root) checks the leaf's own `redirected_target` so
    `RedirectWindow(root, …)` routes correctly. `parent == None`
    arm (the production representation `create_subwindow`
    produces when host_parent is root_xid) steps up to root
    explicitly before the fall-through — codex round-7 finding
    caught pre-commit via TDD: the original test used the non-
    production `parent = Some(root_xid)` shape and missed the
    bug.

    ~22 paint sites swapped to `resolve_paint_target`:
    `fill_solid_rects`, `fill_rects_honoring_fill_state`,
    `try_tiled_fill` (all refactored to take `PaintTarget`);
    `fill_rectangle`, `poly_fill_*`, `poly_line/segment/
    rectangle/arc/point`; `copy_area` (dst only — src stays
    unresolved per spec); `put_image`, `get_image` (per plan
    Risk 1 — GetImage(W) under redirect reads B);
    `image_text*`, `poly_text*` (via `render_text_chars_v2` +
    `fill_text_background`); `render_composite`,
    `render_fill_rectangles`, `render_composite_glyphs`,
    `render_trapezoids`, `render_triangles_op` (dst-via-picture
    through refactored `resolve_dst_picture_for_render` —
    signature now `(&core, host_pic) -> Option<(u32, clip)>`,
    each caller resolves through `resolve_paint_target`
    afterwards); `set_container_background_pixel` / `_pixmap`.

    Trap / triangle redirect offset folded into the 16.16
    fixed-point `x_off` / `y_off` shift BEFORE bbox computation
    so the bbox is in backing coords. Per-rect picture clips
    shifted via `shift_dst_picture_clip`. `try_tiled_fill`
    shifts dst_x/dst_y but NOT src_x/src_y (which is
    `r.x - tile_ox`, a difference invariant under translation).

    Deliberately NOT swapped:
    `change_subwindow_attributes` (just stores into
    `windows_v2`); `allocate_window_storage` initial fill
    (happens before any redirect could be settable);
    `configure_subwindow` resize bg fill (resize allocates fresh
    storage; redirect can't be on a fresh drawable per the 4b
    lifecycle).

    Tests: 4 store unit tests + 9 resolver unit tests + 2
    Vk-backed acceptance tests (`v2_set_redirected_target_
    routes_fill_to_backing`, `v2_set_redirected_target_
    descendant_fill_lands_at_offset`) driving through the
    Backend trait via a new doc-hidden `test_set_redirected_
    target` helper. 262 lib + 22 ignored v2 Vk + 18 v2_
    acceptance tests green under lavapipe; clippy clean.

    No protocol-visible change yet — 4b lights up the protocol
    surface.
  - [x] **Stage 4b — real `allocate_redirected_backing` /
    `release_redirected_backing` / `name_window_pixmap` +
    protocol activation, landed 2026-05-17.**
    - **4b.1** (`3873a8f`): `Backend::supports_redirect_activation`
      capability gate (default `false`; v2 overrides to `true`);
      `set_window_scene_participation` + `set_backing_scene_
      participation` trait methods with default-`Ok(())`
      no-ops (v2 impls are 4c scope — the trait surface is here
      so 4b.6 can call them).
    - **4b.2-4b.4** (same commit): v2 real bodies for
      `name_window_pixmap` (`io::ErrorKind::NotFound` on the
      unredirected path per v1), `release_redirected_backing`
      (clears `host_window_to_backing` + `store.set_redirected_
      target(None)` for every routed window + `alias_registry.
      decref` → `free_pixmap` on refcount=0), real
      `allocate_redirected_backing` (idempotent on same-W
      re-call; seeds B from W via `engine.copy_area` BEFORE
      `set_redirected_target` flips routing per the plan's
      Cross-cutting §"Initial backing content"), alias-
      registry-aware `free_pixmap` (decref-then-decref-store
      gate so `FreePixmap(alias_xid)` doesn't drop the storage
      while a Reason-1 redirect hold remains).
    - **4b.5** (`ce64766`): descendant seed-copy. `seed_backing_
      from_window` DFS-walks `windows_v2` for descendants of W
      and `engine.copy_area`s each at its absolute position
      relative to W. Per Xorg `composite/compalloc.c:556` and
      the plan's Cross-cutting §"Per-hierarchy redirect".
    - **4b.6** (`8abb03c`): wire `activate_redirect_backing_for`
      into the COMPOSITE handlers in `process_request.rs`
      (gated on `supports_redirect_activation()`).
      `RedirectSubwindows(W, mode)` snapshots
      `state.resources.children(W)` and activates each child;
      `UnredirectSubwindows(W)` symmetric. Window-side
      `set_window_scene_participation` flip drives Manual=false
      / Automatic=true per the plan's `activate_one` helper;
      backing-side flip fires only on Automatic. Disconnect
      path mirrors the subtree-vs-single-window walk.
    - **4b.7** (`79f44ba`): MapWindow / MapSubwindows post-hook
      `maybe_activate_child_under_redirected_parent`. A child
      mapped under a `RedirectSubwindows`-redirected parent
      inherits the parent's mode; activation fires AFTER
      `backend.map_subwindow` per the plan's codex-round-6
      ordering fix so Manual `set_window_scene_participation
      (W, false)` lands last over `map_subwindow`'s blind
      `true` flip.
    - **4b.8** (same commit): same-owner mode-flip handler
      `flip_redirect_target_mode`. Diffs `prev.mode != new_mode`
      in the dispatcher; routes mode-flip to a path that
      preserves backing + aliases per Xorg's
      `compCheckRedirect` (`compwindow.c:172`) and Composite
      spec line 80, only firing the new mode's participation
      pair. No re-seed per codex-round-6 explicit decision.

    Tests landed: v2_allocate_redirected_backing_seeds_refcount_
    and_map, _is_idempotent, _survives_named_alias,
    v2_name_window_pixmap_returns_existing_backing,
    _without_redirect_errors_not_found,
    v2_release_redirected_backing_drops_storage_when_no_aliases,
    _survives_named_alias, v2_redirect_seed_copies_window_
    content, _copies_descendants. 262 yserver lib + 22 ignored
    v2 Vk + 26 v2_acceptance + 297 yserver-core lib all green;
    clippy clean.

    **Tests deferred to 4b.9 / 4c batch**: yserver-core has no
    Composite-handler test scaffolding today; the plan's
    remaining Vk-backed tests (`v2_mode_flip_preserves_backing_
    and_aliases`, `_map_window_after_redirect_subwindows_keeps_
    manual_participation`, `_map_subwindows_redirects_each_
    child`, `_name_window_pixmap_on_unviewable_returns_bad_match`,
    `_existing_alias_survives_window_unmap`,
    `_automatic_redirect_backing_is_scene_participating`)
    need either (a) a `RecordingBackend`-driven
    `handle_composite_request` test harness, or (b) v2's
    real impls of `set_window_scene_participation` +
    `set_backing_scene_participation` (4c scope). Both share
    the same scaffolding, so the batch lands at 4c open.

    No hardware smoke yet for Stage 4b in isolation — the
    real-app gate (mate + marco-with-compositing rendering
    correctly on bee + fuji) lands at 4c close, once
    SceneCompositor mode-aware participation actually drives
    the scene walk through the backing.
  - [x] **Stage 4c — SceneCompositor I4 + Automatic-mode
    storage routing, code landed 2026-05-17.** Hardware-smoke
    gate (4c.6) was run 2026-05-17 — see the 4c.6 sub-bullet
    below; the 4c implementation is correct but the gate moved
    to 4d because real compositors paint through COW, not
    classic RedirectSubwindows. Closed as part of Stage 4
    close (2026-05-21).
    - **4c.1** (`b7bfc02` + `70f2bf1`): `SceneCompositor::
      mark_scene_structure_damage_rects(&[vk::Rect2D])` —
      per-output dispatch via factored `dispatch_clip_rects_to_
      outputs` helper with per-output extent clipping. Real-
      inner test covers the dispatch path; 4c.1 follow-up added
      after code-quality review flagged stub-only coverage.
    - **4c.2** (`ea5cd8a`): `KmsBackendV2::window_absolute_rect(
      W_id) -> Option<vk::Rect2D>` — walks `windows_v2.parent`
      chain accumulating (x, y), terminates at root or returns
      None on dangling parent. Five unit tests.
    - **4c.3** (`b9a9f3a`): `build_scene` source_id indirection.
      Both root + window emission paths insert `source_id =
      store.redirected_target(id).unwrap_or(id)`; `image_view`
      sampled from `source_id`'s storage, `sampled_ids` push
      `source_id`. Manual-W filtered upstream by
      `scene_participating`; Automatic-W keeps in scene but
      blits from B. W's geometry (`dst_*`) untouched.
    - **4c.4** (`e7168bf`): v2 impls of
      `set_window_scene_participation` (captures pre-flip rect
      via 4c.2 helper, calls `store.set_scene_participating`,
      fires `scene.mark_scene_structure_damage_rects(&[rect])`
      always per the Cross-cutting transition table; coarse
      `mark_scene_structure_dirty` fallback on `None` rect) +
      `set_backing_scene_participation` (flag flip only, no
      damage — W-side carries the geometric damage). Also
      added `store.set_scene_participating(b_id, false)` to
      `release_redirected_backing` per round-3 finding.
    - **4c.5** (`e3326f4`): 4 no-Vk + 2 Vk-backed acceptance
      tests for redirect routing + participation. Test rename:
      `build_scene_uses_redirected_target_storage_when_set` →
      `_automatic_redirect_keeps_window_via_backing_storage`
      to align with Automatic-mode invariant framing. Four
      protocol-level tests TODO'd at v2_acceptance.rs:2154-2178
      (`v2_map_window_after_redirect_subwindows_keeps_manual_
      participation`, `_map_subwindows_redirects_each_child`,
      `_name_window_pixmap_on_unviewable_returns_bad_match`,
      `_existing_alias_survives_window_unmap`) — need
      `handle_composite_request` test scaffolding which doesn't
      exist in yserver-core today.
    - **4c.6 (HARDWARE SMOKE)** — ran 2026-05-17 on bee
      (RDNA2/RADV). Result: **black screen + partial mate-panel
      gray bar at top + repeating `render_composite gap:
      host_src 0x40005f not resolvable`**. Diagnosis from
      `yserver-hw.log` (12K lines) + `mate.log` cross-reference:

      1. Marco issued **zero** `RedirectWindow` /
         `RedirectSubwindows` calls during the entire ~20s
         session. Only `COMPOSITE::QueryVersion` and
         `COMPOSITE::GetOverlayWindow -> 0x103`. The
         classic Redirect-based path that Stages 4a/4b/4c
         built is **never exercised** by modern marco.
      2. Marco's compositor uses pure COW (XComposite
         Overlay Window). Marco called `GetOverlayWindow`,
         got the sentinel xid `0x103`, then built a
         Picture wrapping COW (xid `0x40005f` in the log).
         The Picture record was correctly stored in
         `core.pictures`, but the underlying drawable
         `host_xid = 0x103` has no entry in the v2 store —
         `get_overlay_window` returns the sentinel without
         allocating storage. `resolve_picture_for_render`
         → `store.lookup(0x103)` → `None` → render_composite
         drops every paint marco issues. Repeats every tick
         while marco's compositor is alive.
      3. The plan's §4c gate text *"mate + marco-with-
         compositing"* was a planning miss. The plan's own
         §4c hedge for xfwm4 (*"renders if it doesn't use
         COW (it likely does, so see 4d)"*) applies
         identically to marco: marco-with-compositing
         requires COW. The 4c implementation IS correct —
         it's just unused by modern compositors. The
         meaningful smoke that exercises 4c without 4d
         would need a non-COW compositor (e.g. `xcompmgr`
         classic, or marco-compositing-disabled with
         non-COW XRender clients).

      **4c implementation status: correct, unblocked by
      this smoke result.** The black-screen failure mode
      is the 4d-COW gap, not a 4c bug. mate-panel's gray
      bar rendered correctly through the non-compositor
      v2 paint pipeline (top-level windows compose via
      `build_scene` per Stage 3f.6); caja-desktop hadn't
      finished its wallpaper render by the time the session
      was killed at ~20s.

      Plan revision: §4c "Hardware smoke gate" amended to
      reflect that marco-with-compositing is a 4d gate, not
      a 4c gate. The 4c-only gate (if needed) is a
      non-COW-using compositor or marco-without-compositing
      exercising classic RedirectSubwindows from a synthetic
      test. Deferred until 4d lands.

    Final reviewer assessment: READY_FOR_HARDWARE_SMOKE. 277
    yserver lib + 22 ignored v2 Vk + 28 v2_acceptance tests
    green under lavapipe. Two known follow-ups tracked in
    `known-issues.md`:
    - `src_size = [1, 1]` after redirected W resizes past B's
      extent — could stretch B onto larger W rect (4c.3 limitation).
    - Multi-output coord-space for scene-structure damage rects —
      `mark_scene_structure_damage_rects` clips by extent
      assuming origin (0, 0); under multi-output layouts the
      clip would be in the wrong frame (not a regression vs the
      4c.1 stub but now flagged).
  - [x] **Stage 4d — Composite Overlay Window as first-class
    scene entry, code landed 2026-05-17 (`8a0456f` + `dac676d`
    polish), closed 2026-05-21 by the cow-authoritative-mode
    branch.** Hardware-smoke gate met by the mate + marco-with-
    compositing run on `cow-authoritative-mode` after the
    correctness fix chain. See the "Where we are" preamble for
    the close summary;
    [`status-archive-2026-05-21.md`](status-archive-2026-05-21.md)
    has the full per-iteration narrative.

    `cow_refcount: u32` added to `KmsCore` (protocol
    bookkeeping only). `cow_id: Option<DrawableId>` on
    `KmsBackendV2`. Two new `Backend` trait methods —
    `get_overlay_window` + `release_overlay_window` (default
    no-op for v1 / ynest / RecordingBackend; v2 overrides).
    Backend impl: first `get_overlay_window` allocates a
    screen-extent depth-24 BGRA8 drawable as
    `DrawableKind::Window`, zero-fills it via
    `engine.fill_rect`, sets `cow_id` + refcount=1, and keeps
    it off the normal scene path. xfwm4 presents into its own
    child compositor window, so a topmost scene-layer COW can
    cover the real output with a stale black surface.
    Subsequent calls bump refcount only.
    `release_overlay_window` decrements; on zero it clears
    `cow_id` and decrefs storage. Defensive guard against
    unmatched release (no underflow). `process_request.rs` GET
    / RELEASE arms now call the backend hooks; log + continue
    on Err so the protocol reply still goes out.

    Early smoke showed xfwm4's compositor paints into a child
    window under the overlay, so the first pass of the COW was
    not kept as a visible scene entry. The overlay drawable now
    stays backend-owned storage only; there is no top-level COW
    draw in `build_scene`, which avoids covering xfwm4's real
    output with the zero-filled overlay surface.

    2026-05-19 correction after Cinnamon/Muffin smoke: Manual-
    redirected parents still emit their own redirected backing
    directly, but their descendants are pruned so the subtree is
    owned by the compositor. Automatic redirects continue to sample
    through W's `redirected_target`. The earlier "emit all manual
    backings" path was too broad; the real rule is parent backing
    yes, child leakage no.

    7 tests: `cow_get_overlay_first_call_allocates_storage`,
    `_second_call_refcounts`, `cow_release_decrements_refcount`,
    `_zero_drops_storage`, `cow_release_without_prior_get_is_noop`
    (defensive-branch coverage), `build_scene_appends_cow_above_top_levels`,
    `build_scene_cow_is_below_cursor` (spec layering item 4),
    plus 1 Vk-backed acceptance `v2_cow_paint_appears_on_scanout`
    (paint via `put_image` on the COW xid, assert
    presentation-damage non-empty + `get_image` roundtrip
    confirms paint landed on COW storage). 285 yserver lib +
    23 ignored v2 Vk + 29 v2_acceptance tests green under
    lavapipe; clippy pedantic clean for touched lines.

    **Promoted from "secondary gate" to "load-bearing":** per
    the 2026-05-17 4c.6 smoke result, both
    marco-with-compositing AND xfwm4-with-compositing use COW.
    4d is the **actual** gate for "compositing WMs render
    correctly". mate + marco-compositing failed at 4c without
    4d (`render_composite gap: host_src 0x40005f not
    resolvable` log shape with `0x40005f` being a Picture
    wrapping COW 0x103).

    Hardware-smoke gate: **(a)** mate-session +
    marco-with-compositing on bee + fuji; and **(b)** full
    xfce4 session with xfwm4-with-compositing on bee + fuji.

    ### Stage 4d post-smoke iteration (2026-05-17)

    Eight rounds of hardware smoke on bee uncovered a cascade
    of issues. Fixes that landed:

    - [x] **Stage 4d.1 — COW host_xid wiring on resource
      record (`3ed630c`).** First smoke run after the 4d
      commits (`8a0456f` + `dac676d`) showed marco's
      PresentPixmap onto COW silently dropping at
      `process_request.rs:4124` because
      `state.resources.host_drawable_target(0x103)` returned
      None. COW window was registered in resources.rs:230 with
      `host_xid: None` and 4d never wired it. Fix: handler-side
      mutation on first `GetOverlayWindow` to set host_xid +
      root extent; symmetric clear when refcount hits 0 (new
      `release_overlay_window -> io::Result<bool>` trait
      return). Marco's PresentPixmap into COW now lands.

    - [x] **Stage 4d.2 — COMPOSITE handler logging (`589aa87`).**
      Multiple diagnosis rounds wasted because
      `REDIRECT_WINDOW` / `REDIRECT_SUBWINDOWS` /
      `UNREDIRECT_*` / `NAME_WINDOW_PIXMAP` arms had no
      `debug!` lines. Silenced the misleading
      `update_host_event_mask not yet implemented` warn at the
      same time (v1's body is a pure no-op on KMS).

    - [x] **Stage 4d.3 — DRI3 backfill (`9414096`).** v2's
      `dri3_capabilities()` hard-returned `unsupported()` per
      a "Stage 1b — no Vulkan" comment that never got
      backfilled when 2a landed Vk. Ported v1's ~260 LoC DRI3
      impl (`dri3_capabilities`, `dri3_open`,
      `dri3_import_pixmap`, `dri3_fence_from_fd`,
      `dri3_trigger_fence`, `dri3_fd_from_fence`,
      `dri3_import_syncobj`, `dri3_free_syncobj`,
      `dri3_signal_syncobj`, `dri3_export_pixmap`,
      `dri3_supported_modifiers`). v2's `Storage` gained a
      `from_imported_drawable_image` constructor (DrawableImage
      stays owner of Vk handles + dma-buf fd; v2 Storage
      aliases image/view/memory; Storage::destroy drops the
      inner DrawableImage). Added `dri3_xshmfences` +
      `dri3_sync_resources` state fields on `KmsBackendV2`.
      Without this, mate-session-check-accelerated fails its
      GLES probe (`libEGL warning: DRI3 error: Could not get
      DRI3 device`) and downstream compositors can't import
      backings as GPU textures.

    - [x] **Stage 4d.4 — disconnect-recovery participation
      restore (`6b63173`).** `teardown_redirect_for_window`
      in `process_disconnect.rs` called
      `release_redirected_backing` but didn't restore
      `set_window_scene_participation(W, true)`. Manual-mode
      compositor crash would leave every redirected window
      invisible until session end. `RecordingBackend`
      extended with `ReleaseRedirectedBacking` +
      `SetWindowSceneParticipation` recorded calls.

    - [x] **Stage 4d.5 — rotate_redirected_backing_on_resize
      release-then-allocate order (`cd22f47`).** First
      with-comp smoke showed the top panel invisible —
      marco's `NameWindowPixmap(top_panel)` returned
      `not redirected` even though `RedirectSubwindows(root,
      Manual)` was active and the panel was a top-level. Root
      cause: panel got resized 25→28 after map (marco's
      animation). `rotate_redirected_backing_on_resize` did
      `allocate(new_w, new_h) → release(old)` but v2's
      `allocate_redirected_backing` is idempotent on
      `host_window_to_backing[W]` (matches v1) and returns the
      existing backing **ignoring the new dimensions**. The
      release then destroyed that same backing → `W` lost its
      route. Fix: swap order to release-then-allocate.
      Backing survives if `NameWindowPixmap` aliases hold
      (per Composite spec); allocate creates a fresh one at
      new size since host_window_to_backing is now empty.

    - [x] **Stage 4d.6 — depth-24 source pictures force
      alpha=1.0 (`d20f279`).** Per X11 Render PictFormat:
      Pictures wrapping depth-24 drawables have alpha_mask=0
      and samples must return alpha=1.0. v2's render_composite
      was sampling raw alpha bits from depth-24 storage
      (where the "X" padding byte is undefined / often 0).
      Plumbed a `force_opaque_src/mask` bit into push-constants
      `repeat_modes[]` upper bits (bit 8); shader applies
      `src.a = 1.0` for that case. Implementer noted the
      existing `BgraNoAlpha` swizzle on depth-24 image views
      already pinned `a=ONE` so the shader-side force is
      belt-and-suspenders; left in place for paths that bypass
      the swizzle (self-alias scratch). Scoped to `depth == 24`
      (not `depth < 32`) so depth-8 (A8) and depth-1 (bitmap)
      mask coverages aren't broken.

    - [x] **Stage 4d.7 — emit_window_subtree alpha_passthrough
      = true (`f3e9276`).** Non-compositing v2 smoke showed
      mate panel-right area (clock applet / system tray) as
      opaque black instead of v1's visible widgets. Root
      cause: v2's scene draws windows with
      `alpha_passthrough=false` which force-opaques alpha=1.0
      in the shader. depth-32 panel storage initialized to
      `(0,0,0,0)` per `default_window_init_color(32)` →
      panel-right unpainted areas had alpha=0 → force-opaque
      → opaque black covering wallpaper + masking applet
      windows that should sit there. v1's per-window-mirror
      scanout walk alpha-blends → matches X11 Composite
      semantics. Flipped to `alpha_passthrough=true`. Root
      storage draw at scene.rs:986 left `false` (it IS the
      opaque bottom layer). Brought mate-no-comp visual to
      ~95% v1 parity.

    ### Stage 4 close (2026-05-21)

    Stage 4 closed on `cow-authoritative-mode`, since merged into
    `master`. The pragmatic-floor and PictFormat options framed
    in the pre-close retrospective (now archived to
    [`status-archive-2026-05-21.md`](status-archive-2026-05-21.md))
    were not what landed — instead, a two-phase plan
    (`docs/superpowers/plans/2026-05-20-cow-authoritative-mode.md`)
    plus a ~35-commit correctness fix chain. Phase 1
    (`19ed354`) gates `build_scene` on COW registration; Phase 2
    (`1065c50` + supporting commits) reconciles redirect status
    on `ReparentWindow` per Xorg
    `compRedirectOneSubwindow` / `compUnredirectOneSubwindow`.
    The fix chain closed the compositor-update bug class
    (DAMAGE Subtract canonicalization + remaining-region
    re-report, Present Copy `x_off/y_off` direction matching
    Xorg `present_copy_region()`, `ConfigureNotify.above_sibling`
    direction, viewable `XDamageCreate` immediate seed,
    `MapWindow` idempotency, etc.) plus an input-stack chain
    (XI2 grab opcodes 51-55 wired into core grab state,
    synthesized NotifyGrab crossings, `owner_events=true`,
    XIChangeCursor → backend `define_cursor`, CWA cursor=None
    clear propagate, sub-window descent in v2
    `window_under_cursor`, XFixes SetCursorName/GetCursorName).

    See the "Where we are" preamble at the top of this doc and
    [`status-archive-2026-05-21.md`](status-archive-2026-05-21.md)
    for the full diagnosis narrative.

    Residual items moved to `known-issues.md` (PictFormat / ARGB
    intent tracking, KmsCore.pictures disconnect cleanup, MATE
    Control Center yellow group-header glyphs).

- [ ] **Stage 5 — make v2 fast.**
  Active plan:
  `docs/superpowers/plans/2026-05-20-stage-5-make-v2-fast.md`.
  HW cursor is now treated as implemented prerequisite work, not the
  Stage 5 scope. Stage 5 is the measured perf-closure pass: telemetry
  first, bounded frame production, COW-authoritative compositor mode,
  paint-submit aggregation, cheaper compose, allocation-churn removal,
  then syncobj/direct-scanout/plane strategies only if profiling still
  justifies them.

  - [x] **Task 4 layer 1 — DescriptorPoolRing.** Landed
    2026-05-22 (commits `fb058a6` through `e12a559`, 14 commits on
    `perf` branch). Spec:
    `docs/superpowers/specs/2026-05-21-descriptor-pool-ring-design.md`;
    plan: `docs/superpowers/plans/2026-05-21-descriptor-pool-ring.md`.
    Per-call `BatchDescriptorArena` instantiation in
    `try_vk_render_composite` + `try_vk_render_traps_or_tris`
    replaced with a long-lived `DescriptorPoolRing` on `EngineInner`
    cycling Free/Active/InFlight pools by `acquire_generation`
    watermark. `vkResetDescriptorPool` failure poisons the ring
    (hard-error propagation: subsequent `acquire_set` returns
    `ERROR_UNKNOWN`). v1's `BatchDescriptorArena` stays in tree —
    `paint_batch.descriptor_arena_mut()` still drives it.

    **In-tree gates** (lavapipe ICD, 2026-05-22):
    11 ring unit tests pass
    (`crates/yserver/src/kms/v2/descriptor_pool_ring.rs`);
    3 acceptance gates pass
    (`v2_render_composite_bumps_pool_create_telemetry`,
    `v2_render_composite_pool_creates_bounded_after_warmup`,
    `v2_render_traps_pool_creates_bounded_after_warmup`).
    Pool ring stats from the 2000-op acceptance runs: `creates=2`,
    `resets=7`, `residency=2` on both Composite and Trapezoid paths
    — pools recycle, residency stays bounded.

    **Bee hardware capture 2026-05-22** (Ryzen 9 6900HX / RDNA2 /
    RADV, MATE drag workload; perf data `yserver-mate.perf.data`,
    telemetry `yserver-hw-mate.log`, full analysis in the Stage 5
    plan §"Bee 2026-05-22 perf-branch findings"):
      - Ring fix delivered as designed: `descriptor_pool_creates/s = 0`
        through the drag; `descriptor_pool_resets/s = 5-6` (recycle
        path runs).
      - The yoga/Turnip pathology (per-call `vkCreateDescriptorPool`
        → `msm_ioctl_vm_bind` shmem pin) was never material on bee,
        so the bee drag-lag user-perceived state did NOT improve.
      - Bee's drag-lag hot path is `ioctl → libvulkan_radeon →
        amdgpu` at `queue_submit2/s = 2119` (~35 submits/frame, one
        kernel round-trip every ~470 µs). Next perf-branch layer:
        Stage 5 Task 3 (paint-submit aggregation), diagnostic-first
        per the timeline-semaphore lesson in
        `feedback_perf_branch_2026_05_10`.

    **Yoga hardware capture 2026-05-22** (Snapdragon X1 / Adreno X1
    / Turnip, same MATE drag workload; full analysis in the Stage 5
    plan §"Yoga 2026-05-22 perf-branch findings"). This is the
    capture the design was authored against — the 2026-05-21
    baseline showed `vkCreateDescriptorPool → msm_ioctl_vm_bind`
    shmem-pin path at ~36% of yserver's own CPU.
      - `descriptor_pool_creates/s = 0` in 50 of 52 one-second
        buckets; **2 total creates** across the entire 52-second
        drag (was implicit ~4700/s on the pre-ring baseline — four
        orders of magnitude reduction).
      - `descriptor_pool_resets/s = 0–26` (avg ~6–10 during drag);
        recycle path runs as designed.
      - `descriptor_allocations/s = 180–183` (unchanged from
        baseline — same allocations, recycled pools).
      - Peak `paint_submits/s = 8117` (drag avg 3807; baseline was
        700–4700, so we're at parity or higher).
      - yserver total CPU **0.32%** of system (`perf report` with
        system-wide capture); `libvulkan_freedreno.so` inside
        yserver another 0.44%. No Rust symbol above 0.05%.
      - The `create_descriptor_pool → msm_ioctl_vm_bind` path that
        hit ~1.63% of total system CPU on the baseline is no longer
        measurable at the 0.05% threshold.
      - User subjective: **no CPU spikes during drag** — matches
        the data.

    **Silence hardware capture 2026-05-22** (i9 13900k / rx580
    Polaris/GCN4 / RADV / dual 2560x1440, same MATE drag workload;
    full analysis in the Stage 5 plan §"Silence 2026-05-22
    perf-branch findings"). The perf recipe defaults to
    `RUST_LOG=warn` which suppresses `INFO`-level v2_telemetry, so
    telemetry and perf cover two consecutive drag runs.
      - System fully responsive; drag silky-smooth; CPU spikes
        peak ~30% user-subjective, confirmed by perf at ~1.1% of
        total system CPU = ~35% of one logical core averaged
        across the 13900k's 32 logical cores.
      - **Paint volume 3-9× bee** because silence's CPU isn't the
        limiter: `paint_submits/s` avg 6852 peak 18910 (bee peak
        2048); `queue_submit2/s` avg 7069 peak 19379 (bee peak
        2119). Same X11 client traffic; bee was rate-limited by
        single-thread cost so it never measured what MATE actually
        wanted to push.
      - **`composite_submits/s` avg 98 peak 121** matches the
        dual-output prediction (2 × 60 Hz; bee single-output was
        59). `frame_present_count/s` tracks 1:1 — KMS keeps up on
        both outputs.
      - **`storage_allocations/s` avg 1605 peak 6073 — 13× bee.**
        Dual output compounds with bigger surfaces; every
        full-output redirected backing misses the `PixmapPool`
        (≤128px bucket cap). Task 5 territory; pool needs a
        separate bucket regime for compositor-sized surfaces.
      - **DescriptorPoolRing working as designed:**
        `descriptor_pool_creates/s` ≈ 0 (2 across the whole run,
        both in warmup); `descriptor_pool_resets/s` avg 24 peak
        65; `descriptor_allocations/s` avg 255 peak 304 (close to
        yoga's 180). Ring scales with submit rate without
        exploding creates.
      - **`cpu_fence_wait_ns/s` avg 76 ms peak 206 ms** (bee 12
        ms). 7-20% of one core in fence waits — Task 6 territory
        but doesn't bind on silence either.
      - **Perf hot-path shape identical to bee, diluted.**
        `libvulkan_radeon.so` 0.25% / 0.08%, `libc` `__ioctl`
        0.42% / 0.06%; no Rust symbol above the 0.05% threshold.
        Same `main → run_core → … → __ioctl → libvulkan_radeon`
        chain. Confirms the bottleneck is universal across
        AMD/RADV; it only *binds* where single-core budget runs
        out.
      - **`VK_EXT_image_drm_format_modifier` missing on rx580
        under RADV** — `Vulkan-fed scanout will not work` warning
        logged at startup, yet the desktop displays correctly,
        so a fallback scanout path is in use. Worth a follow-up
        to confirm which path and whether it accounts for any of
        the silence-specific allocation behaviour. Tracked as a
        Stage 5 Task 5 sub-question, not a perf gate.

    **Smearing artifact diagnosis (silence-specific surfacing;
    underlying bug is general).** Drag showed occasional
    smearing / damage trails on silence that bee/yoga didn't
    expose. Telemetry pins it: `damage_fraction` hits 1.00 in
    peak buckets while `full_redraw_fallback/s` stays ~0 across
    the run. `pick_repaint_region` keeps choosing `Clipped` with
    `loadOp=LOAD` even when ~100% of the output is damaged;
    Clipped at 99% damage paints 99% of pixels and leaves the
    residual ~1% as prior buffer-age content — that residual is
    the smearing. Bug is the strategy selection (no
    `damage_fraction > threshold → Full` arm); silence surfaces
    it because silence is the first hardware with enough headroom
    to push damage_fraction to saturation under MATE drag. Stage
    5 Task 4 already calls out "full redraw when clipping is more
    expensive than redraw" — this is its correctness corollary.

    The per-hardware-class bottleneck split is now empirically
    established on three axes:
      - **yoga (Snapdragon X1 / Turnip)** — `vkCreateDescriptorPool
        → msm_ioctl_vm_bind` pin path. Fixed by Task 4 layer 1.
      - **bee (Ryzen 9 6900HX / RADV)** — `vkQueueSubmit2` ioctl
        rate (~2k/s) bound by single-thread budget. Task 3.
      - **silence (i9 13900k / RADV)** — same ioctl-rate cost as
        bee but ~3-9× higher absolute volume, absorbed by
        single-core headroom. Perf does not bind; the higher
        damage saturation exposes the `pick_repaint_region`
        correctness gap (smearing).

    Task 4 layer 1 + Task 3 POC + render_composite generalization
    fast-forwarded to `master` together (HEAD `4ecb271`). Remaining
    Stage 5 work (Task 3 `render_fill` extension, Task 4 damage
    strategy, Task 5 follow-ups) continues directly on `master`.

  - [~] **Task 3 prep — submit-trace instrumentation +
    diagnostic capture.** Landed on `perf` 2026-05-22.
    `YSERVER_SUBMIT_TRACE=<path>` (off by default, zero hot-path
    cost) writes one TSV row per `vkQueueSubmit2` with kind +
    target + op + src/mask class + flags. Wired into all 21 v2
    submit sites + the per-output scene-compose loop. The two
    `-telemetry` Justfile recipes enable it automatically and
    write to `yserver-{mate,xfce}.submit.tsv`. New module
    `crates/yserver/src/kms/v2/submit_trace.rs` (630 LoC, 6
    unit tests including a kind-name prefix-collision property
    check).

    **Silence drag capture 2026-05-22** (45.5 s, 380,917
    submits, 8,376/s avg). Full analysis in the Stage 5 plan
    §"Silence 2026-05-22 submit-trace findings (Task 3 design
    data)". Headline:
      - **37.7 % of submits sit in trivially coalesce-able runs**
        (consecutive same-target same-kind same-(op, src_class,
        mask_class)). Aggregating each run to one CB collapses
        143,560 of 380,917 submits → ~5,200/s post-aggregation.
        On bee that lands well below the ~2,000/s steady-state
        where the lag bound.
      - Three kinds carry 96 % of the savings: `render_composite`
        (88k savings), `copy_area` (40k), `render_fill` (8k).
      - Biggest single hotspot: **marco compositor `copy_area`
        onto COW — 46,920 of 62,255 (75 %) target drawable
        id=35**. Runs of length 12-50. Single-target coalescing
        here alone captures ~40k of the 143k savings.
      - `render_composite` keys concentrate on 4 dominant
        tuples (`over | direct | no_mask` 35 %, `src | direct
        | no_mask` 25 %, `over | direct | direct` 18 %, `src |
        gradient_linear | no_mask` 6 %). The aggregation key
        `(target_id, kind, op, src_class, mask_class)` matches
        the runs naturally.
      - **Aggregation boundary is the main-loop tick** (end of
        `maybe_composite`, before `scene.tick`). Compose reads
        from every touched target, so flushing the pending-op
        queue immediately before compose runs is correctness-
        for-free; no cross-tick ordering work needed.

    Bee re-capture pending hardware access. Next concrete step
    is Task 3 brainstorm → spec → plan (same shape as
    DescriptorPoolRing / Task 4 layer 1), with the COW
    `copy_area` slice as the smallest valuable proof-of-concept.

  - [~] **Task 3 POC — COW `copy_area` coalescing landed
    2026-05-22** on `perf` at `0bec1b3`. Full design + numbers
    in the Stage 5 plan §"Task 3 POC 2026-05-22 — COW
    `copy_area` coalescing".

    `RenderEngine` grows `PendingCowBatch` (one CB + ticket
    across N appends) plus `cow_copy_area` /
    `flush_cow_batch` / `drain_cow_flush_records`. Auto-flush
    hooks at the top of every other engine entry point keep
    same-queue submission order correct. Backend routes
    `copy_area` to the batched path when
    `dst_target.id == self.cow_id`; per-call telemetry
    suppressed and re-emitted at flush time with
    `batch_size = coalesced_count`. New `cow_batches_flushed`
    + `cow_copies_coalesced` counters on `Telemetry`.

    **Silence verification — same 45 s MATE drag:**

    | metric                    | pre-POC | post-POC | Δ        |
    | ------------------------- | ------: | -------: | -------: |
    | `paint_submits/s` avg     |   6,852 |    5,653 | **−18 %** |
    | `paint_submits/s` peak    |  18,910 |   14,040 | **−26 %** |
    | `queue_submit2/s` avg     |   7,069 |    5,850 |  −17 %   |
    | `queue_submit2/s` peak    |  19,379 |   14,438 |  −25 %   |
    | `cpu_fence_wait_ns/s` avg |   76 ms |    45 ms | **−40 %** |
    | `composite_submits/s` avg |      98 |       98 | unchanged ✓ |

    Cow batch shape: 10,111 flushes; **avg batch size 5.41,
    peak 46**. Cow-path submit collapse: 46,920 → 10,111 =
    **78 % fewer cow submits**. Non-cow `copy_area` path
    untouched (`avg_batch_size = 1.00` as designed).

    **Bee projection:** pre-POC bee bound at ~2 k submits/s;
    pre-POC silence ran 8.4 k/s; post-POC silence 5.7 k/s →
    projected bee ~1.4 k/s, comfortably below the
    user-perceived lag floor. Bee re-capture pending hardware
    access.

    **Tests:** 3 Vk-backed lavapipe tests cover the marco
    pattern (4 distinct srcs → 1 cow dst), same-src repeat
    dedupe, and the per-method auto-flush hook. 368 lib + 40
    lavapipe + 35 acceptance tests pass; default clippy
    clean. (One pedantic over-100-lines warning on
    `cow_copy_area`; deferred.)

    **End-of-session damage artifacts** observed on the
    post-POC drag are the pre-existing silence
    `pick_repaint_region` damage-saturation bug
    (`damage_fraction → 1.0` while `full_redraw_fallback`
    stays ~0) reproducing unchanged — not POC-caused. Scanout
    dumps held off-tree for the Task 4 correctness fix later.

    **Remaining Task 3 work**: extend the aggregation pattern
    to `render_composite` (88 k savings) + `render_fill`
    (8 k savings). Same `begin → append → flush` shape but
    aggregation key needs `(target_id, op, src_class,
    mask_class, pipeline_id)` instead of just `target_id`,
    and per-call descriptor sets diverge per key.

  - [~] **Task 3 generalization — `render_composite` batching
    landed 2026-05-22** on `perf` at `68af625`. Full design in
    the Stage 5 plan §"Task 3 generalization 2026-05-22 —
    render_composite". Took two iterations:

    **Iteration 1 (over-strict key)** — failed by measurement.
    Predicate keyed on the full per-call signature including
    `src_id`, `mask_id`, src/mask `repeat`, src/mask
    `pict_format`. Silence verification: **1.005 calls/batch**
    (essentially no coalescing); `paint_submits/s` *regressed*
    from 5,653 to 6,158 (+9 %). Diagnosis: marco's compositor
    pump is "N different srcs → one stage texture" (same shape
    as cow `copy_area`); the over-strict predicate rejected
    every same-target run because `src_id` varied per call.
    The submit-trace's `src_class` column conflated distinct
    `src_id`s into "direct", which mis-led the original
    Iter-1 analysis — trace schema lesson for future Task 3
    work.

    **Iteration 2 (relaxed key)** — measured success. Predicate
    cut to four fields that drive pipeline + render-pass:
    `dst`, `op`, `dst_pict_format`, `mask_component_alpha`.
    Everything else (`src_id` / `mask_id`, src/mask `repeat`,
    src/mask `pict_format`, transforms, `clip_rects`) is
    re-encoded per append: each append allocates its own
    descriptor set, `cmd_bind_descriptor_sets` inside the
    open render pass, scissor + push consts per draw.
    `record_render_composite_open/draws/close` split so the
    pipeline binds once at open and the per-append descriptor
    binding happens inside `_draws`.

    **Silence verification — same 45.5 s MATE drag:**

    | metric                            | pre-POC | cow-only | render-relaxed |
    | --------------------------------- | ------: | -------: | -------------: |
    | `paint_submits/s` avg             |   6,852 |    5,653 |   **4,180**    |
    | `paint_submits/s` peak            |  18,910 |   14,040 |   14,814       |
    | `queue_submit2/s` avg             |   7,069 |    5,850 |   **4,377**    |
    | `composite_submits/s` avg         |      98 |       98 |       98 ✓     |
    | `render_batches_flushed/s` avg    |   n/a   |   n/a    |   1,294        |
    | `render_composites_coalesced/s` avg | n/a   |   n/a    |   2,018        |

    Cumulative reduction in `paint_submits/s` avg: **−39 %
    vs pre-POC, −26 % on top of cow alone.** Render batch
    shape: 122,103 flushes containing 174,953 underlying
    composites = **avg 1.43 calls/batch, peak 8**.
    `composite_submits/s` unchanged at 98 — scene compose
    path untouched as designed.

    **Tests:** four new Vk-backed lavapipe tests covering
    same-key coalesce (with **different srcs** to verify
    per-append descriptor rebinding), key mismatch flush,
    Solid src skipping the batched path, and the per-method
    auto-flush hook. 368 lib + 44 lavapipe tests pass;
    default clippy clean.

    **Out of scope for the POC:**
    - `render_fill` (Solid src, ~8 k of the 143 k total
      coalesce savings) — would need `record_solid_color_clear`
      lifted out of the render pass; deferred until bee
      re-capture justifies it.
    - Bee + yoga re-capture pending hardware access.

    **One transient "eog window stayed at origin" observed
    during silence verification.** Could not repro on
    master, on perf HEAD, or with the relaxed POC reverted.
    Filed as a non-repro flake. Scanouts saved off-tree.

    **Bee re-validation 2026-05-22 surfaced UAF + PRESENT
    deadlock + drag latency.** Plain `yserver-mate-hw` on
    bee (Rembrandt RDNA2 iGPU) wedged with `ERROR_DEVICE_LOST`
    flooding paint paths. RADV's `addr_binding_report` named
    it: a 256×256 d32 mate-panel icon pixmap was destroyed
    while a coalesced `render_composite` CB still held a
    descriptor for its VkImageView; gpu-allocator recycled
    the slab in 115 µs into a smaller image at the same VA;
    the next pageflip's CB sampled the recycled page; TCP
    permission fault. Bee-only because Rembrandt's GTT
    fast-recycle path + RDNA2's strict TCP boundary check
    expose the dangling-descriptor window that silence
    (rx580/GCN4), yoga (Adreno/turnip), and fuji (Intel/ANV)
    silently survived. **Fix landed:** engine eagerly stamps
    the batch ticket onto src/mask/dst at append time (closes
    the destroy_now path on `decref` while the batch CB is
    pending), and `wait_for_drawable_idle` now flushes
    pending batches before sampling `last_render_ticket`
    (the round-2 deadlock the eager touch alone introduced
    — `wait for drawable 0x103: TIMEOUT`, screen black, kernel
    alive via SAK + SysRq). Four regression tests gate it
    (three engine-level + one backend-level), all verified
    red→green. bee CC drag visibly lags post-fix — not a
    *measured* regression though (pre-fix bee crashed before
    steady state, silence pre-fix was qualitatively fast but
    silence is a much faster machine). yserver-side CPU
    shape is unchanged from the perf-branch baseline (4.47 %
    of 16 cores vs 4.26 %, flat user-space). The lag is the
    PRESENT path correctly serializing on the GPU finishing
    its frame's cow_batch/render_batch — pre-fix raced
    (`last_render_ticket == None` → immediate return → Mesa
    WSI client woke before COW actually had the content),
    independent of whether that race happened to feel fast
    on any given machine. Followup filed as Stage 5 Task 6.1
    (PRESENT IN_FENCE_FD — move the wait off the CPU into
    the KMS atomic-commit path via `ScanoutBo::export_
    semaphore`). Full chain in the Stage 5 plan §"Bee
    2026-05-22 render-batch UAF + PRESENT wait — fix landed".
    Diagnostic recipe `just yserver-mate-hw-vkdebug` added
    (with a warning that it's not survivable on Renoir —
    `RADV_DEBUG=syncshaders` stalls the display controller
    hard enough to need SysRq recovery).

    **Task 6.1 deferred PRESENT completion attempt — branch
    `feature/deferred-present-completion`, shelved 2026-05-23.**
    Spec
    `docs/superpowers/specs/2026-05-23-deferred-present-completion-design.md`;
    plan `docs/superpowers/plans/2026-05-23-deferred-present-completion.md`.
    Implemented the deferred-completion design end-to-end (18
    commits on the branch, lib tests 384 / 49 ignored green,
    clippy clean, vng smoke recipe added as
    `just yserver-defpresent-vng-smoke`). Goals: replace `8ca552a`
    (sync wait + bee fix) with an async mechanism that closes the
    bee UAF without the yoga deadlock and without per-PRESENT
    CPU fence waits.

    Two hardware findings:
    1. **Yoga / Turnip hard hang**, fixed by `4f566e6`. Initial
       implementation captured `engine.current_cow_batch_ticket()`
       at PRESENT::Pixmap time and called
       `vkGetFenceFdKHR(SYNC_FD)` on it. That fence is recorded
       but not submitted at PRESENT time (the cow_batch CB is
       still open; submission lands later at `flush_cow_batch`).
       Per `VUID-VkFenceGetFdInfoKHR-handleType-01457` ("the
       fence must have an associated fence signal operation that
       has been submitted for execution"), calling export on an
       unsubmitted fence is UB — Turnip on yoga hung the entire
       process; lavapipe likewise hung in a unit test attempt
       (Task 4 verbatim test was dropped).
       Fix: capture `dst.last_render_ticket` (set by
       `engine.copy_area`'s `store.touch_render_fence` after
       `end_and_submit_op` — fence has a queued signal op).
       Safety net for the rare `dst == cow_id` corner: force-
       flush the cow_batch first.
    2. **Bee / RADV cursor-only regression, blocking ship.**
       With the `4f566e6` fix in place: no deadlock, no UAF,
       sustained 60 FPS render activity (`cpu_fence_wait_ns/s
       = 0`). Clients (`mate-panel`, `caja`, `marco`, …) connect
       and paint their backing pixmaps successfully (panel
       backing 254KB / 256KB non-zero — fully drawn; caja-
       desktop full-screen backing 100% non-zero). COW has ~25%
       non-zero pixels (some cow_copy_areas did flush — `cow_
       batches_flushed/s = 1` peak). **But the scanout BO is
       essentially empty (541 non-zero bytes out of 11MB).**
       KMS pageflips a black framebuffer; only the cursor
       plane (which is independent of the scene-compose CB) is
       visible. Marco bails out of compositor mode with
       `Window manager error: Unable to open X display :7`
       after only 11 X requests — its compositor-helper
       subprocess is failing to open a secondary connection
       that 8ca552a accepts cleanly. Cause unknown; v2
       `scene.rs` is byte-identical to 8ca552a and the engine
       eager-touch is also identical (Task 15 restored it
       verbatim from 8ca552a).

    Hypothesis being tested: MATE's `mate-session-check-accelerated`
    GL probe routes through Mesa WSI which uses PRESENT, so the
    deferred-PRESENT path IS exercised even though MATE itself
    doesn't visibly use GL. A wrong IdleNotify timing or stale
    `state.sync_fences` bookkeeping mid-probe might leave the GL
    helper in a bad state → marco compositor child fails to
    initialise → COW pump never runs → black scanout. Removing
    `VK_KHR_external_fence_fd` from the wanted device-extension
    list as a long-shot diagnostic crashed yserver immediately
    (ash's loader-stub panics when the function is called without
    the extension enabled, even though the call site is only
    reached during PRESENT — confirms MATE startup DOES generate
    PRESENT traffic). Reverted that diagnostic.

    Cross-machine hardware coverage on the branch:
      - **silence (rx580 / RADV)**: not tested (lower priority —
        bee + yoga drive the design).
      - **bee (Rembrandt RDNA2 / RADV)**: branch + fix runs,
        cursor only. Master alone hits the original
        `ERROR_DEVICE_LOST` UAF (matches `8ca552a` chain).
        `8ca552a` itself works fully.
      - **yoga (Snapdragon X1E / Turnip)**: branch without fix
        deadlocks within 2 s of marco starting (Turnip's
        VUID-01457 enforcement). Branch + fix: not re-tested
        after the fix landed.
      - **vng smoke (Venus → host GPU)**: branch + fix runs
        glxgears at 210 FPS, `cpu_fence_wait_ns/s = 0`, vs
        master at 78–93 ms/s in synchronous waits. Useful as a
        regression gate but doesn't exercise marco's COW
        pump (glxgears targets its own window, never the COW).

    Branch is preserved on `origin/feature/deferred-present-completion`
    (commits `faa7fca`…`4f566e6`). vng smoke recipe lives in the
    Justfile. Not ready to land; the cursor-only regression
    blocks bee usability, and reverting to master re-opens the
    bee UAF.

    **2026-05-23 Codex follow-up (working tree, hardware smoke
    pending):** replaced the temporary `FenceTicket` polling
    workaround with the intended semaphore-batch design. COW
    `PRESENT::Pixmap` now attaches completion payloads to the open
    COW copy batch; flush submits the batch with one dedicated
    export-only `VkSemaphore`, exports a `SYNC_FD`, registers that fd
    with the backend's PresentCompletion epoll, and drains all events
    attached to that batch together when the fd signals. The
    `FenceTicket` stays purely internal for I6a lifetime/retirement.
    Non-COW PRESENT uses a signal-only same-queue submit as a
    correctness fallback, and the old `VK_KHR_external_fence_fd` /
    fence sync-file export path was removed. The degraded 1 ms
    polling path remains only for semaphore setup/export failure or
    Vk-less tests.

    **2026-05-23 perf follow-up:** first semaphore smoke rendered
    correctly but showed higher `cow_batches_flushed/s` under drag.
    Root cause in code review: `maybe_composite` flushed open COW /
    render batches before checking whether any output could submit;
    if a pageflip was still pending, `scene.tick` skipped after the
    batch had already become a GPU submit. Working tree now gates
    the load-bearing `maybe_composite` flush on
    `scene.has_output_ready_for_submit()` and `next_wakeup` no longer
    busy-wakes for a dirty scene that is blocked solely on pageflip /
    retry. This should let COW copies coalesce until the vblank-limited
    scanout path can consume them.

    **2026-05-23 bee hardware close — Task 6.1 functionally fixed,
    drag lag delegated to next perf phase.** Bee MATE telemetry on
    the optimised working tree (mate-session, ~30 s session, no
    instrumentation overhead): `cow_batches_flushed/s` peak 152
    (down from 218 pre-pacing-fix), `cow_copies/batch` ratio 8.09
    (up from 5.75 — aggregation now ahead of the 8ca552a baseline
    of ~5.5), `cpu_fence_wait_count/s` peak 24 (down from 28),
    `cpu_fence_wait_ns/s` peak 26 ms (down from 31 ms). PRESENT
    completion is no longer the structural bottleneck. The
    `paint_submits/s` increase (2255 → 3240, +45 %) and
    `queue_submit2/s` increase (2306 → 3304, +43 %) are back-
    pressure removal: clients + compositor are no longer artificially
    stalled by synchronous PRESENT completion, so MATE produces
    more frames worth of activity. **Subjectively bee drag still
    feels laggy under heavy load** — but that matches the previously-
    measured bee bottleneck: per-`queue_submit2` `ioctl →
    libvulkan_radeon → amdgpu` kernel round-trip overhead. We were
    at 2119/s on the perf-branch capture; we're now at 3304/s. Lag
    is structurally pre-existing and unaddressed by Task 6.1.

    **Followup filed: submit-rate reduction on bee.** Hot path is
    raw queue_submit2 frequency. Next perf phase targets bigger
    paint/render batches, fewer per-op submits, and identifying the
    top non-COW submit sources in `yserver-mate.submit.tsv` (the
    top three by row count from the 2026-05-23 bee capture were
    `render_composite=20171`, `render_fill=17973`, `composite_glyphs=8993`).
    Task 6.1 lands as-is.

    **nvidia hardware capture 2026-05-23** (NVIDIA proprietary
    driver, single output DP-2 @ 2560x1440, MATE session ~39 s).
    **Captured pre-Phase-A** (Stage 5 baseline; no `submit_group_*`
    counters in this run). First yserver-v2 run on NVIDIA proprietary;
    bootstraps clean (`driver_id=NVIDIA_PROPRIETARY`, scanout
    modifier=0x0 linear fallback — proprietary userspace doesn't
    expose modifier-friendly tilings, same shape as the rx580 RADV
    fallback noted in the silence 2026-05-22 capture). HW cursor
    plane up (64x64 ARGB8888), first pageflip immediate, no v2 gaps
    logged, no `not yet implemented` warns. 38 telemetry buckets:
      - `paint_submits/s` avg 1,641 peak 3,156;
        `queue_submit2/s` avg 1,702 peak 3,216. Same submit-rate
        ceiling as bee's 2026-05-23 post-Task-6.1 capture (peak
        3,304) on a similar single-output mate-session workload —
        confirms the bee finding that the ceiling is universal
        once coalescing is on, not RADV-specific.
      - `composite_submits/s` avg 55 peak 61, `frame_present_count/s`
        tracks 1:1; `missed_pageflips/s = 0` across all buckets.
        Display path solid.
      - `cpu_fence_wait_ns/s = 0` everywhere — Task 6.1 deferred-
        PRESENT semaphore-batch design holds on NVIDIA. No
        synchronous waits introduced by the export-fd path.
      - `descriptor_pool_creates/s` 2 across the whole run (warmup
        only); `descriptor_pool_resets/s` avg 4.7 peak 8. Ring
        recycles as designed.
      - Cow coalescing: `cow_batches_flushed/s` avg 70 peak 111;
        `cow_copies_coalesced/s` avg 536 peak 937 (avg
        `copies/batch ≈ 7.7`, peak 8.4). Render coalescing:
        `render_batches_flushed/s` avg 410 peak 749;
        `render_composites_coalesced/s` avg 543 peak 889 (avg
        `composites/batch ≈ 1.3`).
      - `storage_allocations/s` avg 495 peak 881 (single output;
        bigger than bee, smaller than dual-output silence — same
        pattern, full-output redirected backings missing the
        ≤128px PixmapPool bucket cap). Task 5 territory.
      - From the submit trace (`yserver-mate.submit.tsv`, 64 k
        rows): copy_area avg_batch 4.3 peak 26 — half of all
        copy_areas target id=39 (the COW); render_traps avg_batch
        19.6 peak 60; composite_glyphs avg_batch 12.0 peak 27;
        **`render_fill` avg_batch 1.27** — largest unexploited
        coalesce surface (22 k rows, batch ≈ 1), confirms the bee
        Task 3 followup target.
      - **Damage-saturation bug reproduces:** `damage_fraction =
        1.000` in 3 of 38 buckets, ≥0.98 in ~10 more,
        `full_redraw_fallback/s = 0` in 37/38. Same
        `pick_repaint_region` correctness gap silence first
        surfaced 2026-05-22 — now seen on a third hardware class.
      - Client-side: nvidia-libGL DRI3 doesn't bind (`glx: failed
        to create dri3 screen / failed to load driver: nvidia-drm`
        in `mate.log`). yserver's Stage 4d.3 DRI3 backfill exports
        fences/syncobjs correctly but the NVIDIA proprietary
        userspace GLX wants its own kernel hooks. mate-session-
        check-accelerated falls back to llvmpipe / skips GL —
        does not block the session.

    **air hardware capture 2026-05-25** (Apple M1, Asahi ALARM
    kernel 6.19.14-2-1-ARCH, single output eDP-1 @ 2560x1600, MATE
    session ~35 s). First yserver-v2 run on aarch64 / Apple Silicon.
    Bootstrap required one fix on the `asahi` branch: Asahi exposes
    a split-driver layout — `/dev/dri/card0` is the `asahi` GPU
    (render-only, `MODE_GETRESOURCES → EOPNOTSUPP`) and
    `/dev/dri/card2` is `apple-drm` (KMS). `resolve_drm_device` in
    `lib.rs` only probed card0/card1 and didn't distinguish render-
    only nodes; now it scans `/dev/dri/card*` and keeps the first
    whose `resource_handles()` succeeds (commit `90c5c57`). The
    Stage 4d.3 DRI3 dev-walk fallback already handled the
    parent-mismatch case so `/dev/dri/renderD128` (asahi GPU) gets
    picked up cleanly for Vulkan + DRI3 from apple-drm's card2.
    After the resolver fix: clean bootstrap
    (`driver_id=MESA_AGXV`, scanout modifier=0x0 linear fallback —
    apple-drm doesn't advertise modifier-friendly tilings, same
    shape as the rx580 RADV and NVIDIA proprietary fallbacks), no
    v2 gaps logged, no `not yet implemented` warns. HW cursor
    plane found via legacy `set_cursor2` fallback: `cursor: found
    0/1 atomic cursor planes; remaining CRTCs will use legacy
    ioctls` — apple-drm doesn't expose an atomic cursor plane;
    the 64×64 ARGB8888 cursor still works via the legacy path.
    Atomic-commit despite `DRM_CLIENT_CAP_ATOMIC` rejection works
    end-to-end — confirms the hopeful comment in `drm/device.rs`'s
    `enable_atomic_capabilities`. 35 telemetry buckets:
      - `paint_submits/s` avg 1,552 peak 9,496;
        `queue_submit2/s` avg 1,618 peak 9,554. Steady-state
        below bee's post-Task-6.1 ceiling (3,304) and nvidia's
        ceiling (3,216); the peak (9,554) shows the workload
        bursts harder than nvidia/bee but the bursts don't
        accumulate — frame production tracks composite at 60 Hz
        without backpressure.
      - `composite_submits/s` avg 53 peak 61,
        `frame_present_count/s` tracks 1:1;
        `missed_pageflips/s = 0` across all buckets. Display
        path solid.
      - `cpu_fence_wait_ns/s` avg 1.44 ms peak 31.7 ms; non-zero
        but well below bee/silence pre-Task-6.1. Task 6.1
        deferred-PRESENT semaphore-batch design holds on AGX.
      - `descriptor_pool_creates/s` 2 across the whole run
        (warmup only); `descriptor_pool_resets/s` avg 4.6 peak
        9. Ring recycles as designed on a 4th driver
        (Mesa AGX-V joins RADV, NVIDIA, Turnip).
      - Cow coalescing: `cow_batches_flushed/s` avg 77 peak 160;
        `cow_copies_coalesced/s` avg 591 peak 1,102 (avg
        `copies/batch ≈ 7.7`, matching nvidia). Render
        coalescing: `render_batches_flushed/s` avg 368 peak
        1,951; `render_composites_coalesced/s` avg 523 peak
        2,069 (avg `composites/batch ≈ 1.34`).
      - `storage_allocations/s` avg 443 peak 1,887 (single
        output @ 2560x1600; matches nvidia's 495/881 shape on
        the same workload — full-output redirected backings
        missing the ≤128px PixmapPool bucket cap). Task 5
        territory.
      - From the submit trace (`yserver-mate.submit.tsv`, 57 k
        rows): `composite_glyphs` avg_batch 10.30 peak 62;
        `render_traps` avg_batch 17.06 peak 39; `copy_area`
        avg_batch 3.97 peak 26 (cow target dominates as
        elsewhere); `render_composite` avg_batch 1.34 peak 6;
        **`render_fill` avg_batch 1.24** (17,897 rows) — same
        largest unexploited coalesce surface as nvidia and bee.
      - **Damage-saturation bug reproduces** on a 4th hardware
        class: `damage_fraction = 1.000` in several buckets,
        `full_redraw_fallback/s ≈ 0`. Same `pick_repaint_region`
        correctness gap silence first surfaced 2026-05-22 —
        AGX joins RADV/silence and NVIDIA/proprietary. Did not
        visibly smear on this run.
      - User subjective: **completely lag-free** under the same
        MATE drag workload that lags on bee. Bee remains the
        sole hardware where steady-state submit rate binds the
        user-perceived envelope; the M1's aarch64 ioctl path
        and/or asahi GPU submit path absorb the load that
        Rembrandt's amdgpu round-trip cannot.

    **2026-05-23 bee wrapper-overhead baseline (Phase A T3.5 + T3.6
    landed):** `queue_submit2/s` peak **2457** (pre-Phase-A peak was
    3304; ~25 % lower already, likely workload variance + the
    deferred-PRESENT-completion fix from 41f6fbb in-tree). Wrapper
    is bit-identical to today's per-op cadence at `max_size=1`:
    `submit_group_size_avg` 1.00-1.04, histogram dominated by the
    size-1 bucket, `submit_group_flush_reason_max_size/s` accounts
    for ≥ 95 % of flushes. `submit_group_aborts/s` = 0 throughout.
    `active_descriptor_pool_count_high_water` = 2 (no ring pressure).
    `active_staging_bytes_high_water` 14.7 MB. Histogram occasionally
    spikes to size=13 from `image_text`/`composite_glyphs` glyph-
    upload loops (documented borrow-factoring exception where the
    inner-loop appends defer their flush to the outer paint-op's
    tail). All T3.6 stop-and-investigate conditions clear — proceeding
    to T4 (cap=16 + scene-compose flush).

    **2026-05-23 yoga Phase A full capture** (Snapdragon X1E / Adreno
    X1 / Turnip, MATE drag, full Phase A in tree at HEAD `189e8dd` —
    cap=16, all four flush triggers (sync_boundary, scene_compose,
    pageflip_retire, present_completion_signal) wired, plus the T6/T7
    close-batches-before-flush fix (189e8dd) and the empty-flush
    open-batch-ticket fix (b1cbbe9) that bee MATE drag at cap=16
    surfaced as latent invariant violations):
      - `queue_submit2/s` steady 1500-2100, peak 5752 (vs pre-Phase-A
        yoga peak ~8200; ~30 % collapse on peaks, similar on steady).
      - `submit_group_size_avg` steady 6.0-7.5, peak 12.19;
        `submit_group_size_max_in_window` mostly cap-bound at 16.
      - `submit_group_flushes/s` steady 250-350, peak 610.
      - Flush-reason split: `present_completion_signal/s` 114-180
        (dominant — every COW PRESENT), `scene_compose/s` ~60,
        `pageflip_retire/s` ~60, `max_size/s` 60-142, `sync_boundary/s`
        6-92 (get_image bursts), `shutdown/s` 0.
      - `submit_group_aborts/s` = 0 (no failed submits, no UAFs).
      - `active_staging_bytes_high_water` = 21.7 MB (matches spec's
        "16 × worst-op footprint" envelope).
      - `active_descriptor_pool_count_high_water` = 2 (no ring
        pressure on this hardware).
      - `cpu_fence_wait_ns/s` steady 0; occasional 12-88 ms bursts
        on `get_image` paths.
      - **Anomaly:** `submit_group_size_max_in_window` shows values
        > cap (18, 24, 25, 26) in some peak rows. Reproduces on iMac
        too — real telemetry-or-cap-check bug, not yoga-specific.
        Filed but not Phase-A blocking.
      - User subjective: lag-free, but yoga was already lag-free
        pre-Phase-A (Task 4 layer 1 fixed yoga's pathology). So no
        perceptible win, no regression — what we expected.

    **2026-05-23 iMac 19,2 Phase A capture** (NEW analogue platform,
    Intel i5-8500 + Radeon Pro Polaris Baffin / GCN4 / RADV,
    `connector=eDP-1` at 3840x2160, Ubuntu, same Phase A branch
    `189e8dd`). Same GCN4 generation as `silence`'s rx580. See
    [[reference-imac-19-2-bee-analogue]]:
      - `queue_submit2/s` steady 2400-3700, peak 3671.
      - `submit_group_size_avg` steady **9-10.6** (notably higher
        than yoga's 6-7.5) — same code + cap, AMD just produces
        more consecutive paint CBs between flush triggers because
        the 4K display drives `render_batches_flushed/s` 700-950
        (vs yoga's 350-500).
      - `max_size` flush-reason fires **140-250/s** = 50-55 % of all
        flushes (vs yoga's ~20 %). **Spec's "cap=16 is a guess,
        retune from telemetry" open question now has a concrete
        answer for AMD: cap is too low.** Filed as Phase A T15
        tuning input.
      - `submit_group_aborts/s` = 0, no panics, no errors. Only
        warning is the same `VK_EXT_image_drm_format_modifier`
        fallback `silence` (rx580) hit — modifier path missing on
        Polaris under RADV but the desktop renders correctly via a
        fallback scanout path. Not Phase-A-induced.
      - Clean shutdown (`shutting down` → `master released` →
        `console state restored`). An earlier pre-Phase-A run on
        this iMac hung on zap; the Phase A run shuts down cleanly.
        Single observation each, but it's the inverse of "Phase A
        introduced a shutdown bug."
      - Same `submit_group_size_max_in_window > cap` anomaly as
        yoga (sgm=18, 20, 25, 26 in peak rows) — confirmed
        platform-independent.

    **2026-05-23 fuji Phase A capture** (Intel ANV / Mesa
    `driver_id=INTEL_OPEN_SOURCE_MESA`, `connector=eDP-1` at
    1920x1080, MATE drag, same Phase A branch `189e8dd`; 34
    one-second buckets; clean Ctrl-Alt-Bsp zap shutdown). Third
    green analogue platform alongside yoga + iMac:
      - `queue_submit2/s` avg 1350 peak 1802 (well below bee
        post-T6.1 peak 3304; squarely in the spec's Phase A
        target band of 900-1500 on average, slightly above on
        peaks).
      - `paint_submits/s` avg 1284 peak 1719.
      - `submit_group_size_avg` avg 5.61 peak 6.75 (between
        yoga's 6.0-7.5 and iMac's 9-10.6 — Intel sits in the
        middle).
      - `submit_group_flushes/s` avg 276 peak 391.
      - Flush-reason split: `present_completion_signal/s` avg
        107 peak 149 (dominant, COW PRESENTs), `pageflip_retire/s`
        58, `scene_compose/s` 58, `max_size/s` avg 46 peak 65
        (**17% of all flushes** — between yoga's ~20% and iMac's
        50-55%, so cap=16 is fine on Intel), `sync_boundary/s`
        avg 7 peak 120 (bursty get_image), `shutdown/s` 0.
      - `submit_group_aborts/s` = 0 throughout; no panics, no
        `renderer_failed`.
      - `active_descriptor_pool_count_high_water` = 2 (no ring
        pressure). `active_staging_bytes_high_water` avg 7.6 MB
        peak 8.3 MB (smaller envelope than yoga's 21.7 MB —
        Intel is the lightest of the three on retention).
      - `composite_submits/s` = `frame_present_count/s` = 58,
        `missed_pageflips/s` = 0 across all buckets — display
        path solid at 60 Hz.
      - `cpu_fence_wait_ns/s` avg 96 ms with a single 3.2 s peak
        bucket (`cpu_fence_wait_count/s` peak = 2 so it's one
        get_image burst spanning a bucket boundary, not a hot-
        loop wait).
      - Histogram healthy across all six buckets; size-1 still
        ~31% (cap=1 forced flushes — sync_boundary + the per-op
        get_image / cow with attached completion paths), size-
        13+ consistently populated → cap actually doing work.
      - Same `submit_group_size_max_in_window > cap` anomaly
        (sgm=17, 21, 24, 28, 36 in peak rows). Now reproduced
        on yoga + iMac + fuji — fully platform-independent
        telemetry-or-cap-check bug; worth filing as a real
        defect rather than rounding.
      - **Triangulation update:** bee freeze now has *three*
        green analogues on the same `189e8dd` commit — yoga
        (Adreno/Turnip), iMac (Polaris/GCN4/RADV), fuji
        (Intel/ANV). The remaining shared variable between green
        and frozen is RDNA2 RADV path × Arch Mesa-current.

    **2026-05-23 bee MATE-load freeze (KNOWN, deferred to Phase B):**
    with full Phase A in tree at `189e8dd`, yserver
    loads MATE and then freezes on bee (Ryzen 9 6900HX / RDNA2,
    Arch Linux). Follow-up logs captured on 2026-05-24 show this is
    not an event-loop deadlock: RADV reports a GPUVM TCP protection
    fault, then yserver sees `ERROR_DEVICE_LOST`; Ctrl-Alt-Bsp still
    reaches the input thread and shutdown path.
    Cross-platform triangulation tonight makes the hypothesis space
    much smaller:
      - **Not generic Phase A bug** — yoga (Adreno/Turnip) and iMac
        (Polaris/RADV) both run Phase A clean on the same commit.
      - **Not generic RADV/amdgpu bug** — iMac is RADV/amdgpu and
        works.
      - **Not generic kernel-7.0 bug** — both bee and iMac run
        Linux 7.x kernels.
      - **Not CPU-budget** — bee has 8c/16t vs iMac's 6c/6t; bee
        has *more* single-thread headroom.
      - **Narrowed to:** RDNA2-specific RADV/kernel code paths
        AND/OR Arch's Mesa-current vs Ubuntu's older Mesa. Bee is
        `AMD Radeon 680M (RADV REMBRANDT)`, `driverName=radv`,
        `driverInfo=Mesa 26.1.0-arch2.1`, kernel
        `7.0.9-1-cachyos`. iMac is Ubuntu 26.04 + kernel 7.0.x,
        so "kernel 7.0" alone is no longer a useful separator.
      - **SubmitGroup cap sweep:** a diagnostic
        `YSERVER_SUBMIT_GROUP_MAX_SIZE` knob was added for hardware
        isolation. `cap=1` boots MATE and survives (`submit_group_size_max`
        mostly 1, with known glyph-loop exceptions still able to
        exceed the nominal cap). `cap=2` reproduces the same RADV
        GPUVM fault within MATE load:
        `GCVM_L2_PROTECTION_FAULT_STATUS=0x701031`,
        `ERROR_DEVICE_LOST`, longest request `op133` (RENDER) at
        ~1.98 s. Stop sweeping higher caps; the failure is the first
        regular multi-CB submit-group shape, not a high-cap tuning
        cliff.
      - **Abandoned submit-shape experiment:** changing
        `flush_submit_group` from one `VkSubmitInfo2` containing N
        command buffers to one `vkQueueSubmit2` call containing N
        one-command-buffer submits moved `cap=16` farther (MATE
        desktop appeared), but bee still froze with the same RADV
        GPUVM fault during a `composite_glyphs` burst. This makes the
        env knob useful as a hardware diagnostic, but the fix path is
        the later real frame-builder phase, not more SubmitGroup
        tuning.

    **Phase A — CLOSED 2026-05-24.** Plan
    `docs/superpowers/plans/2026-05-23-frame-builder-submit-rate-phase-a.md`
    landed in 27 commits on `feature/frame-builder-submit-rate`
    (`d1cd19d` … `394bf7b`). All 15 plan tasks implemented; the only
    open items are deferred to Phase B by design, not by execution gap:
      - **Hardware validation:** three of four hardware classes green
        on `189e8dd` (yoga / Adreno / Turnip; iMac 19,2 / Polaris /
        GCN4 / RADV; fuji / Intel / ANV). `queue_submit2/s` peak
        collapses match the spec target band (900-1500/s) on Intel
        and approach it on the AMD/Adreno analogues; `cpu_fence_wait`
        steady-state ~0 except `get_image` bursts; `submit_group_aborts`
        = 0; no panics, no `renderer_failed`.
      - **bee (Ryzen 9 6900HX / RDNA2 / RADV / Arch Mesa-current):**
        MATE-load RADV GPUVM TCP protection fault → `ERROR_DEVICE_LOST`.
        Reproduces at `cap=2` (first multi-CB submit shape); not a
        high-cap tuning cliff. Three green analogues triangulated the
        hypothesis space to RDNA2 RADV path × Arch Mesa-current.
        **Accepted as a known issue; Phase B is the fix path** —
        per-frame deferred op-list recording removes the cap=N-CB
        submit shape that bee's RADV/RDNA2 stack faults on.
      - **Carried forward to Phase B telemetry/tuning** (not Phase A
        blockers):
          - AMD `max_size`-flush share 50-55 % on iMac vs 17-20 % on
            Intel/Adreno — cap=16 is too low for AMD's batch shape;
            Phase B's frame-CB makes per-frame the natural unit.
          - `submit_group_size_max_in_window > cap` telemetry anomaly
            reproduces on yoga + iMac + fuji — real telemetry-or-cap-
            check defect; survives Phase A but is non-blocking.
      - **Followups intentionally punted to Phase B** (per spec
        § Out of scope): op-list frame builder, multi-output frame
        CB, glyph-upload deferred recording, transactional layout
        state, frame-wide resource pinning, idle/no-pageflip trigger
        model. See `2026-05-23-frame-builder-submit-rate-design.md`
        § "Phase B" for the design sketch.

  - **Phase B sub-phase B.1 — IMPLEMENTED 2026-05-24.** Plan
    `docs/superpowers/plans/2026-05-24-frame-builder-phase-b1.md`
    landed in 25 commits on `feature/frame-builder-submit-rate`
    (`eb399c2` … `ea24914` + lint cleanup `f6dd508`). Spec
    `docs/superpowers/specs/2026-05-24-frame-builder-phase-b-design.md`.

    **Structural changes:**
      - New `FrameBuilder` on `RenderEngine` (`Closed ↔ OpenForPaint`
        lifecycle), with `RecordedOp` enum (`CompositeGlyphs`,
        `GlyphUpload`, `LayoutTransition`), `FramePinSet` (Arc-pinned
        `StagingBuffer`), `FrameLayoutTable` (pre-frame/in-frame
        snapshot for rollback), `TouchedDrawables`,
        `PendingGlyphInserts`, `FrameSubmittedRecord`, `CloseReason`
        (8 variants), `CloseOutcome`, `FrameCloseEvent`.
      - **Invariant M1**: `SubmitGroup::new()` default cap 16 → 1.
        Every queue submission carries exactly one CB for the
        duration of B.1–B.4. Bee MATE survives this trivially
        (the `cap=1` row from the 2026-05-23 capture). Other
        platforms see a temporary submit-rate regression that
        recovers at B.5 when SubmitGroup retires entirely. The
        legacy `YSERVER_SUBMIT_GROUP_MAX_SIZE` env override was
        removed (it could re-enable the multi-CB shape that bee
        faults on).
      - **Invariant M2**: `RenderEngine::close_open_frame_for_non_ported_op`
        helper wired at the top of every non-ported paint op
        (`fill_rect`, `fill_rect_batch`, `logic_fill`, `copy_area`,
        `cow_copy_area`, `put_image`, `image_text`, `render_composite`,
        `render_fill_rectangles`, `render_traps_or_tris`). No-op when
        no frame is open (preserves existing batch coalescing); when
        a frame is open, flushes cow/render batches first then
        closes.
      - **Invariant M3**: `maybe_composite` closes the open frame
        before flushing the legacy compose path.
      - **Close triggers wired** (8): M2, M3, PRESENT-completion at
        `enqueue_present_completion`, get_image SyncWait, 16 ms
        timeout (env knob `YSERVER_FRAME_BUILDER_TIMEOUT_MS`),
        shutdown via new `RenderEngine::shutdown`, pin-set ceiling
        (1024 default, log-once latch).
      - **`composite_glyphs` ported** through the FrameBuilder.
        Glyph upload commands + draw commands record into one CB
        per frame, submitted via the SubmitGroup's cap=1 auto-flush
        — one `vkQueueSubmit2` per frame's composite_glyphs burst,
        regardless of glyph miss count.
      - **3-pass close walk** in `RenderEngine::close_open_frame`:
        resource pass (no-op in B.1) → record pass → finalise pass.
        Commit-after-`flush_submit_group`-Ok ordering. All 4 error
        paths roll back drawable layouts, drawable `last_render_ticket`,
        atlas layout, and atlas `last_render_ticket`; pending glyph
        inserts drop on failure.
      - **`pending_frames` retirement queue** parallel to
        `submitted`. `poll_retired` drains both. The frame's
        `Arc<StagingBuffer>` pins drop only after the frame's
        FenceTicket signals.
      - **Telemetry**: `frame_builder_opens` / `closes` / `aborts` /
        `ops_per_frame_total|max|hist[8]` / `glyph_uploads_per_frame_*`
        / `active_pins_high_water` / 8 per-CloseReason counters.
        `drain_frame_builder_telemetry()` helper invoked at every
        close-driving backend site (`maybe_composite`,
        `enqueue_present_completion`, `get_image`, `disable_output`,
        `render_composite_glyphs`).
      - **Gate**: `YSERVER_FRAME_BUILDER` defaults ON (Task 24's
        `ea24914` flips the bee fix into production); set
        `YSERVER_FRAME_BUILDER=off` (or `0`/`false`/`no`) as the
        kill-switch.

    **Spec-side closure (5 codex review rounds applied to the plan
    before any implementation landed):**
      - Commit-after-flush-Ok ordering (R1).
      - M2 batch ordering relative to existing cow/render batches (R1).
      - Layout overlay first-touch at append time (R1).
      - Gate-flip isolated to a single bisect-clean commit (R1).
      - PRESENT-completion close trigger at the real semaphore submit
        site (`backend.rs::enqueue_present_completion`), not the
        unrelated `attach_cow_present_completion` (R1).
      - Atlas rollback invoked from every error path (R2).
      - Pin-ceiling enforcement with pre-pass HashSet dedupe before
        any pack/allocate (R2/R3/R4).
      - M2 helper conditional on frame-open to preserve batch
        coalescing (R3).
      - Telemetry drain coverage at every close-driving call site
        (R3).
      - Pixel-length validation before atlas pack (R5).

    **Acceptance:**
      - **Implementation gates** (already validated): all 25 commits
        green at HEAD; `cargo build -p yserver` clean; `cargo test
        --workspace` shows 1038 tests passing (the existing 242
        `kms::v2` lib tests, plus 23 new `frame_builder` unit tests
        across state/op/pin/layout/touched/glyph_insert/open_frame/
        lifecycle modules); `cargo +nightly fmt` clean;
        `cargo clippy -- -W clippy::pedantic` clean on the B.1
        surface (pre-existing warnings outside B.1 left alone for
        independent cleanup).
      - **Hardware gates:**
        - **bee MATE-load survival — PASS 2026-05-24** (capture
          `yserver-hw-mate.log` + `yserver-mate.submit.tsv` at
          22:25). Boot MATE with default `YSERVER_FRAME_BUILDER=on`,
          drag for ~43 s, clean Ctrl-Alt-Backspace zap. Zero
          `ERROR_DEVICE_LOST`, zero RADV GPUVM faults, zero panics.
          Compare with the May 23 master-bee capture
          (`yserver-hw-mate-master-bee.log`) on the same hardware:
          RADV GPUVM fault at `0x8001040a0000` /
          `GCVM_L2_PROTECTION_FAULT_STATUS=0x601031` ~5 s into MATE
          load (the documented "2026-05-23 bee MATE-load freeze").
          B.1 telemetry confirms the structural fix: frame builder
          opens/closes matched (`aborts=0` throughout),
          `submit_group_size_max_in_window=1` every sample (M1
          enforced), composite_glyphs bursts collapse into single
          frames (peak `glyph_uploads/frame_max=27` in one frame —
          the same `composite_glyphs` shape that faulted master-bee
          now records as one frame CB and one submit). The bee
          freeze is closed.
        - **bee MATE-load smoothness — NOT YET** (same capture).
          Peak `queue_submit2/s=2341` during MATE drag, above the
          pre-Phase-A 8ca552a baseline (1880/s) that was already
          laggy. Submit-source ranking from the May 24 submit-trace:
          render_fill 22885 + render_composite 21854 (~60 %) +
          put_image 8082 + copy_area 7591 are all unported, every
          one of them its own `vkQueueSubmit2` ioctl under cap=1.
          composite_glyphs (8606, 11.6 %) IS collapsing through the
          frame builder. User-side feel: ~1 s initial-drag hitch
          (cold atlas intern + descriptor-pool grow + 14.7 MB
          staging high-water in the first burst), then runs but
          never smooth. Matches the spec's explicit design: B.1 is
          the freeze fix; B.2 (porting render_composite +
          render_fill) is the smoothness fix.
        - **yoga / iMac / fuji regression check — pending.** Same
          MATE drag, expect no new `ERROR_DEVICE_LOST` and
          `queue_submit2/s` ≤ Phase A peak. Non-glyph paint ops on
          these platforms regress temporarily (cap=1) and recover
          at B.5.
        - **silence dual-output regression check — pending.**
          Confirm both outputs present correctly via the existing
          per-output compose path (B.1 doesn't fold compose;
          single-output is the only flavor exercised).

    **Open follow-ups:**
      - Two integration tests (`v2_frame_builder_renderer_failed_on_submit_failure`,
        `v2_frame_builder_mixed_sequence_smoke`) are SCAFFOLDED as
        `#[ignore]` placeholders pending end-to-end test-side glyph
        fabrication helpers. Structural correctness is verified by
        spec review of Task 12's 4 error-path rollbacks + Task 14's
        M2 wiring + Task 15's first-touch overlays.
      - Q1 (op variant sizing — 256 B test gate enforced).
      - Q3 (gate retirement timing) — env var stays as kill-switch
        through B.4; final removal at B.5 alongside SubmitGroup
        deletion.
      - Q5 (semaphore export ordering) — the implementation preserves
        the submit-then-export shape Phase A established; the Q5
        SYNC_FD pass-through test is deferred to the scaffolded
        renderer-failed integration test bucket.

  - **Phase B sub-phase B.2 — IMPLEMENTED 2026-05-25.** Plan
    `docs/superpowers/plans/2026-05-24-frame-builder-phase-b2.md`
    landed in 19 commits on `feature/frame-builder-submit-rate`
    (`70512d0` … `dbb540d`). Spec
    `docs/superpowers/specs/2026-05-24-frame-builder-phase-b-design.md`.

    Commit chain in order (Task 1 → Task 20):
    `70512d0`, `b6b3d4b`, `5d4266c`, `f13baac`, `7526716`,
    `21a3f52`, `6994658`, `61eb2ad`, `157fa4e`, `fb57a83`,
    `f9852e4`, `d31b5d1`, `a9813d8`, `cff6e62`, `9e6ecca`,
    `a3dd080`, `e80adfb`, `7125002`, `dbb540d` (default-ON flip).

    **Structural changes:**
      - Mechanism 3 (retired-scratch pinning via existing BatchResource
        trait): `EngineInner` scratch slots stay as `Option<DstReadback>` /
        `Option<MaskScratch>` / `Option<SolidColorImage>` (no Arc-wrap;
        the existing `&mut`-mutating record APIs stay unchanged). The
        existing `ensure_returning_old` already returns
        `Option<Box<dyn BatchResource>>` on growth; B.2 routes the Box
        into the open frame's `retired_resources: Vec<Box<dyn BatchResource>>`
        pin slot instead of dropping it on the floor. The Box's Drop
        destroys the Vk handles after the frame ticket signals.
        Closes the existing retired-scratch leak documented at
        `engine.rs:529-535`.
      - Mechanism 2 (descriptor pool ring watermark): `OpenFrame::frame_generation`
        captured at `open_for_paint` from a bumped `acquire_generation`;
        all per-op descriptor acquisitions during the frame use that
        generation; `release_up_to(frame_generation)` at retire releases
        only the frame's pools.
      - Layout overlay flips to source-of-truth: open-frame paint ops
        read `current_in_frame_for_drawable` via the new
        `RenderEngineInner::current_layout_for_drawable` accessor.
        Second `render_composite` op-in-frame sees the prior op's
        post-transition layout, not stale `storage.current_layout`.
      - `RecordedOp::RenderComposite` + `RecordedRenderComposite`
        payload — all resolved view handles, descriptor set, rects,
        clip.
      - `render_composite_via_frame_builder` + `render_composite_legacy`
        dispatch behind `YSERVER_FRAME_BUILDER_RENDER_COMPOSITE`
        sub-gate. Default ON after Task 20.
      - `emit_recorded_render_composite_into_cb` close-time replay.
      - M2 `close_open_frame_for_non_ported_op` removed from
        `render_composite` and `render_fill_rectangles` entry points
        (they ARE the frame builder now). M2 still wraps the remaining
        8 non-ported entry points until B.3.
      - Telemetry: `frame_builder_renders_per_frame_total` /
        `_max_in_window`, drained at every close-driving backend site.

    **Acceptance:**
      - **Implementation gates** (already validated): `cargo build` clean;
        `cargo test --workspace` green; `cargo +nightly fmt` + plain
        `cargo clippy --workspace --all-targets` clean on the B.2
        surface (AGENTS.md: no pedantic by default).
      - **Hardware gates:**
        - **bee MATE-load correctness / survival — PASS 2026-05-25**
          (captures `yserver-hw-mate.log`,
          `yserver-hw-mate-vkdebug.log`, `yserver-mate.submit.tsv`).
          Post-fix bee boot reaches MATE, renders correctly, and
          survives drag with no `ERROR_DEVICE_LOST`, no panics, and
          `frame_builder_aborts=0` throughout. The last load-bearing
          replay bug was B.2's treatment of
          `SetPictureClipRectangles(n=0)`: backend storage correctly
          distinguished `clip=None` ("paint everywhere") from
          `clip=Some([])` ("empty clip, paint nothing"), but
          `emit_recorded_render_composite_into_cb` collapsed both to
          the same full-extent scissor fallback. On bee this replayed
          empty-clipped composites as whole-target redraws, producing
          the "icons appear briefly, then window goes shadow-only"
          failure. Fix: preserve the distinction at replay time —
          `Some(empty)` now closes without drawing, `None` still uses
          full-extent scissor. After that fix the B.2 path is
          functionally correct on bee.
        - **bee MATE-load smoothness — NOT YET (2026-05-25 telemetry).**
          The new run is slightly better subjectively than B.1 but
          still laggy, and the telemetry says why. Over the captured
          drag window, `queue_submit2/s` averaged **2266** and peaked
          at **2959**; `paint_submits/s` averaged **2190** and peaked
          at **2881**. CPU fence waits are no longer the problem
          (`cpu_fence_wait_ns/s` avg **15 ms**, peak **44 ms**), so
          the remaining lag is still submit-rate pressure on bee. The
          frame builder itself is healthy but not yet dominant:
          `frame_builder_opens/s` averages **897** (peak **1137**),
          `renders/frame_avg` averages **1.67** (peak **4**), while
          `close_reasons[non_ported]` still averages **873/s** (peak
          **1115/s**). Combined with Phase-B invariant M1
          (`submit_group_size_max_in_window=1` every sample;
          `submit_group_size_avg≈0.93-0.95`), this means B.2 is
          constantly forced to close the frame for still-unported ops,
          and each close becomes its own `vkQueueSubmit2`. Net:
          correctness is fixed, but smoothness still waits on later
          B-phases that reduce `non_ported` close pressure; this is no
          longer a fence-wait bug.
        - **yoga / iMac / fuji regression check — PENDING.** Same drag,
          no new `ERROR_DEVICE_LOST`, no fault chains. Expected to
          IMPROVE on these platforms vs B.1 (cap=1 reverts to per-op
          submit; B.2 collapses RENDER → one submit per frame).
        - **silence dual-output regression check — PENDING.** Same
          drag, confirm both outputs paint correctly under
          render_composite → frame builder.

    **Open follow-ups:**
      - 2026-05-25 bee vkdebug follow-up: latest post-B.2 run no
        longer reports descriptor-pool reset, semaphore-destroy, or
        shader-demote VUIDs. Remaining hard VUID was sampled-image
        layout on a newly allocated `dst_readback` scratch during
        `op=13` (`PictOpSaturate`) composites: append-time wrote the
        descriptor for binding 2, but deferred replay only copied the
        self-alias scratch and skipped the normal `dst -> dst_readback`
        copy, leaving the scratch globally `UNDEFINED` at draw submit.
        Local follow-up replays `DstReadback::record_copy_from` for
        every recorded composite with `needs_dst_readback`, before the
        draw. The earlier FreePixmap close-boundary guard remains as a
        conservative lifetime fence for already-recorded descriptor
        views. Hardware re-test pending.
      - 2026-05-25 bee post-fix telemetry follow-up: B.2 now renders
        correctly on bee, but submit pressure remains fundamentally a
        `non_ported` close problem, not a sync problem. The captured
        run (`yserver-hw-mate.log` + `yserver-mate.submit.tsv`) shows
        `queue_submit2/s` avg **2266** peak **2959** with
        `cpu_fence_wait_ns/s` avg **15 ms** peak **44 ms**. Frame
        builder close telemetry points at the real limiter:
        `close_reasons[non_ported]` avg **873/s** peak **1115/s**,
        while `submit_group_size_max_in_window=1` confirms M1 is still
        forcing one-submit-per-close. So B.2 has cleared the replay
        correctness work; smoothness now depends on later B-phase
        porting that keeps more paint inside the frame instead of
        closing for legacy ops.
      - Q1 (op variant sizing) — measured at B.2 close;
        `RecordedRenderComposite` is 264 B, well under the 512 B
        budget. No Box-`rects` follow-up needed.
      - Q3 (gate retirement) — env knob stays as kill-switch through
        B.5.
      - DescriptorPoolRing Mechanism 2 watermark wire-through —
        validated via the existing `release_up_to(op.generation)` call
        site (engine.rs:744 in `poll_retired`); B.2 doesn't add new
        retire sites.

  - **Phase B sub-phase B.3 — CLOSED 2026-05-26.** Plan
    `docs/superpowers/plans/2026-05-25-frame-builder-phase-b3.md`
    landed in commits `67ff198` … `2300db1` on
    `feature/frame-builder-submit-rate`. Spec
    `docs/superpowers/specs/2026-05-25-frame-builder-phase-b3-design.md`.

    All 8 remaining non-ported paint ops (`copy_area`, `cow_copy_area`,
    `put_image`, `fill_rect`, `fill_rect_batch`, `logic_fill`,
    `image_text`, `render_traps_or_tris`) are now FrameBuilder-resident.
    M2's only remaining call site is `render_composite_legacy`
    (engine.rs:~5877) behind the
    `YSERVER_FRAME_BUILDER_RENDER_COMPOSITE` kill-switch — with the
    switch ON (default), zero non_ported close events fire in steady
    state.

    **Mechanism changes:**
      - `SubmittedOp::scratch` is `Vec<ScratchImage>` (was
        `Option<ScratchImage>`). Single self-overlap scratch lives on
        `RecordedCopyArea` from append until the close-path walk
        migrates it into the vec (N8).
      - `pending_cow_batch` and `flush_cow_batch` infrastructure
        DELETED. X PRESENT completions for COW frames now migrate to
        `OpenFrame::pending_present_completions`, acquired via
        `PresentCompletionSignal` BEFORE the submit (N10 — three-branch
        close-path: acquire signal pre-submit, drain post-flush-success,
        force-enqueue degraded `PendingPresentBatch` on flush-failure;
        never silent-drop).

    **Bug found in user testing (yoga):**
      - Task 12 hotfix at `2300db1`: `frame_generation` was re-fetched
        from the already-`take()`n `OpenFrame` option inside the emit
        dispatch for `RecordedOp::RenderTrapsOrTris`, causing a panic.
        Fix: thread `frame_generation` through the emit dispatch instead
        of re-fetching.

    **Yoga hardware-smoke capture (2026-05-26) — PASS:**
      - `close_reasons[non_ported]/s` = **0** across the entire run
        (target ≤ 10). Every paint op routes through the frame builder;
        the rip-and-replace closed the non_ported escape hatch
        end-to-end. ✓ exceeded.
      - `submit_group_flushes/s` = **137–524, mostly 180–400**
        (target ~200–400). ✓ in range.
      - `frame_builder_aborts/s` = **0** (target 0). ✓
      - Clean shutdown, zero regressions on the yoga workload.
      - `ops/frame_avg` = **18–115** (target ~4–8). Much higher
        collapse than predicted; not a regression — the spec author
        derived 4–8 from a per-op-family multiplier that undercounts
        what a single open frame absorbs between close triggers.
        Real math: at ~100 closes/s and 1800–8000 underlying paint
        ops/s on a desktop session, 18–80 ops/frame is the correct
        steady state. Peak single frame absorbed 355 ops (still under
        the 1024 pin ceiling, so `pin_ceiling` close trigger never
        fired). Worth watching: per-frame close-time latency
        (`avg_compose_cb_record_ns` / `iter_wall_max`) on fat frames
        — if record stays bounded under a few ms, the high collapse
        ratio is pure win.
      - Other surviving close reasons (informational): `sync_wait/s`
        0–116 (get_image bursts), `present_completion/s` 0–15 (COW
        PRESENT), structural `frame_builder/s` 60–164 (60 Hz scene
        compose + sundry).

    **Bee hardware-smoke capture (2026-05-26) — PASS (after the
    78f71fe layout-overlay fix):**
      - `close_reasons[non_ported]/s` = **0** across the entire run
        (target ≤ 10 vs ~900–1100 pre-B.3). ✓ exceeded.
      - `submit_group_flushes/s` = **113–557, mostly 180–510 under
        drag** (target ~200–400). ✓ in range. ~4× reduction vs the
        spec's ~2300/s pre-B.3 estimate; combined with B.2's ~75 %
        absorption this matches the spec's 30–50 % additional drop
        target.
      - `frame_builder_aborts/s` = **0** (target 0). ✓
      - **Lag-free**: bee MATE-drag is smooth for the first time
        across Phase A / B.1 / B.2 / B.3 — the smoothness fix the
        whole phase was chasing. The dominant remaining CPU cost is
        `cpu_fence_wait_ns/s` 60M–220M (60–220 ms/s) tied to
        `sync_wait/s` 56–124 — bee MATE applets doing get_image
        readbacks. Orthogonal to frame-builder rate; would be the
        next target.
      - `ops/frame_avg` = **19–47, peaks 47 under drag** (target
        ~4–8). Same spec undercount as yoga. Peak single frame
        absorbed 252 ops; still well under the 1024 pin ceiling.
        `avg_compose_cb_record_ns` stays 100K–300K (0.1–0.3 ms per
        close) — record-time bounded.
      - Other surviving close reasons (informational): `legacy_sc/s`
        ~50 (kill-switch-off scene compose), `sync_wait/s` 56–124,
        `present_completion/s` 0–25, structural `frame_builder/s`
        110–178.
      - Zero new warnings / errors / VUIDs (only Ctrl-Alt-Backspace
        zap on shutdown).
      - **Pre-fix history:** first bee run after B.3 implementation
        landed showed half-rendered desktop. Two hotfixes resolved
        it:
          1. `449e732` — Arc-wrap `GradientPicture` so client
             `FreePicture` between trap-op append and frame close
             doesn't destroy the GPU resources mid-record. Caught
             the "missing at emit — was present at append" warns.
          2. `78f71fe` — every frame-builder body (B.1's
             `composite_glyphs`, B.2's src/mask Drawable arms, B.3
             Tasks 2/6/8/10/14) was reading `storage.current_layout`
             instead of `inner.current_layout_for_drawable`. The
             overlay is the source of truth between op-appends; the
             body rewrites missed it from copying the wrong B.1
             template. RDNA2 surfaced this as visible corruption;
             yoga's GPU was lenient. Codex (out-of-session) found
             and fixed all five B.3 sites + the B.1/B.2 sites in
             one diff.

    **Post-PASS Task 12 hotfix 3 — `b0b57f8` 2026-05-26.** Bee +
    silence both rendered the mate-control-center appearance dialog
    with α=0 across marco's SSD title bar / side borders / bottom
    action row — visible as "partially transparent" CSD chrome over
    whatever was behind. Drawable-dump PAM RGB+α extraction confirmed
    RGB correct everywhere; α bimodal (1 over the inner client area
    + the Help/Close button islands, 0 elsewhere) — exactly matching
    marco's SSD frame regions. Bisect inside the B.3 chain:
    `c4083fc` (Task 10) clean, `2300db1` (Task 12 + frame_generation
    hotfix) bad → regression in `369c8c2` (Task 12 base, trap-emit
    body). Root cause: `emit_recorded_render_traps_or_tris_into_cb`
    used a `StorageCompositeTarget` built from
    `storage.current_layout` and called `record_render_composite`,
    which reads `dst.current_layout()` for the `to_color` barrier.
    Under deferred recording, storage is NOT committed mid-frame —
    `commit_close_success` writes the overlay back only on submit
    success — so the barrier declared `old_layout = storage` ≠ the
    GPU's actual layout (e.g. SHADER_READ_ONLY_OPTIMAL after a
    prior B.2 `render_composite` in the same frame). Driver-undefined
    dst contents; α channel discard on RADV (both RDNA2 and GCN4),
    RGB survives via LOAD_OP=LOAD + tile-cache. Fix swaps to
    `RecordedCompositeTarget` + `record_render_composite_open_with_old_layout(rt.dst_old_layout)`,
    matching the B.2 `render_composite` emit path's deferred-recording
    contract verbatim. Regression test
    `v2_frame_builder_render_traps_or_tris_after_prior_dst_paint_uses_recorded_old_layout`
    drives the exact two-op same-dst scenario.

    **Silence (dual-output, RX580 / GCN4 / RADV) — PASS 2026-05-26**
    (capture `yserver-hw-mate.log` + `yserver-mate.submit.tsv` at
    10:13, with the hotfix 3 fix applied). User reports fully
    responsive; appearance dialog renders correctly.
      - `close_reasons[non_ported]/s` = **0** across all samples
        (target ≤ 10). ✓
      - `frame_builder_aborts/s` = **0**. ✓
      - `submit_group_aborts/s` = **0**, `submit_group_size_max_in_window`
        = **1** (M1 enforced). ✓
      - `pin_ceiling=0`, `scratch_grow=0` — no pin pressure / no
        scratch grow churn. ✓
      - No new validation VUIDs, no `ERROR_DEVICE_LOST`, no fault
        chains.
      - **Followup observation (NOT a B.3 regression — workload-side):**
        absolute submit volume on silence is ~3-4× bee's at peak
        — `submit_group_flushes/s` 1408–2088 (vs bee's 180–510),
        `queue_submit2/s` peaking at 25024, `paint_submits/s` peaking
        at 27938. Dominant feeder is **`storage_allocations/s` = 8478**
        (matched by `image_view_creates/s` = 8478) — ~8K fresh
        Vk image+view pairs per second. v2 doesn't self-allocate
        at that rate, so this is client-side pixmap churn (marco's
        compositor pipeline + mate-panel applets are the usual
        suspects). `cpu_fence_wait_ns/s` peaks at 307 ms/s tracked
        1:1 by `cpu_fence_wait_count/s = 409` and
        `close_reasons[sync_wait] = 397` — clients doing
        `get_image` / xshmfence-style readbacks at ~400 Hz.
        Followup item logged: identify the pixmap-churn culprit via
        per-client `CreatePixmap` pivot on the captured log; the
        likely fix lives at the pixmap-pool / recycling layer, not
        Phase B.

    **Silence pixmap-churn followup — RESOLVED 2026-05-26
    (`71e7542` + `faee4b8`).** Two-step diagnostic: (1) added
    `returns_rejected_oversize_by_bin[<=256,<=512,<=1024,>1024]`
    to the 1-s `pixmap pool` telemetry line — purely an observation
    surface, no behaviour change; (2) captured a fresh MATE drag on
    silence, observed **99.3 % of all oversize rejects landing in
    the `<=256` bin at peak burst** (8026 / 8080 per second). Other
    bins were noise (`<=512` peaked at 282/s, `<=1024` at 66/s,
    `>1024` startup-only). Cause: icon-theme thumbnails
    (16/24/32/…/256), Cairo subsurface tiles, and panel-applet
    backings — all in the 128 < max(W, H) ≤ 256 band that the
    old `MAX_POOLED_DIM=128` cap excluded. The cap predated this
    workload; it was sized for adapta-nokto/mate-cc 32×32 widgets.

    Raised `MAX_POOLED_DIM` to 256. Worst-case extra pool footprint
    32–64 MB across the new bucket range, comparable to Mesa's
    userspace BO cache budget. Bucket cap kept at 32 (data showed
    demand was high in the hottest bucket; tightening would push
    rejects into the `bucket_full` path).

    Post-bump big-drag capture results — measured against the
    pre-bump same-workload run:
      - `<=256` oversize rejects: **8026/s peak → 0/s** ✓.
        Bin completely captured.
      - Total oversize rejects: **8080/s peak → 86/s steady**
        (one 340/s startup blip with `<=512=277, >1024=54`).
        ~99 % reduction.
      - `takes_hit/s` (pool): **1573 peak → 4730 peak**. Pool
        roughly tripled in throughput; ~98 % of takes are hits.
      - Real `vkCreateImage + vkAllocateMemory + vkBindImageMemory`
        rate (≡ `takes_miss/s`): **~8000/s → ~100/s** — **~80×
        reduction** in the expensive Vk allocation path.
      - `storage_allocations/s`: 9875 peak → 5195 peak (~50 %).
        Note the metric counts every CreatePixmap regardless of
        pool path — see footnote below.
      - `paint_submits/s`: 27938 peak → 16735 peak (~40 %).
      - `cpu_fence_wait_ns/s`: 307 ms/s peak → 235 ms/s peak
        (~23 %); the remaining lag is `sync_wait`-driven
        client readbacks, orthogonal to allocation.

    **Telemetry footnote — `image_view_creates/s` is a
    CreatePixmap-frequency counter, not a `vkCreateImageView`
    counter.** The pool keys on `(W, H, format)` but the
    sample-side view is depth-specific (a depth-32 BGRA8 image
    can serve a depth-24 request and vice versa per
    `Storage::from_pooled` at `store.rs:201`), so
    `allocate_drawable_storage` builds a fresh sample_view on
    every CreatePixmap — pool hit or miss
    (`platform.rs:1186-1207`). Code comment is explicit: "View
    creation is cheap; pooling the image + memory is where the
    win is." If a future debugging session needs the *real* view
    creation rate, derive it from `storage_allocations - takes_hit`
    or split the counter at the v2 backend's `record_image_view_create`
    call site.

    **Other silence followups (separate from the pool bump):**
      - `legacy_sc` close reason ~150-330/s — kill-switch-off
        scene compose. Expected through B.5 when SubmitGroup
        retires entirely and scene compose folds into the frame
        builder.
      - `cpu_fence_wait_ns/s` 50-235 ms/s tied to
        `close_reasons[sync_wait]` 80-175/s — MATE applet
        `get_image` readbacks. Same shape as bee post-B.3 (an
        orthogonal next target).

    **B.3 closure summary (2026-05-26).** Closing on the strength
    of:
      - bee (RDNA2 / RADV) PASS lag-free — the original B.3 target,
        first time the MATE drag workload smooths out across the
        Phase A→B.3 chain.
      - yoga (Snapdragon X1 / Adreno / Turnip) PASS — frame-builder
        flush rate in band, no aborts, no `non_ported` close
        pressure.
      - silence (RX580 / GCN4 / RADV, dual-output 5120×1440) PASS
        plus pixmap-churn followup resolved via the
        MAX_POOLED_DIM 128 → 256 bump (`faee4b8`).
      - air (Apple M1 / Asahi / Mesa AGX-V, aarch64) — bootstrap
        clean (cherry-picked DRM-resolver fix on master); user
        subjective lag-free under the same MATE drag.
      - M2 Asahi (ALARM, aarch64) — first M2 capture
        (2026-05-26 user-reported); full MATE session runs on
        the same `0c08568` master HEAD as the rest of the
        matrix. Extends AGX-V coverage from M1 to M2 with no
        platform-specific fix needed.
      - nvidia (proprietary) — MATE bootstraps and runs.
      - Three correctness fixes landed during the closure window:
        trap-emit α-loss on depth-32 backings (`b0b57f8`),
        SHAPE Input region not mirrored to backend (`ae480a2`,
        broke adapta-nokto menu hover + click), graceful drop
        of X11 requests from already-disconnected clients
        (`932c34e`, crash on mate-appearance teardown).
      - Diagnostic surfaces added: pixmap-pool oversize-reject
        bin telemetry (`71e7542`), pointer-dispatch trace target
        `yserver::kms::v2::pointer` (`0c08568`).

    **Followups carried out of B.3 (not blockers):**
      - iMac / fuji regression checks — pending fresh capture on
        post-2026-05-26 master. Phase A had each green; B.3 is
        structurally compatible (no driver-class divergence so
        far across RADV variants + ANV + Adreno + AGX-V + NVIDIA).
      - Cross-vendor validation-layer sanity (lavapipe with VUID
        watch) — pending; surface is unchanged since B.2 which
        was vkdebug-clean.
      - silence `cpu_fence_wait_ns/s` 50-235 ms/s from MATE
        applet `get_image` readbacks — orthogonal to frame
        builder, candidate for a separate sync-wait close
        reduction.
      - bee `cpu_fence_wait_ns/s` 60-220 ms/s same shape — same
        target.
      - Pre-trap-α-fix nvidia capture: visual transparency
        artifacts on depth-32 CSD chrome were present at capture
        time; resolved by `b0b57f8`. A fresh nvidia run after the
        fix will likely show clean rendering on the appearance
        dialog and similar GTK CSD windows.

---

## e16 regressions — bg-pixmap lifetime fix (master, 2026-06-04)

**Symptoms (silence HW, e16):** desktop-menu items blanked on
hover/un-hover; bottom-left pager misrendered.

**Root cause:** X11 lifetime rule — installing a pixmap as a window
background does NOT transfer ownership; the client's pixmap must stay
usable until the client frees it. The host-side pixmap may only be
released when BOTH hold: the client resource is gone AND no window
background references it. Two sites freed on the second condition
alone, destroying still-client-owned pixmaps:

- `handle_change_window_attributes` — bg replacement freed the
  previous bg pixmap. e16 swaps item-window backgrounds between a
  kept "normal" pixmap and a transient hilite pixmap on every
  hover/un-hover; the swap host-freed the kept pixmap, so the
  restore pointed at a dead host xid (window fell back to bg_pixel,
  GetImage read zeros). Same churn drives the pager thumbnails.
- DestroyWindow teardown — freed every retained bg host xid in the
  subtree unconditionally (client ownership + outside-subtree bg
  references unchecked).

Fix: `Resources::host_xid_owned_by_pixmap` + orphan-rule guards at
both sites (`handle_free_pixmap` already had the converse check).

**Method:** request-log forensics (hover idiom: CopyArea slice +
tiled fill + CompositeGlyphs → CWA bg swap → ClearArea) → extended
SIGUSR2 drawables dump (per-window `win-` leaves + env-gated
`xid-` full-store sweep, `YSERVER_DUMP_ALL_DRAWABLES=1`) showed
storage-vs-scanout agreement (scene exonerated) and the kept item
pixmaps missing from the store → standalone probe
(`tools/e16-glyph-probe.c`) reproduced 12/12 in vng → guards
eliminated by HW A/B (frame-builder off @ `ea24914~1` still bad;
pool-ineligible dims @ MAX_POOLED_DIM=128 still bad) → fix verified
probe-green in vng + e16 menu/pager HW-verified on silence.

**Still open (characterized, separate fixes):**
- ~~SHAPE depth-1 masks~~ — RESOLVED (`a69c873`, 2026-06-04):
  `KmsBackendV2::read_depth1_pixmap` override (engine.get_image
  depth-1 readback + LSBFirst bit-unpack to the byte-per-pixel
  triple `bitmap_to_yx_banded_rects` consumes). Acceptance tests
  Vk-gated; e16 shaped popups HW-verified on silence. Same squash
  repaired the 9 stale/born-broken v2_acceptance tests (76/76 on
  RADV; 5 broke at `926a01a` when fill ops moved into the frame
  builder, 2 were born failing, 1 test-helper never drained FB
  close events, 1 pinned the pre-`b5c5f16` COW-registration
  design).
- ~~`YSERVER_FRAME_BUILDER=off` kill-switch is bit-rotted~~ —
  RESOLVED by removal (`04d90c4`): both kill-switches + the legacy
  per-op-submit bodies they gated are deleted (-1170 LOC); the
  frame builder is the only composite/glyph path.
- ~~XkbGetNames zero atoms~~ — RESOLVED (`0f9de9c`, 2026-06-04):
  real interned atoms (resolved KcCGST for the compiled RMLVO,
  canonical type/level names) + per-key names via
  `xkb_keymap_key_get_name`. Negative control reproduced the
  libX11 `BadAtom, X_GetAtomName, 0x0` exit; xdotool now works in
  vng (`tools/xkb-names-vng-test.sh`).
- ~~Composite GetOverlayWindow returns 0~~ — NOT A BUG: x11trace
  mis-decodes this reply (Xephyr traces `overlayWin=0` too while
  e16 parents onto the real overlay xid on both servers).
- ~~e16 silent vng exit / XCreateFontSet NULL~~ — RESOLVED
  (`28f42d1`, 2026-06-04): alias catalog entries now go out under a
  real-metrics XLFD (`FontLoader::alias_to_xlfd`) AND every
  ListFontsWithInfo entry carries the `FONT` property (XA_FONT=18 →
  interned XLFD atom, interner threaded like `xkb_proxy`). Key
  libX11 fact (omGeneric.c `get_prop_name`): for non-XLFD base
  names XLC resolves the charset EXCLUSIVELY via the FONT property
  of the first reply — the reply name is not consulted on that
  path. vng-verified (probe conversation matches Xephyr shape; e16
  ALIVE headless; `tools/e16-hover-repro.sh` runs end-to-end) +
  silence HW (xlsfonts/xfd/xterm/wmaker/e16 normal). **Headless
  e16-in-vng repros are unblocked.**
- Connection setup advertises `max-keycode=0` (min=0x08); derive
  from the real keymap.

## GetImage format/plane_mask — XTS hang fix (branch `fix/get-image-format-plane-mask`, 2026-06-04)

**Symptom (eiger HW, full xts5 run):** every full run died at test
400 `Xlib9/XGetImage` scenario 810-0 — TP2 reported "unexpected
signal 11", TP4 then hung ~5 min until the harness SIGTERM
("sigtrap.c" in the journal is TET's handler file, not a SIGTRAP).
Orphaned TCM processes survived forever, deadlocked in their own
SIGTERM handler.

**Root cause (gdb core of the crashing TCM):** v2 `get_image`
ignored both `format` and `plane_mask` — XYPixmap requests got
ZPixmap-layout bytes. For TP2's first call (`plane_mask=0`,
XYPixmap) the non-empty reply walks into a latent libX11 NULL deref:
`_XGetImage` runs `planes = image->depth` *before* its NULL check,
and `XCreateImage(depth=Ones(0)=0)` returns NULL. Xorg never trips
it (it replies length-0 there). The deref fires with the display
mutex held; TET catches the SIGSEGV and longjmps, so every later
Xlib call in that TCM blocks on the poisoned mutex — that's the
5-minute "hang". Upstream libX11 bug worth filing.

**Fix (`8fb4ff2`):** backend truncates `plane_mask` to drawable
depth; XYPixmap + empty mask → length-0 reply (Xorg behavior);
XYPixmap repacks the engine's Z bytes into bitmap planes (MSB plane
first, pad-32, LSBFirst); partial-mask ZPixmap masks pixels in
place. Protocol fallback (unknown drawable) sizes XYPixmap zeros as
`popcount(mask)` planes instead of 0 bytes.

**Verified on eiger HW:** scenario completes in 5 s (was: SIGSEGV +
300 s timeout). 17 TPs: 1 PASS / 10 FAIL / 3 NOTINUSE / 3 UNTESTED,
no signals. Residual FAILs are content-level (depth-4/15/16 pixmap
formats advertised but unreadable by the engine → zeroed fallback
data; no BadValue for invalid format) — tracked as follow-ups, they
don't block full runs.

## Grab-protocol XI2 gate — second XTS hang fix (branch `fix/grab-xi2-protocol-gate`, 2026-06-04)

**Symptom (eiger HW, full xts5 run):** after the GetImage fix the run
advanced to `Xlib11/ButtonPress` scenario 890-0 and wedged the same
way — TP10 "unexpected signal 11", TP11 hung until the harness kill.
gdb-shim backtrace: SIGSEGV inside libXi's XGE wire handler, reached
from `XSync` ← `buttonpress` (devcntl.c:159).

**Root cause:** grab redirection delivered XI2 events to the grab
owner unconditionally (pointer_fanout XI2 redirect pushed the owner;
key-grab delivery always sent core + XI2). A core `XGrabPointer` /
`GrabKey` owner never asked for XI2; the xts5 TCMs link libXi without
calling XIQueryVersion, and libXi NULL-derefs on the unsolicited XGE
event. TET longjmps out of the SIGSEGV with the display mutex held →
the rest of the TCM deadlocks (same poisoned-mutex mechanism as the
GetImage crash).

**Fix (`9177ec3`):** `via_xi2` flag on ActivePointerGrab /
PassiveButtonGrab / KeyGrab / ActiveKeyboardGrab — core grab requests
set false, XIGrabDevice / XIPassiveGrabDevice set true. Redirection
still makes the grab exclusive, but the owner only receives the XI2
form when the grab was established via XI2 (Xorg DeliverGrabbedEvent
consults the grab's own xi2mask, empty for core grabs). GTK popup /
window-move behavior (XI2 grabs) unchanged.

**Verified on eiger HW:** ButtonPress scenario completes in 3 s, no
signals (was: SIGSEGV + ~3 min hang). 1 PASS / 8 FAIL / 1 UNTESTED /
2 UNSUPPORTED.

**~~Still open~~ — WarpPointer fixed (`37d1aa1`, same branch):**
the "events don't reach test windows" follow-up was
`KmsBackendV2::warp_pointer` being a log_v2_gap stub — the pointer
stayed at the screen-center start position (1280,800 on the
2560×1600 panel) and every synthesized press missed its test window.
New `Backend::warp_pointer_root(state, x, y)` (default no-op): the
handler resolves the destination to root coords; KMS routes through
`on_host_input(PointerMotion)` so the warp updates the tracked
cursor and generates the spec'd motion/crossing events; ynest keeps
the host forward. Relative warps (dst=None) now work on KMS too.
ButtonPress on eiger HW: 7 PASS / 2 FAIL (was 1/8). Remaining FAILs
are finer grab semantics, filed under known-issues territory:
- TP2: passive-grab activation must search ancestors ROOT-DOWN
  (oldest ancestor's grab wins) + synthesize
  EnterNotify(mode=NotifyGrab) crossings on activation.
- TP7: an over-delivery during an active grab ("Unexpected event
  (ButtonPress) received").

## First full XTS run on HW — baseline (master, 2026-06-04)

`just xts-yserver-hw all 21600` on eiger completed for the first time:
**1078 test cases / 5987 test purposes in 53 min, zero crashes, zero
hangs.** Result: **2784 PASS (46.5%)** / 1871 FAIL / 730 UNTESTED /
273 NOTINUSE / 168 UNRES / 139 UNSUP / 15 ABORT. Journal + summary:
`xts/results/2026-06-04-15:48:44/`.

Per-section: Xproto 358/389 PASS; Xt sections strong (Xt3 73/73,
Xt14 18/18, Xt11 245/285). Largest FAIL buckets: Xlib9 974 (drawing /
GetImage content — depth-4/15/16 pixmap formats advertised but
unreadable, plane semantics), XI 200, Xlib4 176, Xlib13 140 (WM /
visibility), Xlib11 73 (residual grab semantics).

**New bug found by the run's tail (15 XIproto ABORTs):** client
resource-ID bases are allocated monotonically (`client# × 0x100000`)
and never recycled — the 32-bit base overflows at client 4096 and
connection setup fails ("Could not open display"). This run alone
consumed 4102 client slots. Strictly, bases past client ~512 already
exceed the X11 29-bit resource-ID space. Fix: recycle bases of
disconnected clients (Xorg model).

Unblocked by this session's chain: stale-tetexec.cfg aborts →
xts-run.sh regeneration; Xlib9/XGetImage libX11 NULL-deref →
GetImage format/plane_mask; Xlib11/ButtonPress libXi NULL-deref →
grab-protocol XI2 gate; mass event-delivery FAILs → WarpPointer on
KMS. The earlier "20-min timeout" mystery at Xlib12/XMaskEvent was
the recipe's default `timeout=1200` budget for the WHOLE run, not a
yserver bug.

## Xlib9 bulk-drawing — second-fill drops between scene composes (resolved 2026-06-05, see follow-up section below)

**Symptom (vng, all ICDs).** `just xts-yserver Xlib9` on silence
reproduces eiger's 970/1472 FAIL (180 PASS — within noise of the
2026-06-04 baseline). Per-TCM the fails concentrate in stroke/fill
ops: XDrawLines 73, XDrawArcs 68, XDrawSegments 65, XDrawLine 65,
XDrawArc 61, XDrawRectangles 56, … — every drawing TCM fails most
of its assertions. Even **XFillRectangle TP1** (the simplest "draw
rect, GetImage, compare" — no GC iteration, no plane-mask) FAILs
with an all-zero `bad` image (`Err000?.err`: `2328,0` = 9000 pixels
of 0 across depth-1/8/24/32). The drawing didn't survive to the
readback.

**Cluster analysis (per-FAIL REPORT line):** 273 gx-raster-op
("GX* fail expected V, got V" — every drawing TCM × ~15 GX ops),
114 missing-error ("Got Success, Expecting BadDrawable/BadGC/
BadMatch/BadValue"), 536 "other" (pixel-mismatch from line/arc
geometry). Cluster tool: `awk '$1=="220"&&$3=="FAIL"' …/journal`
+ classify by REPORT regex (full pipeline in this session's log).

**What I traced in vng** (`yserver-fb*.log` + per-rect `EMIT
FillRect` log added during diagnosis, removed before commit):

For XFillRectangle TP1, depth-24 window xid 0x400004, DrawableId(4):

1. `allocate_window_storage` enqueues fill #1 (init, color
   `[0,0,0,1]`, rect `(0,0 100×90)`) into frame `gen=3`.
2. `maybe_composite` fires → closes frame `gen=3`
   (`reason=LegacyScCompose`) and submits its CB.
3. Scene compose's `record_compose_v2` samples DrawableId(4)
   (SHADER_READ_ONLY_OPTIMAL) into the scanout BO.
4. Client's XFillRectangle → backend.poly_fill_rectangle →
   fill_solid_rects → engine.fill_rect_batch records fill #2
   (color `[0,0,1/255,1]`, rect `(20,30 70×30)`) into a new
   frame `gen=4`. `EMIT FillRect` log confirms **same image
   handle, same image_view, old_layout=SHADER_READ_ONLY_OPTIMAL,
   correct color, correct rect, correct extent (100×90)**.
5. `maybe_composite` fires AGAIN → closes frame `gen=4`
   (`reason=LegacyScCompose`) and submits its CB.
6. Scene compose samples DrawableId(4) again.
7. GetImage → engine.get_image → readback CB → `ticket.wait()`.
8. Staging buffer reads as **`00 00 00 ff` everywhere** —
   fill #2's pixels nowhere in storage; only fill #1's effect
   survived.

So at the yserver API surface, fill #2 is correctly recorded and
its CB is submitted before the readback. The pixels just don't
land. Confirmed both with Venus (`venus=true` virtio-vga-gl) and
with `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`
forcing lavapipe → identical FAIL set, so it's **not** a Venus /
virgl_renderer / amdgpu issue.

**Distillation attempt** (`v2_two_fills_then_get_image_returns_
second_fill` in `tests/v2_acceptance.rs`): backend-level repro —
`KmsBackendV2::for_tests_with_vk()` + `create_subwindow` (depth-24,
100×90, bg_pixel=0) + `map_subwindow` + `poly_fill_rectangle` at
(20,30 70×30) with fg=1 + `get_image_pixels_for_tests`. The init
fill from `allocate_window_storage` plus the XCALL PFR gives the
same 2-fill shape as XTS. **Test PASSES on host AND inside vng
(Venus).** So the bug is **not reachable** from a backend-level
two-fills-then-readback sequence — the difference is that scene
compose actually fires between fills in the live XTS run (in tests
`kms_outputs_active=false` and `maybe_composite` short-circuits).

**Working hypothesis.** Something at the
**scene-compose ↔ next-paint-frame boundary** drops fill #2's
writes. Candidates:
- A barrier / access-mask hazard: compose's sample completes
  later than expected, and fill #2's pre-barrier
  (`src_stage=ALL_COMMANDS`, `src_access=SHADER_SAMPLED_READ |
  TRANSFER_WRITE | COLOR_ATTACHMENT_WRITE`) doesn't drain it
  before the layout transition. The barrier masks LOOK right but
  may be wrong against compose's actual queue submit.
- A submit-ordering bug: `close_open_frame`'s
  `flush_submit_group(FrameBuilder)` parks fill #2's CB into
  `pending_group_ops` and then submits — but maybe the SceneCompose
  flush that fires next clobbers or reorders something.
- Storage aliasing: the `dst_image_view` recorded into fill #2's
  `RecordedFillRect` becomes stale by submit time (recycled by
  the pixmap pool, etc.).
- A subtle render-pass issue with cmd_clear_attachments on a
  partial rect when LOAD_OP=LOAD pulls in contents that compose
  already sampled.

**What the next session needs to do.** Either:
- Build a unit-test repro that DRIVES scene compose between the
  two fills (needs a way to force `kms_outputs_active=true` or
  call `scene.tick`/`record_compose_v2` directly from the test);
  or
- Add a structured submit-event log (every `vkQueueSubmit2` with
  CB handle, attached barriers, image handles touched) and rerun
  XFillRectangle TCM in vng, then diff against a known-good Xorg
  sequence under `xtrace`.

Paused this session because each cycle costs ~30 s vng boot +
TCM, and the next step is sync-layer work that wants careful
diff-by-diff iteration. The investigation tool added is
permanent: the failing-second-fill negative-result test plus the
cluster table above. Unbreaking this likely unlocks ~800 of the
Xlib9 970 FAILs in one shot (273 gx-raster-op + ~500 of "other"
which are also two-fill verifications).

Pivoting to the smaller `missing-error` cluster next (114 fails,
deterministic, no Vulkan involvement).

## Xlib9 `XFillRectangle` — resolved in KMS worktree (2026-06-05)

The earlier "second fill drops after scene compose" hypothesis turned
out to be incomplete. The reduced compose harness stayed green; the
live XTS failures instead broke down into a stack of independent
protocol and storage bugs in the KMS/v2 path. The narrow diag is now
green:

- `xts5/Xlib9/XFillRectangle/XFillRectangle`: `42 PASS / 1 NOTINUSE / 1 UNSUPPORTED`
- final live run: `/home/jos/Projects/xts/results/2026-06-05-11:24:32`

Main fixes that moved the case:

- v2 color-attachment `LOAD` passes now open with
  `COLOR_ATTACHMENT_READ | COLOR_ATTACHMENT_WRITE`, fixing stale
  render-pass semantics after prior sampling.
- depth 4 now uses the same `R8_UNORM` storage / row-pack path as
  depth 8 instead of falling through `UnsupportedDepth(4)`.
- solid fills now honor plane mask and sub-byte depth (`1`/`4`)
  semantics via a CPU read/modify/write fallback for the NOT-family
  logic ops and masked writes.
- request-path error validation for `PolyFillRectangle` now returns
  the expected `BadDrawable`, `BadGC`, and `BadMatch` cases.
- patterned fills (`Tiled`, `Stippled`, `OpaqueStippled`) now go
  through a CPU fallback that honors GC function, plane mask,
  TS-origin, stipple background semantics, and `ClipByChildren`.
- GC-retained clip/tile/stipple pixmaps now survive `FreePixmap` on
  the host side, matching X11 lifetime semantics.
- `PutImage` bitmap ingress fixes:
  - `XYBitmap` uploads to depth-N drawables now expand bits with the
    GC foreground/background and upload at the target depth.
  - depth-1 `XYPixmap` uploads are normalized into the existing depth-1
    ZPixmap path.
- KMS startup now installs backend root bindings into `ServerState`,
  fixing request-path root draws such as the `IncludeInferiors` case.

The remaining `UNSUPPORTED` TP is the existing non-actionable XTS
bucket rather than a live KMS regression in `XFillRectangle`.

## XC-MISC 1.1 (branch `feat/xcmisc`, 2026-06-12)

**Status: IMPLEMENTED and probe-verified.** XC-MISC (major opcode 152,
minor version 1.1) is fully wired: `GetVersion` (opcode 0), `GetXIDRange`
(opcode 1), and `GetXIDList` (opcode 2). This fixes the silent WM/client
death caused by XID-range exhaustion — libxcb calls `xcb_generate_id`
which, with no XC-MISC extension present, wraps at 2^20 (1 048 576) ids
and returns `0xffffffff` for every subsequent allocation. Clients hit
`BadIDChoice` on those ids; GDK-based clients (muffin, marco, most GTK
apps) treat the first `BadIDChoice` as fatal and exit, silently killing
the window manager and eventually the entire session after roughly two
hours of desktop use. With XC-MISC, the server hands the client a fresh
XID range on demand via `GetXIDRange` and individual ids via
`GetXIDList`; libxcb's exhaustion path calls these automatically and
recycling proceeds transparently.

Verified by `tools/xid-exhaust-probe`: **RED pre-fix** — exhausted at
exactly 1 048 576 ids with no recycling; **GREEN post-fix** — 1 310 718
ids allocated across the range wrap under ynest, server log confirms
`GetXIDRange` firing at the wrap boundary. Wire encoder unit tests are
in `yserver-protocol`; core wiring is in `yserver-core`. `cargo test
--locked` workspace-green; plain clippy + nightly fmt clean.

## Steam Library-tab crash (#94, 2026-07-14)

Steam's `steamwebhelper` SIGSEGV'd on the first Library-tab click under
yserver (fine on Xorg), across every WM tried (mate/xfce/cinnamon/e27/e17/
fvwm/icewm). Live gdb on the CEF browser process showed a NULL-pointer
dereference inside stripped `libcef`: on a slave-device button event Chromium
extracts the event's window XID, looks it up via `GetWindowFromXID()`, gets
`nullptr`, and dereferences it unchecked. (An earlier `_XFetchEventCookie` /
`Xfree` backtrace was a corrupted-unwind red herring — `info symbol` on the
faulting frame was empty, i.e. a stripped bundled lib, not libX11.)

Root cause was ours: **XI2 device events were reported with the raw hit
window for every recipient**. XI2 device events propagate up the window tree
like core events (Xorg `DeliverDeviceEvents`) — each selecting client must be
reported the event on the window *it* selected on. Stamping the hit window
uniformly handed a client (e.g. a root-selector like the webhelper) a window
owned by a *different* client; `mate.xtrace` showed the webhelper receiving
`event=`another client's window, which Xorg's trace never does. That foreign
XID is what Chromium then NULL-dereferenced.

Fix (`pointer_fanout.rs`): resolve the `event` window per recipient — the
deepest ancestor-chain window the client owns or selected on, never a foreign
window (root fallback), with `child` and coordinates relative to it. Crossing
and grab-redirected delivery keep their producer/grab window. Regression test
`xi2_device_event_reported_on_selected_ancestor_not_hit_leaf`.

Separately (prior commit, orthogonal): raw XI2 events had two wire mismatches
— the declared valuator-mask width exceeded the bytes written, and raw button
events carried X/Y valuators. Xorg emits `RawButtonPress`/`RawButtonRelease`
as a 40-byte event with an eight-byte all-zero valuator mask and no values;
yserver now matches that while retaining X/Y valuators for `RawMotion` and raw
touch. Sync-passive pointer replay suppresses the already-delivered raw event,
and XI2 device events are delivered slave-first to match Xorg. These are real
conformance fixes but were **not** the crash cause.

## Pointer grab ownership unification (2026-07-16)

Pointer grab state now has one authoritative record:
`ActivePointerGrab`. The legacy owner/window tuple and separate passive flag
were removed, and explicit core/XI2 grabs, activated passive grabs, and
press-driven implicit grabs all install complete snapshots through the same
mutation path.

Implicit-grab ownership now follows the relevant Xorg
`DeliverDeviceEvents` ordering: the deepest delivery window wins, with XI2
before core at the same window. XI2 candidates are reduced by window depth
rather than client hash-map iteration order. This fixes the MATE/XFCE case
where a core selector on an ancestor incorrectly stole ownership from an XI2
selector on the app leaf.

Passive and implicit grabs persist until the final button release.
Passive teardown now runs after the full core/XI2 fanout, so the terminating
XI2 release is delivered under the grab before it is cleared. ReplayDevice
still transitions an activated passive grab to NOT_GRABBED before replay.
With attribution and lifetime corrected, XIGrabDevice now uses the pure Xorg
guard: every foreign active grab, including an implicit one, returns
AlreadyGrabbed; SameClient re-grabs replace successfully.

Regression coverage includes the MATE leaf-attribution case, Cinnamon
ReplayDevice dialog sequence, XFCE XI2 release delivery, matched passive-grab
snapshot selection, multi-button final-release lifetime, and foreign
implicit-grab AlreadyGrabbed behavior. `cargo test -p yserver-core`: 919
passed.

## Steam/CEF redirected hierarchy clipping (2026-07-23)

**Status: IMPLEMENTED; VERIFIED ON RX580.** The post-failure
drawable dump was captured while both the Steam body and a submenu were
blank. The imported Present source and the top-level redirect backing were
almost identical: both contained valid Steam chrome around a black body. At
the same time, other CEF redirect backings contained correctly rendered menu
pixels. This places the corruption before Marco/scanout and rules out deferred
composition as the missing mechanism.

Steam's accelerated CEF tree puts the full-window Present target several
wrapper levels down one branch, while the separately rendered browser body is
a higher-stacked cousin in another branch. Both flatten into the same
top-level redirect backing. yserver's shared-backing clip emulation only
subtracted higher siblings of the immediate destination window, so the outer
1280x800 Present missed the 1278x657 cousin and repeatedly overwrote it with
the black placeholder carried in the outer buffer. Cursor activity caused the
body branch to repaint temporarily, explaining the cursor-in flicker and
cursor-out black state.

The KMS clipper now walks every ancestor branch that resolves to the shared
backing and subtracts higher siblings at each level, translating their
resolved backing offsets into destination-local coordinates. Present also
passes the original destination window xid to the backend instead of replacing
a directly redirected window with its backing pixmap xid; completion fencing
still uses the resolved backing. This preserves ClipByChildren and stacking
identity for CEF popup/submenu top levels. Regression tests cover the nested
higher-cousin Steam shape and direct Present-to-redirected-window routing.

RX580 verification confirmed that this fix makes the Steam browser body stable
with the cursor both inside and outside the window. Popup menus required the
separate GLX visual fix below.

The drawable dumps also ruled out deferred composition as the missing
mechanism; the deferred-Present experiment is not part of this branch.

## GLX buffer-age capability correction (2026-07-23)

**Status: IMPLEMENTED; DID NOT BY ITSELF RESOLVE STEAM POPUPS.** yserver
advertised `GLX_EXT_buffer_age` despite implementing neither per-drawable
back-buffer history nor the `GLX_BACK_BUFFER_AGE_EXT` query value. Xorg on the
same Radeon stack does not advertise that extension. yserver now omits the
unsupported extension so clients cannot rely on preservation semantics the
server does not provide.

## Steam/CEF GLX visual configuration (2026-07-23)

**Status: IMPLEMENTED; VERIFIED ON RX580.** A matching Xorg trace showed that
Xorg creates Steam's GPU context, initialization pbuffer, and every CEF window
with the same FBConfig, so each popup owns one DRI3 pixmap.

yserver instead advertised the same X visual ID twice, once double-buffered
and once single-buffered. ANGLE selected the single-buffered entry for its
context/pbuffer and the
double-buffered entry carrying that same visual for its windows. Mesa then
allocated a fake front buffer, issued preservation CopyAreas, and alternated
it with the Present back buffer. This is exactly the extra two-pixmap path seen
only on yserver.

The fix removes that invalid ambiguity. Until the setup reply exposes distinct
X visuals for additional GLX configurations, each real visual is associated
only with its double-buffered FBConfig. The existing IDs remain stable (`0x101`
RGB and `0x103` ARGB), so Steam uses one compatible config for its context,
pbuffer, and windows as it does on Xorg. Focused tests enforce unique visual
IDs and double buffering. RX580 testing confirms stable browser content,
working CEF and GTK menus, and functional windowed and fullscreen rendering
with WebGL enabled. A residual issue remains: hovering menus can occasionally
produce brief ghost-menu flashes elsewhere on screen. This does not prevent
menu interaction; the positioning/input follow-up is recorded below.

## Steam popup positioning and XI2 routing follow-up (2026-07-24)

**Status: IMPLEMENTED; VERIFIED ON XFCE, MATE, AND CINNAMON.** Longer WebGL
testing exposed two related failures after popup use: a menu could briefly map
at a stale/root-adjacent position before moving into place, and clicking a
menu could sometimes attach the main Steam window to the pointer as a move.

The position path now follows Xorg in three places. Present ConfigureNotify is
emitted for every real window configuration, including pure moves, and precedes
the core ConfigureNotify as Xorg's screen hook does. Core and XI2 crossing
coordinates are derived independently for every event window from root
coordinates and the authoritative server window tree; XI2 crossings also
preserve their crossing mode/detail. TranslateCoordinates uses the same
bounding/input-shape-aware direct-child test as pointer hit testing, so the
Composite Overlay Window's empty input shape cannot hide a popup below it.

The remaining apparent grab failure was isolated by comparing identical Steam
clicks in yserver and Xorg traces. Steam's GTK child and CEF top-level both
selected XI2 ButtonPress. Xorg delivered each slave/master device form only at
the first selected window in its leaf-to-root walk; yserver independently
delivered another copy to the selected top-level. CEF interpreted that duplicate
top-level press as a client-side-decoration drag and sent `_NET_WM_MOVERESIZE`.
XI2 device routing now stops globally at the first selected window per device
form, while slave and master forms still route independently. Passive-grab
fallback coordinates are likewise recomputed relative to the grab window, as
in Xorg.

Hardware verification could no longer reproduce either misplaced menus or the
unintended window grabs on XFCE, MATE, or Cinnamon, and found no other
regressions. The final cleanup removed redundant KMS-side crossing-coordinate
plumbing; core fanout is the single coordinate authority. The deferred-Present
experiment remains absent. `cargo test -p yserver-core` passes 928 tests and
`cargo clippy --all-targets -- -D warnings` is clean.

## MATE adapta-nokto drag-lag telemetry (2026-07-27)

**Status: DRAG FIX AND SERVER-GRAB ORDERING FIX HARDWARE-VERIFIED; INGRESS
BOUND TELEMETRY-VERIFIED.** On bee, dragging
the MATE Control Center under adapta-nokto repeatedly drove the global deferred
request FIFO to approximately 65,536 entries while yserver processed roughly
33–41K requests/s. That queue depth implies about 1.6–2.0 seconds of FIFO age
for a later low-rate Marco `ConfigureWindow`, matching the observed stationary
window followed by a delayed jump. Xorg also consumes high CPU in the same
theme/application scenario, so the pathological client paint volume is real;
the yserver-specific defect under investigation is starvation between clients.

`YSERVER_LOOP_TELEMETRY=1` now reports current/peak deferred depth per client,
maximum reader-accept-to-dispatch request age per client, the largest request
batch drained from the shared channel and its dominant client, and accepted
sequence-boundary counts for `0xffff` and `0x0000`. These counters distinguish
a client/library burst aligned to the 16-bit X11 sequence epoch from any
internal queue limit: yserver's crossbeam channel is unbounded. The next
telemetry run showed that this is **not** one 65,536-request channel drain: the
largest shared-channel drain was only 3,343 requests. One client (`c57`, the
client whose arrival immediately starts the Control Center paint flood) did,
however, own essentially the entire backlog, peaking at 64,863 deferred
requests while repeatedly crossing both sequence `0xffff` and `0x0000`.
Therefore the approximately 65K shape belongs to that client's outstanding
workload/backpressure cycle rather than a yserver channel capacity.

The request-age counter directly confirms cross-client starvation. During the
same flood, `c57` requests reached 2.57 seconds old, while low-volume clients
also reached 1.0–1.8 seconds despite core-loop iterations remaining mostly
below 15 ms. This established the requirement for per-client round-robin
request scheduling which preserves order within each client while preventing
`c57`'s queued paint stream from sitting ahead of Marco and other clients.

The leading explanation for why Control Center submits more work per second on
yserver than on Xorg is ingress backpressure. Yserver gives every client a
dedicated reader thread which continuously drains its Unix socket into an
unbounded crossbeam channel; the core can therefore be seconds behind while the
client still sees writable socket space and keeps generating paint work. Xorg's
`Dispatch` loop instead selects a client and calls `ReadRequestFromClient`
immediately before dispatching that request, with smart-scheduler yields between
clients. An overloaded Xorg consequently stops draining the producer's socket
and naturally throttles it. The measured approximately 65K accepted/deferred
requests are direct evidence that yserver had removed this throttle. Both fair
core dispatch and bounded per-client ingress are required so fairness does not
merely move an ever-growing flood into memory.

Server feedback may still explain part of the rate difference. The observed
major-opcode ratio is approximately three RENDER requests (`op133`) for every
`CreatePixmap`/`FreePixmap` pair, consistent with a GTK/Cairo temporary-surface
clear cycle, but the first run did not retain RENDER minor opcodes or
server-to-client traffic. Telemetry now reports per-client accepted versus
dispatched counts, top major/minor request pairs, and attempted outbound replies,
errors, core events, and GenericEvents. A matched yserver/Xorg run can therefore
test for excess Expose, ConfigureNotify, motion/crossing, Damage/Present events,
replies/errors, or a missing pacing interaction. This attribution is
diagnostic-only and remains disabled unless `YSERVER_LOOP_TELEMETRY` is set.

The follow-up hardware run confirms the ingress-backpressure explanation. Over
31 one-second windows attributed to Control Center's `c57`, yserver accepted
1,103,575 requests and dispatched 1,103,444, but intake arrived as a sawtooth:
up to 97,034 requests were accepted in one second, followed by nine windows
with zero `c57` ingress in which the core dispatched 320,972 requests already
waiting in its queue. Individual burst windows accepted 68–97K requests while
dispatching only 34–47K and again peaked near 65K deferred. This is the direct
signature of the reader thread emptying the client socket far ahead of core
dispatch, followed by the client/library's own burst boundary.

The exact hot loop is `CreatePixmap`, RENDER `CreatePicture`, RENDER
`FillRectangles`, RENDER `FreePicture`, `FreePixmap`; the five operations have
near-identical counts, with minor imbalances caused by rollup-window boundaries.
Outbound traffic does not show an excess Expose/Configure/Damage feedback loop.
Only 7,693 outbound frames were attributed to `c57` during those windows versus
1.10M incoming requests. Of those, 6,761 were event code 65, the normal MIT-SHM
`ShmCompletion` used by GTK/GDK to release SHM buffers; both yserver and Xorg
emit that completion after `ShmPutImage`. A completion can release a GTK frame
buffer and therefore unlock a larger request batch, but there is no sign of
duplicate completions or a separate Expose/Configure/Damage storm: its rate is
the expected pacing feedback from processing more frames.

The implementation replaces the global deferred FIFO with one FIFO per client
and a round-robin ready ring. Each turn dispatches one request from a ready
client, preserving that client's wire order while bounding how long Marco can
wait behind Control Center. Requests blocked by another client's `GrabServer`
remain subject to the same per-client ordering invariant. The existing
32-request/8-ms outer-loop budget still bounds request work relative to input,
page flips, and other maintenance.

Each reader now starts with a 16 KiB byte-credit window, matching Xorg's initial
per-client input `BUFSIZE`. Framing a request consumes its wire length; the core
returns those bytes only after that request leaves dispatch. A single request
larger than the remaining window is still admitted before the balance reaches
zero, matching Xorg's grow-buffer behavior for one complete request. An
exhausted reader blocks on its control channel before reading again, leaving
subsequent bytes in the Unix socket so kernel backpressure throttles the
producer. Requests parked behind `GrabServer` continue consuming credits,
bounding that case too. The BigRequests Apply/Ignore barrier shares the control
channel and accumulates returned bytes without bypassing the barrier. Focused
tests pin the 16 KiB bound, one-returned-request/one-new-request behavior,
per-client order, and round-robin order.

`cargo test -p yserver-core` passes 996 tests and
`cargo clippy --all-targets -- -D warnings` is clean. Hardware re-verification
on bee confirmed that dragging MATE Control Center with adapta-nokto is smooth
with fair dispatch and the Xorg-sized ingress window enabled (2026-07-27).

Post-fix telemetry showed why the visible result and ingress bound must be
verified separately. Fair scheduling kept other clients responsive, but `c57`
still reached 31,077 deferred requests: the initial available-credit
implementation used saturating subtraction, so a request larger than the few
remaining bytes erased its overshoot debt. A shifted variable-size request
cycle could repeat that loss indefinitely. Reader accounting now stores exact
outstanding bytes instead: accepting a complete request may cross 16 KiB, that
overshoot remains charged, and returned dispatch bytes reduce it exactly. A
regression test pins the case where 4 bytes remain, a 20-byte request is
accepted, and a 4-byte completion must leave the reader blocked with 12 bytes
of overshoot still outstanding.

A bee telemetry rerun with the exact-outstanding accounting processed 20 active
one-second windows at an average 40,005 requests/s (peak 48,881). The hot `c57`
client peaked at 990 deferred requests and the global fair queue at 1,192,
versus `c57`'s previous 31,077-request peak. Its five-request
pixmap/RENDER/free cycle averages approximately 16 request bytes, so roughly
1,024 requests is the expected scale for a 16 KiB ingress window. Across the
active windows `c57` accepted 595,582 and dispatched 594,634 requests; the
948-request difference exactly matches its final deferred depth rather than
showing the old unbounded drift. The worst reported `c57` request age was
174.3 ms during the slower initial interval, while normal high-throughput
intervals were mostly around 42--51 ms. This confirms that overshoot debt is
preserved and the ingress bound is effective under the reproducer.

A subsequent Cinnamon hardware run exposed a fair-scheduler regression in the
initial `GrabServer` handling. Plank aborted with XCB's
`xcb_xlib_threads_sequence_lost` assertion, and WasIstLos disconnected after
the server log showed its client `c66` dispatch request sequence fall from
`#59264` back to `#59216`. While another client owned the server grab, the
scheduler removed an older prefix into `server_grab_waiters`, left a newer
suffix in the fair queue, and appended the prefix behind that suffix on
release. Newly accepted requests could also enter the side queue directly,
making the split order ambiguous. Intake now always appends to the canonical
per-client fair FIFO. The drain may temporarily park only an older prefix, and
release groups those waiters per client and prepends each prefix ahead of the
remaining suffix without changing that client's ready-ring position. A
regression test pins `16,17` parked plus `18,19` queued and requires dispatch
order `16,17,18,19`. This restores X11's strict per-client request ordering
while retaining round-robin fairness across clients.

A live Cinnamon hardware re-verification produced zero per-client sequence
inversions across a 42 MiB debug log while processing 541 matched
`GrabServer`/`UngrabServer` cycles. Plank remained connected after six of its
own server grabs. WasIstLos remained connected after 89 of its own grabs and
crossed the 16-bit request-sequence wrap cleanly; both processes were still
running after several minutes of active dragging. The session contained none
of the prior XCB unknown-sequence/assertion or Xlib I/O-failure signatures.

## Scanout allocation-plan visibility (branch `diag/scanout-plan-visibility`, 2026-07-30)

Telemetry attached to issue #32 by the reporter on 2026-07-29 (RTX 3060 Ti,
Ampere, NVIDIA proprietary 595.71.05, yserver 1.4.0) showed that discrete
NVIDIA cards do not all take the same scanout path. The startup diagnostic
recorded `candidates=[0x0,0x300000000606015,...]` — LINEAR first, as
`scanout_prefers_linear(NVIDIA_PROPRIETARY)` asks for — yet the winning plan
was `gbm-modifier=0x300000000606015`, a block-linear tiled modifier, at
1920x1080 pitch 7680. Since `ScanoutBo::allocate` tries plans in order, GBM
LINEAR must have failed on that driver/card, and the tiled GBM path both
allocated and displayed correctly. That is the first positive datapoint for
tiled GBM scanout on NVIDIA, against a per-driver LINEAR preference derived
from a Pascal GTX 1050; the 1050 and a 3440-wide GTX 1060 (which takes
`PaddedExplicitLinear` because its tight LINEAR pitch is not 256-aligned) are
likely on two further distinct paths.

The reason this took a reporter round-trip is that the allocator discarded the
information. `ScanoutBo::allocate` collected each plan's failure into `errors`
and only surfaced that vector when *every* plan failed, so a log could show
which plan won but never which plans were skipped or why. Failures are now
logged individually at INFO (`scanout bo: <plan> failed: <err>`) — falling
through is normal operation, so INFO rather than WARN — and the
`scanout modifier select` line additionally reports `prefer_linear` and
`override`, so a log captured during a triage round cannot be mistaken for the
shipped policy's behaviour.

Deciding whether the LINEAR preference can be dropped needs the allocator
pointed against its own policy on hardware, and the verdict is visual
(dithering and garbling do not appear in any log). `YSERVER_SCANOUT_MODIFIER`
now provides that without a patched branch per reporter: `tiled-first` orders
tiled ahead of LINEAR (overriding a LINEAR-preferring driver — the NVIDIA
question), `linear-first` does the reverse (reproducing the RDNA4 corruption of
issue #48), and `0x<hex>` pins one modifier ahead of all others, which is what
distinguishing the six block-linear gob-height variants requires. Values are
case-insensitive with `_` and `-` interchangeable; an unparseable value warns
and leaves the driver policy intact rather than refusing to start. A pinned
modifier outside the KMS/Vulkan intersection is hoisted anyway and warned
about, because the GBM plan checks importability at allocation time and falls
through cleanly — and GBM can allocate layouts Vulkan declines to export.

The same telemetry confirmed that the submit-aggregation follow-up named in
`8cf45085` is still outstanding: `submit_group_hist=[49718,0,0,0,0,0]` with
`submit_group_size_max_in_window=1` in every rollup means no submit group ever
held more than one entry across 208 seconds, while GPU time for the full-screen
compose measured only 271 microseconds median by timestamp query.

The GTX 1050 baseline capture on 2026-07-30 (branch commit `be8e8832`, XFCE,
2560x1440 on DP-2) settled the question and inverted the hypothesis. That card
logged `prefer_linear=true override=none`, then
`gbm-modifier=0x0 failed: gbm_bo_create_with_modifiers: Invalid argument
(os error 22)` followed by `gbm-modifier=0x3000000004fe015 succeeded`. NVIDIA's
GBM refuses `DRM_FORMAT_MOD_LINEAR` for a RENDERING|SCANOUT BO on Pascal
exactly as it does on Ampere, so both cards run block-linear tiled and always
have on the GBM path. No `tiled-first` run was needed — the cards are already
effectively tiled-first, and `8cf45085`'s "nvidia box smooth" validation on
2026-07-26 was itself performed on GBM tiled scanout, which is the visual proof
for Pascal.

`scanout_prefers_linear` is therefore not wrong, merely misdated: written
2026-06-21 for the Vulkan-alloc era, it has governed only the Vulkan-alloc
fallback plans since GBM-first landed on 2026-07-22, and on NVIDIA it reorders
a candidate list whose LINEAR entry is guaranteed to fail. It stays as-is,
because Vulkan-allocated block-linear does still garble there and that is the
path a `gbm_create_device` failure lands on. The stale doc comments were the
actual hazard and have been corrected: the claim that GBM "implicitly selects
LINEAR for scanout on those cards" was the opposite of the truth, and the
`SCANOUT_PITCH_ALIGN` note that tiled "is NOT a usable escape" held only for
Vulkan-alloc tiled.

A 3440-wide GTX 1060 capture from 2026-07-26 (yserver 1.3.0 `46439bc67d89`,
XFCE, HDMI-1) closed the last question. That card took
`gbm-modifier=0x3000000004fe015` at pitch 13760 — precisely the unaligned pitch
`SCANOUT_PITCH_ALIGN` exists to avoid — and ran a healthy 91-second session
with no device-lost, EINVAL or respawn signatures. The unaligned-pitch
rejection is specific to a LINEAR framebuffer; a block-linear one at the same
width is fine. So `PaddedExplicitLinear` is unreachable whenever GBM works and
now guards only the no-GBM fallback, where it stays: unreachable costs nothing,
and `gbm_create_device` failing on an ultrawide NVIDIA box without it costs a
respawn loop.

The three-different-paths hypothesis this investigation started from is
therefore wrong. All three NVIDIA cards — Pascal at an aligned width, Pascal at
an unaligned ultrawide width, and Ampere on a current driver — take the same
GBM block-linear tiled path, and every LINEAR-related NVIDIA policy in this
module governs only the fallback taken when `gbm_create_device` fails.

## GetImage readback — investigated, not built (2026-07-30)

Issue #32's 2026-07-29 telemetry showed synchronous GetImage readbacks
consuming up to 92 ms/s — 9.2 % of main-loop wall clock — on the reporter's
RTX 3060 Ti: 2579 client-site calls at roughly 275 microseconds each, bursting
to 355 per second. Those readbacks have the same shape as the three stalls
`8cf45085` fixed, namely synchronous VRAM round-trips blocking the
single-threaded loop, so making them asynchronous looked like the obvious next
step. It is not, and this section records why so the reasoning is not redone.

Two rounds of instrumentation preceded any implementation. The first split the
cost at the readback boundary and found that `cpu_fence_wait_ns` conflated a
recoverable wait with unrecoverable CPU packing. The second discovered that
`Engine::get_image` already stamped every phase instant for its
`GET_IMAGE_SLOW_MS` tail log and only needed aggregating, and split the cost
three ways: drain, fence wait, and copy-out. Two structural facts emerged.
Ordinary ZPixmap full-mask GetImage performs no packing at all, because the
`z_to_xy_planes` and plane-mask branches only run for XYPixmap format or a
partial mask. And of the remaining cost only the fence wait is removed outright
by deferring; the drain still happens as submit work, and `pack_from_storage`
out of the mapped staging buffer still runs on the loop thread, merely later.
A single readback figure reads as approximately 100 % recoverable and is
misleading.

Three hypotheses for the readback volume were tested and all three failed. The
MIT-SHM shared-pixmaps gap was excluded because the reporter's log contains
`ShmPutImage`, `Attach` and `Detach` but no `ShmGetImage` at all. The theory
that NVIDIA's inability to import client dma-bufs forces Firefox onto a
software readback path was excluded on a GTX 1050 running the reporter's exact
workload, Firefox playing YouTube windowed while dragging mate-control-center:
that session issued 4018 Present requests with 12960 completion events and
recorded zero client-site GetImage, its only readbacks being 225 trivially
cheap cursor-image reads. Compositing without texture-from-pixmap was excluded
because XFIXES and Composite traffic are comparable across all three captures.

Reproduction was attempted on both available architectures and failed on both.
A bee run with Firefox playing YouTube produced 284 GetImage calls, peaking at
93 per second, almost all at the `cursbgra` site, with no association between
GetImage and MIT-SHM seconds. The GTX 1050 run produced 229, peaking at 60 per
second, all cursor-site, at a per-call cost that rounds to zero. Against the
reporter's 2579 client-site calls at 275 microseconds, neither box exercises
the path. Visible confirmation accompanied the 1050 numbers: dragging
mate-control-center with Firefox playing, and dragging Firefox itself with
YouTube playing, were both smooth.

The conclusion is not to implement the asynchronous readback. The case for it
rested on a single capture of a burst that cannot be reproduced on either an
AMD or an NVIDIA box, while the implementation requires a deferred
`RequestOutcome` variant plus per-client reply-order gating, X11 requiring that
a held reply hold back every subsequent reply from that client. That is the
mechanism whose mishandling aborted Plank and WasIstLos with
`xcb_xlib_threads_sequence_lost`. Zero demonstrated benefit against a known
sharp risk. The phase counters stay: they cost nothing and any future report
will size the question in its first log rather than after two round-trips.

One methodological note, since it recurred three times in this investigation.
Each hypothesis was generated from a counter and each counter was real, but the
mechanisms inferred from them were not. The claim that NVIDIA submits cost nine
times more was workload difference, the two runs differing 38799 against 6031
requests per second. The claim that MIT-SHM and GetImage were independent came
from computing the conditional backwards, the correct direction being 93 %
against a 39 % base rate. The claim that discrete NVIDIA forces a readback
fallback was refuted by its own hardware. Counters locate cost; only a
reproduction or an intervention establishes cause.

The one NVIDIA lead untouched by any of this remains
`submit_group_hist = [N,0,0,0,0,0]` with `submit_group_size_max_in_window = 1`
in every rollup of both the bee and the Ampere captures — roughly 50000 submit
group flushes across 208 seconds without a single group ever holding two
entries, and with `MaxSize` never the binding flush reason. That is
architectural rather than hardware-specific, reproducible on hardware the
project owns, and independent of any reporter.

## #97 i3 workspace-switch ghost — map-state asymmetry (branch `fix/damage-and-namepixmap-viewability`, 2026-07-30)

Issue #97: with i3 and fastcompmgr, switching workspace left the previous
workspace's window still painted — dimmed, undraggable — on the new one, and
killing the compositor removed it. Root-caused from a `just
yserver-i3-hw-trace` capture on bee, adjudicated against the xserver source.

The trace ruled out the obvious cause. Window `0x200053` is i3's frame,
genuinely override-redirect (i3 sets it in CreateWindow), with the terminal
`0x700006` reparented inside it. A workspace switch unmaps only the frame; the
inner client stays mapped and generates no UnmapNotify, which is correct X11.
yserver delivered UnmapNotify to fastcompmgr properly, with `event=root` and
`window=frame` — the SubstructureNotify form a compositor expects. Event
delivery was never the fault.

What did go wrong is that the still-mapped terminal kept drawing and we kept
reporting that drawing as damage against the unmapped frame: 29 of the 34
DamageNotify events during the period on workspace 2, at the frame's old
geometry. fastcompmgr also called NameWindowPixmap on the unmapped frame and
received a valid pixmap. So it re-composited a window that had left the
workspace, dimmed because unfocused, while input correctly ignored it.

Xorg states the invariant it was breaking as a debug assertion in
`composite/compwindow.c:240`: a window has off-screen backing if and only if
`pWin->viewable`. Two protocol-visible consequences follow, and both were
observable here — damage for a non-viewable window, and NameWindowPixmap
succeeding where `composite/compext.c:241` returns BadMatch.

The underlying defect is an asymmetry in map-state maintenance.
`map_window_with_promoted_descendants` propagated Viewable down a subtree, but
`unmap_window` only flipped the unmapped window's own state, so descendants
stayed Viewable after an ancestor unmapped. That is directly protocol-visible:
GetWindowAttributes on the inner terminal reported IsViewable where Xorg
reports IsUnviewable. Input had been compensating with its own ancestor walk —
the comment at `xi1_focus.rs:265` documents exactly that, which is why the
ghost window could not be dragged — while the damage path had no such
compensation. `unmap_window` now demotes still-mapped descendants to
Unviewable through the `demote_viewable_descendants` helper the reparent path
already used, damage accumulation returns early for a non-viewable leaf, and
NameWindowPixmap refuses a non-viewable window.

The render-damage test fixture began mapping its destination window as part of
this. It had asserted damage on an unmapped window, which Xorg would not
produce either: `checkPictureDamage` requires `RegionNotEmpty(pCompositeClip)`
(`miext/damage/damage.c:474`) and an unmapped window's clip is empty. The
fixture's premise contradicted Xorg rather than the tests being wrong about
their real subject.

Method note worth keeping: the trace's value was in what it exonerated. Seeing
correct UnmapNotify delivery is what moved suspicion off event fanout and onto
the backing/viewability invariant, and the xserver source then settled the
question in three greps. The new test was written red-first and failed on its
own precondition before reaching its assertion, which is what exposed the
map-state asymmetry rather than just the damage symptom.

HW-verified on bee: the #97 repro is fixed, and MATE systray applets, xfce
submenus and xfce windows are all unaffected.

## Phase B post-#95 pacing divergence A/B (2026-08-24)

Hardware validation after merging #95 showed a behavioral divergence in the
fullscreen direct-scanout path: the pre-#95 backend exposed only composed
scene page flips through `present_flip_in_flight`, while the post-#95
per-output implementation also exposes Phase-B direct and composed-unflip
transactions. Consequently, a successor that previously reached the backend
and selected the Copy/unflip transition is now parked in core until direct
retirement. The post-#95 #124 capture recorded 20,852 direct retirements and
only 56 composed unflips while the user observed in-game refresh-rate drops.

The investigation temporarily used a selector that hid direct/unflip
transactions from the scheduler without reverting #95's per-CRTC clocks,
epochs, topology, or exact completion timestamps. That runtime selector and its
A/B harness were removed before merge; direct and composed-unflip transactions
are always visible to Present pacing. The first valid hardware pair found
that `pre95` reduced parked flip-in-flight requests but was perceptibly lagged,
while the later-running `post95` case was mostly fluid. This refutes the simple
claim that restoring the old scheduler boundary fixes the regression, but the
ordering leaves CS2/shader warm-up as a confound: an earlier run of the same
post-#95 behavior had been perceptibly lagged despite nearly identical display
flip cadence. The harness therefore supports a counterbalanced
`post95-1 -> pre95 -> post95-2` sequence, distinct run labels, an automatic
three-minute gameplay interval, automatic recovery interval, and a recorded
subjective observation.

The counterbalanced hardware run `phaseb-aba-01` completed on 2026-08-25 with
all three cases using commit `8c7d6579` and the same release binary
(`sha256 ef516f37080d352ae9ba2b236f788ca68f371d3a0ae74ed3a14827cac8b17709`).
Phase B engaged in every case (21,217 / 18,195 / 27,660 direct retirements for
`post95-1` / `pre95` / `post95-2`), with no panic or fatal server error. The
subjective result improved with run order rather than with the selector:
`post95-1` was fluid in its first half but developed perceived-Hz lag near the
end as encounters involved more enemies; `pre95` was mostly fluid with only
rare perceived-Hz lag; `post95-2` was fluid throughout and was the best run.
Active loop-telemetry samples likewise do not give `pre95` an advantage:
average `page_flip/s` was 56.6 / 55.3 / 55.9, with 87.0% / 84.3% / 86.7% of
samples at or above 55. The A/B/A therefore rejects the post-#95 direct-flip
visibility change as the sufficient cause of the perceived regression. Game
load and run-order/warm-up remain stronger confounds; do not revert #95's
per-output scheduler visibility on this evidence.

Follow-up repeatability tooling is in
`tools/yserver-phase-b-post95-repeat-tty2.sh` plus
`tools/analyze-phase-b-post95-repeat.sh`. It locks both `post95` runs to the
same commit, binary SHA and duration; records automatic per-minute gameplay
markers and one-second NVIDIA load samples; and reports per-minute Present
stage counts plus KMS page-flip interval jitter (p50/p95/p99, long-interval
counts and maxima).

The follow-up post95 repeatability runs completed on 2026-08-25. None showed
the perceived-Hz lag, while Phase B remained engaged. Together with the A/B/A
result above, this closes the post-#95 scheduler-visibility hypothesis: the
per-output direct/unflip visibility introduced by #95 is not a demonstrated
regression and must not be reverted on this evidence. The diagnostic selector
and harness remain useful reproduction tools, but `post95` stays the production
behavior.

Production flips still use VBlank synchronization at this task boundary. Task 1
advertises `PresentCapabilityAsync` on devices that report async page-flip
support, and Task 2 adds async request building, same-frame Vsync fallback and
per-stream shape suspension. No production caller requests `PAGE_FLIP_ASYNC`
until Task 3 wires the Present request policy. The intended policy is limited
to eligible fullscreen direct Presents carrying an effective
`PresentOptionAsync` or `PresentOptionAsyncMayTear` request on a supporting DRM
device; synced Presents, ineligible windows and unsupported devices retain the
Vsync path.

## Damage-clipped repaint for non-composited desktops (branch `fix/noncomposited-damage-repaint`, 2026-09-01 → 2026-09-03)

yserver repainted the whole output every compose; Xorg and wlroots repaint
what changed. Measured on the target (z400 + RX 460, windowed mpv under MATE)
the compose alone was 13-28% GPU against labwc's 2.8% total. The campaign
follows the wlroots model, in the order the plan argues for (0 → 3 → 4 → 2 → 1):

- **Step 0** `region.rs` — banded `Region`, y-slice decomposition, 32-box cap
  that collapses to the bounding box. The cap is safe in ONE direction only
  (add/over-approximate), which is the invariant every later step is built on.
- **Step 3** `scanout_damage.rs` — per-BO `missing` state, transactional
  (staged on submit success, applied at retire), `painted ⊇ repaint` asserted.
- **Step 4** — `plan_repaint` + `cull_scene_to_region`: `loadOp=LOAD` and
  per-rect scissors inside the damage bbox, gated by copied route / empty draws /
  unloadable BO / a 0.6 area threshold (clipping is a net loss above ~60-70%
  damage) / opaque cover. 4.5 renders per damage rect when the bbox wastes
  ≥1.5×. Per-compose GPU time roughly halved on MATE; the reporter (#131,
  Polaris @4K) confirmed "mpv alone acceptable now" (90% clipped composes).
- **Step 2** `scene_diff.rs` — structural damage is a tick-time diff of the
  emitted participants (appeared / vanished / moved / resampled / restacked ⇒
  old ∪ new), replacing the ~42 hand-maintained whole-output damage sites.
  Zero Full frames in every phase of the phased workload on awesome, MATE, e16.
- **Step 1** (`a1da01bf`) — visibility computed in the walk the way
  `miComputeClips` does: root is a node, exact `place` rects per node, a capped
  `universe` that is only intersected/subtracted (collapse ⇒ superset ⇒
  under-cull, never a hole), pieces emitted per place rect, top-down
  computation reversed into painter's order. `Visibility::Off` reproduces the
  previous emitter bit-for-bit (proof of the reversal); a pixel oracle compares
  `On` against `Off`. Fixes the parent-bounding-shape bug (children were clipped
  to the parent's rect, never its shape). Presences come from placement so the
  diff does not see occlusion changes; hidden windows stay participants. The
  audit's reference renders from `Off`. Walk cost after fast paths: 213 µs on a
  72-node e16-like bench (was 578 with the naive region ops). A first
  whole-draw cull was reverted: it failed because a `covered` UNION collapsed to
  its bounding box past the cap and claimed everything under it — see
  `docs/superpowers/findings/2026-09-03-naive-occlusion-cull-postmortem.md`.
- **Stage C** (`92a7e0f1`) — projected content damage is clipped to the node's
  visible pieces, so a paint into the covered part of a window damages nothing.
  Each snapshot is classified per output; only damage that projected off *every*
  output still forces a compose (the xfce-submenu gap), and hidden damage is not
  acked — it is re-peeked and drains when the window is uncovered.

### Post-merge follow-ups (branch `fix/damage-repaint-followups`, 2026-09-04)

A codex review of the squash found four regressions, all confirmed and fixed
tests-first, and hardware testing then found a fifth:

- Hidden damage **busy-looped** the render thread (1650-1900 scene walks/s at 2
  composes/s with a window covered). Dormancy now has two reasons: no visible
  pieces stays dormant across paints, hidden damage re-arms on the next paint.
- A **batched restack** could miss damage (`A B C → C B A` leaves the pivot's
  rank unchanged while it flips against both neighbours).
- A **shape change past the 32-box region cap** compared equal by bounding box;
  presences now carry their exact place rects for the moved test.
- A **truncated submit** was not repaired next frame: an owed repaint now counts
  as wanting a compose and is consulted before the empty-damage skip.
- **Multi-output ack race** (`36e357af`, found by the damage audit + a scanout
  dump: 260 mismatches in one frame, 247 unhealed, a rubber-band selection left
  on screen). An output now carries and acks only damage it actually presented;
  off-output damage still forces a compose but never acks pixels it did not
  display. Correctness no longer depends on cross-output state that is a walk
  stale. **Still open:** damage straddling two outputs is presented by whichever
  output composes first — pre-existing on master, no repro yet.
- A **pre-walk predicate** skips the scene walk on wakes that cannot produce
  damage, asked per output: e16 phased workload 771 → 354 walks/s and
  `build_scene` CPU 357 → 98 ms/s, with composes 57 → 34/s at identical painted
  fractions (the ack-race fix removed forced composes that displayed nothing).
- Diagnostics behind `YSERVER_TICK_SKIP_LOG` (which the audit recipe now sets):
  `content-diag`, `ack-diag`, `dormant-diag`, `overlay-diag`.

Finding: `docs/superpowers/findings/2026-09-04-post-merge-followups.md`.

Instruments: `tools/damage-workload.sh` + `tools/damage-phases.py` +
`just yserver-{awesome,mate,e16}-hw-workload` (deterministic phased workload;
whole-session A/Bs are meaningless because content load dominates), telemetry
fields `damage_fraction` / `damage_region_fraction` / `structural_fraction` /
`overdraw` / `full_reason/s[...]` / `avg_build_scene_ns` /
`visibility_collapses/s[...]` / `hidden_participants/s`. Note the walk runs on
every wake (~11× per compose on MATE), so the walk's cost gate is ms/s, not µs
per call. Plan: `docs/superpowers/plans/2026-09-01-damage-derived-scene-repaint-plan.md`;
design: `docs/superpowers/specs/2026-09-01-damage-derived-scene-repaint-design.md`.

## Self-serve captures in a vng guest (2026-09-08)

yserver now runs unattended inside a virtme-ng guest on virtio-gpu Venus, so a
reproduction, a screenshot and an A/B against another commit no longer need
anyone at a physical machine.

Two Vulkan device-selection checks had to be relaxed first. Venus exposes
**every host GPU plus llvmpipe** as separate physical devices — measured on
silence: `Virtio-GPU Venus (AMD Radeon RX 6800 (RADV NAVI21))` DISCRETE,
`Virtio-GPU Venus (Intel(R) Graphics (RPL-S))` INTEGRATED and
`Virtio-GPU Venus (llvmpipe)` CPU — all `DRIVER_ID_MESA_VENUS`, all sharing one
driverUUID, all backed by the guest's single render node 226:128. Both
`validate_render_device_inventory` (startup inventory) and
`select_physical_device_candidate` (targeted selection) treated that as
`DuplicateRenderNodeIdentity` / `AmbiguousRenderDevice`. Both now key on
*(render node → set of driver UUIDs)*: one ICD multiplexing several devices onto
one node is ordinary, and generic scoring resolves it (it picks the discrete
GPU). A collision between **different** ICDs is still an error, because there
the render node no longer identifies which driver to open.

- `tools/vng-shot.sh` — boots the guest, runs a scenario against yserver on
  `:7`, presses the Ctrl+Alt+Enter (or Ctrl+Alt+F12) dump hotkey and collects
  everything into `target/vng/<name>/`. `--binary` points it at a build from
  another commit for an A/B; build that in a `git worktree` with its **own**
  `CARGO_TARGET_DIR`.
- `tools/qemu-monitor.py` — the keypress goes through the QEMU monitor's
  `sendkey` into the emulated PS/2 keyboard, so it travels the real evdev path
  rather than a test-only hook.
- `tools/ppm-regions.py` — connected same-colour region bounding boxes,
  histograms and single-pixel probes over both the P6 scanout dumps and the P7
  per-drawable storage dumps. Eyeballing a resized PNG has produced several
  wrong conclusions; measure instead.
- `tools/vng-scenarios/awesome-wezterm-tile.sh` — awesome with a configurable
  client border (`YS_BORDER_WIDTH`), two wezterms, floating → tiling, plus an
  optional forced unmap/remap round trip (`YS_REFRESH`).

Constraints worth knowing: QEMU's own `screendump` does not work under
`-display egl-headless` ("Error: no surface"), the guest's `/tmp` is a fresh
tmpfs rather than the host's (scripts and artifact dirs must live under the
repo, which is shared `--rw`), and the guest needs the `vulkan-virtio` ICD or it
picks RADV and fails amdgpu init. Runs take ~90s and have been bit-for-bit
reproducible across repeats.

First result: the open wezterm white band under awesome reproduced on the first
attempt, and the branch-vs-master A/B and the border-width sweep both ran
unattended.

### The wezterm white block under awesome — root cause (#133, 2026-09-08)

Reproduced unattended with `tools/vng-shot.sh` and root-caused to
`mirror_shape_to_host_state`, which materialized an **unset CLIP shape** into
the window's geometry rect at that instant.

The note in that function said "Clip/Input keep mirroring the default rect —
the scene's compose clip only consults Bounding". #133 step 5 retired that
premise: the walk now clips DESCENDANTS to the parent's clip shape, which is
what Xorg does (`SetWinSize` intersects `winSize` with the clip shape,
`dix/window.c:1735`). awesome resets its client frame's clip shape with
`ShapeMask(Clip, src=None)` while the frame is 820x583; we froze that rect, the
frame later became 608x734, and the client was clipped 168 rows short —
exposing the frame's uninitialised (white) storage. The fix is to treat an
unset Clip region like an unset Bounding one and mirror `None`, so the scene
tracks live geometry. Input still materializes the default rect: it feeds the
cursor hit-test, which wants a concrete region and does not clip descendants.

Measured, awesome + two wezterms, floating → tiling, 1280x800:

| server | bw=0 | bw=16 | bw=32 |
|---|---|---|---|
| branch before | white 640x200 @ (0,600) | 608x168 @ (16,616) | 576x136 @ (32,632) |
| branch after | none | none | none |
| Xorg (same guest) | no white pixel anywhere | | |

The block was **border-width independent** (present at bw=0), and the window
trees were byte-identical between master and branch, so nothing about the
border placement work was implicated. The damage audit pointed straight at it:
`mismatch pixel=0,600 candidate=0xffffffff reference=0xff000000` — the
`Visibility::Off` reference was correct, so the defect was in the visibility
walk's inputs, not in damage.

**A vng-guest-only artefact, NOT reproduced on hardware:** in the guest, a
`<client width>x17` strip immediately above one of the two clients — awesome's
titlebar area inside the frame — is left as uninitialised storage. It shows on
master and on the branch there, heals on a tag round trip, and Xorg paints it
(`222222`, the focused titlebar colour, so it is the focus-driven titlebar
redraw that goes missing). Measured only inside vng: a real-hardware dump on
silence (dual 2560x1440, awesome, two wezterms) has **zero `ffffff` regions on
either output** and both titlebars painted. Treat it as a guest artefact until
someone reproduces it on real hardware.

### Border-pixmap lifetime — one orphan rule for four release sites (#133, 2026-09-08)

Review of the branch found three border-pixmap lifetime holes that no visual or
xts test could reach. The root cause was structural: **four separate sites
decide whether a host pixmap may be freed** — `FreePixmap`,
`ChangeWindowAttributes` replacing an attribute, `DestroyWindow` tearing down a
subtree, and client disconnect — and each carried its own subset of the
reference checks. Every omission is either a use-after-free or a leak:

| site | window bg | window border | GC | owned by a pixmap |
|---|---|---|---|---|
| `FreePixmap` | yes | **no** | yes | no |
| CWA replace | yes | yes | **no** | yes |
| `DestroyWindow` | yes | **no** | **no** | yes |
| disconnect | **no** | **no** | **no** | n/a |

`ResourceTable::host_xid_still_referenced` is now the single rule — background,
border, GC, still-owned — and all four sites call it. New reference kinds go
there, not at a call site.

The three defects it closes:

- **Disconnect freed a tile another client was bordering with.** `A` creates a
  pixmap, `B` borders a window with it, `A` disconnects: the disconnect path
  checked nothing at all, so `B` was left sampling freed GPU storage. Note the
  *background* variant of this is **pre-existing on master** — that path is
  byte-identical there — so the unified gate fixes an older hole too.
- **A border tile retained past `FreePixmap` leaked when its window died.**
  `destroy_window_subtree` collected only background pixmaps from the doomed
  subtree, so the one reference keeping the tile alive vanished with the window
  and nothing was left to notice. The walk now collects borders as well, and
  deduplicates.
- **A tile used as both background and border was freed twice** by one CWA
  replacing both: `released.background` and `released.border` hand back the
  same handle. Inert on KMS (the store entry is gone by the second call) but a
  broken backend contract, and visible to a recording or host-X11 backend.

Each has a test that fails without its fix, and the disconnect one carries a
positive control so it cannot pass by never observing a free.

**A fourth, found by the same reviewer after the above landed.** The disconnect
paths destroy windows *directly* rather than through `destroy_window_subtree`
(`process_disconnect.rs`'s own loop, and `destroy_zombie_resources`), so they
never collected attribute pixmaps at all: a tile whose pixmap resource was
already gone — `FreePixmap` retained it *through* the window's border — had
nothing left to release it, because `remove_non_window_resources_owned_by` had
no resource to hand back. Both loops now snapshot
`collect_attribute_pixmap_host_xids` before each `destroy_window`, and both
release sites merge that with `removed.freed_pixmaps` into ONE deduplicated
candidate list behind the same gate — the merge matters, because a tile can be
in both halves and freeing it twice is the contract break fixed a paragraph
above. Tested for `retain` false and true, plus the cross-client zombie variant
through `destroy_zombie_resources`.

The pattern worth remembering: **three of these four were the same omission at a
different site.** The audit that finds them is "list every site that decides to
free, and diff their gates", not "read the site the bug was reported at".

## Handoff — `fix/redirect-backing-and-logical-depth` (2026-09-11)

Branched off master `7c01c69a`. Three code/test commits plus this note,
**unmerged; HW-smoked on silence under Plasma and Cinnamon** (see the HW smoke
section below).
Everything below was measured in the vng harness against X.Org 1.21.1.24
(Arch's `xorg-server 21.1.24`), never inferred from spec prose.

### What is on the branch

| commit | what |
|---|---|
| `cf7585f4` | `tools/depth32-bg-probe.c`, `tools/redirect-subtree-probe.c` + 3 vng scenarios |
| `786c4c20` | redirect-backing reconstruction: `PictOpOver` → raw copy |
| `b38302c0` | `GetImage` reply depth from the drawable, not the backing |

Re-run either probe with:

```
tools/vng-shot.sh --server xorg --dump none --name X --scenario tools/vng-scenarios/depth32-bg-composited.sh
tools/vng-shot.sh --name Y --dump none --scenario tools/vng-scenarios/depth32-bg-composited.sh
```

Both grade themselves and print a VERDICT line.

A correction to `cf7585f4`'s commit message, which overstates this: only
`depth32-bg-probe` reads raw image bytes. `redirect-subtree-probe` still uses
`XGetPixel`, which is sound there because it grades only the defined low 24
bits of a depth-24 frame pixmap — the bits `XGetPixel` would mask away carry no
contract anyway. The distinction matters if either probe is ever extended to
compare alpha.

`depth32-bg-probe` also runs
inside a live desktop session (`cc -O1 -o /tmp/p tools/depth32-bg-probe.c -lX11
-lXcomposite && /tmp/p --hold 15`) — it detects an existing compositor via
`_NET_WM_CM_Sn` rather than redirecting, takes no grabs, and cleans up after
itself.

### State at the tip

- `depth32-bg-probe`: 12/12 graded cells match Xorg. Reply depth root=24,
  depth-32 window=32.
- `redirect-subtree-probe`: 8/8. Proven RED on `cf7585f4` (three samples) and
  green at `786c4c20`.
- `cargo clippy --all-targets -- -D warnings` clean; `yserver` lib 1294 pass,
  `yserver-core` lib 1248 pass, `render_acceptance --ignored` 152 pass with the
  single pre-existing `window_storage_init_covers_the_whole_allocation`
  failure (documented at `render_acceptance.rs:13890`, fails identically on
  master — baseline re-measured, not assumed).
  **Superseded later the same day** — that failure was a real bug, it is
  fixed, and the suite is now 155/155. See "RESOLVED — the white content,
  end to end" at the end of this section.

### Three things that are REFUTED — do not revive them

1. **The depth-32 background alpha rule is master-only.** `miPaintWindow`'s
   `fill.pixel |= 0xff000000` ancestor-chain walk (`mi/miexpose.c:487-511`)
   arrived in commit `2de50de56` (2023-07-20), *after* the 21.1 branch point.
   It is absent from every 21.1 release, i.e. from the server every user runs.
   Background painting must NOT be made to follow it, and it must not be
   coupled to the border decision. `border_solid_pixel`
   (`backend.rs:4451`) already implements it, which means we diverge from
   distro Xorg on borders — a standing choice from #133 step 4, not a defect
   to "fix" by making backgrounds match.

2. **Xorg does not canonicalise the depth-24 pad byte, and neither may we.**
   `fbGetImage` masks only `if (pm != FB_ALLONES)`, and `AllPlanes` on a 32-bpp
   depth-24 drawable replicates to all-ones, so the mask step is skipped
   entirely and the byte passes through verbatim (measured: fg `0x00ff0000` →
   pad `00`, fg `0xffff0000` → pad `ff`). A change to clear it was written,
   broke 7 acceptance tests, and was reverted — **those tests were right**.
   The 8 pad bits are protocol-undefined; our `ff` where Xorg passes through
   `00` on the depth-24 root is informational and deliberately kept out of the
   probe's verdict.

3. **The "depth-32 child under a depth-24 frame loses its alpha" finding was a
   measurement artifact.** `XGetPixel` masks to the image's depth CLIENT-side,
   which stripped the pad byte on both servers equally. Reading raw image bytes
   instead, our stored words are byte-identical to Xorg's in all six background
   cases. There is no content-reconstruction problem; item 3 was a reply-header
   fix only. Both probes now read raw bytes — keep it that way.

### The invariant this established

> The X reply's depth and plane-mask semantics come from the requested
> drawable, never from the redirected backing or scanout storage.

Written up at `get_image` (`backend.rs:22258`) with both failure cases named.
`PaintTarget::x11_depth` already carried the logical depth for exactly this;
`get_image` was the one caller not using it. `resources::ROOT_DEPTH` is now the
single source for the root's depth, used by both the setup reply and GetImage.

### The Plasma white/black blocks are NOT a yserver bug

Measured on HW the same afternoon these commits were written, and this
supersedes every earlier plan in this section.

The blocks appear when mpv goes fullscreen and back under Plasma. They appear
**identically on stock Xorg** with the same KWin session and the same toggle.
What KWin is doing is suspending and resuming compositing, and both servers get
byte-for-byte the same request sequence for it:

| | yserver (`plasma.xtrace`) | Xorg (`plasma-xorg.xtrace`) |
|---|---|---|
| `RedirectSubwindows` Manual | 4 | 4 |
| `UnredirectSubwindows` Manual | 3 | 3 |
| `ReleaseOverlayWindow` | 3 | 3 |
| `GetOverlayWindow` | 8 | 8 |
| `NameWindowPixmap` | 47 | 45 |

Interleave is `Redirect → Unredirect → Release` three times over, then a final
`Redirect`, in that order on both. With compositing off, an ARGB window drawn
opaque is ordinary X11 behaviour, not a defect.

**Two plans that were live before this measurement are now dead as Plasma
fixes. Do not pick them up on this evidence:**

- the `scene.rs:6685` alpha/occlusion split. The analysis may describe a real
  latent defect and is kept on file, but it is not this symptom.
- "restore from the backing on unredirect, then Expose". Xorg receives the same
  global unredirect and produces the same visual result, so the premise that
  Xorg's restore rescues this case is wrong.

Also retracted: the Cinnamon/Plasma split (Muffin never unredirects; KWin does
three times) was read as evidence that *we* broke KWin's path. It only ever
showed that Muffin does not exercise that path.

### The one real divergence the traces did surface

Comparing CORE opcodes only — extension majors are numbered per server
(Composite is 144 for us, 142 on Xorg) and cannot be compared across traces:

| error | opcode | yserver | Xorg |
|---|---|---|---|
| BadPixmap | 54 `FreePixmap` | **0** | 16 |
| BadGC | 60 `FreeGC` | **0** | 16 |
| BadDrawable | 55 `CreateGC` | **0** | 16 |
| BadDrawable | 72 `PutImage` | **0** | 16 |
| BadValue | 53 `CreatePixmap` | **64** | 16 |
| BadAtom | 20 `GetProperty` | 128 | 68 |
| BadAtom | 17 `GetAtomName` | 66 | 16 |

Xorg emits a coherent set of 16 errors: KWin keeps using `NameWindowPixmap`
handles that unredirect has invalidated, and Xorg rejects them four different
ways. We emit **none** of those, i.e. we accept requests on drawables that
should be dead — the permissive direction, and exactly what would let a
compositor keep painting into a freed backing. It is NOT the cause of the
blocks (Xorg errors correctly and still shows them), but it is a real measured
divergence on the same teardown path. The 64-vs-16 `CreatePixmap` BadValue is a
second, separate lead.

### HW smoke — done, on silence, 2026-09-11

The binary that produced all three traces above reports
`yserver 1.5.0 (282f0b10e324)` in its startup line, i.e. it was built from this
branch with both fixes live. That is what makes the runs smoke evidence for the
branch rather than for master.

- **Cinnamon** — mpv fullscreen and back: correct throughout, nothing lost or
  discoloured. This is the path the `PictOpOver` → raw-copy change touches, and
  it is the desktop that redirects per-window and never tears compositing down,
  so it exercises the reconstruction walk without the KWin teardown confusing
  the result. No regression.
- **Plasma** — mpv fullscreen and back: white/black blocks, matched by stock
  Xorg on the same session, as above. Not attributable to the branch.

Both sessions ran under xtrace, and the Plasma yserver/Xorg pair was traced
identically, so the tracer is held constant across that comparison
(it is a known confound otherwise).

What this does NOT establish: it is smoke, not targeted verification. Neither
fix was confirmed to produce its intended effect *on hardware* — that evidence
is the vng A/B against Xorg 21.1.24, which is where both were measured. No
desktop other than Plasma and Cinnamon was exercised.

### LEAD — window content goes WHITE with compositing off, and Xorg does not

> **CONFIRMED AND FIXED** the same day. This subsection is kept as written
> because its reasoning held up; read it, then read "RESOLVED — the white
> content, end to end" at the end for what the measurements actually said.
> Two details below are wrong and are corrected there: the symptom's
> trigger is `_NET_WM_BYPASS_COMPOSITOR`, not compositing-off in general,
> and the storage bug's cause is not the alpha-channel write this text
> infers from `window_storage_init_covers_the_whole_allocation`.

Reported 2026-09-11 after the exoneration above, and **narrower than the
symptom that was exonerated**. With compositing off, the window CONTENT of
specific KDE apps (dolphin, systemsettings) turns white. Unlike the
full-output/dock blocks, this does **not** reproduce on Xorg.

This is not a revival of the refuted plan — it is a different symptom with the
Xorg differential the refuted one lacked. Read the distinction before acting:

| | exonerated | this lead |
|---|---|---|
| symptom | white/black blocks over output and dock | specific windows' content goes white |
| on Xorg | identical | does NOT happen |
| verdict | KWin suspend/resume, normal comp-off X11 | ours |

#### Why the unredirect path is back in scope

Xorg has no per-window storage: a window's pixels live in the screen pixmap, so
"unredirect" hands back content that was never anywhere else and nothing can be
lost. yserver keeps a per-window leaf, releases the redirect backing on
unredirect (`teardown_redirect_for_window`,
`process_disconnect.rs:543` — it releases the backing and restores scene
participation, and does **neither** a content restore nor an Expose), and falls
back to that leaf. For a window whose background is None, that leaf may never
have been painted by anything.

#### The evidence already on disk

- **37 windows are created with `background-pixmap=None`** in `plasma.xtrace`,
  and 37 in `plasma-xorg.xtrace` — the largest category by far, and the shape
  Qt/KDE apps use because they paint every pixel themselves.
- **`window_storage_init_covers_the_whole_allocation` has been failing all
  along** with exactly that shape, and its failure text is the symptom:

  ```
  no background attribute, depth 24: expected [0,0,0,255], got [255,255,255,255]
  no background attribute, depth 32: expected [0,0,0,0],   got [255,255,255,0]
  ```

  RGB reads `0xFF` — WHITE — while alpha is exactly the init colour's. Its doc
  comment (`render_acceptance.rs:13890`) already concluded "something writes
  the alpha channel and leaves RGB untouched". `fresh_pixmap_reads_back_zero`
  covers the same invariant for PIXMAPS and PASSES, so the gap is windows only.

This test has been reported as "pre-existing" in every run on this branch. It
is pre-existing, and it may well be the bug.

#### What is NOT yet established

The link between that white storage and the on-screen symptom is a
**hypothesis, not a measurement**. Specifically unverified: that the white
survives because the client's paint went to the redirect backing and the leaf
was never written; and whether Xorg's comp-off result differs because of
storage or because of Expose. Do not write a fix against this paragraph — get
the A/B first.

#### The next measurement

`tools/unredirect-restore-probe.c` + `tools/vng-scenarios/unredirect-restore.sh`
exist **UNTRACKED and uncommitted**, deliberately. The probe reproduces KWin's
cycle in the observed order (`UnredirectSubwindows` then
`ReleaseOverlayWindow`), and now includes a `background-pixmap=None` window
that is fully client-painted, so a white reading cannot be blamed on the client
having left pixels undrawn. It grades content-after-unredirect and
Expose-after-unredirect separately, passing if either route works, because a
server that restores content needs no Expose and vice versa.

Run it as an Xorg/yserver A/B:

```
tools/vng-shot.sh --server xorg --dump none --name ur-xorg \
    --scenario tools/vng-scenarios/unredirect-restore.sh
tools/vng-shot.sh --name ur-ys --dump scanout \
    --scenario tools/vng-scenarios/unredirect-restore.sh
```

It has never been run. Commit it only once it produces a real difference.

### RESOLVED — the white content, end to end (2026-09-11, evening)

The lead above was right that the leaf was the culprit and right to demand
an A/B before a fix. What the A/B turned out to be was better than the
planned probe: two controlled changes on the real desktop, each of which
moved the symptom.

**The chain, measured link by link:**

1. mpv going fullscreen sets `_NET_WM_BYPASS_COMPOSITOR` (its
   `--x11-bypass-compositor` default is `fs-only`). KWin honours it by
   suspending compositing screen-wide — which is the same global
   unredirect the trace comparison earlier in this section caught, and
   why the Plasma blocks and this symptom share one trigger while only
   one of them is ours.
2. That unredirect releases each redirect backing and falls back to a
   per-window leaf. `mpv --x11-bypass-compositor=no` suppresses the whole
   thing with compositing left up (focus glow intact), and **totem never
   triggers it at all** because it does not set the property. That is the
   negative control.
3. The leaf was WHITE because `background-None` windows were being
   initialised from a white PLACEHOLDER, not because of the alpha-channel
   write the test's doc comment inferred. Fixing that turned the symptom
   BLACK — the leaf's new init colour. That is the positive control, and
   it is what proves the on-screen pixels ARE the leaf: nothing about a
   missing Expose would track an init colour.
4. Restoring each leaf from the backing on unredirect fixed dolphin on HW.

**Fix 1 — the white placeholder.** `create_window` stores
`background_pixel: 0x00ff_ffff` as a placeholder when a request carries no
background attribute, records the truth in `background_none`, and
`window_resolved_background` honours it by returning `None`. The
CreateWindow path then defeated that with
`.or_else(|| local.map(|w| w.background_pixel))`. There is no input for
which that fallback can produce a correct `Some` — `window_resolved_background`
returns `None` only for a cycle, an absent window (where `local` is `None`
too), a ParentRelative chain that resolved to no background, or
`background_none` — so it is deleted rather than filtered. A
`!background_none` filter would have kept the bug for a ParentRelative
child of a background-None parent, which is worth knowing if anyone
re-derives this.

**Fix 2 — the unredirect restore.** Xorg needs no restore because
`compSetParentPixmap` (`composite/compalloc.c:649`) points the window back
at the SCREEN pixmap, which already holds what the compositor painted. The
copy is on the REDIRECT side there — `compNewPixmap` seeds the new backing
from the parent with `CopyArea(…, IncludeInferiors)` (`compalloc.c:556`).
The invariant both halves keep is that a window's pixels stay CONTINUOUS
with the screen across either transition, and yserver's private per-window
leaf breaks the unredirect half. `release_redirected_backing` now copies
B → leaf with `OP_SRC` before the backing can retire.

It must walk the SUBTREE, and the first attempt did not — that is the one
thing here that took a second HW round. A compositor redirects with
`RedirectSubwindows(root)`, so the windows that own a backing are the WM's
FRAMES; the client's window is reparented inside one, its pixels live in
the frame's backing at an offset, and its own leaf is stale. Restoring only
the frame's leaf brought decorations back and left dolphin's content black
— and it repainted in full on hover, i.e. the client could rebuild exactly
what the server had dropped. The restore now reuses
`plan_backing_inferiors` with src/dst swapped, which is literally the seed
plan read backwards.

Occluded regions come back holding the OCCLUDER's pixels, because B only
ever held the composited result. That matches Xorg, where an occluded
window's pixels are not stored anywhere either.

**Tests, both proven red first:**
`window_storage_init_covers_the_whole_allocation` (existing, was the
"pre-existing failure"), plus
`unredirect_restores_the_window_leaf_from_the_backing` and
`unredirect_restores_a_reparented_child_leaf_not_just_the_frame`. The last
one was checked for discrimination, not just greenness: narrowing the plan
back to W alone leaves the frame test green and fails the child test with
`[0,0,0,0]: 64`. Suite 155/155, libs 1294 + 1248, clippy `-D warnings` and
nightly fmt clean.

### OPEN — Plasma panel restores to its top half only (intermittent)

Seen once on HW after fix 2: dolphin correct, panel painted in its top half
only, and after a few fullscreen/windowed cycles it stayed fully drawn for
the rest of the session. Then it stopped reproducing — including on a fresh
session with the diagnostic built in, and at `warn`. Self-healing,
first-cycle, cosmetic.

A horizontal split at half height is what a copy clamped in Y looks like:
the restore can only hand back `min(B, leaf)`, so a short B leaves the
bottom without a source. The leading suspect is
`allocate_redirected_backing`'s idempotent early-return, which hands back
an existing backing WITHOUT comparing the requested size to it — Xorg
deliberately does the opposite (`compReallocPixmap` reallocates iff the
bordered extent changed, keeping the old pixmap "so bits can be
recovered"). That would also explain the self-healing. **Unverified.**

`restore_leaves_from_backing` carries a debug-level coverage log for
exactly this, flagging `SHORT-OF-LEAF`, so the next sighting is cheap to
diagnose:

```
RUST_LOG=warn,yserver::kms::render::backend=debug just <session-recipe> 2>&1 | tee /tmp/panel.log
grep restore_leaves_from_backing /tmp/panel.log
```

Read it as: `leaf_extent` taller than `b_extent` → B is stale, fix in
`allocate_redirected_backing`. Rect shorter than both → the planner clips,
fix in `push_inferior_rects`. No `SHORT-OF-LEAF` for the panel → the copy
covered the leaf and something after the restore repaints only part of it.
Whatever B genuinely cannot source is Xorg's Expose case, not a copy case.

Note the prior art at `backend.rs` (the compiz `--replace`
half-drawn-panel fix, 2026-06-11): same shape, opposite direction, fixed on
the seed side. Worth reading before designing this one.

**Not claimed:** that fix 2 fixed the panel. Dolphin is HW-confirmed; the
panel either got fixed or moved out of reach on its own.

### Next

1. The panel half-restore above, if it reappears — the diagnostic is
   already in place, so capture the log before touching anything.
2. The stale-drawable acceptance divergence in the table above (we accept
   requests on drawables unredirect should have killed; Xorg emits 16 each
   of BadPixmap / BadGC / BadDrawable and we emit none).
3. `feat/cow-structural` is unmerged and touches `release_redirected_backing`
   and `activate_redirect_backing_for`; the restore will need reconciling
   when that lands.
