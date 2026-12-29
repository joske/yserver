# SECURITY S2b: objects, the root and references across trust

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** an untrusted client can use its own and other untrusted clients' objects, a short list of requests on the root, and nothing of a trusted client.

**Architecture:** almost every handler already asks the layer, so the rules go into one function, `SecurityPolicy::resource`, that decides by the owner of the object and, for the root, by a table of requests. The existing `property` hook decides writes on the root. One new layer hook narrows event selections. Three GLX sites get a check that Xorg has inside its drawable lookup.

**Tech Stack:** Rust, `yserver-core`.

**Spec:** `docs/superpowers/specs/2026-12-20-security-extension-design.md`: amendment 5, rules 2 and 3, the "Selecting on trusted windows" item of rule 4, and the GLX part of "Existing bugs" 1. It also corrects S2a: the two screen saver requests succeed without effect. Amendment 16 moves to S2c: only its exceptions let an untrusted client reach a trusted window's properties.

**Approved** by the user on 2026-12-29, with the changes to the spec: the screen saver requests and root property writes succeed without effect, the root as a drawable for new objects, the pointer query on own ancestors (S2c), and the limits on trusted clients.

**Base:** `509f5a3e9` (S2a done); line numbers are to it. `PR/` = `crates/yserver-core/src/core_loop/process_request/`.

**Files:** 22 changed by S2a; this plan adds 9 and edits 9 of those again, so 31 of the 50 that divide the PR.

## Measured

Real programs ran as untrusted clients under a trusted marco with a draft of these rules enforced: GTK 3, GTK 4, xterm, SDL 3, SDL 2, Qt 6, Java (Swing), glxgears, mpv, Tk, LibreOffice (its GTK 3 and plain X11 interfaces), Firefox and Chromium, with a pointer and a keyboard acting on their windows. All work with the rules below plus S2c's exceptions (`access-control/s2/ask/result.md`, outside the repository). The root table is what they and the command-line tools asked for, plus the requests rule 3 names. What the runs changed:

- Every program creates its GC, and most a pixmap or colormap, naming the root as the drawable. Rule 3's text did not list those requests.
- SDL 2 exits on `BadAccess` from `ForceScreenSaver`, which Xorg allows an untrusted client (its SECURITY registers no screen saver callback).
- SDL 2 exits on `BadAccess` when it copies text: it stores it in `SDL_CUTBUFFER` on the root. Letting the write through would let an untrusted client replace what a trusted SDL 2 program copied, so it succeeds without effect.
- Qt hangs when it copies text unless its write of `_QT_GET_TIMESTAMP` on the root happens, since it waits for the `PropertyNotify`.
- Tk writes its `send` registry on the root and runs without it; others cannot find it.
- Java computes wrong frame insets until it can read the window manager's check window (S2c).
- LibreOffice with GTK 3 exits when the pointer is over its window: GTK walks down from the root with `XIQueryPointer`, through the window manager's frame. Rule 7 now lets a client query the pointer on its own ancestors (S2c).

## Global Constraints

- Nothing can create an untrusted client in production until S6; `make_untrusted` does in tests.
- With no untrusted client connected, replies, errors and events are byte-identical to `509f5a3e9`.
- A denial is `BadAccess` with the object's id as its value, as Xorg's lookup sets it. A denied request changes nothing and calls no backend, except where Xorg applies part of it first: `ChangeWindowAttributes`, and SYNC `ChangeAlarm` with a counter it may not read (`sync.c:860-909`), which reaches only an untrusted alarm.
- Default-deny: a root request absent from the table, a server-owned object not named below, and an object whose owner cannot be resolved are denied.
- A trusted client is refused only what Task 4 names.
- Not in this plan: ancestors, the window manager's check window, XSETTINGS and every filtered reply (S2c); delivery of events (S3); grabs, warps and focus (S4), so grabs on the root are denied here; pixels (S5b).
- No `YSERVER_*` variables. Signed commits (`-S`) ending with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`; no session URL.
- Reuse first: `NotifyFixture`, `make_untrusted`, the existing request builders; no new fixture.
- Test-size rule: one check per table row; tests at most 3x the task's production lines.
- Gate per task: `cargo +nightly fmt --all`; `cargo build --bin yserver`; `cargo clippy --all-targets -- -D warnings`; `cargo test -p yserver-core -p yserver-protocol`; `cargo test -p yserver --lib`; `tools/check-layout.sh`.

## Review Focus

- A program with several connections (browsers): objects of one untrusted connection used from another must work.
- A window manager framing an untrusted window: the application destroys, resizes and unmaps its own window inside the frame.
- An object that outlives its client (`RetainPermanent`), or whose ID was reused: the retained target's owner decides, not the ID's new one.
- A selection where some events are kept and some dropped: the kept ones work, and selecting zero still deselects.
- A request that mixes an event mask with other attributes on the root: Xorg's order of attributes and its partial application stay.

---

### Task 1: who may touch what

**Files:**
- Create: `crates/yserver-core/src/security/objects.rs`
- Modify: `crates/yserver-core/src/security.rs`
- Test: `crates/yserver-core/src/security/objects.rs`; create `PR/tests/security_objects.rs` (registered in `PR/tests/mod.rs`)

**Interfaces:**
- Consumes: `SecurityPolicy::is_untrusted`, `AccessContext::{target_owner, is_root, request}`.
- Produces: `pub(super) fn root_mode(request: RequestOpcodes) -> Option<AccessMode>`, the most a request may ask of the root; `pub(super) fn server_mode(kind: ResourceKind) -> Option<AccessMode>`, the same for an object of `SERVER_OWNER`.

`SecurityPolicy::resource`, for an untrusted client, in this order:

1. A creation check (`target.creation` is some): allow. The parent has its own check.
2. The root window: allowed when `root_mode` contains the mode.
3. Owner `SERVER_OWNER`: allowed when `server_mode` contains the mode.
4. Owner untrusted: allow.
5. A trusted client's window, `REMOVE`, and the request is `DestroyWindow`: allow. The window itself passed `DESTROY` before.
6. A trusted client's window, `RECEIVE` alone, and the request is one of Task 3's five: allow.
7. Anything else, an unresolved owner included: deny.

`SecurityPolicy::client`: an untrusted client may name itself and other untrusted clients. `resource` denies `XISetClientPointer` (137/44) on an object of any other client, so the error carries its id.

| Request on the root | Mode |
|---|---|
| `CreateWindow` 1, `ReparentWindow` 7 | `ADD` |
| `DestroyWindow` 4 | `REMOVE` |
| `ChangeWindowAttributes` 2 | `RECEIVE` |
| `GetWindowAttributes` 3, `GetGeometry` 14, `QueryPointer` 38, `TranslateCoordinates` 40, `CreatePixmap` 53, `CreateGC` 55, `CreateColormap` 78, `ListInstalledColormaps` 83, `QueryBestSize` 97 | `GET_ATTR` |
| `QueryTree` 15 | `LIST` |
| `GetProperty` 20 | `GET_PROP` |
| `ListProperties` 21 | `LIST_PROP` |
| RANDR `SelectInput` 4 | `RECEIVE` |
| RANDR 5, 6, 8, 25, 31, 32, 42 and XINERAMA 1-3, the reads that name a window | `GET_ATTR` |
| XFIXES `SelectSelectionInput` 2 | `GET_ATTR` |
| XI1 `SelectExtensionEvent` 6, XI2 `XISelectEvents` 46, SHAPE `SelectInput` 6 | `RECEIVE` |
| `XIQueryPointer` 40, `XIGetSelectedEvents` 60 (the caller's own masks), RENDER `QueryFilters` 29, SYNC `CreateFence` 14 | `GET_ATTR` |

| Server-owned object | Mode |
|---|---|
| `Colormap` (the default one is the only one) | `USE`, `READ`, `ADD`, `REMOVE` |
| `RandrOutput`, `RandrCrtc`, `RandrMode`, `RandrProvider` | `READ`, `GET_ATTR` |
| `SyncCounter` `SERVERTIME` | `READ` |
| `SyncCounter` `IDLETIME*`, and every other kind | none |

`server_mode` receives the kind only, so counters are decided beside it: `READ` only when the id is `SERVERTIME_COUNTER`.

| Decision | Check that pins it |
|---|---|
| The root table, exactly | `root_modes_match_the_table` |
| The server table, exactly | `server_objects_match_the_table` |
| Owner rule and its two exceptions, through handlers | `untrusted_objects` |
| Naming another client | `untrusted_objects` |
| `RetainPermanent` objects of an untrusted client stay usable by another; of a trusted one, not | `untrusted_objects` |

- [ ] **Step 1: Write the failing tests**
  - `root_modes_match_the_table` (`objects.rs`): for every core opcode and every visible extension's minors 0-61, `root_mode` equals a literal list of the rows above. Mutation: adding `SET_PROP` to `GetProperty`.
  - `server_objects_match_the_table` (`objects.rs`): every `ResourceKind`, and the four system counters by id.
  - `untrusted_objects` (`security_objects.rs`): rows of (request, target, expected): `GetProperty` and `ChangeProperty`, `GetImage`, `FreePixmap`, `ChangeGC`, `CopyArea` from a trusted pixmap, `MapWindow`, `ChangeSaveSet`, GLX `CreateContext` sharing a trusted context: on a trusted client's object, `BAD_ACCESS`, value the id, no backend call; on another untrusted client's, the same bytes as without the policy. On the root: `CreateGC`, `CreateWindow` and `GetProperty` work; `GetProperty` with delete, `GetImage`, `RotateProperties` and `DestroySubwindows` are `BAD_ACCESS`. `DestroyWindow` of its own window inside a trusted frame works, of the frame does not. `XISetClientPointer` for its own window works, for another client's, trusted or not, is `BAD_ACCESS`; SYNC `GetPriority` of another untrusted client works, of a trusted one is `BAD_ACCESS`. The same trusted requests from the trusted client equal a run without the policy.
- [ ] **Step 2:** `cargo test -p yserver-core --lib -- match_the_table untrusted_objects` — Expected: do not compile, then FAIL.
- [ ] **Step 3:** Implement. No handler changes: a site that does not ask is a finding, reported, not patched.
- [ ] **Step 4:** Same command, then the crate's suite — Expected: PASS, no existing test changed.
- [ ] **Step 5:** Gate, then commit: `feat(security): an untrusted client reaches only untrusted objects`.

### Task 2: requests that succeed without effect

**Files:**
- Modify: `crates/yserver-core/src/security.rs`, `crates/yserver-core/src/security/requests.rs`, `crates/yserver-core/src/security/objects.rs`
- Modify: `crates/yserver-core/src/core_loop/process_request.rs:445`, `PR/misc.rs:344` (`handle_grab_server`), `PR/props.rs:1222`, `:1591`
- Test: `PR/tests/security_objects.rs`, `PR/tests/access_client_server.rs`

Two groups, both answered through `denied_with_status`:

1. `SetScreenSaver` 107 and `ForceScreenSaver` 115 join `GrabServer` 36 in `Class::DeniedWithStatus`. None has a reply or an operand, so one check after `check_core_dispatch`, limited to these three opcodes, handles them, and the one S2a put in `handle_grab_server` goes away. Their values are not validated for an untrusted client.
2. `ChangeProperty` 18 and `DeleteProperty` 19 on the root: `root_mode` gives them `SET_PROP`, and `SecurityPolicy::property` denies an untrusted client's write of every root property but `_QT_GET_TIMESTAMP`, and nothing else, so only a root write can reach the silent answer. When `check_property` denies, the two handlers ask `denied_with_status` and return with nothing changed and no `PropertyNotify`. `fail_with_status` is true for both; their class stays `Own`. The property is decided after the request's own validation, as today. Reads are not touched here.

| Decision | Check that pins it |
|---|---|
| The three requests change nothing | `untrusted_requests_follow_the_table` |
| Root property writes | `root_property_writes` |

- [ ] **Step 1: Write the failing tests**
  - `root_modes_match_the_table`: the two rows for 18 and 19.
  - `untrusted_requests_follow_the_table`, two rows more: `ForceScreenSaver(Active)` and `SetScreenSaver`: no error, saver state and timeouts unchanged. The trusted client's change them.
  - `root_property_writes`: an untrusted `ChangeProperty` of `SDL_CUTBUFFER` over a trusted client's value, and its `DeleteProperty`: no error, value kept, no `PropertyNotify`. `_QT_GET_TIMESTAMP`: written, and the client that selected `PropertyChange` on the root gets the event. A bad type atom is still `BAD_ATOM`. A property of a trusted non-root window is still `BAD_ACCESS`, and one of its own window is written. Mutation: dropping the atom test.
- [ ] **Step 2:** `cargo test -p yserver-core --lib -- untrusted_requests root_property` — Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Same command, then the crate's suite — Expected: PASS.
- [ ] **Step 5:** Gate, then commit: `feat(security): screen saver and root property writes succeed without effect`.

### Task 3: event selections on windows that are not its own

**Files:**
- Modify: `crates/yserver-core/src/access.rs`, `crates/yserver-core/src/server.rs`, `crates/yserver-core/src/security.rs`, `crates/yserver-core/src/security/objects.rs`
- Modify: `PR/windows.rs:1395` (`handle_change_window_attributes`), `PR/xi/dispatch/events.rs:357`, `:612`, `PR/randr_ext/screen.rs:237`, `PR/shape_xfixes.rs:593`
- Test: `PR/tests/security_objects.rs`

**Interfaces:**
- Produces: `pub enum SelectionKind { Core, Xi1Class(u32), Xi2, Randr, Shape }`; `AccessPolicy::filter_selection(&self, ctx: &AccessContext<'_>, client: ClientId, window: ResourceId, kind: SelectionKind, mask: u64) -> Option<u64>`, default `Some(mask)`; `ServerState::filter_selection` with the same arguments and `Option<RequestOpcodes>`, folding the active policies, returning `Some(mask)` without work when none is active. `None` refuses the selection.

`Some` is the mask that is stored. An XI1 class and a SHAPE selection ask with mask 1, and 0 drops them. An untrusted client's own and other untrusted windows keep every bit. Any other window, one whose owner cannot be resolved included (`ShapeSelectInput` accepts a missing window), follows the table:

| Kind | On the root | On another trusted window |
|---|---|---|
| Core, with `SubstructureRedirect` or `ResizeRedirect` | refused | refused |
| Core | `PropertyChange`, `StructureNotify` | 0 |
| XI2 | `DeviceChanged` (1), `HierarchyChanged` (11), `RawMotion` (17) | 0 |
| XI1 class | `DevicePresence` (device field 256) | 0 |
| RANDR | all | 0 |
| SHAPE | 0 | 0 |

It runs after the request's own validation, `BadClass` included, and before the exclusive-selection check and storage. In `ChangeWindowAttributes` a refusal takes the path of a conflicting exclusive selection: attributes up to the event mask are applied, then `BadAccess`, as in Xorg (`dix/window.c`), by `truncate_at_event_mask`. With `SecurityPolicy` nothing is applied, because a request that also changes an attribute asks `SET_ATTR` and is denied before.

`XISelectEvents` filters all its device masks before it stores the first, and the `DeviceChanged` bootstrap reads the filtered masks. `SelectExtensionEvent` stores the presence class before it validates the others, as Xorg (`Xi/selectev.c:159`), and that stays: the presence class is filtered where it is stored (`:614`), its refusal reported after the `BadClass` loop, and the ordinary classes are filtered after that loop. A selection filtered to nothing is stored as a deselection: it creates no entry for the client on that window (`ensure_xi_input_client` is not called), and an entry the client already has stays, empty, as after an explicit empty mask today. Amendment 5 also put the requested bits into `AccessContext` for the `RECEIVE` checks; the filter receives them, so that half is dropped.

| Decision | Check that pins it |
|---|---|
| Each row of the table | `selections_are_filtered` |
| Dropped events take no exclusive class and show in no mask | `dropped_selection_leaves_no_trace` |

- [ ] **Step 1: Write the failing tests** in `security_objects.rs`:
  - `selections_are_filtered`: the five requests on the root and on a trusted window with every bit set: no error, and the stored masks are the table's; the two redirects, `BAD_ACCESS`, nothing selected; a background pixel with any event mask on the root, `BAD_ACCESS`, neither applied; an own window stores everything; an invalid XI2 bit is still `BAD_VALUE`; selecting 0 removes the entry; SHAPE on a missing window stores nothing. A trusted client stores everything. With a test policy that answers `None`: the background pixel is applied and the mask is not; the second device mask of `XISelectEvents` refused leaves the first unstored; a presence class beside a bad one is `BadClass`, stored for a trusted client and not for an untrusted one on a trusted window.
  - `dropped_selection_leaves_no_trace`: an untrusted client selects core `ButtonPress`, an XI1 class and an XI2 mask on a trusted window; the trusted client then selects it without `BAD_ACCESS`, reads the same `all_event_masks` as before, and a button press there reaches the same clients as without the untrusted selection; no XI entry of the untrusted client is left on it. In the other order, the trusted client holding `ButtonPress` first, the untrusted selection succeeds too.
- [ ] **Step 2:** `cargo test -p yserver-core --lib -- selection` — Expected: do not compile, then FAIL.
- [ ] **Step 3:** Implement. Mutation to try: filtering after `exclusive_event_mask_conflict`.
- [ ] **Step 4:** Same command, then the crate's suite — Expected: PASS.
- [ ] **Step 5:** Gate, then commit: `feat(security): filter an untrusted client's event selections`.

### Task 4: references across trust, and the GLX backing window

**Files:**
- Modify: `crates/yserver-core/src/security.rs`, `PR/present_ext.rs:1808`, `PR/shape_xfixes.rs:340`, `:1814`, `PR/glx.rs:700-800`, `:1192`, `:1326`
- Test: `PR/tests/security_objects.rs`

For a trusted client, `SecurityPolicy::resource` denies, when the object's owner is untrusted, only: `ADD` on a window in `CreateWindow` or `ReparentWindow`, `SET_ATTR` on a `Gc` or `Picture`, `WRITE` on a `SyncAlarm`, and any use of a `Gc` by `PolyText8` or `PolyText16`, whose font items store the font in the GC while the handler asks only `USE`. No application draws with another client's GC.

Requests that store something under a window id without checking that the window exists would let an untrusted client prepare a trusted client's future window: Present `SelectInput` its events, and SHAPE `Rectangles`, `Mask`, `Combine` and `Offset` and XFIXES `SetWindowShapeRegion` its shape (`CreateWindow` does not clear one). For an untrusted caller only, they answer `BadWindow` with that id, as Xorg (`present_request.c:239`, `shape.c:246`, `region.c:625`); SHAPE does it once, in the check its requests share. The other such requests already check the window, or store what nothing reads (`ChangeSaveSet`).

GLX, for an untrusted caller (`Admission::is_untrusted`) only:

- `CreateWindow` whose X window does not exist answers `BadWindow` with that id, after the id check, as Xorg (`vnd_dispatch_stubs.c:350`, then `glxcmds.c:1567`).
- A GLX window or pixmap can outlive its X drawable, whose id a trusted client may then take. The requests that resolve the backing drawable check it first, through one helper that resolves it as `drawable_attributes_for` does (a window, else a pixmap): `GetDrawableAttributes` (`GET_ATTR`) and `BindTexImageEXT` (`READ`). `MakeCurrent` and `SwapBuffers` never resolve it.

The accepted `VendorPrivate` codes and what they ask, as rule 1 requires; only the first changes:

| Code | Asks |
|---|---|
| `BindTexImageEXT` | `READ` on the GLX drawable, and on its backing |
| `ReleaseTexImageEXT` | the GLX drawable |
| `GetFBConfigsSGIX` | nothing: static |
| `CreateContextWithConfigSGIX` | the shared context, and the creation |
| `CreateGLXPixmapWithConfigSGIX` | the pixmap, and the creation |

Every request that stores a reference to one object inside another, and its rule. An untrusted caller is always stopped at a trusted operand by Task 1; the table is for a trusted caller and an untrusted object:

| Reference stored | Requests | Rule |
|---|---|---|
| Parent of a window | `CreateWindow`, `ReparentWindow` | denied |
| Tile, stipple, font, clip in a GC | `ChangeGC`, `CopyGC`, `SetClipRectangles`, `SetDashes`, `PolyText8`, `PolyText16`, XFIXES `SetGCClipRegion` | denied on an untrusted GC |
| Alpha map, clip, filter, transform in a Picture | `ChangePicture`, `SetPictureClipRectangles`, `SetPictureFilter`, `SetPictureTransform`, XFIXES `SetPictureClipRegion` | denied on an untrusted Picture |
| Background, border pixmap of a window | `ChangeWindowAttributes` | accepted; not shown there (S5b) |
| Counter of an alarm, whose value its owner reads | SYNC `ChangeAlarm` | denied on an untrusted alarm |
| Cursor, colormap of a window | `ChangeWindowAttributes`, `XIChangeCursor` | accepted |
| Drawable behind a Picture, Damage, GLX or Present object | `CreatePicture`, DAMAGE `Create`, GLX `Create*`, Present `Pixmap` | accepted: the trusted client names it |
| Storage name, redirection | Composite `NameWindowPixmap`, `Redirect*` | accepted: compositors |
| Save set | `ChangeSaveSet` | accepted: window managers |
| Copied content (cursor images, shape and clip regions, glyphs) | SHAPE, XFIXES, `CreateCursor`, RENDER glyphs | no reference stays |

| Decision | Check that pins it |
|---|---|
| The two denials, and one accepted row of each other kind | `trusted_into_untrusted` |
| The GLX backing window | `glx_backing_window` |
| Requests on a missing window | `missing_window` |

- [ ] **Step 1: Write the failing tests** in `security_objects.rs`:
  - `trusted_into_untrusted`: a trusted client's `CreateWindow` and `ReparentWindow` into an untrusted window, `ChangeGC`, `CopyGC`, `ChangePicture` `PolyText8` with a font item and `ChangeAlarm` with `IDLETIME` into an untrusted GC, Picture and alarm: `BAD_ACCESS`, nothing changed; `ChangeWindowAttributes` with its cursor, `ChangeSaveSet`, Composite `RedirectWindow` and `ConfigureWindow` on the untrusted window: as without the policy.
  - `missing_window`: an untrusted Present `SelectInput`, SHAPE `Rectangles` and XFIXES `SetWindowShapeRegion` on a missing window: `BAD_WINDOW`, nothing stored; a trusted client's as today.
  - `glx_backing_window`: an untrusted `CreateWindow` naming no window: `BAD_WINDOW`, and the GLX id stays free; the same from a trusted client works as today; `GetDrawableAttributes` of a GLX window whose X window was destroyed and its id taken by a trusted client's window, then by its pixmap: `BAD_ACCESS`; `BindTexImageEXT` the same, with no backend call.
- [ ] **Step 2:** `cargo test -p yserver-core --lib -- trusted_into glx_backing missing_window` — Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Same command, then the crate's suite — Expected: PASS.
- [ ] **Step 5:** Gate, then commit: `feat(security): references across trust and the GLX backing window`.

### Task 5: documents and the real programs

**Files:**
- Modify: `docs/superpowers/specs/2026-10-30-access-control-layer-design.md`, `docs/high-level-design.md`

- [ ] **Step 1:** `filter_selection` written into the layer spec and the HLD.
- [ ] **Step 2:** The programs of "Measured" again, with the pointer over their windows, against this branch with a throwaway patch that marks them untrusted by process name, never committed. Expected: all work; every denial in the log is one this plan names. S2c's exceptions are absent, so the ancestors' and check window's denials are expected (Java's insets with them), and LibreOffice, GTK 4 and Firefox exit only because of them, and pluma in some runs (measured three times each: with the ancestors allowed, GTK 3, GTK 4, pluma, Firefox and LibreOffice work with no denial); all are checked again at the end of S2c, before the PR.
- [ ] **Step 3:** The end-of-plan gate: the workspace's tests, the `--ignored` ones on lavapipe, `just man`, the FreeBSD clippy, and 12 runs of the crate's tests under CPU load. Expected: PASS.
- [ ] **Step 4:** Commit: `docs(access): selections can be filtered`.
