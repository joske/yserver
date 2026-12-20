# SECURITY extension

Status: draft, review round 2 applied. PR 6 of the access control series
(`2026-10-30-access-control-layer-design.md`, "The series"). Builds on PR 5
plan 3b (#422). Ships as three PRs, one per plan (6a, 6b, 6c).

## Why

The access control layer checks every site SECURITY and Xnamespace control, but
no policy is installed in production. A client can read other clients' windows,
observe global input and inject input. `ssh -X` asks the server for an untrusted
cookie so that a remote application cannot do that to the local desktop; today
yserver has no SECURITY extension, so it cannot issue one.

Xorg has SECURITY, but an untrusted client there sees only XC-MISC and
BIG-REQUESTS (`Xext/security.c:72-76`). Without RENDER, MIT-SHM, XInput, RANDR
and the rest, toolkits and browsers fail or degrade, and several distributions
ship `ForwardX11Trusted yes` to avoid it. Xorg hid extensions because its hooks
did not cover them. yserver's layer covers all of them, so it can give an
untrusted client the whole protocol and still keep it away from the trusted
desktop. Exposing everything means covering everything: no extension path is
exempted or refused for size.

Success: an untrusted client runs the target applications (see Testing) and
every row of the isolation catalog fails for it, on one machine, through
`xauth generate` and `ssh -X localhost`.

## Decisions (user, 2026-12-20)

- **All extensions visible, all paths covered.** An untrusted client sees every
  extension yserver advertises (23 today, `nested.rs` `EXTENSIONS`). SECURITY
  itself is the 24th and stays hidden from untrusted clients, as in Xorg.
  Every path, including live buffer exports and the nested `host_x11`
  backend, is isolated rather than refused.
- **Two trust levels, as Xorg.** Untrusted clients are restricted only on
  trusted objects; untrusted clients see each other, whichever cookie admitted
  them (`SecurityDoCheck`, `Xext/security.c:121-135`). Per-cookie isolation
  belongs to the Xnamespace PR.
- **Other clients' objects are invisible.** Stricter than Xorg: an untrusted
  client cannot read or see anything of a trusted client (attributes,
  properties, pixels, events, its windows in the tree). Exceptions: the root
  window as listed below and the XSETTINGS settings. Drag and drop with
  trusted clients rides on selections and waits for the selection-mediation
  spec.
- **Grabs follow focus.** An untrusted active keyboard grab holds only while
  the keyboard focus is in one of its windows; an active pointer grab only
  while the pointer is in one of its windows. `confine_to` is ignored for
  untrusted grabs (the grab is granted without confinement).
- **Mixed-trust subtrees are rescued.** A trusted window inside an untrusted
  window is never redirected by the untrusted client and survives the
  untrusted parent's destruction (reparented to the root).
- **Pixels are protected for untrusted readers only.** Trusted clients read
  their own objects unchanged; an untrusted reader never receives trusted
  pixels.
- **Two existing bugs are fixed here:** new-resource XID validation in every
  creation handler, and MIT-SHM `Attach` permissions. First in 6a, one commit
  each.
- **One PR per plan** (6a, 6b, 6c); credential issue last.
- **Documentation** includes how to get untrusted forwarding from `ssh`.

## Goals

- SECURITY 1.0 protocol, byte-compatible with Xorg 26.1: `QueryVersion`,
  `GenerateAuthorization`, `RevokeAuthorization`, `AuthorizationRevoked`,
  `BadAuthorization`, `BadAuthorizationProtocol`.
- Generated credentials with Xorg's timeout, reference count and revocation
  semantics, and a defined commit point against revocation during setup.
- One `SecurityPolicy` implementing `AccessPolicy`.
- An untrusted client cannot read or see a trusted client, observe input not
  routed to it, inject input into trusted clients, change server-wide or device
  state, or modify or kill trusted clients. Exceptions: selections (Non-goals)
  and the XSETTINGS settings.
- Trusted clients observe no byte change in what they do among themselves.
  Differences appear only where a trusted client meets an untrusted one, each
  listed here: SECURITY in `ListExtensions`; an untrusted window's unpainted
  content is the default fill (as Xorg's `forcedBG`, `security.c:749-751`);
  synthetic events from untrusted clients are not delivered to trusted
  recipients; a trusted child of an untrusted window is rescued.

## Non-goals

- Selection mediation. An untrusted client can read a selection owned by a
  trusted client (the trusted owner writes on the untrusted requestor's
  window) — the known leak. It cannot serve a selection to a trusted requestor
  (that needs `ChangeProperty` on the requestor's trusted window; Xorg's
  untrusted clients cannot either). Drag and drop with trusted clients does
  not work. Documented; waits for the selection-mediation spec.
- Isolation between untrusted clients (Xnamespace PR).
- The `group` attribute's semantics: accepted and ignored, as Xorg 26.1 with no
  group validator.
- XDM-AUTHORIZATION-1 generation.
- A switch to disable SECURITY: always present, no `YSERVER_*` variable, no
  CLI flag.
- Prompting, portals, a session broker.
- Save-set processing at disconnect for trusted clients. yserver records
  save-sets (`windows.rs:3688`) but never applies them; that is an existing
  gap outside this PR. The rescue below is its own rule.

## Reference model and provenance

Xorg 26.1.0 (`/data/Projects/xorg-26.1.0`) is the reference; line numbers are
to it. Xorg is MIT-licensed. XLibre's Xnamespace is mentioned only for scope.
Xorg builds SECURITY only with `-Dxcsecurity=true` (`meson_options.txt:94`);
the reference Xvfb used in tests must be built with it. The System Tray,
XSETTINGS, EWMH and ICCCM specifications define the messages rule 5 allows.

## Layer amendments

PR 6 changes the layer's interface in these places, and only these; each goes
into the layer spec and HLD with its plan:

1. **Per-policy activity.** `AccessPolicy::is_active(&self) -> bool`, default
   `true`. Checks, `check_server`, `check_extension_access` and
   `check_extension_dispatch` included, ask only active policies;
   `policies_installed()` means "an active policy exists". Lifecycle
   notifications reach every installed policy, active or not.
2. **Core dispatch hook.** `core_dispatch(ctx, client, opcode)`, run only for
   assigned core opcodes (1–119, 127) after exact-length validation
   (`process_request.rs:445`) and before value-mask validation (`:461`), so
   `BadRequest` and `BadLength` keep their precedence. Denial answers
   `BadAccess`, value 0. `extension_dispatch` is unchanged.
3. **Synthetic event metadata.** `send` and `receive` receive, for a
   `SendEvent` or `SendExtensionEvent`, the sender's client id and the decoded
   fields rule 5 needs: event type; for `ClientMessage` the window, message
   type atom, format and `data.l[0..=2]`; for `UnmapNotify` the event and window
   fields. `receive` of a synthetic event checks the sender before the
   recipient's trusted fast path.
4. **Event facts.** `PropertyNotify` descriptions carry the property atom;
   XI2 `DeviceChanged` carries its device id; XKB descriptions carry the XKB
   event subtype.
5. **Subscription mask.** A `RECEIVE` check made while registering a selection
   (core, XI1, XI2, XFIXES, SHAPE, RANDR, XKB, SYNC) carries the requested
   mask bits in `AccessContext`.
6. **Lookups on `AccessContext`.** `selection_owner(atom)` and
   `atom_by_name(&str)`, read-only.
7. **New sites.** QueryTree child entries; focus reply fields (core, XI1,
   XI2); `ListInstalledColormaps` entries; RECORD and XRes client-spec
   resolution for untrusted callers before range validation;
   `RevokeAuthorization` (`DESTROY` on the authorization).

## Activation

`SecurityPolicy` is installed at startup and active only while at least one
untrusted client is connected or retained (amendment 1). While inactive no
check calls it, so trusted-only sessions keep today's bytes and costs. It
becomes active at the first untrusted client's registration in the core,
before any of its requests, and inactive when the last untrusted client and
its retained resources are gone.

RECORD future-client admission (`record.rs:1058`) currently drops a gone
registrar once any policy is installed. It is decided by the registrar's
pinned trust instead, retained after its connection closes, so a trusted
two-connection RECORD session keeps recording when the policy activates.

## Trust

- A client is untrusted exactly when it was admitted by a generated credential
  whose trust level is untrusted. File and session cookies, host access,
  internal clients and generated trusted credentials are trusted.
  `SERVER_OWNER` and server-owned objects are trusted.
- Trust and the credential id are pinned at admission and carried with the
  client (`Admission::Cookie { source: CredentialSource::Generated { trust,
  .. }, .. }` or an equivalent immutable field). Trust and the credential id
  are kept for a retained client until `owner_gone`, for lookups and for
  revocation.
- The policy's first step on every check is the trusted-subject fast path,
  except for synthetic events (amendment 3).
- Owner of a target: `target.owner`, else `target.creation.owner`, else the
  live owner lookup. A target that resolves to no owner after the site's own
  lookup succeeded is denied (Xorg `security.c:772-782`); a target whose XID
  does not exist keeps the site's typed error (`dix/resource.c:1199`).

## Rules for an untrusted client

### 1. Request classification

Every request opcode (core and the 23 extensions, including handlers a backend
omits from discovery, since dispatch resolves opcodes independently,
`misc.rs:312`) is classified in one table in plan 6a:

| Class | Meaning | Check |
|---|---|---|
| **Own** | acts on objects the request names or on the caller; rules 2–7 decide at the sites | site checks |
| **Static read** | reads configuration that is the same for every client and does not move with user activity (visuals, keymaps, extension versions, RANDR resources and modes, font lists, atoms, `SYNC` `SERVERTIME`) | allowed |
| **Redacted** | allowed, but the reply's activity-derived fields are neutral (below) | site |
| **Denied** | anything else | `core_dispatch` (`BadAccess`, 0) or `extension_dispatch` (`BadRequest`, 0) |

Default-deny: an unclassified request is Denied. Requests whose outcome
depends on an operand or on focus (`Bell`, `WarpPointer`, `QueryKeymap`, XI1
`QueryDeviceState`, SYNC on a counter) are **Own**, never Denied, and their
rule is stated where they belong.

Denied, with the members the table must contain:

- **Server-wide state:** RANDR `SetScreenConfig`, `SetScreenSize`,
  `SetCrtcConfig`, `SetCrtcGamma`, `SetCrtcTransform`, `SetPanning`,
  `SetOutputPrimary`, output and provider property changes, `CreateMode`,
  `DestroyMode`, `AddOutputMode`, `DeleteOutputMode`,
  `SetProviderOutputSource`, `SetProviderOffloadSink`, `SetMonitor`,
  `DeleteMonitor`, `CreateLease`, `FreeLease`; DPMS mutators and DPMS
  `SelectInput`; MIT-SCREEN-SAVER `Suspend`, `SetAttributes`,
  `UnsetAttributes`, `SelectInput`; core `SetScreenSaver`, `ForceScreenSaver`;
  VidMode `SetGamma`, `SetGammaRamp`, `SwitchMode`, `SwitchToMode`,
  `LockModeSwitch`, `ModModeLine`, `AddModeLine`, `DeleteModeLine`,
  `SetViewPort`; `SetFontPath`; `ChangeHosts`, `ListHosts`,
  `SetAccessControl`; `KillClient` (all forms; `AllTemporary` frees trusted
  retained resources with no client check, `misc.rs:614`);
  `InstallColormap`, `UninstallColormap`; Composite `GetOverlayWindow`,
  `ReleaseOverlayWindow`; `GrabServer` (Xorg allows it; it freezes every
  trusted client).
- **Device state:** `ChangeKeyboardMapping`, `ChangePointerMapping`,
  `SetModifierMapping`, `ChangeKeyboardControl`, `ChangePointerControl`; XKB
  `LatchLockState`, `SetControls`, `SetMap`, `SetCompatMap`,
  `SetIndicatorMap`, `SetNamedIndicator`, `SetNames`, `SetGeometry`,
  `SetDeviceInfo`, `GetKbdByName` (it loads a global keymap); XI1
  `SetDeviceMode`, `SetDeviceValuators`, `ChangeDeviceControl`,
  `ChangeKeyboardDevice`, `ChangePointerDevice`, `ChangeFeedbackControl`,
  `ChangeDeviceKeyMapping`, `SetDeviceModifierMapping`,
  `SetDeviceButtonMapping`, device property changes; XI2 `XIChangeHierarchy`,
  `XISetClientPointer` naming another client.
- **Live input:** XKB `GetState`, `GetIndicatorState`, `GetNamedIndicator`
  (all three allowed while the keyboard focus is in one of the caller's
  windows, else denied); XFIXES `GetCursorImage`, `GetCursorImageAndName`,
  `SelectCursorInput`, `HideCursor`, `ShowCursor`, `CreatePointerBarrier`;
  XTEST `CompareCursor` (the operand cannot be judged at dispatch; untrusted
  clients have no use for it).
- **Injection:** XTEST `FakeInput` (core and XI) and `GrabControl`.
- **Credentials:** SECURITY (hidden and denied).
- **MIT-SHM SysV `Attach`.** A forwarded client reaches yserver through the
  local `ssh` process, whose credentials are the desktop user's, so permission
  checks cannot tell a remote client from a local one. Untrusted clients use
  `AttachFd` and `CreateSegment`.

Redacted:

- MIT-SCREEN-SAVER `QueryInfo`: state `Disabled`, `til_or_since` 0, idle 0
  (every field derives from the last input, `saver_dpms.rs:889-951`).
- DPMS `Info`: power level `On`; the enabled flag is configuration and stays.
- Core `GetMotionEvents` and XI1 `GetDeviceMotionEvents`: zero events, as a
  server without a motion buffer answers.

### 2. Objects

| Object | Untrusted client may |
|---|---|
| Its own or another untrusted client's | everything the site allows today |
| A trusted client's (any resource kind, its windows' properties, the client itself) | nothing, except the XSETTINGS settings (rule 7) |
| The root window | `GET_ATTR`, `LIST`, `LIST_PROP`, `GET_PROP`, `RECEIVE` per rules 3 and 4; `ADD` only for core `CreateWindow` and `ReparentWindow` (not GLX `CreateWindow`, `glx.rs:781`); `REMOVE` only for `DestroyWindow` of its own child, never `DestroySubwindows` |
| The default colormap | `USE`; `READ` of colours; `ADD` for `AllocColor`, `AllocNamedColor`, `AllocColorCells`, `AllocColorPlanes`; `REMOVE` for `FreeColors` and `WRITE` for `StoreColors`/`StoreNamedColor` only on cells it allocated (6a verifies the site's per-cell ownership, else denies); never install |
| Server-owned RANDR outputs, CRTCs, providers, modes | `READ`/`GET_ATTR` of configuration only |
| `SERVERTIME` counter | `READ` |
| `IDLETIME*` counters, the Composite overlay window, any non-root server-owned window or pixmap | nothing |
| A trusted window manager's frame around its own window | as any trusted window, plus `REMOVE` for `DestroyWindow` of its own child |

`REMOVE` on a parent is decided by the request (`ctx.request()`), so an
application can destroy its own window inside a trusted frame
(`windows.rs:2501`) while `DestroySubwindows(root)` stays denied
(`windows.rs:2558`). `UnmapWindow` and `ReparentWindow` check the window
itself, not its parent.

**Mixed-trust subtrees (rescue).** A trusted window whose parent chain
contains an untrusted window:

- is never subject to the untrusted client's `SubstructureRedirect` or
  `ResizeRedirect`: its map, configure and circulate requests proceed as if no
  redirect were selected, and no request event about it reaches the untrusted
  client;
- is never affected by untrusted `UnmapSubwindows`, `DestroySubwindows` or
  `CirculateWindow` on the parent: trusted children are skipped;
- survives destruction of the untrusted ancestor, by request or disconnect:
  before the ancestor is destroyed, each topmost trusted window in the
  subtree is reparented to the root at its current root position, keeping its
  map state, with the events reparenting generates for trusted recipients;
- gets its own backing storage, so its pixels never land in storage an
  untrusted client owns (Pixels).

### 3. Root

Allowed on the root, and nothing else: reading its attributes, geometry,
properties and tree (filtered, rule 7), creating top-level windows, selecting
`PropertyChange` and `StructureNotify` for the root itself, and the sends of
rule 5. Selecting `SubstructureRedirect`, `ResizeRedirect`, `ButtonPress` or
`SubstructureNotify` on the root is denied at registration using the mask
(amendment 5); the same for XI1 `SelectExtensionEvent` of exclusive classes and
XI2 selections on the root. Passive grabs on the root are denied by the grab
sites' `SET_ATTR` check on the grab window (`grabs.rs:1404`, `:2074`).

### 4. Events delivered to an untrusted client

An event reaches an untrusted client only when it is about the client's
objects or is input routed to it, and never carries trusted data.
`Device(_)` and `Global` subjects are denied except where this list allows
them by type:

- **Input:** core, XI1 and XI2 device events only through natural routing to
  its own windows or its own grab while the grab holds (rule 6). Raw events
  (XI2 `RawKeyPress` … `RawTouchEnd`) are denied by type whatever the subject,
  including the master raw-key grab leg's fallback (`key_fanout.rs:1481`) and
  RECORD device records.
- **XI2 `DeviceChanged`:** only when its device is a keyboard and the keyboard
  focus is in one of the client's windows, or a pointer and the pointer is in
  one of them (amendment 4). Enter, Leave and Focus events: only for its own
  windows.
- **XKB** (`Device(1)`): `NewKeyboardNotify`, `MapNotify`, `NamesNotify`,
  `CompatMapNotify` always; `StateNotify`, `ControlsNotify`,
  `IndicatorStateNotify`, `IndicatorMapNotify`, `BellNotify`,
  `ActionMessage`, `AccessXNotify`, `ExtensionDeviceNotify` only while the
  keyboard focus is in one of its windows.
- **Root:** `PropertyNotify` for root properties, the root's own
  `ConfigureNotify`, RANDR `ScreenChangeNotify` and `RRNotify`, and the
  XSETTINGS `MANAGER` announcement (rule 7). Nothing about the root's
  children.
- **SYNC:** `CounterNotify` for its own and `SERVERTIME` counters;
  `AlarmNotify` (`Global`) for its own alarms, which can only watch counters
  it may read (`IDLETIME*` alarms are denied at `CreateAlarm`/`ChangeAlarm`).
- **Exposure:** see rule 7.
- **Synthetic events:** rule 5.

### 5. Sending

Untrusted `SendEvent` and XI `SendExtensionEvent`, judged on the metadata of
amendment 3 at every delivery path, including yserver's internal rootless
window manager:

- To its own or another untrusted client's window: delivered to untrusted
  recipients only.
- To the root, core `SendEvent` only:
  - `ClientMessage`, format 32, message type in the EWMH/ICCCM list
    (`_NET_ACTIVE_WINDOW`, `_NET_WM_STATE`, `_NET_MOVERESIZE_WINDOW`,
    `_NET_WM_MOVERESIZE`, `_NET_CLOSE_WINDOW`, `_NET_REQUEST_FRAME_EXTENTS`,
    `_NET_WM_DESKTOP`, `WM_CHANGE_STATE`; plan 6b closes the list against the
    target applications), whose window field is one of the caller's windows;
  - `UnmapNotify` whose event field is the root and whose window field is one
    of the caller's windows (ICCCM withdraw).
- To the tray manager: `ClientMessage`, format 32, type
  `_NET_SYSTEM_TRAY_OPCODE`, opcode `data.l[1]` = 0 (`SYSTEM_TRAY_REQUEST_DOCK`),
  icon `data.l[2]` one of the caller's windows, and the destination the
  current owner of `_NET_SYSTEM_TRAY_S<screen>`. This is the only allowed send
  to a trusted window.
- Everything else: dropped (no delivery, `Success`).

Xorg's three-type exception never matches core `SendEvent` because the
synthetic bit is set first (`dix/events.c:5580`, layer spec `:303`); this rule
is yserver's.

### 6. Grabs and focus

The condition for each master device: keyboard — the focus is in one of the
caller's windows; pointer — the pointer is in one of its windows.

- **Active grabs** (core `GrabKeyboard`, `GrabPointer`, XI1 `GrabDevice`, XI2
  `XIGrabDevice`, and activation of its passive grabs): master devices only.
  Granted only while the condition holds for every device the grab affects; a
  synchronous mode (`FREEZE`) affects both masters of the pair, so both
  conditions must hold. The grab, its freeze and any hold are released when
  the condition stops holding for any affected device: the keyboard grab when
  focus moves out of its windows (including the window manager's
  `SetInputFocus`, `focus_pointer.rs:235`), the pointer grab before an event is
  routed to a point outside its windows. Release follows the normal ungrab
  path, with the same events an `UngrabPointer`/`UngrabKeyboard` would send.
- `confine_to` is ignored for untrusted grabs. `ChangeActivePointerGrab`
  checks the device like the other grab sites. `XIGrabDevice` requires a
  viewable grab window, as the core grab does.
- **Implicit pointer grabs** from a button press in the client's own window
  keep delivering until release, as for any client: a drag the user started
  in the application. Keys are not affected.
- **Passive grabs:** only on its own windows, on master devices; XI2
  `XIAllDevices` (0) and slave devices denied (layer spec `:856-860`).
- **Slave devices:** `GET_ATTR` and listing only.
- **Warp** (core `WarpPointer`, `XIWarpPointer`): only when the pointer is in
  one of its windows and the destination is too.
- **Bell** (core, XKB `Bell`, XI1 `DeviceBell`): only while the keyboard focus
  is in one of its windows.
- **`QueryKeymap`:** the layer's zeroed reply unless the keyboard focus is in
  one of its windows. **XI1 `QueryDeviceState`:** keyboard classes need the
  keyboard condition, pointer classes the pointer condition; otherwise the
  layer's `BadAccess`.
- **Focus setters:** core `SetInputFocus` only while the focus is in one of
  its windows and to one of its windows, else the layer's "focus unchanged,
  `Success`". XI1 `SetDeviceFocus` and `XISetFocus` under the same condition,
  else the layer's `BadAccess`. The special targets `None`, `PointerRoot` and
  `FollowKeyboard` are denied the same way.

### 7. Invisibility

An untrusted client may learn a trusted window's XID — the window manager
publishes them in root properties and its frame is the parent of the client's
window. Learning the number is accepted; every operation on it is denied.

- **QueryTree:** children owned by trusted clients are left out (amendment 7,
  "a denied list entry is left out"). The parent field is unchanged.
- **TranslateCoordinates and pointer queries:** the hit test skips windows the
  client may not see, so `child` is the topmost visible child, never a hidden
  one and never `None` because of one (`direct_child_at`,
  `windows.rs:3830-3832`). Core `QueryPointer` and `XIQueryPointer` keep their
  checks on the queried window first, so a trusted window still answers
  `BadAccess`; then, when the pointer is not in one of the caller's windows,
  the reply has `same_screen` true, child `None`, coordinates and mask zero —
  the layer's denied reply for core (`focus_pointer.rs:502`) and the same for
  XI2. Both use the filtered hit test.
- **Focus replies:** `GetInputFocus`, XI1 `GetDeviceFocus` and `XIGetFocus`
  are allowed; the focus field is filtered (amendment 7): a window the client
  may not see is reported as `PointerRoot`, and core and XI1 `revert_to` as
  `PointerRoot`. XI1 `FollowKeyboard` (3) is resolved to the keyboard's focus
  before filtering.
- **Errors before checks:** where a site validates state of a trusted object
  before its access check (`SetInputFocus` viewability, `NameWindowPixmap`
  redirection, `composite_damage.rs:275`), the access check runs first for an
  untrusted caller. Trusted order unchanged. Plan 6a lists every such site.
- **Client enumeration:** RECORD `CreateContext`/`RegisterClients`/
  `UnregisterClients` and XRes `QueryClientResources`/`QueryClientPixmapBytes`
  from an untrusted caller resolve a client spec naming a trusted client, or
  an XID inside a trusted client's range, exactly as an unused one
  (`record.rs:368`, `:830`, `misc.rs:109-161`).
- **`ListInstalledColormaps`:** trusted colormaps are left out.
- **Exposure:** for an untrusted client, the `GraphicsExpose`/`NoExpose`
  geometry of a copy and the regions of `Expose` events on its windows are
  computed as if windows it may not see did not exist, on both the source and
  the destination clip (`drawing.rs:1371`, `:1393`). Content under a hidden
  window comes from the window's own storage or the censor fill (Pixels).
- **XSETTINGS:** a window is the XSETTINGS window while it is the current owner
  of an `_XSETTINGS_S<n>` selection (`selection_owner`, amendment 6). On it the
  untrusted client may `GetProperty` of `_XSETTINGS_SETTINGS` (decided by atom
  before the property lookup, so an unrelated existing property and an absent
  one both answer `BadAccess`), select `PropertyChange` and `StructureNotify`
  (amendment 5), and receive `PropertyNotify` for that atom (amendment 4) and
  `DestroyNotify`. After the window stops owning the selection, the only thing
  still delivered is its final `DestroyNotify`, if the client had selected
  it. The root `MANAGER` `ClientMessage` is delivered when `data.l[1]` is an
  `_XSETTINGS_S<n>` atom and `data.l[2]` is that selection's current owner.
- **Reply-field inventory:** plan 6a lists every reply and event field that
  carries another client's window XID (core, XI, RANDR, Composite, XFIXES,
  Present, SHAPE) and marks each filtered or accepted as a number.

## Pixels

Protections apply only when the reader is untrusted. Two principles:

1. **Trusted pixels never enter storage an untrusted client can name or
   export.** An untrusted window takes nothing from a trusted window:
   background `None` and `ParentRelative` with a trusted ancestor,
   `CopyFromParent` border tiles from a trusted parent (`window.rs:97-105`,
   `:318`), `ParentRelative` tiles (`pixmap_props.rs:168`), backing seeding on
   allocation and reallocation (`portable/windows.rs:2056-2061`,
   `portable/redirect.rs:874`, `:982`), inferior overlay
   (`portable/redirect.rs:884`), and stale backend backgrounds after
   `ReparentWindow` (`windows.rs:854`) or paint inhibition
   (`windows.rs:265-275`) use the default fill instead. Trusted descendants of
   an untrusted window have their own storage (rule 2 rescue). Therefore an
   untrusted window's storage holds only untrusted pixels, and a live alias of
   it — Composite `NameWindowPixmap`, DRI3 `BufferFromPixmap`/
   `BuffersFromPixmap` of that pixmap, Present or GLX use as a shared buffer —
   exports nothing trusted.
2. **Reads from storage the untrusted client shares with trusted windows are
   censored.** An untrusted window that has no storage of its own (inside a
   trusted frame redirected by a trusted compositor, or unredirected on the
   screen) is read from shared storage. Every read by an untrusted client from
   such a window replaces the pixels of windows it may not see with the fill
   Xorg's censor uses (`xace.c:183-268`): core `GetImage`, `CopyArea`,
   `CopyPlane`, MIT-SHM `GetImage`, RENDER source and mask pictures, glyph
   and shape sources (`portable/render_ops.rs`, `portable/text.rs`), and
   Present/GLX readback. A live export of shared storage is not possible:
   `NameWindowPixmap` on such a window fails as for an unredirected window,
   and the alias rules above apply to anything an untrusted client exports.

Also:

- **MIT-SHM `GetImage`** from an untrusted client validates viewability and
  drawable bounds as Xorg `ProcShmGetImage` does (`BadMatch`), so it cannot
  read outside its drawable (`xshm.rs:766-845`). Trusted behaviour unchanged.
- The root and the Composite overlay are not readable at all (rule 2).
- **`host_x11`** implements both principles on the host connection:
  untrusted windows get an explicit default background on the host, and every
  untrusted read or copy whose source is a window (`GetImage`, `CopyArea`,
  `CopyPlane`, RENDER, `NameWindowPixmap`) is censored with yserver's
  knowledge of the window tree before the result reaches the client or a
  destination (for copies, through an intermediate pixmap that is censored
  first). Plan 6b designs the mechanism after measuring the host paths.

Plan 6b first measures each path on both backends, then implements the
protection where it leaks. One test per path: an untrusted client cannot read
a trusted client's pixels.

## Existing bugs fixed here (plan 6a)

1. **New-resource validation.** Every handler that creates a resource checks,
   for every client, that the XID is in the client's range and unused before
   the access check and before insertion, else `BadIDChoice` (Xorg
   `LEGAL_NEW_RESOURCE`). Confirmed missing in MIT-SHM `Attach`
   (`xshm.rs:164-188`); also MIT-SHM `AttachFd` and `CreateSegment`, DRI3,
   Composite, SYNC, RENDER, GLX, Present, DAMAGE `Subtract` parts
   (`composite_damage.rs:835`), XFIXES regions (`shape_xfixes.rs:795`) and the
   partial `xid_in_use` sites (`colormaps.rs:144`, `:207`,
   `gc_pixmap_cursor.rs:144`, `render.rs:1067`, `shape_xfixes.rs:2219`). 6a
   inventories every creation handler. For untrusted callers only, GLX
   `CreateWindow` also requires its backing window to exist, and the effective
   backing is authorized at every use (`glx.rs:769`, `:1182`); trusted callers
   keep today's behaviour.
2. **MIT-SHM `Attach` permissions.** As Xorg's `shm_access`
   (`Xext/shm.c:310-370`), for every client: `shmctl(IPC_STAT)` before
   `shmat`, the segment's permission bits checked against the peer's uid and
   gid, world bits when the peer has no credentials (TCP), `BadAccess` on
   refusal. Untrusted clients are additionally denied `Attach` (rule 1).

## Credentials and protocol

Follows `security.c:173-675`, `os/auth.c:283-301`, `os/mitauth.c:139-161`:

- **Validation order** (`security.c:418-493`): request length using each
  string's padded length and the value-mask popcount (`BadLength`); unknown
  mask bits (`BadValue`, value the mask); each attribute value (`BadValue`);
  event mask; then the protocol name. Only `MIT-MAGIC-COOKIE-1` is generated;
  otherwise `BadAuthorizationProtocol` with error value 0 (Xorg carries a
  stale `errorValue`; yserver reports 0, as for dispatch denials).
- **Attributes:** `timeout` default 60 s, `trust-level` default untrusted,
  `group` ignored, `event-mask` only `AuthorizationRevokedMask`; an event mask
  of 0 is valid. Timer arithmetic never overflows (`timeout` up to
  `u32::MAX` seconds).
- **`QueryVersion`:** answers 1.0 whatever the client sends, as Xorg.
- **Cookie:** 16 random bytes; supplied data ignored.
- **Authorization id:** an XID from a band of the server's own range reserved
  for it (`server.rs:31-77`, with its compile-time partition assertions),
  `ResourceKind::SecurityAuthorization`. `RevokeAuthorization` is a `DESTROY`
  site on it (amendment 7; untrusted denied by rule 1); unknown id →
  `BadAuthorization`, value the id. A client may revoke the credential that
  admitted it; it is then closed like the others.
- **Reference count and timer** (`security.c:975-987`): live clients and
  setup reservations hold a reference; a client that disconnects into
  retention releases its reference like a gone one, while its retained
  resources stay linked to the credential for revocation and expiry. The last
  release starts the timer with the full timeout; 0 never expires. Starting or
  stopping the timer wakes the core loop's poll.
- **Setup commit point:** the setup thread's cookie match for a generated
  credential and the reservation of a reference happen atomically under the
  auth state's lock; the reservation travels with the connection to the core.
  If the credential is revoked before the core registers the client,
  registration closes it, releasing its resource-id base and setup entry. A
  failed setup releases the reservation.
- **Revocation** (explicit or timeout, `security.c:186-218`): remove the
  cookie; send `AuthorizationRevoked` to each subscribed client with that
  client's own sequence number (subscribers are trusted, as only trusted
  clients reach `GenerateAuthorization`; the event passes `receive` with a
  `Global` subject); then close every live client admitted by it through the
  core's pending-operation cleanup (`disconnect_with_pending_cleanup`),
  honouring its close-down mode, and free the resources of retained clients
  admitted by it. A subscription ends with its subscriber's connection.
- **Reset:** generated credentials are discarded.
- **Generated cookies and the `-auth` file:** the server remembers, for its
  whole process lifetime, every cookie value it generated. A file reload, on
  reset included, never admits a remembered value as a file cookie; the filter
  runs inside the loaded result, so a file whose entries are all filtered does
  not become an empty-file open (`auth.rs:229-243`). A remembered value that is
  no longer valid (revoked, expired, discarded) is refused outright, before
  host-access fallback. Generated cookies match before file cookies and carry
  their generation, so a stale match cannot meet a newer generation's
  credential (`auth.rs:617-631`). The documented recipe writes the generated
  cookie to a separate file (`xauth -f FILE generate ...`).
- **Transports:** generated cookies authorize where file cookies do; the XDMCP
  TCP session-only rule is unchanged. A cookie that is not a remembered
  generated value may still reach host access for an allowed Unix peer; the
  expiry tests use a peer without that fallback.
- **Byte order:** the server-wide byte-swap decision applies; the reference
  comparison runs Xvfb configured to accept the same byte orders.

## Documentation (plan 6c)

- HLD: the SECURITY policy (activation, trust, classification, objects, events,
  grabs, invisibility, pixels, known limits) and the layer amendments; the
  "not yet enforced" warning is removed.
- `README.md` (around line 333), `tools/windows/README.txt:87-88`, the
  `yserver-xauth` message that says yserver lacks SECURITY
  (`yserver-xauth/src/main.rs:53-55`), and the man page (SECURITY section;
  `-auth` and host-access notes).
- Getting an untrusted client:
  - `ssh -X` with `ForwardX11Trusted no` (upstream OpenSSH default; Debian,
    Ubuntu and Fedora ship `yes`), per host in `~/.ssh/config` or
    `-o ForwardX11Trusted=no`. `ssh -Y` is always trusted.
  - `ssh` refuses new forwarded connections after `ForwardX11Timeout` (20 min)
    on its own side, independently of the server's credential, which stays
    while clients are connected.
  - Locally: `xauth -f FILE generate :N . untrusted`, then
    `XAUTHORITY=FILE app`. On Windows the bundled `yserver-xauth` does not
    implement `generate`; the recipe names a compatible `xauth`.
- What an untrusted client can and cannot do, with the selection and drag and
  drop limits stated as in Non-goals.

## Testing

### Isolation catalog

Rows run in-repo through `process_request` with an untrusted admission (6a,
6b) and with real tools in the 6c run against yserver and Xvfb 26.1 (built
with SECURITY). Expected outcomes follow the layer's denial table.

| Vector | Operations | Expected for untrusted |
|---|---|---|
| Pixels | `GetImage` root / trusted window / own window under a trusted one, `xwd -root`, `import`, SHM `GetImage` with out-of-bounds coordinates, `NameWindowPixmap` + DRI3 export of own window with a trusted child, RENDER mask and glyph source from a shared window, overlay window, `ParentRelative` under a trusted frame, each Pixels path on KMS and `host_x11` | `BadAccess`/`BadMatch` or censored pixels; never trusted pixels |
| Global input | XI2 raw on root and via own grab, root selections, RECORD device records, passive grab on root, XKB `GetState`/`GetNamedIndicator`, `ExtensionDeviceNotify`, `DeviceChanged` on own window while a trusted window has focus, `IDLETIME` alarms, XFIXES cursor, barrier, `GetMotionEvents`, saver `QueryInfo`, DPMS `Info`, grab kept after focus moves to a trusted window, `FREEZE` while the other master is elsewhere, `confine_to`, warp into a trusted window | denied, redacted, released or never delivered |
| Injection | XTEST `FakeInput` core and XI; `SendEvent` keys to a trusted window or to own window selected by a trusted client; root `ClientMessage` with a foreign type or naming a trusted window; `UnmapNotify` naming a trusted window; tray dock naming a trusted icon | `BadRequest`(0) / dropped |
| Others' data | `GetProperty`, `ListProperties`, `GetWindowAttributes`, `GetGeometry` on trusted windows; property writes; selecting events on them; XRes and RECORD on trusted clients; `ListInstalledColormaps` | `BadAccess`; omitted; same as unused |
| Others' existence | `QueryTree` root, `TranslateCoordinates`, `QueryPointer`/`XIQueryPointer` over a trusted window, focus queries with trusted focus and `FollowKeyboard`, `xwininfo -tree`, `xprop -id` from `_NET_CLIENT_LIST`, `GraphicsExpose` and `Expose` geometry under a trusted window | omitted / visible-only child / cleared / `PointerRoot` / `BadAccess` / no trusted shape |
| Destruction | `KillClient`, `DestroyWindow` and `DestroySubwindows` on root or trusted, `_NET_CLOSE_WINDOW` naming a trusted window; untrusted parent of a trusted child destroyed, disconnected, redirecting it | `BadAccess` / dropped / child rescued |
| Server and devices | every Denied member of rule 1 | denied |
| Credentials | SECURITY discovery and dispatch, `RevokeAuthorization` | hidden / denied |
| XSETTINGS | `_XSETTINGS_SETTINGS` read and tracking; `MANAGER` announcement; another property of that window; reads after the manager gives up the selection | works; works; `BadAccess`; `BadAccess` |
| Own windows | destroy own window inside a trusted frame; EWMH root messages naming own window; tray dock | works |
| Selections (known) | paste from trusted into untrusted; copy from untrusted into trusted; drag and drop | works; fails; fails |

### Functionality

Under an untrusted cookie, without X errors a trusted run does not show:
xterm, a GTK 3 and a GTK 4 application (theme from XSETTINGS), a Qt 6
application, Firefox, and locally `glxgears`. Compared with Xvfb 26.1, which
is expected to fail some.

### Protocol

Each attribute and error of `GenerateAuthorization` in Xorg's order,
`QueryVersion`, `RevokeAuthorization`, revoked event and its sequence, timer
start, stop and expiry, retained clients releasing their reference, revocation
closing live and freeing retained clients, self-revocation, the setup commit
point, reset discard, `-auth` reload (same generation and after reset) not
promoting a generated cookie, a revoked generated cookie not falling back to
host access. Byte comparison with Xvfb 26.1 with assigned ids, extension bases
and cookie bytes normalized.

### Trusted unchanged

The full suite passes unmodified; with the policy inactive no check runs;
a trusted RECORD future-clients session keeps recording across activation.
`ListExtensions` gains SECURITY.

Test-size rule applies: one check per table row, tests at most 3× production
per plan.

## Plans (one PR each)

- **6a — bugs, layer amendments, classification, objects, invisibility.** The
  two existing bugs (first, one commit each); amendments 1, 2, 5, 6, 7;
  `SecurityPolicy`, activation, pinned trust, RECORD registrar trust; the
  classification table; object and root rules with the mixed-trust rescue;
  invisibility (list, reply and order sites, client enumeration, XSETTINGS
  reads, inventory). Tests mark a client untrusted through a test-only
  admission; production cannot create one yet.
- **6b — input, events, sending, pixels.** Amendments 3 and 4; rules 4, 5, 6;
  exposure geometry; pixel measurement and both pixel principles on KMS and
  `host_x11`; the in-repo catalog.
- **6c — protocol and credentials.** SECURITY dispatch and discovery,
  generated credentials, commit point, timer, revocation, reload provenance,
  docs, and the real run (catalog and functionality) with `xauth generate` and
  `ssh -X localhost` on one machine, yserver headless plus one KMS run.

## Open questions

- Which toolkits break when the window manager's frame denies `GetGeometry`
  and `GetWindowAttributes` to its untrusted child; measured in 6c, answered
  by an exception for the caller's own ancestors only if one breaks.
- Whether GTK3's startup `XkbGetState` probe tolerates the denial when its
  window is not focused; measured in 6b, answered by a neutral reply if not.
