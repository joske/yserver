# SECURITY extension

Status: draft, review round 1 applied. PR 6 of the access control series
(`2026-10-30-access-control-layer-design.md`, "PR series"). Builds on PR 5
plan 3b (#422).

## Why

The access control layer checks every site SECURITY and Xnamespace control, but
no policy is installed in production. A client can read other clients' windows,
observe global input and inject input. `ssh -X` asks the server for an untrusted
cookie so that a remote application cannot do that to the local desktop; today
yserver has no SECURITY extension, so it cannot issue one.

Xorg has SECURITY, but an untrusted client there sees only XC-MISC and
BIG-REQUESTS (`Xext/security.c:72-75`). Without RENDER, MIT-SHM, XInput, RANDR
and the rest, toolkits and browsers fail or degrade, and several distributions
ship `ForwardX11Trusted yes` to avoid it. Xorg hid extensions because its hooks
did not cover them. yserver's layer covers all of them, so it can give an
untrusted client the whole protocol and still keep it away from the trusted
desktop.

Success: an untrusted client runs the target applications (see Testing) and
every row of the isolation catalog fails for it, on one machine, through
`xauth generate` and `ssh -X localhost`.

## Decisions (user, 2026-12-20)

- **All extensions visible.** An untrusted client sees every extension yserver
  advertises (23 today, `nested.rs` `EXTENSIONS`). SECURITY itself is the 24th
  and stays hidden from untrusted clients, as in Xorg.
- **Two trust levels, as Xorg.** Untrusted clients are restricted only on
  trusted objects; untrusted clients see each other, whichever cookie admitted
  them (`SecurityDoCheck`, `Xext/security.c:121-134`). Per-cookie isolation
  belongs to the Xnamespace PR.
- **Other clients' objects are invisible.** Stricter than Xorg: an untrusted
  client cannot read or see anything of a trusted client (attributes,
  properties, pixels, events, its windows in the tree). Exceptions: the root
  window as listed below and the XSETTINGS settings property. Drag and drop
  with trusted clients rides on selections and waits for the
  selection-mediation spec, where it can be limited to a real drag in progress.
- **Grabs follow focus.** An untrusted client may take an active keyboard grab
  only while the keyboard focus is already in one of its windows, and an
  active pointer grab only while the pointer is in one of its windows. Menus
  keep working; typing into a trusted window cannot be captured.
- **Pixels are protected for untrusted readers only.** Trusted clients see no
  change; an untrusted reader never receives trusted pixels.
- **Two existing bugs are fixed in this PR** (an exception to the rule that
  pre-existing bugs stay out): new-resource XID validation in every creation
  handler, and MIT-SHM `Attach` permissions. Both first in plan 6a, one
  commit each.
- **One PR, three plans** (6a, 6b, 6c); dispatch and credential issue last.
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
  state, or modify or kill trusted clients. Exceptions: selections (see
  Non-goals) and the XSETTINGS settings.
- Trusted clients observe no byte change, except that SECURITY appears in
  their extension list.

## Non-goals

- Selection mediation. What works and what does not, precisely: an untrusted
  client can read a selection owned by a trusted client (the trusted owner
  writes the data on the untrusted requestor's window) — the known leak. It
  cannot serve a selection to a trusted requestor, because that needs
  `ChangeProperty` on the requestor's trusted window; Xorg's untrusted clients
  cannot either. Drag and drop with trusted clients does not work. All of it
  waits for the selection-mediation spec and is documented.
- Isolation between untrusted clients (Xnamespace PR).
- The `group` attribute's semantics: accepted and ignored, as Xorg 26.1 with no
  group validator.
- XDM-AUTHORIZATION-1 generation.
- A switch to disable SECURITY: always present, no `YSERVER_*` variable, no
  CLI flag.
- Prompting, portals, a session broker.

## Reference model and provenance

Xorg 26.1.0 (`/data/Projects/xorg-26.1.0`) is the reference; line numbers are
to it. Xorg is MIT-licensed. XLibre's Xnamespace is mentioned only for scope.
Xorg builds SECURITY only with `-Dxcsecurity=true` (`meson_options.txt:94`);
the reference Xvfb used in tests must be built with it.

## Activation

`SecurityPolicy` is registered at startup and is **active only while at least
one untrusted client is connected or retained**. While inactive, the layer
behaves as with an empty policy list: no check calls, none of the
policy-only work (RECORD admission checks, scans, snapshots). Trusted-only
sessions therefore keep today's bytes and costs. The plan defines how
`policies_installed()` (or its replacement) reflects activation, and what a
request in flight sees at the transition: activation takes effect at the
first untrusted client's registration in the core, before any of its requests.

## Trust

- A client is untrusted exactly when it was admitted by a generated credential
  whose trust level is untrusted. File and session cookies, host access,
  internal clients and generated trusted credentials are trusted.
  `SERVER_OWNER` and server-owned objects are trusted.
- Trust and the credential id are pinned at admission and carried with the
  client: `Admission::Cookie { source: CredentialSource::Generated { trust },
  .. }` or an equivalent immutable field. A retained client keeps its trust
  for `owner_gone` lookups. Trust never changes while the client or its
  retained resources live.
- The policy's first step on every check is the trusted-subject fast path: a
  trusted actor is allowed before any owner lookup, so trusted error
  precedence cannot change.
- Owner of a target: `target.owner`, else `target.creation.owner`, else the
  live owner lookup. A target that resolves to no owner after the site's own
  lookup succeeded is denied (Xorg `security.c:772-782`); a target whose XID
  does not exist keeps the site's typed error, as Xorg's lookup fails before
  XACE (`dix/resource.c:1199`).

## Rules for an untrusted client

### 1. Request classification

Every request opcode (core and the 23 extensions, including handlers a backend
omits from discovery, since dispatch resolves opcodes independently,
`misc.rs:312`) is classified for untrusted clients in one table in plan 6a:

| Class | Meaning | Check |
|---|---|---|
| **Own** | acts on objects the request names, or only on the caller (`SetCloseDownMode`); the object rules (2) decide | site checks |
| **Static read** | reads server configuration that is the same for every client and does not change with user activity (visuals, keymaps, extension versions, RANDR resources and modes, font lists, atoms, `SYNC` `SERVERTIME`) | allowed |
| **Root** | an operation on the root window listed in rule 3 | site checks |
| **Denied** | anything else | denied at dispatch |

The table is default-deny: an unclassified request is Denied. Denied extension
requests answer `BadRequest` with value 0 (layer denial table). Core requests
cannot be denied by `extension_dispatch` (`process_request.rs:386` checks
majors from 128); PR 6 extends that dispatch site to core opcodes for an
active policy, answering the policy's `BadAccess`.

Denied by principle, with the review's concrete members that must appear in
the table:

- **Server-wide state:** RANDR mutators (`SetScreenConfig`, `SetScreenSize`,
  `SetCrtcConfig`, `SetCrtcGamma`, `SetCrtcTransform`, `SetPanning`,
  `SetOutputPrimary`, output and provider property changes, monitor
  create/delete, mode create/destroy), DPMS mutators, MIT-SCREEN-SAVER
  `Suspend` and `SetAttributes`/`UnsetAttributes`, core `SetScreenSaver`,
  `ForceScreenSaver`, VidMode `SetGamma`, `SetGammaRamp`, `SwitchMode`,
  `SwitchToMode`, `LockModeSwitch`, `SetFontPath`, `ChangeHosts`,
  `SetAccessControl`, `KillClient` (all forms; `AllTemporary` frees trusted retained
  resources with no client check, `misc.rs:614`), `InstallColormap`,
  `UninstallColormap`, Composite `GetOverlayWindow`.
- **Device state:** `ChangeKeyboardMapping`, `ChangePointerMapping`,
  `SetModifierMapping`, `ChangeKeyboardControl`, `ChangePointerControl`,
  `Bell` on a trusted focus, XKB `LatchLockState`, `SetControls`, `SetMap`,
  `SetCompatMap`, `SetIndicatorMap`, `SetNamedIndicator`, `SetNames`,
  `SetGeometry`, `SetDeviceInfo`, `SetDebuggingFlags`, XI1 `SetDeviceMode`,
  `SetDeviceValuators`, `ChangeDeviceControl`, `ChangeKeyboardDevice`,
  `ChangePointerDevice`, `ChangeFeedbackControl`, device property changes, XI2
  `XIChangeHierarchy`, `XISetClientPointer` for another client, `XIWarpPointer`
  and core `WarpPointer` unless the pointer is in one of the caller's windows.
- **Live input and timing:** XKB `GetState` (live modifiers), XKB
  `GetIndicatorState`, `QueryKeymap` and XI1 `QueryDeviceState` (allowed while
  the keyboard focus is in one of the caller's windows, else the layer's
  zeroed-reply denial), SYNC `QueryCounter`, `Await`, `CreateAlarm` and
  `ChangeAlarm` on the `IDLETIME` counters, MIT-SCREEN-SAVER `QueryInfo`'s idle
  field, XFIXES `GetCursorImage`, `GetCursorImageAndName`,
  `SelectCursorInput`, `HideCursor`, `ShowCursor`, XTEST `CompareCursor` with
  `CurrentCursor`, XFIXES `CreatePointerBarrier` (it confines and reports the
  global pointer whatever its device list).
- **Injection:** XTEST `FakeInput` (core and XI) and `GrabControl`.
- **Credentials:** SECURITY (hidden and denied).
- **MIT-SHM SysV `Attach`.** A forwarded client reaches yserver through the
  local `ssh` process, whose credentials are the desktop user's, so permission
  checks cannot tell a remote client from a local one. Untrusted clients use
  `AttachFd` and `CreateSegment`.

### 2. Objects

| Object | Untrusted client may |
|---|---|
| Its own or another untrusted client's | everything the site allows today |
| A trusted client's (any resource kind, its windows' properties, the client itself) | nothing, except the XSETTINGS settings (Invisibility) |
| The root window | `GET_ATTR`, `LIST`, `LIST_PROP`, `GET_PROP`, `RECEIVE` limited by rule 4; `ADD` (create its top-level windows); `REMOVE` only for `DestroyWindow`, `UnmapWindow`, `ReparentWindow` of its own child, never `DestroySubwindows` |
| The default colormap and visuals | `USE`, `READ` of colours, `ALLOC` in it as today; not install/uninstall |
| Server-owned RANDR outputs, CRTCs, providers, modes | `READ`/`GET_ATTR` of configuration only |
| `SERVERTIME` counter | `READ` |
| `IDLETIME*` counters, the Composite overlay window, any non-root server-owned window or pixmap (e.g. the rootless WM check window) | nothing |
| A trusted window manager's frame around its own window | as any trusted window, except `REMOVE` for the cases listed for the root |

`REMOVE` on a parent is decided by the request (`ctx.request()`): the child
being destroyed, unmapped or reparented is checked as the caller's own by its
own site. This lets an application destroy its own window inside a trusted
frame (`windows.rs:2501`) while `DestroySubwindows(root)` stays denied
(`windows.rs:2558`).

Mixed-trust subtrees: a trusted client may place a window inside an untrusted
client's window; destroying the untrusted parent destroys it, as X requires.
The trusted client chose that placement; documented, not prevented.

### 3. Root

Allowed on the root, and nothing else: reading its attributes, geometry,
properties and tree (filtered, Invisibility), creating top-level windows,
selecting `PropertyChange` and `StructureNotify` for the root itself, and
`SendEvent` of the messages in rule 5. Selecting `SubstructureRedirect`,
`ResizeRedirect`, `ButtonPress` or `SubstructureNotify` on the root is denied
at registration (the exclusive masks would let it suppress a trusted window
manager, layer spec `:652`). Same for XI1 `SelectExtensionEvent` of exclusive
classes and XI2 selections on the root.

### 4. Events delivered to an untrusted client

An event reaches an untrusted client only when it is about the client's
objects or is input routed to it, and never carries trusted data:

- **Input:** core, XI1 and XI2 device events only through natural routing to
  its own windows (focus in its window for keys; pointer in its window or its
  own active grab under the focus rule for pointer events). Raw events (XI2
  `RawKeyPress` … `RawTouchEnd`) are denied by type whatever the subject,
  including the master raw-key grab leg's grab-window fallback
  (`key_fanout.rs:1481`). `Device(_)` and `Global` subjects are denied (RECORD
  device records, device-subject XI events).
- **XKB:** configuration notifications (`NewKeyboardNotify`, `MapNotify`,
  `NamesNotify`, `CompatMapNotify`, `ControlsNotify` for static controls) are
  allowed; live-state ones (`StateNotify`, `IndicatorStateNotify`,
  `BellNotify`, `ActionMessage`, `AccessXNotify`) only while the keyboard
  focus is in one of its windows.
- **Root:** `PropertyNotify` for root properties, the root's own
  `ConfigureNotify` (screen size), RANDR `ScreenChangeNotify` and
  `RRNotify`. Nothing about the root's children.
- **SYNC:** `CounterNotify` and `AlarmNotify` for its own and `SERVERTIME`
  objects.
- **XI2 `DeviceChanged`, Enter/Leave, Focus:** only for its own windows; their
  root coordinates are legitimate because the pointer is in its window.
- **Synthetic events:** see rule 5.

### 5. Sending

Untrusted `SendEvent`, XI `SendExtensionEvent`:

- To its own or untrusted windows: delivered only to untrusted recipients;
  trusted clients selecting on that window (a window manager selecting on its
  client) do not receive it.
- To the root: only `ClientMessage` of the EWMH and ICCCM root messages whose
  window field names one of the caller's windows (`_NET_ACTIVE_WINDOW`,
  `_NET_WM_STATE`, `_NET_MOVERESIZE_WINDOW`, `_NET_WM_MOVERESIZE`,
  `_NET_CLOSE_WINDOW`, `_NET_REQUEST_FRAME_EXTENTS`, `WM_CHANGE_STATE`, the
  rest listed in plan 6a), and synthetic `UnmapNotify` for its own window
  (ICCCM withdraw). `_NET_CLOSE_WINDOW` naming a trusted window is dropped.
  The tray dock request (`_NET_SYSTEM_TRAY_OPCODE`) goes to the tray manager's
  window, a trusted window, and is the one allowed send to a trusted window,
  only naming its own window.
- Everything else: dropped (the send site's denial: no delivery, `Success`).

The send hook today sees only the window and event types
(`access.rs` `EventBatch`). PR 6 adds the event's window field for core
`ClientMessage` and `UnmapNotify` to what the send site passes. Xorg's own
three-type exception never matches core `SendEvent` because the synthetic bit
is set first (`dix/events.c:5580`, layer spec `:303`); this rule is yserver's.

### 6. Grabs and focus

- Active grabs (core `GrabKeyboard`, `GrabPointer`, XI1 `GrabDevice`, XI2
  `XIGrabDevice`, `ChangeActivePointerGrab`): allowed on master devices only,
  under the focus rule; otherwise the site's denial. `FREEZE` and `FORCE` follow the same condition.
- Passive grabs: only on its own windows (root `GRAB` is not allowed), on
  master devices; XI2 `XIAllDevices` (0) and slave devices denied (layer spec
  `:856-860` leaves this rule to PR 6).
- Slave devices: `GET_ATTR` and listing only.
- `SetInputFocus`, `XISetFocus`, `SetDeviceFocus`: allowed only while the focus
  is already in one of its windows and to one of its windows; else the layer's
  "focus unchanged, `Success`".
- `GrabServer`: denied (classification: server-wide state). Xorg allows it;
  it freezes every trusted client.

### 7. Invisibility

An untrusted client may learn a trusted window's XID — the window manager
publishes them in root properties and its frame is the parent of the client's
window. Learning the number is accepted; every operation on it is denied.

- **QueryTree:** children owned by trusted clients are left out (new per-child
  site, `GET_ATTR`, "a denied list entry is left out"). The parent field is
  unchanged.
- **TranslateCoordinates and pointer queries:** the hit test skips windows the
  client may not see, so `child` is the topmost visible child, never a hidden
  one and never `None` because of one (`windows.rs:3820`). Core `QueryPointer`
  and `XIQueryPointer`: when the pointer is not in one of the caller's
  windows, the reply has `same_screen` true, child `None`, coordinates and
  mask zero — the layer's existing denied reply for core (`focus_pointer.rs:502`)
  and a new equivalent reply for XI2 instead of `BadAccess`.
- **Focus queries:** `GetInputFocus`, XI1 `GetDeviceFocus`, `XIGetFocus`:
  when the focus is not one of the caller's windows, focus `PointerRoot`,
  revert-to `PointerRoot`, time `CurrentTime`.
- **Errors before checks:** where a site validates state of a trusted object
  before its access check (`SetInputFocus` viewability, `NameWindowPixmap`
  redirection, `composite_damage.rs:275`), the access check runs first for an
  untrusted caller. Trusted order unchanged. Plan 6a lists every such site.
- **GraphicsExpose:** for an untrusted source window, regions covered by
  windows it may not see are copied from its own storage and reported as
  available, so no `GraphicsExpose`/`NoExpose` geometry reveals them
  (`drawing.rs:1348`).
- **XSETTINGS:** the policy needs to know the manager. `AccessContext` gains a
  read-only selection-owner lookup. A window is the XSETTINGS window while it
  owns an `_XSETTINGS_S<n>` selection, and until its own `DestroyNotify` has
  been delivered (disconnect clears the selection first,
  `process_disconnect.rs:174`; the manager identity is kept through
  teardown). On it the untrusted client may: `GetProperty` of
  `_XSETTINGS_SETTINGS` (decided by atom before the property lookup, so an
  unrelated existing property and an absent one both answer the same
  `BadAccess`), select `PropertyChange` and `StructureNotify` (the
  subscription check sees the mask bits), and receive `PropertyNotify` for
  that atom and `DestroyNotify`.
- **Reply-field inventory:** plan 6a lists every reply and event field that
  carries another client's window XID (core, XI, RANDR, Composite, XFIXES,
  Present, SHAPE) and marks each filtered or accepted as a number.

## Pixels

Protections apply only when the reader is untrusted; trusted readers get
today's bytes.

- **No inheritance across trust:** an untrusted window never takes pixels from
  a trusted window: background `None` and `ParentRelative` with a trusted
  ancestor, `CopyFromParent` border tiles from a trusted parent, and backing
  seeding from a trusted parent (`pixmap_props.rs:168`, `window.rs:318`) are
  replaced with the default fill for that window. Xorg's `forcedBG`
  (`security.c:749-751`) is the background half of this.
- **Reads:** core `GetImage`, `CopyArea`, `CopyPlane`, MIT-SHM `GetImage`,
  RENDER composites and Composite pixmaps sourced from a window, Present and
  DRI3/GLX readback, by an untrusted client from a window it may read: pixels
  belonging to windows it may not see — overlapping siblings, trusted
  inferiors, a shared redirected backing (`draw.rs:2635`, `inferiors.rs:194`) —
  are replaced with the fill Xorg's censor uses (`xace.c:183-268`). The root
  and the Composite overlay are not readable at all (rule 2).
- **Backends:** the KMS portable backend and `host_x11` both serve `GetImage`;
  both implement the reads rule. A backend that cannot refuses to issue
  untrusted credentials (`BadAuthorizationProtocol`), so no untrusted client
  exists where pixels are unprotected.

Plan 6b first measures each path on yserver, then implements the protection
where it leaks. One test per path: an untrusted client cannot read a trusted
client's pixels.

## Existing bugs fixed here (plan 6a)

1. **New-resource validation.** Every handler that creates a resource checks
   that the XID is in the client's range and unused before the access check
   and before insertion, else `BadIDChoice` (Xorg `LEGAL_NEW_RESOURCE`).
   Confirmed missing in MIT-SHM `Attach` (`xshm.rs:164-188`); the review lists
   DRI3, Composite, SYNC, RENDER, GLX, Present, Damage and XFIXES regions as
   well. 6a inventories every creation handler. This also closes the GLX
   record-replacement path; GLX `CreateWindow` additionally requires its
   backing window to exist and authorizes the effective backing at every use
   (`glx.rs:769`, `:1182`).
2. **MIT-SHM `Attach` permissions.** The SysV segment's permissions are
   checked against the client's peer credentials as Xorg's `shm_access` does
   (`Xext/shm.c`), for every client. (Untrusted clients are additionally
   denied `Attach`, rule 1.)

## Credentials and protocol

Follows `security.c:173-622`, `os/auth.c:283-301`, `os/mitauth.c:139-161`:

- **Validation order** (`security.c:418-470`): request length using each
  string's padded length and the value-mask popcount (`BadLength`); then
  unknown mask bits (`BadValue`, value the mask); then each attribute value
  (`BadValue`); then the protocol name. Only `MIT-MAGIC-COOKIE-1` is
  generated; otherwise `BadAuthorizationProtocol` with error value 0 (Xorg
  carries a stale `errorValue`; yserver reports 0, as the layer does for
  dispatch denials).
- **Attributes:** `timeout` default 60 s, `trust-level` default untrusted,
  `group` ignored, `event-mask` only `AuthorizationRevokedMask`.
- **Cookie:** 16 random bytes; supplied data ignored.
- **Authorization id:** a server-owned XID from the server's own range.
  `RevokeAuthorization` is a new `DESTROY` resource site on it (untrusted
  denied by rule 2); unknown id → `BadAuthorization`, value the id.
- **Reference count and timer:** reserved at setup verification (below); the
  timer runs only while no client, live or retained, uses the credential; the
  last release restarts it with the full timeout; 0 never expires.
- **Setup commit point:** the setup thread's cookie match for a generated
  credential and the reservation of a reference happen atomically under the
  auth state's lock, and the reservation travels with the connection to the
  core. If the credential is revoked before the core registers the client,
  registration closes it instead. A failed setup releases the reservation.
- **Revocation** (explicit or timeout): remove the cookie; send
  `AuthorizationRevoked` to each subscribed client with that client's own
  sequence number; then close every live client admitted by it, honouring its
  close-down mode as `CloseDownClient` does, and free the resources of retained
  clients admitted by it (`security.c:197-215`). A subscription ends with its
  subscriber's connection, even if the subscriber is retained.
- **Reset:** generated credentials are discarded.
- **Generated cookies and the `-auth` file:** a file reload never admits a
  cookie that equals a live or previously generated cookie of this server
  generation as a file cookie (`auth.rs:229`, `:639`); generated cookies match
  before file cookies. The documented recipe writes the generated cookie to a
  separate file (`xauth -f FILE generate ...`).
- **Transports:** generated cookies authorize where file cookies do; the XDMCP
  TCP session-only rule is unchanged. A cookie miss may still reach host
  access for an allowed Unix peer; the expiry tests use a peer without that
  fallback.
- **Byte order:** the server-wide byte-swap decision applies.

## Documentation (plan 6c)

- HLD: the SECURITY policy (activation, trust, classification, objects, events,
  grabs, invisibility, pixels, known limits); the "not yet enforced" warning is
  removed.
- `README.md` (around line 333) and the man page SECURITY section.
- Getting an untrusted client:
  - `ssh -X` with `ForwardX11Trusted no` (upstream OpenSSH default; Debian,
    Ubuntu and Fedora ship `yes`), per host in `~/.ssh/config` or
    `-o ForwardX11Trusted=no`. `ssh -Y` is always trusted.
  - `ssh` refuses new forwarded connections after `ForwardX11Timeout` (20 min)
    on its own side, independently of the server's credential, which stays
    while clients are connected.
  - Locally: `xauth -f FILE generate :N . untrusted`, then
    `XAUTHORITY=FILE app`. On Windows the bundled `yserver-xauth` does not
    implement `generate` (`yserver-xauth/src/main.rs:53`); the recipe names a
    compatible `xauth`.
- What an untrusted client can and cannot do, with the selection and drag and
  drop limits stated as in Non-goals.

## Testing

### Isolation catalog

Rows run in-repo through `process_request` with an untrusted admission (6a, 6b)
and with real tools in the 6c run against yserver and Xvfb 26.1 (built with
SECURITY). Expected outcomes follow the layer's denial table.

| Vector | Operations | Expected for untrusted |
|---|---|---|
| Pixels | `GetImage` root / trusted window / own window under a trusted one, `xwd -root`, `import`, SHM `GetImage`, Composite `NameWindowPixmap` on trusted, overlay window, `ParentRelative` under a trusted frame, each Pixels path | `BadAccess` or protected pixels; never trusted pixels |
| Global input | XI2 raw on root and via own grab, `XISelectEvents` on root, core keys on root, RECORD device records, passive key grab on root, XKB `GetState`, `IDLETIME` alarms, XFIXES cursor, pointer barrier, grab while a trusted window has focus | denied or never delivered |
| Injection | XTEST `FakeInput` core and XI, `SendEvent` keys to a trusted window or to own window selected by a trusted client | `BadRequest`(0) / dropped |
| Others' data | `GetProperty`, `ListProperties`, `GetWindowAttributes`, `GetGeometry` on trusted windows; property writes; selecting events on them; XRes and RECORD on trusted clients | `BadAccess`; XRes/RECORD omit or deny |
| Others' existence | `QueryTree` root, `TranslateCoordinates`, `QueryPointer`/`XIQueryPointer` over a trusted window, `GetInputFocus`, `xwininfo -tree`, `xprop -id` from `_NET_CLIENT_LIST` | omitted / visible-only child / cleared / `PointerRoot` / `BadAccess` |
| Destruction | `KillClient`, `DestroyWindow` and `DestroySubwindows` on root or trusted, `_NET_CLOSE_WINDOW` naming a trusted window | `BadAccess` / dropped |
| Server and devices | RANDR, DPMS, screen saver, VidMode, XKB and XI device mutators, mappings, font path, hosts, colormap install, `GrabServer`, root redirect masks | denied |
| Credentials | SECURITY discovery and dispatch, `RevokeAuthorization` | hidden / denied |
| XSETTINGS | `_XSETTINGS_SETTINGS` read and tracking; another property of that window | works; `BadAccess` |
| Own windows | destroy own window inside a trusted frame; EWMH root messages naming own window; tray dock | works |
| Selections (known) | paste from trusted into untrusted; copy from untrusted into trusted; drag and drop | works; fails; fails |

### Functionality

Under an untrusted cookie, without X errors a trusted run does not show:
xterm, a GTK 3 and a GTK 4 application (theme from XSETTINGS), a Qt 6
application, Firefox, and locally `glxgears`. Compared with Xvfb 26.1, which
is expected to fail some.

### Protocol

Each attribute and error of `GenerateAuthorization` in Xorg's order,
`RevokeAuthorization`, revoked event and its sequence, timer start, stop and
expiry, revocation closing live and freeing retained clients, the setup
commit point (revocation between verification and registration), reset
discard, `-auth` reload not promoting a generated cookie. Byte comparison with
Xvfb 26.1 with assigned ids, extension bases and cookie bytes normalized.

### Trusted unchanged

The full suite passes unmodified; with the policy inactive no check runs.
`ListExtensions` gains SECURITY.

Test-size rule applies: one check per table row, tests at most 3× production
per plan.

## Plans

- **6a — bugs, classification, objects, invisibility.** The two existing bugs
  (first, one commit each); `SecurityPolicy`, activation, pinned trust, the
  classification table with core dispatch, object rules, root rules,
  invisibility (new list, reply and order sites, XSETTINGS facts, inventory).
  Tests mark a client untrusted through a test-only admission; production
  cannot create one yet.
- **6b — input, events, sending, pixels.** Rules 4, 5, 6; the send-site
  window field; pixel measurement and untrusted-only protection; the in-repo
  catalog.
- **6c — protocol and credentials.** SECURITY dispatch and discovery,
  generated credentials, commit point, timer, revocation, reload provenance,
  docs, and the real run (catalog and functionality) with `xauth generate` and
  `ssh -X localhost` on one machine, yserver headless plus one KMS run.

## Open questions

- Which toolkits break when the window manager's frame denies `GetGeometry`
  and `GetWindowAttributes` to its untrusted child; measured in 6c, answered
  by an exception for the caller's own ancestors only if one breaks.
- The exact EWMH/ICCCM root message list (rule 5), confirmed against the target
  applications in 6c.
