# SECURITY extension

Status: draft, not reviewed. PR 6 of the access control series
(`2026-10-30-access-control-layer-design.md`, "PR series"). Builds on PR 5
plan 3b (#422).

## Why

The access control layer checks every site SECURITY and Xnamespace control, but
no policy is installed in production. A client can read other clients' windows,
observe global input and inject input. `ssh -X` asks the server for an untrusted
cookie so that a remote application cannot do that to the local desktop; today
yserver has no SECURITY extension, so it cannot issue one.

Xorg has SECURITY, but an untrusted client there sees only XC-MISC and
BIG-REQUESTS (`Xext/security.c:66-71`). Without RENDER, MIT-SHM, XInput, RANDR
and the rest, toolkits and browsers fail or degrade, and several distributions
ship `ForwardX11Trusted yes` to avoid it. Xorg had to hide extensions because its
access hooks did not cover them. yserver's layer covers all of them, so it can
give an untrusted client the whole server and still keep it away from the
trusted desktop.

Success: an untrusted client runs the target applications (see Testing) and
every row of the isolation catalog fails for it, on one machine, through
`xauth generate` and `ssh -X localhost`.

## Decisions (user, 2026-12-20)

- **All extensions visible.** An untrusted client sees every extension yserver
  advertises (23 today, `nested.rs` `EXTENSIONS`); per-request checks do the
  isolation. SECURITY itself is the 24th and stays hidden from untrusted
  clients, as in Xorg.
- **Two trust levels, as Xorg.** Untrusted clients are restricted only on
  trusted objects; untrusted clients see each other, whichever cookie admitted
  them (`SecurityDoCheck`, `Xext/security.c:121-134`). Isolating untrusted
  clients from each other per cookie belongs to the Xnamespace PR (one
  namespace per generated cookie), not here.
- **Other clients' objects are invisible.** Stricter than Xorg: an untrusted
  client cannot read or see any object owned by a trusted client (attributes,
  properties, pixels, events, membership in `QueryTree`), not only its
  contents. The only exceptions are the root window and the XSETTINGS
  manager's settings (see "Invisibility"). Drag and drop between untrusted and
  trusted clients rides on selections and goes to the selection-mediation
  spec, where it can be limited to a real drag in progress, as Wayland
  compositors do.
- **One PR, three plans** (6a, 6b, 6c below); dispatch and credential issue
  land last, as the layer spec requires.
- **Documentation** includes how to get untrusted forwarding from `ssh`
  (see Documentation).

## Goals

- SECURITY 1.0 protocol: `QueryVersion`, `GenerateAuthorization`,
  `RevokeAuthorization`, the `AuthorizationRevoked` event and the
  `BadAuthorization` and `BadAuthorizationProtocol` errors, byte-compatible with
  Xorg 26.1.
- Generated credentials admitted at setup, with Xorg's timeout, reference
  count and revocation semantics.
- One `SecurityPolicy` implementing `AccessPolicy`, installed at startup, that
  denies untrusted clients what Xorg's masks deny, extended where exposing all
  extensions opens a path Xorg's hidden extensions closed.
- An untrusted client cannot read or see anything of a trusted client
  (pixels, attributes, properties, events, its windows in the tree), observe
  global input, inject input into trusted clients, or modify or kill them.
  Exceptions: selections and the clipboard, and the XSETTINGS settings.
- Trusted clients observe no byte change.

## Non-goals

- Selections and the clipboard. An untrusted client can read and own
  selections, as on Xorg. Mediation is the next series' spec (focus or
  last-input gate). Documented as a known limit.
- Drag and drop with trusted clients (XDND). It needs the target under the
  pointer and its `XdndAware`, which invisibility hides; it returns with
  selection mediation. Documented as a known limit.
- Isolation between untrusted clients (Xnamespace PR).
- The `group` attribute's semantics. Xorg 26.1 has no group validator; the
  value is accepted and ignored.
- XDM-AUTHORIZATION-1 generation. Only MIT-MAGIC-COOKIE-1 is generated.
- A switch to disable SECURITY. It is always present, as in Xorg; `ssh -X`
  depends on it. No `YSERVER_*` variable, no CLI flag.
- Prompting, portals, a session broker.

## Reference model and provenance

Xorg 26.1.0 (`/data/Projects/xorg-26.1.0`) is the reference; line numbers are
to it. Xorg is MIT-licensed. XLibre's Xnamespace is mentioned only for scope;
nothing is taken from it.

## Trust

A client is untrusted exactly when it was admitted by a generated credential
whose trust level is untrusted. Every other admission (file cookie, session
cookie, host access, internal, a generated trusted credential) is trusted.
`SERVER_OWNER` and server-owned objects (root window, default colormap,
server-owned XIDs) are trusted.

Trust is fixed at admission (Xorg copies it at `ClientStateRunning`,
`security.c:972-987`) and never changes while the client lives, even if its
credential is revoked (revocation closes the client instead).

The admission record keeps no secret (layer spec rule). The policy needs the
credential's trust level; how it learns it (a trust field carried by
`CredentialSource::Generated`, or a lookup the policy owns) is left to the
builder, with the constraint that a check stays synchronous and allocation-free.

## Rules

The core rule is Xorg's `SecurityDoCheck`: allow if the subject is trusted, or
the object's owner is untrusted, or the requested modes are inside the allowed
mask for that hook; otherwise deny with `BadAccess`. The masks, translated to
`AccessMode`, with this spec's changes in the last column:

| Hook | Xorg allows an untrusted client on a trusted object | Xorg source | yserver |
|---|---|---|---|
| `resource`, client-owned (any kind) | `GET_ATTR`, `RECEIVE`, `LIST_PROP`, `GET_PROP`, `LIST` | `:81-83` | nothing (Invisibility), except the XSETTINGS window |
| `resource`, client-owned window | the above plus `REMOVE` | `:84`, `:760-761` | nothing, except the XSETTINGS window |
| `resource`, server-owned drawable (root) | the base set plus `RECEIVE`, `SEND`*, `ADD`, `REMOVE` | `:85-86`, `:764-767` | as Xorg |
| `resource`, server-owned colormap | every mode | `:768-770` | as Xorg |
| `resource`, other server-owned | the base set plus `READ` | `:772-774` | as Xorg |
| `property`, root | the base set plus `READ` | `:851-856` | as Xorg |
| `property`, client-owned window | the base set plus `READ` | `:851-856` | nothing, except the XSETTINGS property |
| `client` | `GET_ATTR` | `:91` | nothing |
| `server` | `GET_ATTR`, `GRAB` | `:90` | as Xorg |
| `device` | `GET_ATTR`, `RECEIVE`, `GET_FOCUS`, `GRAB`, `SET_ATTR`, `USE`, core keyboard only | `:87-89`, `:705-707` | same modes, every device (Divergence 2) |
| `send` | nothing, except core `UnmapNotify`, `ConfigureRequest`, `ClientMessage` | `:869-899` | as Xorg |
| `receive` | nothing | `:901-916` | root allowlist (Divergence 5), XSETTINGS window |
| `extension_access`, `extension_dispatch` | XC-MISC, BIG-REQUESTS | `:66-71`, `:785-806` | every extension except SECURITY (Divergence 1), minus the deny list (Divergence 3) |

\* `AccessMode` has no `SEND`; the root's send exception is the `send` row.
The `send` exceptions stay because sending reads nothing: they let an
untrusted client ask the window manager to move or close its own windows, and
dock a tray icon.

### Invisibility

An untrusted client may learn a trusted window's XID: the window manager
publishes them in root properties (`_NET_CLIENT_LIST`, `_NET_ACTIVE_WINDOW`),
and the window manager's frame is its own window's parent. Learning the number
is accepted. Every operation on it is denied, so the number names nothing the
client can read.

- **QueryTree.** On a window the untrusted client may list (its own, an
  untrusted client's, the root), the reply omits children owned by trusted
  clients. This is a new check site: each child is asked `GET_ATTR`, and a
  denied child is left out, under the layer's "a denied list entry is left out
  of the reply". The parent field is unchanged; the frame XID it may carry is
  covered by the paragraph above.
- **Coordinates and pointer.** `QueryPointer`, `TranslateCoordinates` and their
  XI forms report a `child` that the client could not list as `None`. Same new
  site kind, asked `GET_ATTR` on the child. The coordinates are unchanged:
  they are relative to a window the client named.
- **Focus.** `GetInputFocus` and `XIGetFocus` report a focus window owned by a
  trusted client as `PointerRoot`. The builder checks Xorg's reply values and
  picks the one that tells the client only "not yours".
- **XSETTINGS.** The window owning an `_XSETTINGS_S<n>` selection when the
  request runs allows the untrusted client `GET_PROP` on `_XSETTINGS_SETTINGS`
  only, `RECEIVE` to select `PropertyChange` and `StructureNotify` on it, and
  delivery of `PropertyNotify` for that property and `DestroyNotify`. Toolkits
  read their theme and font settings from it.
- **Other client objects.** Pixmaps, GCs, fonts, cursors, pictures, glyph sets,
  regions, sync objects, damage and GLX/DRI3 objects of a trusted client deny
  every mode. A client that sends one of their XIDs gets the hook's
  `BadAccess`.

Plan 6a lists every reply field that carries another client's window XID
(core, XI, RANDR, Composite, XFIXES, Present, SHAPE notifications) and states
for each whether it is filtered or accepted as a number.

A target with no owner (gone client, unknown XID) is treated as Xorg treats
`clients[cid] == NULL`: denied (`:776-783`). The builder confirms which layer
sites can present an ownerless target and that denial there keeps today's error
precedence for trusted clients.

### Divergences from Xorg

Each one exists because all extensions are visible; each gets its own catalog
row.

1. **Extensions.** `extension_access` and `extension_dispatch` allow every
   advertised extension to untrusted clients; SECURITY is hidden and its
   dispatch denied, as Xorg does for every non-listed extension.
2. **Every device.** Xorg applies the device mask only to the core keyboard
   (`:705-707`) because XInput was hidden. The policy applies it to every
   device id: masters, slaves, the XTEST slaves.
3. **Requests with no target.** Some exposed requests act on the whole
   server with no resource, device or client check, as core XTEST `FakeInput`
   (layer spec, "XTEST": only its XI form asks the device hook). Plan 6a audits
   every request of the 23 extensions and records, per request, which hook
   denies an untrusted client the operations below, or adds it to a
   `extension_dispatch` deny list keyed by (extension, minor). At minimum the
   list holds XTEST `FakeInput` and `GrabControl`. The audit table goes in the
   plan; its result is a test row per listed request.
4. **Input observation.** A `receive` with subject `Device(_)` or `Global`
   (RECORD device-event records, device-subject XI events) is denied for an
   untrusted recipient, whoever owns the device. Raw events reach root
   selectors with the root as subject and are denied by the root rule below.
5. **Root receive** (proposal, see Open questions). Xorg denies every event an
   untrusted client selected on the root, because the root is server-owned and
   trusted. The policy allows, on the root only, events that carry no input
   and no keyboard state: core `CreateNotify` through `MappingNotify` except
   `KeymapNotify`, plus extension events about screens, outputs, properties and
   cursors. Device, raw, crossing, focus and keymap events stay denied. An
   untrusted client can already `GetProperty` and `QueryTree` on the root, so
   these events reveal nothing new; without them EWMH tracking (work area,
   desktops) goes stale.

What stays as in Xorg, deliberately:

- An untrusted client may actively grab the keyboard or pointer on its own
  window (`GRAB` is in the device mask). The trusted desktop loses input while
  it holds the grab, so it is visible, not covert. Passive grabs on the root
  are denied (`GRAB` is not in the root's mask).
- `GrabServer` is allowed (`GRAB` in the server mask): a visible denial of
  service, not a leak.
- Untrusted `SendEvent` of `ClientMessage` to the root works, so EWMH requests
  to the window manager work.

## Pixels

The layer spec ("Gate before untrusted credentials") requires this spec to
settle two Xorg behaviours before untrusted credentials exist:

- **Background None** (`forcedBG`, `security.c:750-752`). yserver gives each
  window its own storage and fills it with a default colour when the background
  is None. Plan 6b measures that an untrusted window with background None,
  mapped over a trusted window, shows none of the trusted window's pixels to
  `GetImage` or on screen. If it does show them, the policy forces a background
  for untrusted windows.
- **Censoring.** `GetImage` on the untrusted client's own window, or a
  `CopyArea`/`CopyPlane` from it, must not return pixels of a trusted window
  that overlaps it. Plan 6b measures yserver's paths (core `GetImage`,
  `CopyArea`, `CopyPlane`, MIT-SHM `GetImage`, Composite and RENDER sources,
  DRI3 `BufferFromPixmap`, GLX read paths, Present). Where one leaks, the fix
  censors for every client, as Xorg does (`Xext/xace.c:207-313`), with no
  policy hook. Inferiors owned by another client are included in the
  measurement although Xorg does not censor them.

A test per path: an untrusted client cannot read a trusted client's pixels.

## Credentials and protocol

Follows `security.c:339-622` and `os/auth.c:283-301`, `os/mitauth.c:139-161`:

- `GenerateAuthorization` accepts `MIT-MAGIC-COOKIE-1` only; any other protocol
  is `BadAuthorizationProtocol`. Supplied auth data is ignored for the result;
  the cookie is 16 random bytes.
- Attributes: `timeout` (default 60 s), `trust-level` (default untrusted;
  other values `BadValue`), `group` (accepted, ignored), `event-mask`
  (only `AuthorizationRevokedMask`, else `BadValue`); unknown mask bits
  `BadValue`; exact length or `BadLength`.
- The authorization id is a server-owned XID. `RevokeAuthorization` asks
  `DESTROY` on it, so an untrusted client cannot revoke; an unknown id is
  `BadAuthorization` with the id as value.
- Reference count and timer: the timer runs only while no client is using the
  credential; a client connecting with it stops the timer, the last one
  disconnecting restarts it with the full timeout; timeout 0 never expires.
  So `ssh`'s 20-minute cookie refuses new connections after 20 minutes of no
  use, and connected applications continue.
- Revocation (explicit or by timeout): remove the cookie, send
  `AuthorizationRevoked` to every selecting client, then close every client
  admitted by it.
- A server reset discards generated credentials (Xorg frees them with all
  resources).
- An untrusted client cannot see or dispatch SECURITY (Divergence 1), so it
  cannot generate credentials.
- Byte-swapped clients follow the server-wide decision (refused by default).

Generated cookies authorize on the same transports as file cookies, with the
XDMCP session rule unchanged.

## Documentation (plan 6c)

- HLD: the SECURITY policy (trust, rules, divergences, known limits); the
  "not yet enforced" warning is removed.
- `README.md` (around line 333) and the man page SECURITY section updated.
- How to get an untrusted client:
  - `ssh -X` with `ForwardX11Trusted no` (upstream OpenSSH default; Debian,
    Ubuntu and Fedora ship `yes`), in `~/.ssh/config` per host or
    `-o ForwardX11Trusted=no`. `ssh -Y` is always trusted.
  - The cookie expires after 20 minutes without connected clients; connected
    applications continue.
  - Locally, without ssh: `xauth generate :N . untrusted`.
- What an untrusted client can and cannot do: the isolation catalog in
  prose, with the clipboard and drag and drop with trusted applications as
  the known limits.

## Testing

### Isolation catalog

Each row: an untrusted client against a trusted client's objects. In-repo tests
through `process_request` with an untrusted admission (6a, 6b); the same rows
with real tools in the 6c run, against yserver and Xvfb 26.1.

| Vector | Operations | Expected for untrusted |
|---|---|---|
| Pixels | `GetImage` root / trusted window, `xwd -root`, `import`, SHM `GetImage`, Composite `NameWindowPixmap`, Damage on trusted drawables, the Pixels paths | `BadAccess` or censored, never trusted pixels |
| Global input | XI2 raw events on root, `XISelectEvents` on root/trusted windows, core key events on root, RECORD device records, passive key grab on root | denied or never delivered |
| Injection | XTEST `FakeInput` core and XI, `SendEvent` key/button to a trusted window | `BadAccess` |
| Others' data | `GetProperty`, `ListProperties`, `GetWindowAttributes`, `GetGeometry` on trusted windows; `ChangeProperty`/`DeleteProperty` on them; selecting events on them; XRes and RECORD on trusted clients | `BadAccess`; XRes/RECORD omit or deny trusted clients |
| Others' existence | `QueryTree` on root, `QueryPointer`/`TranslateCoordinates` child, `GetInputFocus`, `xwininfo -tree`, `xprop` on an id from `_NET_CLIENT_LIST` | trusted children omitted, `None`/`PointerRoot`, operations on known XIDs denied |
| XSETTINGS exception | `_XSETTINGS_SETTINGS` read and change tracking | works; every other property of that window denied |
| Destruction | `KillClient`, `DestroyWindow`, `xkill` on trusted windows | `BadAccess` |
| Server config | RANDR set, VidMode switch, DPMS force, keyboard map/controls, pointer mapping, font path, host list | `BadAccess` |
| Credentials | SECURITY discovery and dispatch, `RevokeAuthorization` | hidden / denied |
| Clipboard (known limit) | `xclip -o` | works; documented |
| Drag and drop with trusted (known limit) | drag from an untrusted app onto a trusted one and back | does not work; documented |

### Functionality

Each target runs under an untrusted cookie without X errors that a trusted run
does not show: xterm, a GTK 3/4 application, a Qt 6 application, Firefox, and
locally `glxgears`. Measured on yserver and compared with Xvfb 26.1 (which is
expected to fail some).

### Protocol

QueryVersion, GenerateAuthorization (each attribute, each error, length),
RevokeAuthorization, revoked event, timer start/stop/expiry, close on revoke,
reset discard, generated-cookie admission. Byte comparison against Xvfb 26.1
for replies, events and errors.

### Trusted unchanged

The full suite passes unmodified with `SecurityPolicy` installed and no
untrusted client.

Test-size rule applies: decision tables with one check per row, tests at most
3× production per plan.

## Plans

- **6a — policy and rules.** `SecurityPolicy`, trust lookup, the rules table,
  Divergences 1 and 3 (audit table + deny list), Invisibility (new list and
  reply-field sites, XSETTINGS exception, the XID field inventory),
  installation at startup.
  Tests mark a client untrusted through a test-only admission; no protocol, no
  production change in behaviour (no untrusted client can exist).
- **6b — input and pixels.** Divergences 2, 4 and 5; the pixel measurement and
  any censoring; the in-repo isolation catalog.
- **6c — protocol and credentials.** SECURITY dispatch and discovery,
  generated credentials in the setup path, timer and revocation, docs, the
  real run (catalog and functionality) with `xauth generate` and
  `ssh -X localhost` on one machine, yserver headless plus one KMS run.

## Open questions

- Divergence 5 (root receive allowlist) loosens Xorg; confirm with the user,
  and confirm the event list against the target applications.
- Whether any layer site presents an ownerless target where denying changes a
  trusted client's error precedence (builder, 6a).
- Which toolkits break when a window manager's frame (trusted) is the parent
  of the untrusted client's window and denies `GetGeometry` and
  `GetWindowAttributes`; measured with the target applications in 6c, and
  answered by an exception for the client's own ancestors only if one breaks.
