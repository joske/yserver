# SECURITY extension

Status: approved; merged with S1 (#430). In progress: S1 is merged, S2a and S2b
are in #431, and the rest is not implemented yet. SECURITY is its own series,
after the access control layer (`2026-10-30-access-control-layer-design.md`),
which PR 5 plan 3b (#422) closes. One spec for the series, one plan and one PR
per part (see Plans).
Revised 2026-12-27: untrusted clients see 14 extensions, not all of them.
Revised 2026-12-29 after the maintainer's review of #426: Xorg's reply wherever
it costs no isolation, the pixel mechanism decided by prototypes, KMS and
headless first, `host_x11` out. The prototypes chose separate storage the same
day (Pixels).

## Why

The access control layer checks every site SECURITY and Xnamespace control, but
no policy is installed in production. A client can read other clients' windows,
observe global input and inject input. `ssh -X` asks the server for an untrusted
cookie so that a remote application cannot do that to the local desktop; today
yserver has no SECURITY extension, so it cannot issue one.

Xorg has SECURITY, but an untrusted client there sees only XC-MISC and
BIG-REQUESTS (`Xext/security.c:72-76`). Without RENDER, XInput, XKB, RANDR
and the rest, toolkits and browsers fail or degrade, and several distributions
ship `ForwardX11Trusted yes` to avoid it. Xorg hid extensions because its hooks
did not cover them. yserver's layer covers all of them, so SECURITY can decide
extension by extension: it shows what an ordinary application needs over
`ssh -X`, with rules on every path, and hides the rest.

Success: an untrusted client runs the target applications (see Testing) and
every row of the isolation catalog fails for it, on one machine, through
`xauth generate` and `ssh -X localhost`.

## Decisions (user, 2026-12-20)

- **14 extensions visible, 10 hidden** (2026-12-27, replacing "all visible").
  An untrusted client sees the extensions an ordinary application needs over
  `ssh -X`; the others do not exist for it. The list and the reason for each
  are in rule 1. Every path of a visible extension is isolated rather than
  refused.
- **Xorg's reply by default** (2026-12-29). Wherever it does not weaken
  isolation, an untrusted client gets the reply Xorg gives, or, for an extension
  Xorg hides, a failure the request already defines. An unexpected error ends
  many clients.
- **KMS and headless first** (2026-12-29). The other platforms do not offer
  SECURITY until their own isolation tests pass (plan S7).
- **Two trust levels, as Xorg.** Untrusted clients are restricted only on
  trusted objects; untrusted clients see each other, whichever cookie admitted
  them (`SecurityDoCheck`, `Xext/security.c:121-135`). Per-cookie isolation
  belongs to the Xnamespace series.
- **Other clients' objects are invisible.** Stricter than Xorg: an untrusted
  client cannot read or see anything of a trusted client (attributes,
  properties, pixels, events, its windows in the tree). Exceptions: the root
  window as listed below and the XSETTINGS settings. Drag and drop with
  trusted clients waits for the selection-mediation spec.
- **Content, not existence.** The guarantee is about content and control: an
  untrusted client never obtains trusted content (pixels, keystrokes,
  properties, input data, attributes, reply data) and cannot inject input,
  modify trusted state or take focus. Low-bandwidth side channels that reveal
  only that a trusted object or listener exists, or a coarse state, are
  accepted and listed under "Accepted side channels"; they are documented,
  not closed.
- **Grabs follow focus.** An untrusted active keyboard grab holds only while
  the keyboard would deliver to one of its windows anyway; an active pointer
  grab only while the pointer is in one of its windows. Synchronous modes are
  ignored (the grab is asynchronous). `confine_to` is honoured only inside the
  client's own window and while it has the focus (2026-12-29, replacing
  "ignored"; rule 6).
- **No trusted window inside an untrusted window.** A trusted client cannot
  create or reparent a window into an untrusted window (`BadAccess`). Window
  trees therefore only ever have untrusted windows below trusted ones, never
  the reverse.
- **Untrusted readers never obtain trusted pixels.** Nothing an untrusted client
  reads, copies or exports contains them. Each untrusted window whose parent is
  trusted has its own storage, shared with its descendants; chosen over censored
  reads after two prototypes (2026-12-29, Pixels).
- **Untrusted clients always close down as `DestroyAll`** (2026-12-29).
- **Pixels are protected for untrusted readers only.** Trusted clients read
  their own objects unchanged.
- **Two existing bugs are fixed here:** new-resource XID validation in every
  creation handler, and MIT-SHM `Attach` permissions. They are the first PR,
  one commit each.
- **One PR per part**, divided between plans only if it reaches 50 files or passes 30,000 lines; credential issue last.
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
  state, take focus from a trusted client, or modify or kill trusted clients.
  Exceptions: selections (Non-goals) and the XSETTINGS settings.
- Trusted clients observe no byte change in what they do among themselves.
  Differences appear only where a trusted client meets an untrusted one, except
  the last two, which hold whoever is connected; all
  listed here: what a trusted client draws on its own window or the root with
  `IncludeInferiors` does not appear over untrusted windows (Pixels); SECURITY in `ListExtensions`; an untrusted window's unpainted
  background and inherited border are the default fill (as Xorg's `forcedBG`,
  `security.c:749-751`); an untrusted window is clipped and exposed as a
  redirected window is (siblings never clip it, so occlusion produces no
  `Expose` for any listener); synthetic events from untrusted clients reach
  trusted clients only as rule 5 lists (the window manager and other root
  listeners selected by the event mask for the allowed root messages, the tray
  manager for a dock request); creating or reparenting a trusted window into
  an untrusted window fails with `BadAccess`; the internal rootless window
  managers do not give focus to an untrusted window on map, and an untrusted
  `_NET_ACTIVE_WINDOW` is dropped when the window manager is external (rule
  5); a window manager moving focus away from an untrusted grab owner sees the
  grab's `NotifyUngrab` events first and a `NotifyNormal` `FocusIn` (rule 6); a window manager sees crossing events into an untrusted
  window that appeared under a still pointer, and the matching `LeaveNotify`
  on the window it covered, at the next pointer motion or click instead of at once
  (rule 6); an untrusted warp no longer fires a trusted negative `IDLETIME`
  alarm, since it is not activity; a trusted frame selecting motion does not receive motion from an
  untrusted warp; a trusted grab request that would have met an untrusted grab
  whose condition no longer holds succeeds, because that grab is released
  first (rule 6); a warp between untrusted windows in different trusted frames
  produces no crossing events on those frames; a trusted structure listener
  on an untrusted dialog whose `WM_TRANSIENT_FOR` names a trusted window sees
  the placement the window manager uses without that parent;
  `BadAuthorizationProtocol` carries error value 0 where Xorg
  may carry a stale value; a trusted client's background or border pixmap set on
  an untrusted window shows the default fill, and changing an untrusted GC or
  Picture fails with `BadAccess` (rule 2); a request over the
  maximum length to DRI3, MIT-SHM or VidMode from a client without descriptor
  passing or from another machine answers `BadLength` before the locality
  error, as Xorg (amendment 14); and a window that a client
  redirected Automatic inside a redirected ancestor appears in that ancestor's
  storage, as in Xorg, where today it is black.

## Non-goals

- The hidden extensions (rule 1). An application that needs one to do its job —
  remote control, global hotkeys, screen capture, a compositor — runs trusted.
- Local untrusted applications at full speed. Without MIT-SHM and DRI3
  they get no shared memory and no GPU buffers. Showing those two
  means isolating every exported buffer; it can be a later spec.
- Selection mediation. An untrusted client can read a selection owned by a
  trusted client (the trusted owner writes on the untrusted requestor's
  window) and can observe selection ownership (`GetSelectionOwner`, XFIXES
  `SelectSelectionInput`) — the known leak. It cannot serve a selection to a
  trusted requestor (that needs `ChangeProperty` on the requestor's trusted
  window; Xorg's untrusted clients cannot either). Drag and drop with trusted
  clients does not work. Documented; waits for the selection-mediation spec.
- Isolation between untrusted clients (Xnamespace series).
- The `group` attribute's semantics: accepted and ignored, as Xorg 26.1 with no
  group validator.
- XDM-AUTHORIZATION-1 generation.
- A switch to disable SECURITY: always present where the platform supports it (KMS
  and headless until S7), no `YSERVER_*` variable, no CLI flag.
- Prompting, portals, a session broker.
- The nested `host_x11` backend. Nothing launches it (`nested::run` has no
  caller), so it gets no rules and no tests.

## Reference model and provenance

Xorg 26.1.0 (`/data/Projects/xorg-26.1.0`) is the reference; line numbers are
to it. Xorg is MIT-licensed. XLibre's Xnamespace is mentioned only for scope.
Xorg builds SECURITY only with `-Dxcsecurity=true` (`meson_options.txt:94`);
the reference Xvfb used in tests must be built with it. The System Tray,
XSETTINGS, EWMH and ICCCM specifications define the messages rule 5 allows.

## Layer amendments

This series changes the layer in these places, and only these; each goes into the
layer spec and HLD with its plan, and the PR 5 tests that pin a changed
outcome are updated in the same commit:

1. **Per-policy activity.** `AccessPolicy::is_active(&self) -> bool`, default
   `true`. Checks, `check_server`, `check_extension_access` and
   `check_extension_dispatch` included, ask only active policies;
   `policies_installed()` means "an active policy exists". Lifecycle
   notifications reach every installed policy, active or not.
2. **Core dispatch hook.** `core_dispatch(ctx, client, opcode)`, run only for
   assigned core opcodes (1–119, 127) after full length validation and
   before value-mask validation (`process_request.rs:445`–`:461`), so
   `BadRequest` and `BadLength` keep their precedence. `SetFontPath`, whose
   length is validated in its handler (`fonts.rs:88-135`), moves that framing
   into the length table. Denial answers `BadAccess`, value 0.
3. **Synthetic event metadata.** `send` and `receive` receive, for a
   `SendEvent` or `SendExtensionEvent`, the sender's client id, whether it is
   core or XI, and the decoded fields rule 5 needs: event type; for
   `ClientMessage` the window, message type atom, format and `data.l[0..=3]`;
   for `UnmapNotify` the event and window fields. `receive` of a synthetic
   event judges the sender before the recipient's trusted fast path.
4. **Event facts.** `PropertyNotify` descriptions carry the property atom;
   XI2 `DeviceChanged` and raw events carry their device id, and raw events their
   cause (rule 6, "Input provenance").
5. **Subscription mask.** A hook,
   `AccessPolicy::filter_selection(ctx, client, window, kind, mask) -> Option<mask>`,
   default identity, narrows the selections of core `ChangeWindowAttributes`, XI1
   `SelectExtensionEvent`, XI2 `XISelectEvents`, RANDR `SelectInput` and SHAPE
   `SelectInput`; `None` refuses one. It runs after the request's own validation (`BadValue`, `BadMatch`,
   `BadDevice`, `BadClass`) and before the exclusive-selection check and storage
   (rule 4). `RECEIVE` stays where it is and allows.
6. **Lookups on `AccessContext`.** `selection_owner(atom)`,
   `atom_by_name(&str)`, the effective keyboard focus window and the window
   under the pointer, whether a window is an ancestor of a client's window, the window
   named by a window's `_NET_SUPPORTING_WM_CHECK`, the active pointer grab (owner,
   window, button, explicit or implicit), whether the window manager is yserver's
   own, and a device's classes; read-only.
7. **New sites.** QueryTree child entries; `ListInstalledColormaps` entries;
   a target
   check at the start of `SetInputFocus`, `SetDeviceFocus` and `XISetFocus`
   that sees the target, special values included; the final pointer position
   of `WarpPointer`/`XIWarpPointer` after clamping; `ChangeActivePointerGrab`'s
   device; `RevokeAuthorization` (`DESTROY` on the authorization). Focus reply fields
   are a reply filter (amendment 8).
8. **Reply filters.** A new hook, `redact(ctx, client, Redaction) -> bool`,
   default `false`, asked by sites that keep answering normally but may
   neutralize fields. It changes nothing for a policy that does not implement
   it, so existing denial outcomes and trusted replies stay as they are. Sites
   and neutral values: `XIQueryPointer` and core `QueryPointer` pointer fields
   (cleared as the layer's core denied reply) and keyboard modifier/group
   fields; `GetMotionEvents` and XI1 `GetDeviceMotionEvents` (zero events);
   `XIQueryDevice` live state (buttons,
   valuators, scroll values; through the layer's existing unreadable-device
   encoder, `xinput/query.rs:86`, so a valuator advertising minimum -1 reports
   -1); focus fields (amendment 7); aggregate event
   masks (core `all_event_masks` of any window the client may read, the root
   included, the setup root's `current_input_masks`, XI1
   `GetSelectedExtensionEvents`' all-clients list, where a retained mask
   keeps the trust of the client that made it); the paired-device fields
   of delivered input events (rule 4); the RANDR `EDID` and `EDID_DATA` output
   properties, which carry the monitor's serial number and are answered as absent
   (`ListOutputProperties`, `QueryOutputProperty`, `GetOutputProperty`; with
   `delete` it already answers `BadAccess`, which needs `WRITE`); the effect of
   `SetCloseDownMode`, asked after its `BadValue` (`misc.rs:583`); the syncobj bit of Present
   `QueryCapabilities`, which offers a feature that needs the hidden DRI3.
9. **RECORD future clients.** `AccessPolicy::gone_registrar(ctx, registrar,
   client) -> Decision`, default `Deny`, asked when a `FutureClients`
   registrar has disconnected (`record.rs:1058`). The default keeps the layer's
   current rule (layer spec `:1014`) for every other policy;
   `SecurityPolicy` answers from the registrar's pinned trust, so a trusted
   RECORD session behaves under SECURITY as with no policy installed.
10. **Implicit storage.** The backends can give a window its own storage
    without a client redirect, invisible to the protocol (Pixels): trusted
    DAMAGE listeners, on ancestors too, get the reports they get without it.
11. **Deferred pointer entry.** The crossing transition itself, not only the
    delivery of its events, can be held by the policy: a hook
    `AccessPolicy::defer_entry(ctx, window) -> bool`, default false, asked
    when a tree change (not pointer motion) would move the window under the
    pointer into `window`. When true, the sprite's window, crossing events
    and keyboard descendant routing stay as they were until the next real
    pointer motion or button press (rule 6). Today the layer keeps the transition and drops
    only denied copies (layer spec `:486`).
12. **Grab activation gate.** Active grab requests ask it where they compute their
    status, and answer `AlreadyGrabbed` when it refuses. A matched passive grab activates only when
    `AccessPolicy::may_activate_grab(ctx, grab) -> bool`, default true,
    allows it, asked before activation rather than per delivered copy. Today
    the layer activates the grab even when its activating copy is denied
    (layer spec `:447`); under SECURITY that would leave input captured by a
    grab whose rule 6 condition does not hold.
13. **Target of queued input.** An event held by a frozen device
    (`PendingSyncEvent`, `server.rs:542`) and the event a synchronous grab
    keeps for replay record, when first stored, whether it was meant for an
    untrusted window (rule 6, "Queued input keeps its target"). An event stored again by a second grab keeps its
    first record. `receive` and `may_activate_grab`
    see the record when the event is played back. Routing,
    thaw and rematching stay as they are (layer spec `:456-462`).
14. **Dispatch check before the transport gate.**
    `reject_non_local_extension_request` moves after the maximum-length check
    and `check_extension_dispatch` (`process_request.rs:348`, `:389`), which is
    Xorg's order (`dix/dispatch.c:546-552`; the locality tests are inside the
    handlers). Today it answers first, so a hidden DRI3, MIT-SHM or VidMode
    would answer `BadMatch`, `BadAlloc` or a VidMode error over TCP instead of
    `BadRequest`. Amends layer spec `:1028-1035`.
15. **Denial as a failed status.** A hook
    `AccessPolicy::fail_with_status(ctx, client, opcodes) -> bool`, default false,
    asked by the requests of rule 1's "Denied with a status" right after their
    length validation, before any operand or access check. True answers the failed
    reply, or, for a request without one (`GrabServer`, `SetScreenSaver`,
    `ForceScreenSaver`, a property write on the root), does nothing. The rest of the layer keeps its rule that a denial code is never turned
    into a status (layer spec `:321-351`).
16. **Property check before the lookup.** `GetProperty` calls `check_property`
    after the atoms are validated and before it looks for the property
    (`props.rs:1459`), so a denied atom answers the same whether the property
    exists or not.
17. **A denied `MapWindow` is an error.** It answers the policy's error, as
    Xorg's window lookup does (`dix/dispatch.c:912`); the layer answered
    `Success`. The remap inside `ReparentWindow` stays silent.

## Activation

`SecurityPolicy` is installed at startup and active only while at least one
untrusted client is connected (amendment 1). While inactive no
check calls it, so trusted-only sessions keep today's bytes and costs. It
becomes active at the first untrusted client's registration in the core,
before any of its requests, and inactive when the last untrusted client is gone,
which leaves no resources behind (rule 1, `SetCloseDownMode`). A trusted RECORD future-clients session keeps
recording across the transition (amendment 9).

## Trust

- A client is untrusted exactly when it was admitted by a generated credential
  whose trust level is untrusted. File and session cookies, host access,
  internal clients and generated trusted credentials are trusted.
  `SERVER_OWNER` and server-owned objects are trusted.
- Trust and the credential id are pinned at admission and carried with the
  client (`Admission::Cookie { source: CredentialSource::Generated { trust,
  .. }, .. }` or an equivalent immutable field). A client admitted by a generated
  *trusted* credential may still be retained; its credential id is kept until
  `owner_gone`, for revocation.
- The policy's first step on every check is the trusted-subject fast path,
  with three exceptions: synthetic events (amendment 3), a trusted actor's
  `ADD` on an untrusted window, and its `SET_ATTR` on an untrusted GC or Picture
  (rule 2).
- Owner of a target: `target.owner`, else `target.creation.owner`, else the
  live owner lookup. A target that resolves to no owner after the site's own
  lookup succeeded is denied (Xorg `security.c:772-782`); a target whose XID
  does not exist keeps the site's typed error (`dix/resource.c:1199`).

## Rules for an untrusted client

### 1. Request classification

**Visible extensions.** An untrusted client sees these 14, each under the
rules below:

| Extension | Needed for |
|---|---|
| Generic Event Extension, BIG-REQUESTS, XC-MISC | the protocol itself |
| RENDER, SHAPE, XFIXES, SYNC | drawing, window shapes, cursors, frame sync |
| XKEYBOARD, XInputExtension | keyboard, pointer, touch |
| RANDR, XINERAMA | reading the monitor layout, never changing it |
| GLX | OpenGL, in software over `ssh` |
| Present | NVIDIA's client libraries use it without checking that it exists, and the client dies (measured, see Functionality) |
| Composite | an application's redirection of its own windows (Wine's child OpenGL windows are drawn wrong without it) |

**Hidden extensions.** These 10 do not exist for it:

| Extension | Why hidden |
|---|---|
| SECURITY | creates and revokes credentials; Xorg hides it too |
| XTEST, RECORD, X-Resource | inject input, record or inspect other clients |
| DPMS, XFree86-VidModeExtension, MIT-SCREEN-SAVER | control the screen, or reveal user activity |
| MIT-SHM, DRI3 | share memory or GPU buffers, which cannot cross `ssh` |
| DAMAGE | mostly for compositors and screen capture |

Hidden means both: `QueryExtension` answers absent and `ListExtensions` omits it
(`extension access` check), and any request to its major opcode, `QueryVersion`
included, answers `BadRequest`, value 0 (`extension_dispatch`), since dispatch
resolves opcodes independently of discovery (`misc.rs:312`), on every transport
(amendment 14). An extension shown
but mostly denied would be worse: a client that finds it present uses it, and
an unexpected error ends many clients, while an absent one selects their
fallback. The list is an allow-list: an extension added to yserver later is
hidden until it is added here with its rules. Trusted clients see every
extension.

**Requests.** Every request opcode of core and the 14 visible extensions is
classified in one table in plan S2:

| Class | Meaning | Check |
|---|---|---|
| **Own** | acts on objects the request names or on the caller; rules 2–7 decide at the sites, including operand- and focus-dependent cases | site checks |
| **Static read** | reads configuration that is the same for every client and does not move with user activity (visuals, keymaps, extension versions, RANDR resources and modes, font lists, atoms, device lists and hierarchy, `SYNC` `SERVERTIME`) | allowed |
| **Denied** | anything else | `core_dispatch` (`BadAccess`, 0) or `extension_dispatch` (`BadRequest`, 0); for the requests listed under "Denied with a status", their failed reply |

Default-deny: an unclassified request, unassigned minors included (XKB minor
2), is Denied. A request whose outcome depends on an operand or on focus is
Own, never Denied.

**Denied with a status.** A Denied request of RANDR or XI1 whose reply has a
status field answers that reply with the failed status, right after its length
validation, and changes nothing (amendment 15): RANDR `SetScreenConfig`,
`SetCrtcConfig` and `SetPanning` (`RRSetConfigFailed`), XI1 `GrabDevice`
(`AlreadyGrabbed`); plan S2 lists the rest. Core requests keep `BadAccess`, as
Xorg answers for them.

`SetScreenSaver` and `ForceScreenSaver` succeed without effect: Xorg grants them, and SDL 2
exits on an error. `GrabServer` succeeds without a grab. Xorg grants it, which freezes every trusted
client; refusing it with an error ends Tk programs, whose `focus -force` grabs the
server outside any error handler (Tk 8.6.17, `unix/tkUnixFocus.c:73`, measured
2026-12-29).

Denied, with the members the table must contain:

- **Server-wide state:** RANDR `SetScreenConfig`, `SetScreenSize`,
  `SetCrtcConfig`, `SetCrtcGamma`, `SetCrtcTransform`, `SetPanning`,
  `SetOutputPrimary`, output and provider property changes
  (`ConfigureOutputProperty`, `ChangeOutputProperty`, `DeleteOutputProperty`
  and the provider equivalents), `CreateMode`,
  `DestroyMode`, `AddOutputMode`, `DeleteOutputMode`,
  `SetProviderOutputSource`, `SetProviderOffloadSink`, `SetMonitor`,
  `DeleteMonitor`, `CreateLease`, `FreeLease`; `SetFontPath`; `ChangeHosts`, `ListHosts`,
  `SetAccessControl`; `KillClient` (all forms; `AllTemporary` frees trusted
  retained resources with no client check, `misc.rs:614`);
  `InstallColormap`, `UninstallColormap`; Composite `GetOverlayWindow`,
  `ReleaseOverlayWindow`; Present `PixmapSynced` (it needs a DRI3 syncobj).
- **Device state:** `ChangeKeyboardMapping`, `SetPointerMapping`,
  `SetModifierMapping`, `ChangeKeyboardControl`, `ChangePointerControl`; XKB
  `LatchLockState`, `SetControls`, `SetMap`, `SetCompatMap`,
  `SetIndicatorMap`, `SetNamedIndicator`, `SetNames`, `SetGeometry`,
  `SetDeviceInfo`, `SetDebuggingFlags`, `GetKbdByName` (it loads a global keymap); XI1
  `SetDeviceMode`, `SetDeviceValuators`, `ChangeDeviceControl`,
  `ChangeKeyboardDevice`, `ChangePointerDevice`, `ChangeFeedbackControl`,
  `ChangeDeviceKeyMapping`, `SetDeviceModifierMapping`,
  `SetDeviceButtonMapping`, `GrabDevice`, `GrabDeviceKey`,
  `GrabDeviceButton`, device property changes; XI2
  `XIChangeHierarchy`; XFIXES `ChangeCursor`, `ChangeCursorByName` (global
  cursors), `CreatePointerBarrier`, `DeletePointerBarrier`; XI2
  `XIBarrierReleasePointer`.
- **Live input:** XFIXES `GetCursorImage`, `GetCursorImageAndName`,
  `SelectCursorInput`, `HideCursor`, `ShowCursor`.

Own, with their conditions (rule 6 defines the keyboard and pointer
conditions): `SetCloseDownMode` answers `BadValue` for an invalid mode and
otherwise succeeds without effect, the client staying `DestroyAll` (asked through
`redact`, amendment 8); XKB `GetState`, `GetIndicatorState`, `GetNamedIndicator`,
`GetDeviceInfo` (live LED state) under the keyboard condition, else the
layer's `BadAccess`; `XISetClientPointer` only for the caller itself; XKB
`PerClientFlags` and `SelectEvents` act on the caller's own per-client state
in the core; RANDR `GetScreenResources` is answered as
`GetScreenResourcesCurrent` (no hardware reprobe, `randr_ext/screen.rs:135`);
XI1 `QueryDeviceState` under the condition of the device's classes (keyboard
classes the keyboard condition, pointer classes the pointer condition), else
the layer's `BadAccess`; `XIQueryDevice` with live state fields filtered when
the device's condition fails (amendment 8), the advertised valuator ranges
unchanged; motion history always empty for untrusted callers (amendment 8),
since past samples may come from a trusted interaction; core
`GetKeyboardControl` with `led_mask` cleared and XI1 `GetFeedbackControl`
with LED values cleared unless the keyboard condition holds; `XIAllowEvents`
as core `AllowEvents` and XI1 `AllowDeviceEvents`, acting only on its own
grab; SYNC `SetPriority`/`GetPriority` only for itself or another untrusted
client (`BadAccess` for a trusted one); `XIGetClientPointer` for a window it
may not see as for a missing window (rule 7); the delete forms of XI1
`GetDeviceProperty` and XI2 `XIGetProperty`, which need `SET_PROP` on the device
(`BadAccess`); GLX `VendorPrivate` and `VendorPrivateWithReply`, whose handler
already accepts only a fixed list of vendor codes and answers
`GLXUnsupportedPrivateRequest` to the rest (`glx.rs:1298`, `:1626`); plan S2
lists the accepted codes with their site checks. SYNC `ListSystemCounters` lists every descriptor, `IDLETIME*`
included (static); their values stay denied.

### 2. Objects

`ChangeSaveSet` (core and XFIXES) naming a trusted window: `BadAccess`, as
Xorg's manage-access check on the window.

| Object | Untrusted client may |
|---|---|
| Its own or another untrusted client's | everything the site allows today |
| A trusted client's (any resource kind, its windows' properties, the client itself) | nothing, except the ancestors, window-manager check and XSETTINGS exceptions (rule 7) and event selections, accepted without the events it may not have (rule 4) |
| The root window | only the requests in the root table of plan S2 (rule 3); `GET_PROP` without `SET_PROP`, so `GetProperty` with `delete` is denied (`props.rs:1423`); `ChangeProperty` and `DeleteProperty` succeed without effect, since SDL 2 exits on an error when it copies text, except for `_QT_GET_TIMESTAMP`, which Qt writes and waits for; `ADD` only for core `CreateWindow` and `ReparentWindow`; `REMOVE` only for `DestroyWindow` of its own child |
| The default colormap (TrueColor, `colormaps.rs:536-615`) | `USE`; `READ` of colours; `ADD` for the `Alloc*` requests; `REMOVE` for `FreeColors`; never `WRITE` or install |
| Server-owned RANDR outputs, CRTCs, providers, modes | `READ`/`GET_ATTR` of configuration only, without EDID (amendment 8). This covers a Present `target_crtc`, a `READ` as in Xorg (`present_request.c:130`) |
| `SERVERTIME` counter | `READ` |
| `IDLETIME*` counters, the Composite overlay window, any other non-root server-owned window or pixmap | nothing |
| A trusted window manager's frame around its own window | as any trusted window, plus `REMOVE` for `DestroyWindow` of its own child |

`REMOVE` on a parent is decided by the request (`ctx.request()`), so an
application can destroy its own window inside a trusted frame
(`windows.rs:2501`) while `DestroySubwindows` on the root or a frame stays
denied (`windows.rs:2558`).

**No trusted window inside an untrusted window.** A trusted client's
`CreateWindow` or `ReparentWindow` whose parent is an untrusted window is
denied by the policy (`ADD` on the parent, an exception to the trusted fast
path) with the layer's `BadAccess`. Untrusted clients cannot place windows in
trusted windows other than the root (`ADD` denied), and cannot move trusted
windows. So every descendant of an untrusted window is untrusted, and
operations on an untrusted window's subtree — unmap, resize and gravity,
`DestroySubwindows`, `IncludeInferiors` drawing, damage, structural events,
redirection, disconnect — reach only untrusted windows.

**References across trust.** An untrusted client cannot name a trusted resource
in any request: every operand is checked, a GLX `share_list` included
(`glx.rs:571`, `:1454`). The other direction is not stopped by the trusted fast
path, so it has its own rule:

- A trusted client that names an untrusted window as the destination gives it
  those pixels; that is its decision. Drawing on a trusted window or the root with
  `IncludeInferiors` does not name it, and stops at the untrusted window (Pixels).
- A background or border pixmap keeps feeding the window after the request. One
  owned by a trusted client and set on an untrusted window
  (`ChangeWindowAttributes`) is accepted, and the window uses the default fill
  instead, as for inheritance (Pixels).
- An untrusted GC or Picture keeps its tile, stipple, alpha map and clip mask for
  that client's later drawing. A trusted client cannot change one at all
  (`SET_ATTR`: `ChangeGC`, `CopyGC`, `ChangePicture` and the like, and the text
  requests whose font items change the GC): `BadAccess`,
  an exception to the fast path like `ADD`. No application changes another
  client's GC or Picture.
- An untrusted SYNC alarm keeps its counter, and its owner reads the value: a
  trusted client cannot change one (`WRITE`), as with a GC.
- A trusted cursor or colormap on an untrusted window is accepted: its contents
  cannot be read through the window.
- Composite accepts one Manual redirect per window. An untrusted client's, on its
  own window, never makes a trusted client's fail: both stay, or that client could
  keep a compositor from redirecting the screen. Every other pair answers
  `BadAccess`, as in Xorg, which hides Composite from untrusted clients.

Plan S2 lists every request that stores a reference to one object in another and
maps each to one of these.

### 3. Root

The root rights apply only to the requests the S2 root table names: reading
its attributes and geometry, naming it as the drawable of `CreateGC`, `CreatePixmap`,
`CreateColormap` and `QueryBestSize` (every program does), configuration reads of RANDR
and XINERAMA, XFIXES `SelectSelectionInput`, SYNC `CreateFence`, RENDER `QueryFilters`,
`ListInstalledColormaps`, `GetProperty`/`ListProperties`, `QueryTree` and
`TranslateCoordinates` (filtered, rule 7), `QueryPointer`, `XIQueryPointer`, creating top-level
windows, reparenting its own window to the root, destroying its own child of
the root, `ChangeProperty`/`DeleteProperty` (without effect but for one atom, rule 2), `XIGetSelectedEvents`, selecting `PropertyChange` and `StructureNotify` for the root itself,
RANDR `SelectInput` for screen and output changes, and the sends of rule 5.
Every other request on the root — among them GLX `CreateWindow` and
`MakeCurrent`/`MakeContextCurrent`/`SwapBuffers` (`glx.rs:373-388`, `:781`),
Present `Pixmap`, `NotifyMSC`, `SelectInput` and pixmap notifies
(`present_ext.rs:1809`, `:1986`), Composite redirects and `NameWindowPixmap`,
XI1 `GetSelectedExtensionEvents`,
passive grabs (`grabs.rs:1404`, `:2074`) — is denied, except that event
selections follow rule 4.

### 4. Events delivered to an untrusted client

An event reaches an untrusted client only when it is about the client's
objects or is input routed to it, and never carries trusted data.
`Device(_)` and `Global` subjects are denied except where this list allows
them by type:

- **Selecting on trusted windows, the root included:** accepted, as Xorg accepts
  it (`Receive` is in `SecurityResourceMask`, `security.c:81-83`). The events this
  list and rule 7 allow there are stored; the rest are dropped from the mask or
  class list before the exclusive check and storage (amendment 5), so they deliver nothing, never
  stop an event's propagation, take no exclusive class and appear in no mask a
  trusted client reads. The request's own validation errors are unchanged.
  Only core `SubstructureRedirect` and `ResizeRedirect` answer `BadAccess`, as in
  Xorg, which asks for manage access. SDL 2 and GTK 3 select XI2 events on the
  root when they start, and an error there can end them.
- **Input:** core, XI1 and XI2 device events only through natural routing to
  its own windows or its own grab while the grab holds (rule 6). Raw events
  (XI2 `RawKeyPress` … `RawTouchEnd`) are denied by type whatever the subject,
  including the master raw-key grab leg's fallback (`key_fanout.rs:1481`), with
  one exception: a master pointer's `RawMotion` of Physical cause (rule 6)
  reaches a client that selected it on the root, while that
  client holds an explicit pointer grab whose condition holds. The grab already
  gives it that motion. The selection itself is always accepted and stored,
  since SDL 2 selects before it grabs; the grab is checked at each delivery. Slave copies and any other cause stay denied. SDL 2's
  relative mouse mode needs it.
- **Slave keyboards:** key events of a slave device, XI2 and XI1, are denied. A
  slave has its own focus, `PointerRoot` by default (`server.rs:614`), so its
  copy of a key typed into a trusted window goes to whatever is under the
  pointer (`key_fanout.rs:691`), and selecting for `XIAllDevices` needs no
  device access (`xi/dispatch/events.rs:264`). The client still gets the master
  keyboard's copy, which follows the core focus.
- **Fields of the other device:** in an event delivered under one device's
  condition, the paired device's live fields are cleared when its condition
  fails (amendment 8): pointer coordinates (root and event, `same_screen`
  kept), child and button state in key events while the pointer is outside its
  windows; modifier and group state in pointer events while the keyboard
  condition fails. The same applies to the modifier and group fields of core
  `QueryPointer` and `XIQueryPointer` (`key_fanout.rs:1297`,
  `focus_pointer.rs:546`, `focus.rs:250`), to the `focus` flag of core and XI2
  crossing events (a keyboard field), and to the pointer and modifier fields of
  XI2 Focus events. XI1 `DeviceStateNotify` after `DeviceFocusIn` is built
  through the same filter as `QueryDeviceState`, at delivery.
- **XI2 `DeviceChanged`:** only when its device is a keyboard and the keyboard
  condition holds, or a pointer and the pointer condition holds (amendment 4).
  Enter, Leave and Focus events: only for its own windows.
  `HierarchyChanged` and XI1 `DevicePresenceNotify` describe device
  configuration and are allowed.
- **XKB** (`Device(1)`): `NewKeyboardNotify`, `MapNotify`, `NamesNotify`,
  `CompatMapNotify` always; `StateNotify`, `ControlsNotify`,
  `IndicatorStateNotify`, `IndicatorMapNotify`, `BellNotify`,
  `ActionMessage`, `AccessXNotify`, `ExtensionDeviceNotify` only under the
  keyboard condition.
- **Root:** `PropertyNotify` for root properties, the root's own
  `ConfigureNotify`, RANDR `ScreenChangeNotify` and `RRNotify`, and the
  XSETTINGS `MANAGER` announcement (rule 7). Nothing about the root's
  children.
- **Barriers:** XI2 barrier events are denied by type (an untrusted client
  cannot own a barrier).
- **RANDR:** every `RRNotify` subtype and the initial snapshot are screen
  configuration, allowed as RANDR configuration reads are.
- **Present:** events only about presentations the client issued.
- **SYNC:** `CounterNotify` for its own and `SERVERTIME` counters;
  `AlarmNotify` (`Global`) for its own alarms, which can only watch counters
  it may read (`IDLETIME*` alarms are denied at `CreateAlarm`/`ChangeAlarm`).
- **Exposure:** an untrusted window whose parent is trusted is clipped as a
  redirected window is: its clip is its own shape, never reduced by siblings.
  Uncovering it therefore repaints nothing and sends no `Expose`, and a copy's
  background paint, damage and `GraphicsExpose`/`NoExpose` reply derive from
  that clip, never from another window's outline (`windows.rs:98`, `:3246`,
  `drawing.rs:1374`, `:1442`). Listed in Goals, since a trusted listener on
  that window sees the same.
- **Synthetic events:** rule 5.

### 5. Sending

Untrusted `SendEvent` and XI `SendExtensionEvent`, judged on the metadata of
amendment 3 at every delivery path, including yserver's internal rootless
window manager and the macOS shell:

- To its own or another untrusted client's window: delivered to untrusted
  recipients only.
- To the `InputFocus` or `PointerWindow` destinations: resolved through the
  client's filtered view (a focus it may not see is `PointerRoot`), then as
  above; a `PointerWindow` whose hit window is not one of its windows drops
  the event (core and XI1).
- To the root, core `SendEvent` only, delivered to the root listeners the
  event mask selects (the window manager by `SubstructureRedirect`, other
  clients by `SubstructureNotify`), as X does — the trusted recipients Goals
  list:
  - `ClientMessage`, format 32, message type in the EWMH/ICCCM list
    (`_NET_ACTIVE_WINDOW`, `_NET_WM_STATE`, `_NET_MOVERESIZE_WINDOW`,
    `_NET_WM_MOVERESIZE`, `_NET_CLOSE_WINDOW`, `_NET_REQUEST_FRAME_EXTENTS`,
    `_NET_WM_DESKTOP`, `WM_CHANGE_STATE`; plan S3 closes the list against the
    target applications), whose window field is one of the caller's windows.
    `_NET_ACTIVE_WINDOW` additionally requires the keyboard condition: an
    application may move focus between its own windows, never take it from a
    trusted one. yserver's internal window managers check it again when they
    act on the message. An external window manager cannot recheck it when it
    later calls `SetInputFocus` (trusted), so with an external window manager
    an untrusted `_NET_ACTIVE_WINDOW` is dropped; applications still get focus
    when the user clicks them. With an external window manager the keyboard
    variants of `_NET_WM_MOVERESIZE` are dropped for the same reason: the window
    manager would take the keyboard with nothing left to authorize it. Its
    pointer variants and `_NET_MOVERESIZE_WINDOW` are delivered while the
    caller's implicit grab on that window is active and was started by a
    Physical press (rule 6), checked at send. `_NET_WM_MOVERESIZE` must also name
    that press's button in `data.l[3]`, since another value can start a keyboard
    move, and only one is delivered per press.
    Its cancel (direction 11) is not harmless: marco and muffin end whatever drag
    is in progress, whichever window sent it. GTK 3 sends it when the button's release
    reaches the application, because the window manager had not taken the pointer
    yet. So it is delivered only then: for the window and press of the
    request already delivered, after that button's release went to the caller,
    once, and only while no button or key has been pressed since, so no other
    drag can have started. That grab
    may be gone when the window manager acts, and the server cannot recheck; the
    accepted result is that the caller's own window follows the pointer until the
    window manager ends the move, with the input going to the window manager.
    Dropping them too would leave windows that draw their own title bar (GTK,
    browsers) impossible to drag.
  - `UnmapNotify` whose event field is the root and whose window field is one
    of the caller's windows (ICCCM withdraw).
- To the tray manager, core `SendEvent` only: `ClientMessage`, format 32, type
  `_NET_SYSTEM_TRAY_OPCODE`, opcode `data.l[1]` = 0
  (`SYSTEM_TRAY_REQUEST_DOCK`), icon `data.l[2]` one of the caller's windows,
  and the destination the current owner of `_NET_SYSTEM_TRAY_S<screen>`. This
  is the only allowed send to a trusted window.
- Everything else: dropped (no delivery, `Success`).

The sends to the root are deliberately more permissive than Xorg, which drops
every untrusted `SendEvent` to it: the synthetic bit is set before the check
(`dix/events.c:5571-5587`, layer spec `:303`), so its three-type exception never
matches. Without them an untrusted application could not ask the window manager
for anything.

### 6. Grabs and focus

The conditions, evaluated on the routing the server would do with no grab:
**keyboard** — the effective focus (after resolving `PointerRoot` to the
window under the pointer) is one of the caller's windows; **pointer** — the
window under the pointer is one of its windows. Both fail while a trusted
client holds an active grab on that device, since its input then goes to the
trusted grab (this also stops a warp from moving a trusted drag). The keyboard
condition is always judged on the core focus, whatever device a request names: a
slave keyboard's own focus, `PointerRoot` by default, never satisfies it.

**Entering an untrusted window takes a real pointer motion or click.** A window change
under a still pointer (an untrusted window mapped, raised, moved, resized or
restacked there) does not make the pointer enter that untrusted window: no
crossing events into it, no change of the keyboard's descendant routing (a
concrete focus window whose pointer child becomes untrusted, `key_fanout.rs:1905`,
`xi1_focus.rs:139`) or of the `PointerRoot` target, and the pointer condition
does not yet hold for it. Everything happens at the next real pointer motion
or button press, as if the window had appeared then (amendment 11): a click goes
to the window the user sees under the pointer. This keeps keys from moving to an
untrusted window without the user, including through a focus-follows-mouse
window manager reacting to a crossing. Moving out of an untrusted window under
a still pointer happens at once, as today. An untrusted warp counts as a tree
change, not motion: a warp into an untrusted child of a trusted focus frame
does not move keyboard routing into it. This also
holds between untrusted windows: an application's own menu that opens under a
still pointer is entered at the next motion or click. While entry is held, if the window
the sprite is held on stops being viewable, the sprite moves to the deepest
viewable trusted window under the pointer (at worst the root), with the usual
crossing events.

**Input provenance.** Every pointer and keyboard sample entering the core
carries its cause, set where the backend decodes it:
- *Physical* — a device or native motion, key or button event the user made
  (libinput; native mouse-move, key and button messages; rootless `PointerMotionLocal`, `PointerRelative`).
- *Boundary* — a native or host enter, leave, refresh, capture or
  activation-time position, a compositor enter, a tree change (rootless
  `PointerEnter`/`PointerLeave`, AppKit and Win32 entry and
  capture positions, Wayland pointer enter and leave).
- *Warp* — a client warp, with the client.
- *Injected* — XTEST, XIT.
- *Replayed* — queue playback and `AllowEvents` replay keep the original
  sample's cause.

**Queued input keeps its target.** Input frozen by a trusted synchronous grab
is played back to whatever has the focus or the pointer by then
(`key_fanout.rs:758`, `pointer_fanout/xi1.rs:755`), which may be an untrusted
window that did not have it when the user typed. The rule is one invariant: a
played-back copy reaches an untrusted client, or activates its passive grab,
only if the event, routed when it was stored, was meant for an untrusted
window. "Meant for" is judged like this:

- The passive grab that intercepted the event is ignored, since its owner may
  hand the event on. An explicit grab is not: what the user typed or clicked
  while a trusted client held one was meant for that client.
- A pointer event is meant for the window under its own position, whichever
  window selects for it.
- A key is judged by the core focus, since untrusted clients get no slave copies
  (rule 4). It is meant for the window its delivery walk starts from
  (`key_fanout.rs:1914`), unless that walk delivers to a trusted client. While
  pointer input is queued the server's pointer position is stale, so only the
  focus window counts.
- The motion of an implicit pointer grab, and the release of the button that
  started it, follow the grab as they do live, if the press itself passed.

Any other copy is dropped. Known loss: keys typed while the keyboard is frozen,
either between a click on an untrusted window and the focus change it causes, or
when the focus follows the pointer and pointer input is queued too.

Only a Physical motion or button press completes a held entry. A Boundary or Warp sample never
moves keyboard delivery into an untrusted window. Plan S4 tags each decoder
of KMS and headless named in the coverage inventory; S7 tags the rest.

- **Active grabs** (core `GrabKeyboard`, `GrabPointer`, XI2 `XIGrabDevice`,
  and activation of its passive grabs, amendment 12): master devices only, granted only
  while the device's condition holds. A refused grab answers `AlreadyGrabbed`
  in its reply, not an error, except on a slave device, which answers `BadAccess`; the request's own validation errors and statuses
  come first. Synchronous
  modes are treated as asynchronous, so an untrusted grab never freezes a
  device. `confine_to` naming a trusted window answers `BadAccess`, as Xorg.
  Naming one of the caller's own, it confines the pointer only if the pointer is
  already inside it and the keyboard condition holds too; otherwise the grab is
  granted unconfined. The same is decided when a passive button grab activates
  (`pointer_fanout.rs:1919`). Confinement never moves the pointer: if the window
  is moved, shrunk, reparented or closed away from it, confinement ends instead.
  Where motion is clamped (`pointer_fanout.rs:875`), an untrusted confinement whose
  window no longer holds the pointer's previous position is ended, which covers
  every such path. It also ends with the grab, and as soon as the focus leaves
  the caller. A window manager shortcut is not enough to free the user, since the
  caller may also hold the keyboard; see "Escape" below. A grab is released, through the normal ungrab path with its events,
  whenever the server is about to consult it and its device's condition
  fails: before routing an input event of that device, before arbitrating
  another client's grab request (`grabs.rs:1742`), and before a focus change
  computes its focus-event mode, judged on the incoming focus
  (`focus_pointer.rs:278`). In that last case the release's `NotifyUngrab`
  events come first and the new focus's `FocusIn` has mode `NotifyNormal`
  rather than `NotifyWhileGrabbed` — the trusted event order a window manager
  sees when it moves focus away from an untrusted grab owner. That covers focus
  moved by the window manager (`focus_pointer.rs:235`), `PointerRoot` focus
  following the pointer, and windows mapped, moved or reparented under a
  still pointer.
  `ChangeActivePointerGrab` checks the device (amendment 7). For untrusted
  callers only, `XIGrabDevice` requires a viewable grab window, as the core
  grab does.
- **Escape.** Ctrl+Alt+F1 to F11 always frees the user. On KMS the input thread
  already takes these keys before any grab or client sees them
  (`input/hotkey.rs`), whether or not the server may switch VT. They now also
  end every active grab and confinement held by an untrusted client; trusted
  grabs are not touched. The key of the current VT does only that. An untrusted
  client whose grab ended this way gets `AlreadyGrabbed` for active grabs, its
  passive grabs do not activate and it cannot confine, until the user
  makes a Physical button press in one of its windows; otherwise it could grab
  again at once. S7 gives each other platform its own escape before it offers
  SECURITY.
- **Implicit pointer grab** (master, XI2 slave and XI1 device implicit grabs
  alike) from a button press in its own window: the
  initiating button's motion and release keep going to it, as for any client
  (a drag the user started there), and the grab ends at that button's release
  whatever other buttons are down (`pointer_fanout.rs:3294`). Presses and
  releases of other buttons are routed as if no grab existed, and their state
  is cleared from the drag's motion and release events.
- **Activation by yserver's window managers** (plan S7, with those platforms):
  the rootless (`rootless/seat.rs`,
  `topology.rs:417`) and macOS (`shell.rs:441`) window managers give focus to
  an untrusted window only on user interaction with it (a click or a
  platform activation the user caused) or under the keyboard condition, never
  on map: an untrusted window is shown without native activation or key
  window status (Windows without `SetForegroundWindow`/`SetActiveWindow`,
  `windows/rootless/shell.rs:604-611`; macOS without `activate` and
  `makeKeyAndOrderFront`, `macos/rootless/shell.rs:463-470`), and a state it
  requested before mapping (fullscreen, maximized) or later is applied
  without activating the window unless the user is interacting with it. On
  Windows that covers every state path: maximized on map (`shell.rs:600`),
  entering and leaving fullscreen (`:752`, `:766`) and maximize and restore
  (`:847`); `ShowWindow` has no maximize that does not activate, so plan S7
  sets the placement with `SWP_NOACTIVATE` or an equivalent.
  Native focus the platform or compositor gives on its own is honoured, as a
  trusted window manager's `SetInputFocus` is. They execute an untrusted client's window-management requests
  (activation, `_NET_WM_MOVERESIZE`, `_NET_MOVERESIZE_WINDOW`) only while the
  user is interacting with that window: a pointer-driven move or resize
  requires a live press of the requested button on that window, whose native
  capture it owns; a keyboard-driven one requires the keyboard condition and no
  pointer button down, so it never ends another window's capture or drag;
  activation requires a live press on it or the keyboard condition. Which of
  the two a request is follows from the native command it would run, not from
  the message's direction: a pointer direction with a button outside 1–255
  decodes to button 0 and runs the keyboard loop (`rootless/wm.rs:399`,
  `windows/rootless/shell.rs:888`), so for an untrusted client it is dropped. The check is
  made where the command takes effect, before any native side effect such as
  releasing mouse capture (`windows/rootless/shell.rs:820`, `:886`). They
  also ignore an untrusted window's `WM_TRANSIENT_FOR` when it names a
  trusted window, for placement and for native parenting (`rootless/wm.rs:272`),
  so a dialog's placement does not reveal a trusted window's geometry; an
  inferred popup parent (`rootless` inference, Wayland fallback parent) is
  never a window of the other trust. Each decoded work item records the
  requesting client, its trust and the gesture facts (the press's window and
  serial; on Wayland the seat serial records its window), so the
  execution-time check has them. This is an explicit
  exception to the layer's exemption of deferred rootless work (layer spec
  `:545`).
- **Passive grabs:** only on its own windows, on master devices; XI2
  `XIAllDevices` (0) and slave devices denied (layer spec `:856-860`).
- **Slave devices:** `GET_ATTR`, `GET_FOCUS` and listing; live state (XI1
  `QueryDeviceState`, XKB `GetState`) only under the conditions above, that is,
  the core focus.
- **Warp** (core `WarpPointer`, `XIWarpPointer`): only under the pointer
  condition, and the final position after clamping must be in one of its
  windows (amendment 7); else the layer's denial. An untrusted warp is not
  user activity: it does not reset idle time, wake DPMS or the screen saver
  (`pointer_fanout.rs:1116`), or trigger a native pointer lock
  (`rootless/lock.rs:105`). An untrusted warp stays local on every backend:
  it is not applied as a native warp on Windows or macOS (`surface/platform.rs:1130`,
  `macos/rootless/shell.rs:691`), so no outside pointer, idle state or echo
  motion changes.
  Motion and crossing events the warp generates
  carry the warp's origin and reach untrusted recipients only (a trusted frame selecting motion over the client's window does not
  receive them, `fanout.rs:235`).
- **Bell** (core, XKB `Bell`, XI1 `DeviceBell`): only under the keyboard
  condition.
- **`QueryKeymap`:** the layer's zeroed reply unless the keyboard condition
  holds.
- **Focus setters:** the target check of amendment 7 allows only a target that
  is one of the caller's windows, while the keyboard condition holds. On
  denial: core `SetInputFocus` keeps the layer's "focus unchanged,
  `Success`"; XI1 `SetDeviceFocus` and `XISetFocus` answer `BadAccess` for
  the whole request. `None`, `PointerRoot` and `FollowKeyboard` are denied.

### 7. Invisibility

An untrusted client may learn a trusted window's XID — the window manager
publishes them in root properties and its frame is the parent of the client's
window. Learning the number is accepted; every operation on it is denied, except
the three below.

- **Its own ancestors.** On a trusted window that is an ancestor of one of its
  windows (its own, not another untrusted client's), the client may use `GetGeometry`, `GetWindowAttributes` (aggregate
  masks filtered) and `QueryTree` (children filtered), and name it in
  `TranslateCoordinates`, `QueryPointer` and `XIQueryPointer` (reply filtered as
  below). Java AWT and Tk walk this chain to find the frame's size; GTK 3 walks it
  down from the root to find the window under the pointer, and LibreOffice exits on
  an error there. It learns the frame's geometry and attributes, never its properties,
  pixels or events. The right follows the tree: a reparent ends it.
- **The window manager's check window.** On the window named by the root's
  `_NET_SUPPORTING_WM_CHECK`, provided its own `_NET_SUPPORTING_WM_CHECK` names
  itself, the client may `GetProperty` of that property and `_NET_WM_NAME`,
  decided by atom before the property lookup (amendment 16). yserver's own window manager
  included (`rootless/wm.rs:107`). SDL 2 reads it when it starts and tolerates
  only `BadWindow`.
- **QueryTree:** children owned by trusted clients are left out (amendment 7).
  The parent field is unchanged.
- **TranslateCoordinates and pointer queries:** the hit test skips windows the
  client may not see, so `child` is the topmost visible child, never a hidden
  one and never `None` because of one (`direct_child_at`,
  `windows.rs:3830-3832`). `XIQueryPointer`
  ignores the request's device id today, for every client
  (`xi/dispatch/focus.rs:153`), and keeps doing so; its device check does not
  deny an untrusted caller, so a trusted window that is not an ancestor answers `BadAccess`;
  then, when the pointer condition fails,
  the reply is filtered (amendment 8), as core `QueryPointer`'s is. Both use
  the filtered hit test.
- **Conditional restacking:** `TopIf`, `BottomIf` and `Opposite` in an
  untrusted `ConfigureWindow` or `CirculateWindow` test overlap only against
  windows the client may see (`window.rs:621`, `windows.rs:2162`).
- **Focus replies:** `GetInputFocus`, XI1 `GetDeviceFocus` and `XIGetFocus`
  are allowed; the focus field is filtered (amendment 8): a window the client
  may not see is reported as `PointerRoot`, core and XI1 `revert_to` as
  `PointerRoot`, and XI1's focus time as `CurrentTime`. `FollowKeyboard` is
  resolved to the keyboard's focus before filtering, in XI1 and XI2.
- **Aggregate masks:** `all_event_masks` of any window it may read (the root
  included), the setup root's `current_input_masks` and XI1
  `GetSelectedExtensionEvents`' all-clients list include only untrusted
  clients' selections (amendment 8; `windows.rs:3490`, `run.rs:4100`,
  `xi/dispatch/events.rs:859`). The setup reply is built before the client is
  registered and possibly before the policy is active, so its filter uses the
  trust pinned in the connection's admission (`setup_thread.rs:177`).
- **Errors before checks:** where a site validates state of a trusted object
  before its access check (`SetInputFocus`, `SetDeviceFocus` and `XISetFocus`
  viewability, `NameWindowPixmap` redirection, `composite_damage.rs:275`,
  XFIXES `CreateRegionFromGC` and `CreateRegionFromPicture`), the access check
  runs first for an untrusted caller. Trusted order unchanged. Plan S2 lists
  every such site.
- **`ListInstalledColormaps`:** trusted colormaps are left out.
- **XSETTINGS:** a window is the XSETTINGS window while it is the current owner
  of an `_XSETTINGS_S<n>` selection (amendment 6). On it the untrusted client
  may `GetProperty` of `_XSETTINGS_SETTINGS` (decided by atom before the
  property lookup, so an unrelated existing property and an absent one both
  answer `BadAccess`), select `PropertyChange` and `StructureNotify`
  (amendment 5), and receive `PropertyNotify` for that atom (amendment 4) and
  `DestroyNotify`. After the window stops owning the selection, only its final
  `DestroyNotify` is still delivered, if the client had selected it. The root
  `MANAGER` `ClientMessage` is delivered when `data.l[1]` is an
  `_XSETTINGS_S<n>` atom and `data.l[2]` is that selection's current owner.
- **Reply-field inventory:** plan S2 lists every reply and event field that
  carries another client's window XID (core, XI, RANDR, Composite, XFIXES,
  Present, SHAPE) and marks each filtered or accepted as a number.

## Accepted side channels

Within "content, not existence", these are known, accepted and documented in
the HLD. Each reveals only that a trusted object or listener exists, or a
coarse state; none carries trusted content:

- XIDs of trusted windows (root properties, the frame as parent).
- Exclusive selection conflicts: selecting `ButtonPress`, `SubstructureRedirect`
  or `ResizeRedirect` on its own window, or XI1 exclusive classes, fails when a
  trusted client (typically the window manager) already holds them
  (`windows.rs:1794`, `xi/dispatch/events.rs:722`).
- Restacking: whether a `ConfigureNotify` follows a raise of its own window
  depends on a hidden trusted sibling above it.
- A no-op `ChangeWindowAttributes` with no values on a trusted window succeeds.
- Held input state: a key or button still held from a trusted window appears
  in `QueryKeymap` or the button mask once the condition holds; XI2 scroll
  valuators carry their accumulated value.
- Focus given by a trusted window manager: a trusted `SetInputFocus` to an
  untrusted window (for example a window manager that focuses every newly
  mapped window) is the trusted client's decision and is honoured, as in
  Xorg. Rule 6 only stops untrusted clients and yserver's own window
  managers from moving focus without the user.
- Which slave device was used last: a master's classes change on a slave
  switch, visible in `GetPointerMapping` and device class replies.
- Auto-repeat of a key the user still holds after focus moves to an
  untrusted window (the user is holding it while that window has focus).
- Outside the client model, documented: the build-gated XIT test input, the operator's recording
  sink, and window titles and icons shown natively (an untrusted client can
  name its window like another application).
- Selection ownership and its changes, displacing a trusted owner, and the
  native clipboard bridges (Non-goals).
- Timing: when the client receives focus, crossing and exposure events, and
  the server's response time.

## Limit of input isolation: deceptive overlays

This is not a side channel but real input reaching an untrusted client. An
untrusted window that shows nothing over a trusted one (`InputOnly`, or fully
transparent with an ARGB visual) receives the clicks and, with `PointerRoot`
focus, the keys the user meant for what they see. The server cannot tell what the
user sees, and Xorg does not prevent it either. **Protection against it depends
on a trusted window manager or compositor** that controls the placement of
untrusted windows, and an override-redirect window escapes even that. The HLD and
the man page say so.

## Pixels

Protections apply only when the reader is untrusted:

- An untrusted client's reads (`GetImage`, `CopyArea`, `CopyPlane`, RENDER, cursor
  and GLX sources, Present copies) never return a trusted pixel, whatever the
  window tree, the compositor or an allocation failure do.
- What a trusted compositor and the screen show stays right.

**What leaks today.** On KMS every window has its own storage until an ancestor is
redirected (`portable/windows.rs:1714`, `paint_target.rs:517`). Then it paints
into the ancestor's, next to that ancestor's other descendants, and reads resolve
there (`draw.rs:2580`). Separately, a window without a background is seeded from
its parent (`portable/windows.rs:2048`).

**Separate storage, chosen over censored reads (2026-12-29).** Two throwaway
prototypes were built on master `38da81ea0` and measured headless:

- **A, separate storage:** the untrusted window keeps its own storage under a
  redirected ancestor, and is copied into the ancestor's.
- **B, censored reads:** it keeps painting into the ancestor's storage, and its
  reads return only its own visible region, as Xorg's `XaceCensorImage` does for
  `GetImage`.

B was preferred if it closed every read path. It does not: when a trusted client
draws on its frame with `IncludeInferiors`, the pixels land in the storage that
the frame and the untrusted window share, inside the window's own region, where no
read can tell them apart. With A the two storages are separate, so the drawing
stops at the window.

| | A | B |
|---|---|---|
| Leak probe, 40 window states x 25 read paths | 0 | 0 |
| Cases outside that probe | 0 | `IncludeInferiors` (7 of 7 operations), the border of a trusted sibling above, a background not painted when the window redirects its own children |
| Picture | right; what an unmapped child leaves in a parent without background is what Xvfb leaves | overdraws a trusted sibling's border |
| Applications under marco (xterm, GTK, SDL, Firefox) | right | right |
| Lines, over what both need | +1307 -50, 99 places | +1139 -310, 150 places |
| Image memory, 20 windows of 1000x800 with 10 children | 318 MiB | 311 MiB, as without either |

Of B's leaks the first is part of the design; the other two are fixable. The probe
says nothing about two of the 25 paths, glyphs with a window as source, because
yserver draws nothing for them. What both need, "No inheritance across trust" and
marking the clients, is another +771 -92 lines. A's count includes support for
trusted windows inside untrusted ones, which rule 2 forbids, so S5 leaves that out.

Time per operation of an untrusted window of 1900x1000 under a compositor, in
microseconds, median of 3 runs; "neither" has only what both need:

| Operation | AMD integrated: neither / A / B | NVIDIA RTX 5060 Ti: neither / A / B |
|---|---|---|
| Fill 300x200 | 12 / 21 / 12 | 16 / 18 / 16 |
| Scroll the whole window | 792 / 1000 / 719 | 475 / 215 / 288 |
| `PutImage` 256x256 | 420 / 66 / 421 | 537 / 77 / 538 |
| RENDER composite from the window | 23 / 18 / 548 | 26 / 16 / 258 |

For trusted clients, A measures the same as master. A's costs are the fills and the
scroll on the integrated GPU. The prototype left these for S5:

- rule 4's Exposure, not built;
- a real screen: everything ran headless, on lavapipe and on both GPUs;
- a window reparented between a trusted and an untrusted parent, other pixel
  formats and allocation failure, not tested.

- **Own storage.** Every untrusted window whose parent is trusted (a
  top-level window, or a window in a trusted frame) gets its own storage from
  the backend (amendment 10), composited into its parent as a redirected
  window is today. Its untrusted descendants paint into that storage, as
  inferiors of a redirected window do. The implicit storage is invisible to
  the protocol: Composite state, `NameWindowPixmap` on a window no client
  redirected (`BadMatch`), and trusted compositors' view are unchanged.
- **A trusted client's drawing stops there.** Drawing on a trusted window or the
  root with `IncludeInferiors` reaches trusted inferiors as today, and never an
  untrusted window's storage. Its result is therefore not seen over untrusted
  windows, for instance the outline a window manager draws on the root while
  moving a window. Xorg shows it, and lets the untrusted client read it.
- **Framed windows under a compositor.** When a trusted ancestor is redirected (a
  window manager's frame, a panel holding a tray icon), the compositor reads the
  ancestor's storage, so the window's storage must be copied into it, clipped as
  the window is there, before the compositor is told of the damage and before any
  read or export of the ancestor's storage. Xorg does this for every
  Automatic-redirected child (`compPaintWindowToParent`,
  `composite/compwindow.c:733-756`), and not for a Manual one, whose damage it
  does not track (`composite/compalloc.c:634-637`). yserver has no such pass:
  today an inner redirect leaves the window black under a compositor
  (`windows.rs:734-739`). Plan S5a adds it for Automatic redirects, as in Xorg and
  for any client; S5b applies it to implicit storage, which counts as Automatic
  here too. A window a client redirected Manual is not copied. It goes one way
  only, never back into the window's storage. The copy also runs when the
  ancestor's storage is allocated, so a compositor started later finds the
  window's content; today that seeding skips a child with its own storage
  (`portable/redirect.rs:407`). And the window is then shown only through that
  ancestor: the scene walk, which still visits the children of a Manual-redirected
  window (`scene/walk.rs:961`), must not draw it a second time.
- **The ancestor's storage when the child changes.** The child clips its ancestors
  as an Automatic-redirected window does, so what it uncovers is the ordinary
  exposure of the windows below it, in the ancestor's storage:

  | Child | Ancestor's storage |
  |---|---|
  | moves | the vacated area is exposed: background painted, `Expose` sent; the child is copied whole at its new place |
  | unmaps, is destroyed, or is reparented out | its whole area is exposed; a copy still pending is discarded, before the child's storage is released |
  | resizes or changes its shape | the area lost is exposed; the area gained is copied |
  | is covered or uncovered by a sibling | covered: not copied there; uncovered: that area is copied |
  | ancestor resized, or its storage reallocated | the child is copied whole |

  Every row damages the ancestor over the changed area, after the pixels are
  there. No pixel of the child survives outside its present clip. S5a's tests are
  this table.
- **Its lifetime** follows the window, not Composite: a viewable untrusted window
  with a trusted parent has storage, whoever redirects it. A compositor's redirect
  takes over the presentation of that storage, and its unredirect or disconnect
  gives it back; neither removes it (`redirect.rs:312`,
  `process_disconnect.rs:358`, `:578`). `ReparentWindow` across a trusted and an
  untrusted parent allocates or releases it, though viewability does not change
  (`redirect.rs:410`). Composite and DAMAGE answers are decided by client
  redirects alone, never by the presence of storage (`damage_fanout.rs:465`,
  `composite_damage.rs:233`). One function answers whether a
  window has storage and in which mode, and every before and after comparison
  uses it. For clipping it counts as an Automatic redirect, so windows below are
  still clipped by it (`clip_list.rs`, `split_universe`).
- **Allocation failure** fails closed, on map, reparent and resize. Today a
  failed allocation leaves the window painting into its parent
  (`redirect.rs:205`, `paint_target.rs:517`). For an untrusted window, painting
  by it and its descendants is discarded, reads return the default fill, and
  neither its parent's storage nor direct scanout is ever used.
- **Scanout.** A window with implicit storage is presented through composition,
  as a redirected window is today, never by direct scanout. An untrusted Present
  does not change another window's direct scanout, tearing or variable refresh
  except by covering it.
- **No inheritance across trust.** An untrusted window takes nothing from a
  trusted window: background `None` and `ParentRelative` with a trusted
  ancestor, `CopyFromParent` border tiles from a trusted parent
  (`window.rs:97-105`, `:318`), `ParentRelative` tiles
  (`pixmap_props.rs:168`), backing seeding on allocation, reallocation and
  release (`portable/windows.rs:270-325`, `:2056-2061`, `:2412-2422`,
  `portable/redirect.rs:874`, `:884`, `:982`, `:1166`), stale backend
  backgrounds after `ReparentWindow` (`windows.rs:854`) or paint inhibition
  (`windows.rs:265-275`) use the default fill instead.
- **Consequence.** An untrusted client's readable storage — its windows'
  storage, its pixmaps, `NameWindowPixmap` of a window it redirected, and
  its Present and GLX buffers — holds only untrusted pixels, and trusted coverage
  never shapes what it reads. `IncludeInferiors` reads and draws from its windows
  reach only untrusted windows (rule 2).
- **RENDER sources.** Sources from its windows — repeat, transforms,
  trapezoids, triangles, glyphs, cursors — sample only that window's own
  storage (`portable/render_ops.rs:956`, `:1555-1960`), and shared caches are
  keyed so one reader's samples are never served to another
  (`portable/render_ops.rs:235`).
- The root and the Composite overlay are not readable at all (rule 2).
- **No export.** With MIT-SHM and DRI3 hidden, no pixel storage leaves the
  server as a shared handle for an untrusted client. The read paths are core
  `GetImage`, `CopyArea`, `CopyPlane`, RENDER sources, cursor sources, GLX
  reads and Present copies, on windows, pixmaps and `NameWindowPixmap` names.
- **Other platforms.** Wayland, macOS and Windows use the same renderer
  (`XBackend<P>`) with another presentation, so the mechanism is shared, but each
  presents windows natively and none is covered until its own tests pass (S7).

One test per read path: an untrusted client cannot obtain a trusted client's
pixels, and what it reads of its own window does not change when a trusted window
covers it.

## Existing bugs fixed here (plan S1)

1. **New-resource validation.** Every handler that creates a resource checks,
   for every client, that the XID is in the client's range and unused before
   the creation access check and before insertion, else `BadIDChoice`, at the
   point of the request where Xorg has `LEGAL_NEW_RESOURCE`: where Xorg
   validates operands first, their errors still win (`NameWindowPixmap`,
   `composite/compext.c:237-255`). Confirmed missing in MIT-SHM `Attach`
   (`xshm.rs:164-188`); also MIT-SHM `AttachFd` and `CreateSegment`, DRI3,
   Composite, SYNC, RENDER, GLX, Present, XFIXES regions
   (`shape_xfixes.rs:795`) and the partial `xid_in_use` sites
   (`colormaps.rs:144`, `:207`, `gc_pixmap_cursor.rs:144`, `render.rs:1067`,
   `shape_xfixes.rs:2219`). DAMAGE `Subtract` today inserts a region when a
   nonzero `parts` names none (`composite_damage.rs:783-839`), creating a
   resource with no XID validation; as Xorg (`damageext.c:411`), a nonzero
   `parts` must name an existing region (`BadRegion` for an ID naming no
   region) that the caller may write (the layer's policy error otherwise,
   layer spec `:316`), both checked before any damage is consumed. Existing regions used as outputs
   keep working. S1 inventories every creation
   handler. Separately, in plan S2 and for untrusted callers only, GLX `CreateWindow`
   also requires its backing window to exist, and the effective backing is authorized at every
   use (`glx.rs:769`, `:1182`).
2. **MIT-SHM `Attach` permissions.** As Xorg's `shm_access`
   (`Xext/shm.c:310-370`), for every client: `shmat`, then
   `shmctl(IPC_STAT)` on the segment now attached, its permission bits checked against the peer's uid and
   gid, world bits when the peer has no credentials (TCP), `BadAccess` on
   refusal, after detaching. Every attach is checked; Xorg skips the check for a
   segment some client already attached. A client forwarded by `ssh -Y` still reaches yserver with the local
   `ssh` process's credentials, so the check cannot tell it from a local one;
   untrusted clients do not see MIT-SHM at all.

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
- **Reference count and timer** (`security.c:531`, `:964-987`): the timer
  starts at generation and stops at the first reservation. Live clients and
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
  failed setup releases the reservation; a reservation from an earlier server
  generation is ignored.
- **Revocation** (explicit or timeout, `security.c:186-218`): remove the
  cookie; send `AuthorizationRevoked` to each subscribed client with that
  client's own sequence number (subscribers are trusted, as only trusted
  clients reach `GenerateAuthorization`; the event passes `receive` with a
  `Global` subject); take the set of retained clients admitted by it, then
  close every live client admitted by it through the core's pending-operation
  cleanup (`disconnect_with_pending_cleanup`), honouring its close-down mode,
  and free the resources of the retained clients taken first. A subscription
  ends with its subscriber's connection.
- **Reset:** generated credentials are discarded.
- **Generated cookies and the `-auth` file:** the server remembers, for its
  whole process lifetime, every cookie value it generated. A file reload, on
  reset included, never admits a remembered value as a file cookie; the filter
  runs inside the loaded result, so a file whose entries are all filtered does
  not become an empty-file open (`auth.rs:229-243`). A remembered value that is
  no longer valid (revoked, expired, discarded) is refused outright, before
  host-access fallback. Generated cookies match before file cookies and carry
  their generation, so a stale match cannot meet a newer generation's
  credential (`auth.rs:617-631`).
- **A generated cookie must not be in the server's `-auth` file.** That memory ends
  with the process: if `xauth generate` wrote into the file the server reads, a
  restarted server would admit the cookie as an ordinary, trusted one. The
  documentation states a separate file as a requirement (`xauth -f FILE generate
  ...`), with the reason. The history is not written to disk. `ssh -X` already
  uses a file of its own.
- **Transports:** generated cookies authorize where file cookies do; the XDMCP
  TCP session-only rule is unchanged. A cookie that is not a remembered
  generated value may still reach host access for an allowed Unix peer; the
  expiry tests use a peer without that fallback.
- **Byte order:** the server-wide byte-swap decision applies; the reference
  comparison runs Xvfb configured to accept the same byte orders.

## Documentation (plan S6)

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
    `XAUTHORITY=FILE app`. `FILE` must not be the server's `-auth` file. On Windows the bundled `yserver-xauth` does not
    implement `generate`; the recipe names a compatible `xauth`.
- What an untrusted client can and cannot do, the hidden extensions and what
  their absence costs (no shared memory or GPU for a local application), with the selection and drag and
  drop limits stated as in Non-goals.

## Coverage inventory

The rules were checked against a code-derived inventory, not only against
review findings, so the spec's coverage can be re-checked mechanically. Four
axes, each enumerated from the code:

1. **Requests.** Every request of core and the 14 visible extensions, from
   xcb-proto, against rule 1's classes (472 requests; the inventory was made
   for 551, and the 79 of the hidden extensions are out). Plan S2 turns it into
   the classification table; an unlisted request is Denied.
2. **Events and input.** Every generation and delivery site (734 sites:
   fanout, propagation, grabs, freeze and replay, crossings, focus, synthetic,
   XI1, XI2, XKB, RANDR, XFIXES, DAMAGE, Present, SYNC, selection, barriers)
   and every place a backend feeds input to the core.
3. **Backends.** The rootless boundary (`WmRequest`, `RootlessEvent`,
   `HostRequest`, `RootlessInput`), the `Backend` trait, every native
   activation, capture, warp and lock call on Windows, macOS and Wayland (S7).
4. **Resources and lifecycle.** Pixel read and export paths, shared server
   resources, XID allocation, setup, credentials, disconnect, retention,
   timers and server-wide settings.

Sites of the hidden extensions stay in the inventory only where a trusted
client uses them on an untrusted object. Each site maps to a rule above, an
accepted side channel, or a Non-goal; plan S2 commits the inventory beside the classification table, and a new request,
event or backend entry point is added to it with its rule.

## Testing

### Isolation catalog

Rows run in-repo through `process_request` with an untrusted admission (S2 to
S5b) and with real tools in the S6 run against yserver and Xvfb 26.1 (built
with SECURITY). Expected outcomes follow the layer's denial table and the
amendments.

| Vector | Operations | Expected for untrusted |
|---|---|---|
| Pixels | `GetImage` root / trusted window / own window covered by a trusted one, `xwd -root`, `import`, `NameWindowPixmap` of a redirected own window, Present from own pixmaps, RENDER repeat/transform/trapezoid/glyph/cursor sources from own window, `IncludeInferiors` reads and draws, a trusted client's `IncludeInferiors` drawing (fill, line, arc, `PutImage`, `CopyArea`, RENDER fill and composite) on its frame and on the root, a trusted sibling with a border above, mapped or restacked, a window that redirects its own children, `NameWindowPixmap` read after unredirect or resize or used as a background, overlay window, `ParentRelative` and border under a trusted frame, a trusted pixmap set as its background; the same after a trusted compositor redirects, unredirects and disconnects, and after reparenting into and out of a frame; a fullscreen untrusted Present, with and without tearing; a window too large to allocate, on map and on resize | `BadAccess`/`BadMatch` or own pixels only; never trusted pixels; own content unchanged by trusted coverage |
| Global input | XI2 raw on root and via own grab (`RawMotion` during its own grab works), `QueryDeviceState` and `GetState` on a slave keyboard while a trusted window has focus, `confine_to` after the focus leaves, `XIAllDevices` key selection on a window under the pointer while a trusted window has focus, live and played back, root selections, passive grab on root, XKB `GetState`/`GetNamedIndicator`/`GetDeviceInfo`, `ExtensionDeviceNotify`, `DeviceChanged` and `XIQueryDevice` while a trusted window has focus, pointer fields in key events and modifier fields in pointer events, `IDLETIME` alarms, XFIXES cursor, barriers, motion history, grab kept after focus or pointer moves to a trusted window (WM focus, `PointerRoot`, window moved under the pointer), sync grab, second button during a drag, warp into a trusted window, warp-generated motion to a trusted frame, untrusted window mapped under a still pointer with `PointerRoot` focus or a trusted focus frame, warp resetting idle or taking a pointer lock, `_NET_WM_MOVERESIZE` without a button held, with button 0 or 256, or in keyboard mode while another window is being dragged, keys and clicks frozen by a trusted grab and played back after the focus or pointer moved to an untrusted window (also with both devices frozen, through a second sync grab, and after `UngrabKeyboard` or `UngrabPointer` of an explicit sync grab) | denied, neutral, cleared, released or never delivered |
| Injection | `SendEvent` keys to a trusted window, to own window selected by a trusted client, to `InputFocus` with trusted focus; root `ClientMessage` with a foreign type or naming a trusted window; `_NET_ACTIVE_WINDOW` while a trusted window has focus or with an external window manager; `UnmapNotify` naming a trusted window; tray dock naming a trusted icon or via XI | dropped |
| Others' data | `GetProperty`, `ListProperties`, `GetWindowAttributes`, `GetGeometry` on trusted windows; property writes; EDID output properties; events selected on them; `ListInstalledColormaps`; `all_event_masks` of own window with a trusted listener; setup root masks | `BadAccess`; absent; selection accepted and nothing delivered; omitted; filtered |
| Others' existence | `QueryTree` root, `TranslateCoordinates`, `QueryPointer`/`XIQueryPointer` over a trusted window, focus queries with trusted focus and `FollowKeyboard`, `xwininfo -tree`, `xprop -id` from `_NET_CLIENT_LIST`, `Expose`/`GraphicsExpose` under a trusted window | omitted / visible-only child / cleared / `PointerRoot` / `BadAccess` / none |
| Destruction | `KillClient`, `DestroyWindow` and `DestroySubwindows` on root, frame or trusted window, `_NET_CLOSE_WINDOW` naming a trusted window | `BadAccess` / dropped |
| Server and devices | every Denied member of rule 1; root requests outside the root table | denied |
| Trusted into untrusted | trusted `CreateWindow` and `ReparentWindow` into an untrusted window | `BadAccess` |
| Hidden extensions | each of the 10: `QueryExtension`, `ListExtensions`, one request to its major opcode, over a local socket, loopback TCP and remote TCP (DRI3, MIT-SHM `AttachFd` and `CreateSegment`, VidMode mutators); the same from a trusted client | absent; omitted; `BadRequest`(0); works |
| XSETTINGS | `_XSETTINGS_SETTINGS` read and tracking; `MANAGER` announcement; another property of that window; reads after the manager gives up the selection | works; works; `BadAccess`; `BadAccess` |
| Own windows | click, passive button grab and drag out of its own window through a window manager's sync grab and `ReplayPointer`; a key through a sync key grab and `ReplayKeyboard`, with the pointer over a trusted window too; a click, without motion, on its own menu opened under the pointer; destroy own window inside a trusted frame; geometry, attributes and tree of its own frame; the window manager's check window; EWMH root messages naming own window; `_NET_ACTIVE_WINDOW` between own windows; tray dock; default-colormap alloc and free | works |
| Input details | `RawMotion` selected before the grab, then grabbed; a pointer and keyboard grab with confinement, then Ctrl+Alt+F of the current VT, an immediate new grab, and one after a click in the window; the same with a trusted grab; `_NET_WM_MOVERESIZE` twice in one press, and with a press injected by XTEST; its cancel during another window's drag, without a request, twice, and after the release reached the caller | delivered only during the grab; freed, refused, granted; trusted grab kept; one delivered, none; only the last delivered, once |
| Compatible replies | an event selection on a trusted window, then the same event for its trusted owner and parent, and an exclusive class selected there by a trusted client; RANDR `SetScreenConfig` on own window, `SetCrtcConfig`, `SetPanning`, XI1 `GrabDevice`; a grab refused by its condition; `SetCloseDownMode(RetainPermanent)` and disconnect; `confine_to` with the pointer outside; an active `confine_to` whose window is then moved, shrunk or reparented away, followed by motion; slave and injected `RawMotion` during its own grab; an absent and an existing property of the check window; a trusted `ChangeGC` and `CopyGC` into an untrusted GC | accepted, trusted delivery unchanged; failed status, nothing changed; `AlreadyGrabbed`; resources freed; pointer never moved; not delivered; same `BadAccess`; `BadAccess` |
| Selections (known) | paste from trusted into untrusted; copy from untrusted into trusted; drag and drop | works; fails; fails |

### Functionality

Real applications run from S2 on, not only in S6: each plan's PR runs the list
below, as far as its rules reach, in vng (KMS on a virtual GPU) with the test-only
untrusted admission, and records what broke. That admission exists only in test
builds. Beyond the list it covers what the rules touch: SDL 2 relative mouse mode,
windowed and fullscreen; Java AWT; Tk, with `send`; dragging a GTK window and a
browser by their own title bars.

Under an untrusted cookie, without X errors a trusted run does not show:
xterm, a GTK 3 and a GTK 4 application (theme from XSETTINGS), a Qt 6
application, an SDL application, Firefox, Chromium, a Wine application and
`glxgears` (software). The run uses a reparenting window manager, without a
compositor, and with one that draws translucent windows, running before and
started after the application. They take their fallback when a hidden
extension is absent (below). Compared with Xvfb 26.1, which
is expected to fail some.

Preliminary runs, 2026-12-27, hiding extensions in discovery only, with local
clients and none of this spec's rules:

- **Real yserver, NVIDIA and AMD.** With the 14 visible, `glxgears`, an EGL
  client, gtk4-demo, `mpv --vo=gpu`, Firefox and Chromium (WebGL and video) and
  a Wine program with a child OpenGL window all ran and drew. Hiding Present as
  well kills clients that load NVIDIA's OpenGL or Vulkan library, on either
  card: it sends `PresentSelectInput` without checking, and libxcb closes a
  connection that sends a request for an absent extension. Hiding Composite as
  well leaves the Wine child window mostly black.
- **Patched Xvfb 26.1, no GPU, the 14 minus Present and Composite.** xterm,
  Nemo (GTK 3), qBittorrent (Qt 6) and an SDL 3 program also ran.

Known costs of the hidden ten: rendering falls back to software where the
client needs DRI3; Chromium refuses WebGL on software OpenGL unless started with
`--ignore-gpu-blocklist`; Chromium drops video frames on NVIDIA; mpv dies if it
falls back to VDPAU with NVIDIA's VDPAU library, which uses DRI3 unchecked.

Hiding an extension must not change what else the client is offered: disabling
Composite in the server removes its ARGB visual and blanks GTK 4 windows, so the
visuals an untrusted client sees stay the same.

### Protocol

Each attribute and error of `GenerateAuthorization` in Xorg's order,
`QueryVersion`, `RevokeAuthorization`, revoked event and its sequence, timer
from generation, stop at first use, restart at last release and expiry,
retained clients releasing their reference, revocation closing live and
freeing retained clients, self-revocation, the setup commit point, reset
discard, `-auth` reload (same generation and after reset) not promoting a
generated cookie, a revoked generated cookie not falling back to host access.
Byte comparison with Xvfb 26.1 with assigned ids, extension bases and cookie
bytes normalized.

### Trusted unchanged

The full suite passes unmodified, except tests that pinned the two existing
bugs' behaviour or the missing copy of S5a; with the policy inactive no check runs; a trusted
RECORD future-clients session keeps recording across activation.
`ListExtensions` gains SECURITY.

Test-size rule applies: one check per table row, tests at most 3× production
per plan.

## Plans (one PR per part)

- **S1 — existing bugs.** New-resource validation and MIT-SHM `Attach`
  permissions, one commit each. Independent of the policy.
- **Pixel prototypes.** Done 2026-12-29 (Pixels): separate storage.
- **S2 — policy, visible extensions, objects, invisibility.** Three plans in two PRs, S2a with S2b and then S2c: S2a, the policy and
  request classification (amendments 1, 2, 14, 15, rule 1); S2b, objects, the root and
  references across trust (amendment 5, rules 2 and 3); S2c, invisibility and reply
  filters (amendments 6 to 9 and 16, rule 7). Together: Amendments 1, 2,
  5, 6, 7, 8, 9, 14, 15, 16 and 17, without the parts named under S3, S4 and S6;
  `SecurityPolicy`, activation, pinned trust; the visible list, the
  classification table and the root table, with no `SendEvent` right yet; rules
  1, 2, 3 and 7, with rule 6's
  keyboard and pointer conditions, which they read; the GLX `CreateWindow`
  backing rule for untrusted callers; the inventory.
- **S3 — events and sending.** Amendments 3 and 4, with the synthetic-event
  exception to the trusted fast path and the root sends; amendment 8 for the fields of
  delivered events; rule 4 except Exposure; rule 5; the XSETTINGS events of
  rule 7 (`PropertyNotify`, `DestroyNotify`, `MANAGER`).
- **S4 — grabs, focus and input provenance.** Amendments 11, 12 and 13, and the
  warp, `ChangeActivePointerGrab` and focus-setter sites of amendment 7, with rule
  7's error order for the focus setters; the rest
  of rule 6 on KMS and headless: decoders, queued input, confinement, raw motion.
- **S5a — the copy into a redirected ancestor.** Xorg parity for Automatic
  redirects, independent of the policy: the storage of an Automatic-redirected
  window is copied into its nearest redirected ancestor's, clipped, before the
  damage is reported, before the ancestor's storage is read, and when it is
  allocated, and the scene walk does not draw it twice.
- **S5b — pixels.** No inheritance across trust; amendment 10, own storage
  presented through S5a's copy; `IncludeInferiors` drawing stopped at untrusted
  windows; and rule 4's Exposure, which is only correct once a window has its own
  storage.
- **S6 — protocol and credentials.** SECURITY dispatch and discovery, generated
  credentials, the `RevokeAuthorization` site of amendment 7, commit point, timer, revocation, reload provenance, docs, and
  the real run (catalog and functionality) with `xauth generate` and
  `ssh -X localhost` on one machine, yserver headless plus one KMS run. SECURITY
  is offered only on KMS and headless; elsewhere the extension is absent, so no
  untrusted credential can be issued.
- **S7 — the other platforms.** Rootless on Wayland, macOS and Windows: input
  decoders, native activation, yserver's window managers, which recheck the
  messages of rule 5 when they act, and presentation. Each platform offers SECURITY
  when its own isolation tests pass.

Until S6 production cannot create an untrusted client: S2 to S5b merge inert
(except the `BadLength` order of amendment 14, the length check of RANDR
`SetCrtcConfig`, and S5a, which changes Automatic redirects for every client),
and their tests mark a client untrusted through a test-only admission. Each of
them adds its rows of the isolation catalog.

## Open questions

Points for the plans, from review:

- S2: the PR 5 tests that
  pin an absent property's answer change with amendment 16; the failed status of
  each remaining XI1 request.
- S3: what toolkits get when they select on a concrete slave device; the active
  pointer grab does not record its button today, nor whether the press was
  Physical, which S3 needs before S4 tags the input.
- S4: how a grab is granted without its `confine_to`.
- S5a: whether an area uncovered by `DestroyWindow` or by XFIXES
  `SetWindowShapeRegion` is painted today inside a redirected ancestor; reading
  the code says it is not, and the table in Pixels needs it.
- S5b: the cost of fills and scrolling on an integrated GPU, measured again with
  the real code.

- Whether GTK3's startup `XkbGetState` probe tolerates the denial when its
  window is not focused; measured in S4, answered by a neutral reply if not.
