# Access control layer

Status: approved by the maintainer on #320. Complete: PRs 1 to 5 of the series
are implemented (see the series table), and PR 5 closes it. SECURITY, first
planned here as PR 6, is now a series of its own (see "SECURITY is its own
series").

## Why

Discussion #123 asks how to manage permissions between X clients. The
maintainer sets the direction: an access control layer means checks on what
connected clients may do, the near use case is SECURITY, and the eventual goal
is application isolation, with groups of cooperating clients, controlled access
between groups and explicit privileges for the WM, compositor and trusted
session services. Permissions such as clipboard access, input capture and input
injection will eventually be granted by a trusted session broker, with yserver
enforcing the grants.

Today a connected client can read another client's window, listen to the
keyboard, inject input and read properties and selections. The checks that
exist are setup authorization, a transport gate on three extensions, and the
two access decisions #321 added for the host list. Nothing in yserver can
answer "may this client do this operation on this object?", so any future rule
would have to add its own scattered checks, and one missed site is a hole.

This spec defines the layer and a series of smaller PRs shaped around one
concrete use case: untrusted SECURITY cookies, as `ssh -X` requests them. The
SECURITY policy's rules get their own spec; this one fixes what they rest on.

## Goals

- One interface that answers that question, consulted on behalf of a client at
  every operation SECURITY and Xnamespace both control.
- Several policies apply together, and any of them can deny.
- A policy can see what it needs to decide without yserver growing a new check
  signature for each policy.
- Checks never block, and a grant can be scoped and revoked later.
- With no policy installed, every byte a client observes stays the same,
  including error precedence.
- Tests prove each check site really denies, using an installed test policy
  through the production dispatcher.

## Non-goals

- The session broker, prompting, polkit and portals. Only the properties in
  "Checks never block" and "Scoped, revocable grants" are in scope.
- Client isolation and Xnamespace policies. The interface must not block them.
- SECURITY's rule tables, which belong to that policy's spec.
- **Selection checks and mediation. Clipboard isolation stays explicitly
  unfinished after this series:** an untrusted client is not protected from, or
  prevented from, selection transfers by anything specified here. Mediating them
  will need an interface other than plain checks.
- Rewriting operations in PRs 1 to 5: property filters, virtual roots, renamed
  selections, image censoring, `forcedBG`. Each needs its own interface later.
  This does not leave untrusted clients unprotected: no untrusted credential
  exists before the last PR of the SECURITY series, which has a gate on these
  protections, below.
- Who may connect: #321 owns that.

## Reference model

Line references to Xorg in this spec are to xorg-server 21.1.24 unless
another source is named.

XLibre (Xorg-derived) has XACE plus separate callback lists. These are the ten
hooks both SECURITY and Xnamespace register, which set this spec's scope:

| Hook | Decides |
|---|---|
| Resource | a client's access to a window, pixmap, GC, etc.; also creation |
| Property | access to a window property |
| Send | a client sending an event to a window |
| Receive | a client receiving an event |
| Extension access | whether an extension is visible in discovery |
| Extension dispatch | whether an extension request may run |
| Server | server-global operations (font path, grabs, access control, etc.) |
| Client | access to another client (KillClient, X-Resource) |
| Device | read, change, focus, grab, use of an input device |
| Client state | notification of connection lifecycle |

The XACE selection hook and the screen and screensaver hooks are left out:
neither consumer registers them. Xnamespace handles selections through a
filter, which is a non-goal here, as is any selection check in this series.

## Design

### The interface

A new module `crates/yserver-core/src/access.rs` defines a trait with one
method per hook, each defaulting to allow, and an answer type:

```rust
pub enum Decision { Allow, Deny(DenyError) }
```

`DenyError` is the X error the policy would like reported, such as `BadAccess`
or the `BadValue` Xnamespace uses to conceal a client. It only says which error;
the site decides whether a denial becomes an error at all.

### Several policies at once

The server holds an ordered list of policies, empty by default, with an ordinary
installer method. A check asks them in order and stops at the first `Deny`,
whose error it reports. `Allow` means only "this policy does not object": no
policy can override another's denial, and there is no "grant" answer. Order
therefore changes only which error is reported, never whether the operation is
allowed. There is no environment variable and no `cfg(test)` in production bodies.

Check helpers return `Allow` without a dynamic call when the list is empty, the
same null-list shortcut XLibre has, so the hot paths pay a branch.

Lifecycle notifications go to every policy in order, including policies that
denied something.

Privileges for the WM, the compositor and session services are recognized by
each policy they matter to, inside that policy. A policy that grants the WM
something only stops objecting itself; it never overrides another policy's
denial.

### Surviving a reset

The list lives beside the host list, in `ServerState.host_access`, whose handle
`reset.rs` already carries into the fresh state with the new generation. There is
no second carry-over path. `run_core` assigns that handle at startup
(`run.rs:2127`), and that assignment must keep policies installed before it.

### Checks never block

A check is a synchronous call that answers immediately from state the policy
already holds. It performs no I/O and waits on nothing. A grant that needs the
user is denied for now; asking is the broker's job, outside this call, and the
client retries or observes the grant later. The core loop runs these calls
inline, so a policy that waits stalls every client: this is a contract on policy
authors that the signature expresses, returning a `Decision` and never a future
or a pending state.

### Scoped, revocable grants

The layer stores no grants and no decisions. Each check reaches the policies, so
a grant withdrawn from a policy's own state applies from the next check. No site
caches an `Allow` beyond the operation that asked, and the receive check runs at
each delivery, so a revoked client stops receiving.

Scope is the policy's business: every check says which client, object and mode
it concerns, which is what a grant needs to be scoped by. A revocation does not
undo what a past check allowed, such as an active grab or an existing selection
of events on a window; a future broker that needs that gets its own operation.

### What a policy can see

Every check method receives a read-only context along with the facts in the table
below. Policies need ownership, root identity and atom names to decide at all,
and they must not hold references into server state between calls.

| Through the context | Source today |
|---|---|
| Owner of a checked object, including retained, colormap and extension resources | a resolver for this context, below |
| Creator XID and owner of a retained displayed cursor | recorded for the host cursor until the backend destroys it |
| Whether a window is a root window | screen state |
| Atom name | atom table |
| A client's peer identity | `ClientState.peer` (#321) |
| How a client was admitted | new, below |
| Opcodes of the request being run, if any | dispatcher |
| Input focus, time of last user input | server state, added only with the policy that reads them |

Advertised descriptors such as RENDER `PictFormat`s are not checked. They are
static server tables without an owner or `ResourceKind`, so a policy cannot
distinguish one client's use from another's. A cursor can remain displayed
after its XID is freed; its retained host cursor keeps the creator's XID and
owner until the backend destroys that cursor. KMS can retain a cursor through
references the core does not track, including a grab cursor, the root default,
or an animated cursor's frames. Existing cursor release points sweep records
whose host cursor is neither core-referenced nor reported alive by the backend.

Server objects are still policy-visible targets: system SYNC counters and
RANDR outputs, CRTCs, modes and providers are asked with owner `SERVER_OWNER`,
so a real client's request on one is checked. This follows Xorg's RANDR
resource lookups (`randr/rroutput.c:478`, `randr/rrcrtc.c:1160`,
`randr/rrmode.c:339-358`, `randr/rrprovider.c:153`). GLX context tags, screens, visuals and FBConfigs are not
resources and are not checked.

**Arbitrary-resource operands.** SYNC `SetPriority` / `GetPriority` resources
and `XISetClientPointer` / `XIGetClientPointer` use a resolver that searches every policy-visible
resource kind. It checks the core-store kinds first, in this order: `Window`,
`Pixmap`, `Gc`, `Font`, `Cursor`, `Picture`, `GlyphSet`, `Dri3Syncobj`. It then
checks the remaining kinds in `ResourceKind` order: `Colormap`, `Region`,
`PointerBarrier`, `SyncCounter`, `SyncAlarm`, `SyncFence`, `Damage`,
`PresentEventSelection`, `ShmSegment`, `GlxContext`, `GlxDrawable`,
`RecordContext`, `RandrOutput`, `RandrCrtc`, `RandrMode`, `RandrProvider`. The
first match wins if the same id appears in more than one store. An unresolved
id is not asked and keeps today's behavior. `KillClient` continues to use
`resource_owner`'s narrower lookup, in its existing order; a colormap or an
extension-only id therefore answers `BadValue` before any access check, as
today, although Xorg's `dixLookupClient` accepts it.

**GLX window alias.** Xorg registers a GLXWindow also under the X window's id
(`glx/glxcmds.c:1192-1195`), so `MakeCurrent` / `SwapBuffers` on that X id ask
`WRITE` on the GLX drawable. yserver keys GLX drawables by the GLX id only
(`CreateWindow` does not validate or track the X window), so the same X id
asks `GET_ATTR` on the core window. The `MakeCurrent` release form with
context 0 asks nothing.

The remaining differences from Xorg are in what installed policies are asked
about: `SetCounter`, `ChangeCounter` and `DestroyCounter` on a system counter
answer `BadAccess` before the policy is asked (Xorg asks first, but the client
sees the same error); Present `SelectInput` with mask 0 and a new event id asks
`CREATE` for a selection Xorg would not allocate.

The context is built only when the list is not empty. Handlers often hold a
mutable borrow of their client when they reach a check, as `handle_list_hosts`
does, so the plan must show that each site can lend server state read-only; a
site that cannot takes the facts it needs out first.

**Ownership.** `resource_owner` does not cover colormaps or extension stores such
as SYNC, and `KillClient` relies on what it returns: broadening it would change
`KillClient`'s `BadValue` with no policy installed. It stays as it is. The context
gets its own resolver, reusing the owner each store already keeps, and the plan
lists one row per checked resource type.

**Objects being created.** The new id has no entry yet, so the resource check for
a creation passes the id, the type and a creation record: its parent window or
drawable where the request names one, and the creating client as owner.

**Which cookie admitted a client.** Not recorded today: `AuthState::check` answers
only allow or reject, in the setup thread. It will also return an admission
record, carried beside `peer` to `ClientState` and shown to the connected
notification:

```rust
pub enum Admission {
    Cookie { credential: CredentialId, source: CredentialSource },
    HostAccess,
    Internal,
}
```

`CredentialId` is stable and opaque for the credential's life, and identifies which
cookie matched when several are loaded; a policy can assign a client to a group by
it and never sees the secret. `CredentialSource` starts as file or session, and
SECURITY adds generated. A client whose cookie failed and whom the host list then
admitted is `HostAccess`. The record never changes after setup.


The modes are the subset of XLibre's `Dix*Access` that the sites use, as a small
bit set. Exact signatures belong in the plan, but each hook must receive at
least this, because the two future policies read it. Every check made while
running a request also receives that request's major and minor opcode, since
Xnamespace tells apart requests that share a mode:

| Hook | Information given to the policy |
|---|---|
| Resource | client, object id and type, mode |
| Property | client, window, property atom, mode |
| Send | sender, target window at this step of propagation, optional device, the event batch |
| Receive | recipient, delivery window if there is one, the event batch |
| Extension access | client, extension |
| Extension dispatch | client (the opcodes are the question) |
| Core dispatch | client, opcode |
| Fail with status | client, the request's opcodes; answers whether, not a `Decision` |
| Server | client, mode (`may_manage_access` and `may_read_access` ask this) |
| Client | client, target client, mode |
| Device | client, device, mode |

**Activity.** `AccessPolicy::is_active(&self) -> bool`, default true, says
whether a policy takes part in checks now. Every check asks only active
policies, and `policies_installed()` means that an active one exists, so an
inactive policy costs nothing and changes no reply. Lifecycle notifications
reach every installed policy: that is how an inactive one learns that it must
become active.

**Core dispatch** runs for the assigned core opcodes, 1–119 and 127, after the
request's length is validated and before its value mask, so `BadRequest` and
`BadLength` keep their precedence. Xorg has no such check: its dispatch check
covers extensions only (`Xext/xace.c:35-48`).

The event hooks have these signatures:

```rust
fn send(
    &self,
    ctx: &AccessContext<'_>,
    sender: ClientId,
    window: ResourceId,
    device: Option<u16>,
    events: &EventBatch<'_>,
) -> Decision;

fn receive(
    &self,
    ctx: &AccessContext<'_>,
    recipient: ClientId,
    subject: EventSubject,
    events: &EventBatch<'_>,
) -> Decision;

pub enum EventSubject {
    Window(ResourceId),
    Drawable(ResourceId),
    Device(u16),
    Global,
}
```

`EventBatch<'a>` borrows an ordered slice of `EventDescription`s; it exposes
event metadata, not encoded bytes, so a client can be denied before the
server encodes its event. `EventBatch` wraps `&[EventDescription]` and exposes
it through `events()`. An `EventDescription` stores `type_code: u8` and
`extension: Option<ExtensionEventDescription>`; extension metadata stores
`major_opcode: u8` and `event_type: u16`. The `type_code` is the core event
type with the send-event bit removed; `event_type` is the extension event code
or XI2 `evtype`. Every XKB event shares one event code, so for an XKB
event `event_type` is its `xkbType`, wire byte 1, whether the server
emits it or a client sends it with `SendEvent`; this is a yserver rule.
For a GenericEvent,
the major opcode is wire byte 1 and the `evtype` is bytes 8–9 interpreted in
the sender's byte order. `describe_wire_event` is the single function that
builds descriptions from wire events: it resolves ordinary extension event
codes by range through the live extension table and reads GenericEvent
metadata from its wire fields. This supplies the event identity policies
need without encoding per recipient. Xorg's SECURITY policy checks the sender
and window once and, if that is denied, denies the whole batch unless every
event in it is an `UnmapNotify`, `ConfigureRequest` or `ClientMessage`
(`Xext/security.c:869-899`). That exception compares the raw type, and core
`SendEvent` sets the synthetic bit before the hook runs
(`dix/events.c:5621`), so it never matches a core `SendEvent`. Xorg's dispatch uses the
extension and `evtype` to identify GenericEvents (`dix/events.c:183-191,
419-435, 459-468`).

### A denial is interpreted by its site

`Deny` does not always mean an X error. As in the reference, each site decides:

| Site | On deny |
|---|---|
| Resource, property, device, client, server on a whole request | the policy's `DenyError` |
| A check per returned entry, such as `XResQueryClients` | the entry is left out and the reply succeeds |
| `ListProperties` property entry | the entry is left out; the reply succeeds |
| Core `SendEvent` or XI `SendExtensionEvent` send check | no delivery; the request succeeds |
| Receive | no delivery and no error |
| Extension access | the extension is reported as absent |
| Extension dispatch | `BadRequest` with value 0, whatever the policy's error. Xorg also answers `BadRequest` (`Xext/xace.c:45-46`), but with `client->errorValue` as the value (`dix/dispatch.c:571-573`); that field is not reset between requests and successful handlers set it (`CreateGC`, `dix/dispatch.c:1559`), so Xorg leaks a stale value. Value 0 leaks nothing |
| Core dispatch | `BadAccess` with value 0, whatever the policy's error |
| A request whose policy answers true to `fail_with_status` | the request's own failed status, or, for a request that has no reply, success without effect |
| `QueryKeymap` device check | when the policy's error is `BadAccess`, the reply with a zeroed bitmap, as Xorg and XLibre give (XLibre `dix/devices.c:2448`); any other error is returned |
| Core `QueryPointer` device check | when the policy's error is `BadAccess`, the reply with child, coordinates and mask cleared, keeping root and same-screen (`dix/events.c:5422`); any other error is returned |
| `GetModifierMapping` device check | an empty map (`dix/devices.c:1793`) |
| The final focus change of `SetInputFocus`, `XISetFocus` or `SetDeviceFocus` | `Success`; focus is unchanged (`dix/events.c:4971`). The XI requests' earlier `SET_FOCUS` lookup is a whole-request check and returns the policy's error |
| XI1 `QueryDeviceState` | the policy's error, as XLibre returns it (XLibre `Xext/xinput/queryst.c:75-84`) |
| An omitted device in `XIQueryDevice` (wildcard), `ListInputDevices` or `XIGetSelectedEvents` | the device is left out and the reply succeeds |
| `XIQueryDevice` `READ` check on a listed device | the device keeps its class metadata, with held buttons cleared and each valuator at its advertised minimum (`Xi/xiquerydevice.c:376,578`) |
| A denied effective MIT-SCREEN-SAVER value operand during activation | the operand is replaced with its neutral value (`None` for a background pixmap or cursor; `CopyFromParent` for a border pixmap or colormap), and saver-window creation continues with the remaining values; no error is reported |
| `MapWindow` | the policy's error, from the request's window lookup (`dix/dispatch.c:912`) |
| `ReparentWindow` remap | `Success`; the window stays unmapped |
| `MapSubwindows` / `UnmapSubwindows` / `CirculateWindow` derived child | the child is skipped; the request succeeds |
| A derived target in `DestroySubwindows` | the loop stops, the remaining children stay unmapped, and the request succeeds (Xorg `dix/dispatch.c:852`) |
| A child of `RedirectSubwindows` / `UnredirectSubwindows` | the child is skipped; its current redirect state stays unchanged, and the request succeeds |
| A Damage object targeted by `DAMAGE Add` | the object is skipped; it does not accumulate the added region, and the request succeeds |
| A matching cursor targeted by `ChangeCursorByName` | the cursor is skipped; its image stays unchanged, and the request succeeds |
| An entry in `XIBarrierReleasePointer` | the policy's error is returned; earlier entries have already taken effect |
| A `ChangeAlarm` counter | the policy's error; fields applied before the counter remain applied, as they do when the counter is missing |
| A Present `Pixmap` / `PixmapSynced` notify window | the policy's error; nothing is presented |

Where a site returns the policy's `DenyError`, it returns both its code and its
value; yserver does not rewrite the value as Xorg's sites do with
`client->errorValue`, and never reads a denial code as a grab or mapping status.
A policy that wants a failed status says so through
`fail_with_status(ctx, client, opcodes) -> bool`, default false. Only the
requests that have such an answer ask it, right after their length check and
before any operand or access check: `GrabServer`; `SetScreenSaver` and
`ForceScreenSaver`; RANDR `SetScreenConfig`,
`SetCrtcConfig` and `SetPanning`; and the eight XI1 requests that answer a grab
or mapping status. `ChangeProperty` and `DeleteProperty` ask it when their
property check is denied.
A policy that wants to keep part of an event selection says so through
`filter_selection(ctx, client, window, kind, mask) -> Option<mask>`, default
the mask unchanged. Core `ChangeWindowAttributes`, XI1
`SelectExtensionEvent`, XI2 `XISelectEvents`, RANDR `SelectInput` and SHAPE
`SelectInput` ask it after the request's own validation and its `RECEIVE` check,
and before the exclusive-selection check and storage. Active policies narrow the
mask in turn. A bit that is dropped is not stored and raises no conflict; `None` answers
`BadAccess` with the window, and for `ChangeWindowAttributes` the attributes
before the event mask stay applied, as in Xorg.
A check authorizes either a whole request or one entry of a list, and the plan
records which for each site. Rewriting is out of scope, but because sites own
their denial, adding a filter or censor beside a check later does not change
this interface.

For a propagating core `SendEvent`, a denied send check at any candidate
window stops the request successfully. If a window has selected recipients
but every selected recipient is denied by Receive, that window counts as a
non-delivery and propagation continues to its parent, subject to the existing
do-not-propagate mask and effective-focus stop. A denied receive check for the
creator selected by a zero event mask is also a non-delivery, but ends the
walk. These rulings follow Xorg's per-candidate send check and successful
early return (`dix/events.c:5622-5630`), its receive-denied input-client path
and delivery count (`dix/events.c:2291-2295, 2377-2433`), and its creator
delivery result (`dix/events.c:2201-2224`).

### Input delivery under denial

Physical input keeps yserver's present routing. This section does not
describe that routing. It states how a Receive denial enters the decisions
the routing already makes. With no policy installed, or with every check
allowed, every decision takes the same inputs as today, and the output is
byte-identical. Where today's routing differs from Xorg's, the difference is
listed at the end of this section and stays out of this series.

**The principle.** Today the input resolvers make decisions from selections
before they write anything:
- whether a selection stops a walk;
- whether one form shadows another for the same client;
- which candidate becomes the implicit-grab owner;
- whether a foreign selector rejects a grabbed walk;
- whether a grabbed walk falls back to the grab window.

Under a policy, a selection takes part in these decisions only if the copy
it would produce is allowed. A denied copy is a non-delivery. It does not
stop a walk, shadow another form, qualify an owner, or reject a grab, and the
decision continues with the remaining selections exactly as it does today.
A denial reopens only the decision it affects. A selection that stops a walk
or shadows another form today without producing bytes, for example because
of detectable-repeat eligibility or XI2 release suppression, still does so.
No copy exists to check, so Receive is not asked. This takes precedence over
the per-form check of grabbed key selectors below: a foreign selector whose
selected form yserver suppresses still rejects the grabbed walk as today.

Each routed delivery attempt gets one Receive result per recipient. That
result feeds the routing decisions and is reused for the write, even when the
write happens later in the same input dispatch, for example an XI2 key copy
that shadows a core copy before its own writer runs. A distinct attempt, such
as a grab-window fallback or a replay, gets a fresh check.

The plan names each decision site. Selection-based decisions take a
Receive outcome. Fixed recipients keep a local check at their existing
fanout. The encoders and the write order stay. A policy denial is a separate
outcome from the fanout result that reports transport failures and
disconnects.

Xorg, unlike yserver, has a single walk per device that tries the next form
at a window only when the previous form returned no delivery there
(`dix/events.c:2897-2930`); a suppressed motion hint counts as a delivery
without bytes (`dix/events.c:2080`). yserver's per-client form shadowing, and its
reopening under denial, are yserver rules.

**Consequences that need a ruling.**
- **Implicit grab.** Receive-denied candidates are removed from each existing
  winner calculation, and the calculation then runs as today, including its
  present handling of transport failures. When the denials leave no
  candidate, there is no implicit grab.
- **Deferred core copies.** A core copy that the existing path defers behind
  the slave pass is checked once, when it is admitted to the deferred output
  of the same input dispatch. The decisions above use that result. The flush
  does not check again and keeps today's slave-before-core order. A copy that
  is written immediately is checked at its write.
- **Focus.** A denial can advance the existing bounded focus walk. yserver
  adds no separate direct attempt at the focus. For a concrete focus, Xorg
  tries the focus directly when its bounded walk delivers nothing, or
  without a bounded walk when the sprite is outside the focus
  (`dix/events.c:4267-4337`).
- **Grabbed key selectors.** Today core and XI2 key selections are merged
  per client to pick the natural target. Each foreign selector is checked in
  the form it selected at the candidate window, and only an allowed one can
  reject the walk. The owner is checked in the grab protocol it would
  receive. Xorg also checks the candidate form before its foreign-client
  rejection (`dix/events.c:2291-2295`).
- **Grabbed key owner.** A grab owner that qualifies through one selected
  form, while the copy actually written in the grab's protocol is denied,
  does not stop the natural walk. If no allowed foreign selector rejects
  the walk, it continues to the next ancestor. If one does, the existing
  rejection applies and delivery falls back to the grab window.
- **Grab window.** At the grab window, with `owner_events` false or as the
  fallback, a denial counts as delivered: the owner gets no bytes and input
  stays captured. As in Xorg, the Receive check comes before the grab mask
  and the core interference guard, so a denial counts as delivered even
  where the mask would have filtered the event (`dix/events.c:4388-4398`).
- **Freeze.** A sync grab freezes on today's triggers. A denial at the grab
  window counts as a delivery for any trigger that depends on one. Xorg
  takes the freeze-next transition only for a delivered key or button event
  that does not deactivate the grab, and a denied grab-window delivery
  counts as delivered there (`dix/events.c:4390`, `4467-4473`). Making that gate
  universal would change output with every check allowed, so yserver does
  not.

**Passive grab activation.** Xorg has no hook on the activating write
(`dix/events.c:3833-3919`). Under this policy every recipient of a
server-generated event is checked, apart from the exemptions in "Who is
checked", so yserver checks the activating event for the grab owner. A denial
drops only those bytes. The grab still activates, a sync grab still freezes
and stores the event, and replay works as it does today. This is a yserver
rule. The grab itself is authorized when it is established, by the device
checks of PR 5.

**Replay and thaw.** Queue bookkeeping, thaw, the choice of event to replay,
and a passive grab matching again are not checked. A RECORD copy emitted
when input is queued follows the event-record rule. Replay and thaw keep
their present routing. A replayed or thawed event is checked again at each
write, under whichever rule above applies there. Xorg's replay rematches
passive grabs below the old grab window (`dix/events.c:1318-1371`). Where
yserver's replay differs from that, it is a routing difference and stays.

**Raw events.** Today's raw recipients, their multiplicity and order, and the
root filters stay. Each copy to a root selector is checked with that root as
its subject, and a denial drops only that copy. The master raw-key grab leg
sends at most one copy to the grab owner. Under a policy, it tries the
owner's root selection first, with the root as subject. On a non-delivery it
falls back to the grab window, with the grab window as subject. The
separately filtered root fanout runs after it, as today.

**Batches.** A batch is checked once for each recipient, and a denial drops
the whole batch for that recipient:
- an XI1 `DeviceStateNotify` chain (`dix/enterleave.c:698-763`);
- an XI1 `DeviceMotionNotify` together with its `DeviceValuator`
  continuations, which Xorg builds as one batch (`dix/eventconvert.c:369`).
An independently selected focus event and a state batch are checked
separately. yserver's two-event smooth-scroll stop goes to the window it
resolves today; a denial drops it there, and the motion walk does not
resume. Ordinary scroll events follow the ordinary walk. In key repeat, the
legacy release and the repeated press are checked independently, keep their
release-before-press order, and keep today's per-client detectable-repeat
eligibility. Xorg emits that release inside the press's delivery attempt
(`dix/events.c:2100`). The stop batch and the repeat rule are yserver rules.

**Notifications.** This covers crossings, focus, barriers, root and COW
`ConfigureNotify`, XI device notifications, and XKB.
- A denial drops that recipient's copy only. The transition chain, the
  device or property change, and the barrier state all continue unchanged.
- A denial does not reopen a shadow among notifications. Crossings keep
  their existing XI2-over-core deduplication, and the local check runs after
  it. A denied XI2 crossing does not expose a core crossing.
- Each copy keeps today's recipients and multiplicity. The grabbed-crossing,
  synthetic XI grab and ungrab, and grabbed-barrier recipients stay as they
  are. Xorg's grabbed barrier event uses the active-grab walk
  (`Xi/exevents.c:1738`); yserver chooses the owner directly.
- The subject is the selection or transition window wherever the producer
  keeps it. That includes the root for the `XISelectEvents` bootstrap and
  the overlay parent's `SubstructureNotify` copy. XI hotplug, mapping,
  device-change and device-property copies that yserver sends once per
  client, including the originator's selected copy, use
  `EventSubject::Device`. Xorg broadcasts XI2 `DeviceChanged` and the
  device notifications once per selecting window (`Xi/exevents.c:3280`).
  Xorg never emits XI1 `ChangeDeviceNotify`: `ChangeKeyboardDevice` returns
  `BadDevice` (`Xi/chgkbd.c:92`). Choosing the device as
  subject keeps today's multiplicity and is a yserver rule.
- Xorg has no Receive hook on grabbed Enter/Leave legs
  (`dix/events.c:4730-4805, 4809-4883`) or on native XKB events
  (`xkb/xkbEvents.c:252`). Under this policy yserver checks both. An XKB
  event has the device as its subject: the device id the event carries,
  which is 1 (`XKB_DEVICE_ID`). Xorg's XKB events carry the master
  keyboard's id, 3, which the XI paths use as their subject, so a policy
  that matches XI device ids must also match XKB's 1. Moving the wire id
  to Xorg's value is a follow-up outside this series. These two checks
  are yserver rules.

**Differences from Xorg that stay.** With no policy installed, yserver
differs from Xorg in the following ways. Each one needs its own routing fix,
measured against Xorg, and stays out of this series:
- Xorg ends a device's walk at the first form that delivers. yserver can
  emit XI2 and core at the same window, for example to a master XI2 key
  subscriber and a different core subscriber (`dix/events.c:2897`).
- The implicit-grab owner. Within its input-client list, Xorg keeps the first
  successful entry that holds `DeviceButtonGrabMask`, or the last successful
  one otherwise (`dix/events.c:2291-2316`). It considers the core window
  owner separately, and that owner stays the winner if no list entry
  succeeds (`dix/events.c:2373-2433`). yserver prefers the window owner among XI2
  candidates at the same window, and gives core precedence over XI2 there.
- Motion hints. Xorg keeps hint state, and a suppressed repeated hint counts
  as a delivery without a write (`dix/events.c:2078`, `4464`, `4745`).
  yserver encodes core motion with detail zero and treats the XI1 hint
  selection as a qualifier; it keeps no hint state. A denial changes no hint
  state.
- An active-grab rejection. In Xorg, a later form can overwrite an earlier
  rejection (`dix/events.c:2924`); yserver's pointer resolver latches the
  first.
- Raw events. Xorg attempts the grab leg before its root filters
  (`dix/events.c:2445-2523`). yserver has no grab leg for raw pointer input
  or for slave raw keyboard input, and skips Xorg's grab filtering of raw
  pointer roots.
- The physical-input walks do not apply the core and XI1 do-not-propagate
  stops.
- Replay rematching, as described under "Replay and thaw".

### Who is checked

Request checks, the send check among them, run only for work done on behalf
of a client request, with two kinds of exception: the receive check also runs
for server-generated output, and deferred work of a client (MIT-SCREEN-SAVER
attributes and RECORD `FutureClients`) is checked for that client when the
server performs it, as described below. Hit testing,
ancestor walks, clipping, damage propagation, reset, disconnect, deferred
completion other than the two exceptions above, and rootless window management run as the server and are not
checked. The internal clipboard bridge is a real client and goes through the
same checks; a policy decides how to treat it. In rootless mode the server's own
XFIXES selection-owner notification for a host-synced selection is checked as
`SERVER_OWNER` with `EventSubject::Global`; a policy that denies it also stops
clipboard sync with the host.

Server-generated events have no sender, so the send check does not run for
them. Their recipients do go through the receive check, except where an
exemption below applies, such as core `MappingNotify`. Xorg's cooked input
does call the send hook with a null client (`dix/events.c:4389`), which
SECURITY ignores (`Xext/security.c:875`). Leaving that call out is a yserver
interface rule. Synthetic core `SendEvent` and XI `SendExtensionEvent` keep
their existing propagation rules.

RECORD `FutureClients` is deferred work of the client that installed the
registration. When a new client is admitted, after its `Connected` notification
and before RECORD adds it or writes `ClientStarted`, the client hook is asked
with the client that installed the registration as the actor and no request opcodes; a denial leaves the new
client out of the context. This deferred check is a yserver rule.

MIT-SCREEN-SAVER attributes saved by `SetAttributes` are deferred work of the
client that installed them. When activation computes the effective values for
the saver window, yserver checks their resource operands as derived targets for
that client. A denied operand is replaced with its role's neutral value, and
activation continues without an error. The deferred-client relationship
follows Xorg's saved `ScreenSaverAttrRec.client` and server-side saver-window
creation (`Xext/saver.c:150-164, 465-564, 846-870`); the effective-operand checks and
neutral replacements are this policy's rule.

### Where the checks go

**Resource.** Not in `ResourceTable`'s getters: `window()` alone has 268
production callers, most of them server housekeeping, and the mutators and
backend-only resources bypass the getters. The check goes at each request's
operand validation, using the existing convergence points where they exist
(`validate_drawable_and_gc`, `validate_drawable_only`, `validate_gc_only`, the
SYNC helpers, `verify_pictures!`), and in the handler otherwise. Operand
validation order is observable, so checks follow the existing order and never
consolidate it.

Operands are not the only targets. When a request acts on objects it derives,
each one gets its own check with the requesting client, as `DestroySubwindows`
does for every child. Traversing to find them stays unchecked server work.
Work run as `SERVER_OWNER` is server work. Subtree descendants that follow an
authorized ancestor's map, unmap, or destroy are consequences, not derived
targets to check.

### Denial with several targets

Whether earlier work survives a later denial is client-visible, so it follows
Xorg, per request. The plan lists every request with several targets and
records its Xorg ordering.

**`DestroySubwindows` keeps the Xorg ordering, policy or not.** Xorg
(`dix/window.c:1104-1124`) unmaps all children first, then checks and destroys
each one in a loop, and a denial stops the loop: the children already destroyed
stay destroyed, the remaining ones stay unmapped but not destroyed.
`ProcDestroySubwindows` ignores that result and returns `Success`
(`dix/dispatch.c:841-853`), so the client gets no error. yserver follows both:

- yserver already has the same shape: it prepares each child, unmaps them in
  bulk, then destroys them in a second loop. The check goes in that loop,
  immediately before each child's destroy, in the order yserver already
  destroys in. With an empty list nothing changes.
- A denial stops the loop. Children not reached keep their window and stay
  unmapped; their prepared destroy is released with no client-visible effect.
- The request succeeds with no error, as in Xorg. XLibre returns the denial as
  an error; yserver does not follow it here.

XLibre also destroys child by child for everyone, so each child's UnmapNotify
comes right before its DestroyNotify, as the protocol describes; Xorg's own
comment admits the bulk unmap departs from it. That is a defensible change on
its own, discussed separately, and nothing in this series depends on it.

A request that checks all its operands before acting, or that has one target,
does leave the state unchanged on denial.

**Receive.** No single function has the client, the event and the window: the
common writer only has bytes. The set that covers delivery is the two fanout
writers, `write_to_client`, the four RANDR emitters and RECORD's device-event
records. The writers' callers state what the event is about through a new
required parameter, so the compiler finds every call site; the RANDR emitters
take it from the selection they serve, and RECORD from the recorded event:

```rust
pub enum EventSubject { Window(ResourceId), Drawable(ResourceId), Device(u16), Global }
```

The callers also make the event available to the policy, which the encoding
closure hides today; the plan decides how, without encoding for a client that
will be denied.

The check follows what a notification means, not how it is buffered. A selected
event appended to the originator's reply, such as `DeviceMappingNotify` in XI,
goes through the receive check, and a denial drops that event and keeps the
reply and the other events. Only a direct result of the request, such as
`GraphicsExpose`, is exempt, since its resource checks already cover it.

Receive denials for redirect notifications (`MapRequest`, `ConfigureRequest`,
`ResizeRequest`, and `CirculateRequest`) count as delivered, so redirection
remains in effect. Xorg returns success from the recipient path when Receive
denies a selected redirect event (`dix/events.c:2560-2585`). Selection events
also go through Receive in yserver for their recipient: the selection owner
receives a `SelectionRequest`, and the requestor receives a `SelectionNotify`.
Xorg identifies those recipients and emits the events in
`dix/selection.c:285-312`; its SECURITY receive hook takes the recipient,
window and event (`Xext/security.c:901-916`), while the selection handler's
direct writes do not call that hook. In yserver's rootless interception, the
server bridge or window manager is the recipient and is checked as
`SERVER_OWNER` before its queue or state is changed; Xorg skips writing a
`SelectionRequest` to a selection owned by `serverClient` and answers the
requestor as if there were no owner (`dix/selection.c:298-303`).

If Receive denies the owner its `SelectionRequest`, the conversion proceeds as
if the selection had no owner: the server writes the requestor's client a
`SelectionNotify` with property `None`, as Xorg does when there is no owner
(`dix/selection.c:305-311`). Without that answer the requestor would wait
forever. That `SelectionNotify`, like the one written when there is no owner,
goes to the client that issued `ConvertSelection` as the direct result of its
own request and is exempt, like `GraphicsExpose`. A `SelectionNotify` the
owner sends with `SendEvent` follows the `SendEvent` rules.

An event with no window, drawable, or device subject uses `EventSubject::Global`.
This includes SYNC alarm notifications and other subjectless notifications
(Xorg 21.1.24 has no DPMS notification). A client denied an `AlarmNotify` does not learn that
the alarm fired and must read its state with `QueryAlarm`; access to the alarm
itself is already a resource check. Core `MappingNotify` is exempt, as in Xorg,
which writes it with no hook: the notification carries no mapping, only that
one changed, and a denial would leave the client decoding input with a stale
keymap. Reading the mappings is a device check of its own. Xorg writes these notifications directly
to their clients (`Xext/sync.c:425-465`, `dix/inpututils.c:71-103`). RECORD receives a check only for records that carry
X events; Xorg's recorder distinguishes delivered events from client protocol
data (`record/record.c:658-794`).

MIT-SHM `Completion` events and `CounterNotify` events that unblock an `Await`
are direct results of the initiating request and are exempt, like
`GraphicsExpose`. Xorg writes SHM completion directly after `ShmPutImage`
(`Xext/shm.c:601-613`), sends Await notifications only to the unblocked
client (`Xext/sync.c:470-510, 609-699`), and treats `GraphicsExpose` as a
critical direct result (`dix/dispatch.c:1718-1756`). Present
`CompleteNotify` and `IdleNotify` delivered to the client that issued the
`PresentPixmap` are direct results of its request and are exempt, like SHM
`Completion`: a denied `IdleNotify` would leave that client unable to reuse or
free its pixmap. yserver's `PixmapSynced` request shares that completion path
and its issuer is exempt the same way. The `CompleteNotify` that answers a
`NotifyMSC` is likewise a direct result for the client that issued the
`NotifyMSC`, whenever it is written: at once, when the target MSC is reached,
or when a clock change completes it early. A denial would leave that client
waiting for a completion it asked for. The existing window and event-mask
selection decides which copies are written at all; among those, each copy
selected by the issuer is exempt, and each copy selected by any other client,
including each of its event IDs, gets its own check. Every `ConfigureNotify`
copy is checked the same way. The subject is the event's window. Xorg writes all three Present notifications to the
selected clients with no check at all (`present/present_event.c:133, 171,
201`); this is a yserver decision, not Xorg behaviour. The legacy event writers in `server.rs`
with no production callers remain out of scope.

Each RANDR notification copy gets its own check: `ScreenChangeNotify` and each
`RRNotify` written to a client for one of its `RRSelectInput` selections. The
subject is the window that selection was made on, so a client that selected on
the root and on a child gets two checks. Its description carries the RANDR
event code, as for any extension event; the `RRNotify` subtype in wire byte 1
is not part of it. A denied copy is dropped, and the configuration change,
timestamps, the other copies and the request's reply are unchanged. Xorg writes
these notifications with `WriteEventsToClient` and no check
(`randr/rrscreen.c:123`, `randr/rrcrtc.c:255`, `randr/rroutput.c:360`,
`randr/rrproperty.c:44`, `randr/rrprovider.c:487`); this is a yserver decision.

The records that carry X events in yserver are the device-event records: the
core key, button and motion event recorded for a context when the server
accepts master input. Each recorded copy gets its own check, with the client
that enabled the context as the recipient, since that connection receives the
bytes, and the master device as the subject: `Device(2)` for the pointer,
`Device(3)` for the keyboard. A denied copy is dropped; the context stays
enabled and later records are written as before. The `StartOfData`,
`EndOfData`, client-started and client-died records and recorded requests,
replies and errors carry no X event and are not checked. Xorg records device
events from `DeviceEventCallback` (`dix/events.c:1164-1181`) and writes them
to the recording client with no Receive check (`record/record.c:234-249`);
this is a yserver decision. yserver does not record delivered events today;
when it does, each recorded copy gets the subject of the delivery it copies.

**Send.** Core `SendEvent` and XI `SendExtensionEvent` are checked at the
request, with the sender, current candidate window, optional device id, and
descriptions of all supplied events. Core propagation checks each candidate
and stops successfully if the sender is denied there; each selected recipient
then gets a Receive check. XI uses the same candidate and recipient rules with
the request's device id. In particular, yserver checks XI sends at every
propagated candidate as required by this policy, while Xorg checks send access
only for the non-propagated XI path (`Xi/exevents.c:2961-2963`). Xorg's core
resolver demonstrates the corresponding per-candidate check
(`dix/events.c:5622-5641`).

**XTEST.** `FakeInput` has no target window, so it is not a send. It is
authorized at admission by the extension dispatch check, and its XI form also by
a device write check, as in Xorg and XLibre, because the input path keeps only
the device and loses the client.

**Property.** The window property handlers use the property hook. XI1 and XI2
device properties use the device hook; RANDR output properties use resource
checks following Xorg's lookup sites. Window property requests that read and
delete, such as `GetProperty` with `delete`, ask for both modes; XI device
properties follow Xorg's modes, given under **Device.** RANDR `GetOutputProperty` and
`GetProviderProperty` requests that read and delete likewise ask `READ | WRITE`
on the output or provider. Xorg asks `WRITE` alone for these RANDR requests
(`randr/rrproperty.c:626`, `randr/rrproviderproperty.c:594-595`); yserver follows the
combined read-and-delete rule. Server writes through `change_property_as_server`
are not checked.

**Extension dispatch and access.** Dispatch has one site in `process_request`,
and access is in `QueryExtension` and `ListExtensions`.

**Server.** `may_manage_access` and `may_read_access` in `process_request/misc.rs`
(#321) ask the server hook before their existing rule, as Xorg's
`AuthorizedClient` does (`os/access.c:1302`, 21.1.24): the hook first, then
`client->local`. Request validation that comes earlier (the invalid-mode
`BadValue`) stays first. With no policy `is_local` still answers `BadAccess`
exactly as before; with a policy installed, a remote attempt reaches it. Other
server sites follow XLibre's call sites.

**Device.** Follow Xorg's call sites (XLibre's where Xorg has none), mapped to
yserver's handlers in the plan, with these rules:

- *The checked device is the one yserver acts on.* yserver has one fixed master
  pair (pointer 2, keyboard 3), the XTEST slaves 4 and 5, and the physical
  slaves; several stores are shared by a master and its slaves (keymap and
  modifier state, keyboard and pointer feedback, motion history, the XKB
  description). Core requests check the master they act on. `XIQueryPointer`
  and `XIChangeCursor` ignore their wire device, so they check master pointer
  2; `XIWarpPointer` validates its wire id and accepts only 2, and checks it.
  The check never names a wire id the server ignores: authorizing an allowed
  slave while the server reads or changes a denied master would authorize what
  it does not do. The same holds for a shared store reached through a concrete
  id: XI1 `ChangeDeviceKeyMapping` validates its wire id and then writes the
  shared keyboard map, so it checks keyboard 3. Every XI1 request that reads or
  writes a shared store checks the master that owns it: keyboard 3 for the
  keymap and keyboard feedback, pointer 2 for pointer feedback and motion
  history. A request that selects per-device state checks that concrete device.
  XI1 `GetDeviceModifierMapping` (`GET_ATTR`, `Xi/getmmap.c:96`) and
  `SetDeviceModifierMapping` (`MANAGE`, `Xi/setmmap.c:108`) check the device
  whose map they use: the concrete device when they read or write its
  per-device map (the nested backend's fallback), keyboard 3 when they use the
  shared map. The setter's busy test is validation
  under `MANAGE` on the device it writes, as upstream (`dix/inpututils.c:137`);
  only when that device is not keyboard 3 and the test still reads keyboard 3
  (its held keys, and the shared map when there is no per-device map) does the
  set also ask `READ` and, for the shared map, `GET_ATTR` on keyboard 3. Pointer barriers
  have one state, routed through pointer 2: `XFixesCreatePointerBarrier` asks
  `READ` on pointer 2 when its device list is nonempty (an empty list asks
  nothing, as in Xorg, `Xi/xibarriers.c:594`), and `XIBarrierReleasePointer`
  asks `READ` on pointer 2 for each entry, aliases 0 and 1 included, in entry
  order (`:903`). This is a yserver rule for its device model.
- *What PR 5 does not promise.* Isolation of a slave from its master where they
  share a store, several masters, a per-client client pointer, and hierarchy
  changes. These need yserver's device model to match Xorg's first (per-master
  sprites, dynamic master pairs, per-device XKB); that is separate no-policy
  work, done only if a client needs it. The two consumers this layer serves need
  neither: SECURITY's device hook restricts only the core keyboard
  (`Xext/security.c:695-716`), and Xnamespace's device hook decides by the
  client's privilege and the request (XLibre `Xext/namespace/hook-device.c`).
  The `XISetClientPointer` device stage stays out until a client pointer
  exists; its client check is below.
- *Enumeration and selection.* `XIQueryDevice` on a concrete device asks
  `GET_ATTR` and a denial is an error (`Xi/xiquerydevice.c:81`); on
  `XIAllDevices` or `XIAllMasterDevices`, and in XI1 `ListInputDevices`
  (`Xi/listdev.c:308`), denied devices are left out. A device that passes
  `GET_ATTR` but is denied `READ` keeps its class metadata, with held buttons
  cleared and each valuator at its advertised minimum
  (`Xi/xiquerydevice.c:376,578`). `XISelectEvents` asks `USE` on every
  concrete device in one pass before any mask changes (`Xi/xiselectev.c:180`); a mask on
  `XIAllDevices` or `XIAllMasterDevices` is stored without a device check, and
  delivery stays under Receive. Xorg repeats the lookup while committing and
  ignores its status (`Xi/xiselectev.c:314`); yserver does not repeat it.
  `XIGetSelectedEvents` asks nothing for ids 0-2 and leaves out denied
  concrete devices above 2 (`Xi/xiselectev.c:394-397`).
- *Grabs* are authorized when they are established, for core, XI1 and XI2,
  with the grab yserver actually stores. Every request asks `GRAB` on the
  device it grabs, plus `FREEZE` when a mode yserver keeps is synchronous, plus
  `FORCE` where yserver keeps a cursor, and on core `GrabButton` when the
  request carries a cursor (`dix/events.c:5815`), although yserver discards it.
  Active grabs (`GrabPointer`,
  `GrabKeyboard`, XI1 `GrabDevice`, `XIGrabDevice`) ask once, after the
  existing request validation and before the grab status is evaluated, as
  Xorg's active-grab helper does (`dix/events.c:5269-5283`). Passive checks
  follow each request's Xorg order: core `GrabButton` asks after cursor
  validation and before `AddPassiveGrabToList` checks foreign conflicts
  (`dix/events.c:5815-5828`, `dix/grabs.c:535`); Xorg's XI1
  `GrabDeviceButton` and `GrabDeviceKey` ask during device lookup before their
  conflict checks (`Xi/grabdevb.c:114`, `Xi/grabdevk.c:112`) and again before
  insertion (`Xi/exevents.c:2518`, `:2574`). yserver combines those XI1
  stages into one grab check after its existing validation and before conflict
  detection; `GrabDeviceButton` has no cursor field. Core `GrabKey` keeps its
  check after foreign conflicts and before insertion (`dix/grabs.c:547`).
  `XIPassiveGrabDevice` checks before its first modifier removal; Xorg resolves
  the device before the modifier loop (`Xi/xipassivegrab.c:102-112`, `:183-218`). It has no
  separate conflict pass. Each asks `GRAB`, plus `FREEZE` when a stored mode is
  synchronous. In yserver, XI1 and XI2 passive grabs ask no `FORCE`; it discards the
  cursor of XI2 passive button grabs, and Xorg's XI2 cursor-bearing stage is
  `Xi/xipassivegrab.c:213` (which adds `FORCE` at `Xi/exevents.c:2513`). An
  XI2 passive button grab's `FREEZE` follows only its own mode, because yserver
  stores its paired mode as async; an XI2 passive key grab stores both modes
  and asks `FREEZE` when either is synchronous. An XI2 passive grab on `XIAllMasterDevices`
  checks the master yserver stores it on; one on `XIAllDevices` is stored as
  selector 0 and can match any device, so it is checked once on
  `XIAllDevices` itself. A per-device grab policy (SECURITY) needs an explicit
  rule for selector 0, since the grab is authorized once on selector 0 and can
  later match any device. A denial fails the whole request with the policy's
  error; Xorg checks per modifier at its lower stage and can fail earlier at
  its concrete lookup (`Xi/xipassivegrab.c:107`). The single check, the
  collapsed stages and the whole-request denial are yserver rules. XI2 passive
  types yserver does not support, and the XI1 modifier device, which yserver
  validates and then discards (Xorg asks `USE` on it, `Xi/grabdevk.c:117`,
  `Xi/grabdevb.c:119`), get no check. An XI1 grab, active or passive, whose
  event-class list contributes a class of the grabbed device to the stored
  mask also asks `USE` on that device, as Xorg does when it builds the class
  mask (`Xi/grabdev.c:185`); classes the existing handlers drop ask nothing.
  Existing resource checks keep their order, except `XIPassiveGrabDevice`,
  which asks the cursor's `USE` before the window's `SET_ATTR`, as Xorg does
  (`Xi/xipassivegrab.c:174,184`). With a policy installed, the XI2 grab
  device check comes after the window and cursor checks and their
  `BadWindow`/`BadCursor`; Xorg checks a concrete device in its lookup,
  first (`Xi/xigrabdev.c:81`, `Xi/xipassivegrab.c:107`). This follows the
  single-check rule above; the plan 2 rows pin the order.
- *Removing grabs.* Active ungrab and allow requests ask `GET_ATTR` on their
  device: XI1 `UngrabDevice` and `AllowDeviceEvents` (`Xi/ungrdev.c:97`,
  `Xi/allowev.c:98`), `XIUngrabDevice` and `XIAllowEvents`
  (`Xi/xigrabdev.c:162`, `Xi/xiallowev.c:89`). Passive ungrab asks `GRAB` on
  the concrete grabbed device: XI1 `UngrabDeviceKey`/`UngrabDeviceButton`
  (`Xi/ungrdevk.c:107`, `Xi/ungrdevb.c:105`) and `XIPassiveUngrabDevice`
  (`Xi/xipassivegrab.c:317`); an XI2 passive ungrab on `XIAllDevices` or
  `XIAllMasterDevices` asks nothing, as Xorg skips the lookup. Leaving out
  Xorg's `READ` on the XI1 modifier device is a yserver adaptation. Core
  ungrab and core `AllowEvents` have no device check. Activation, implicit
  grabs, release, replay and thaw ask no device hook, including the
  server-side lookup Xorg makes on the XI1 implicit path
  (`Xi/exevents.c:3151`); the activating event keeps its Receive check.
- *One check per effective device.* Where Xorg asks about the same master more
  than once in one request, as core `WarpPointer` does (`dix/events.c:3712`)
  and `ChangeKeyboardMapping` does again in its slave pass
  (`dix/devices.c:1856,1869`), yserver asks once for the device it changes: it has
  one warp and one shared map update.
- *XTEST.* Only the XI form of `FakeInput` names a device, and only it asks the
  device hook, with `WRITE` (`Xext/xtest.c:182`; the core form at `:291` asks
  none). Both forms keep the extension dispatch check.
- *Hierarchy.* `XIChangeHierarchy` rejects every mutation today. The device a
  `Remove` entry resolves is checked with `DESTROY`, and an `Attach` or
  `Detach` entry with `MANAGE` (`Xi/xichangehierarchy.c:243,361,393`), before that
  rejection, so a policy sees the attempt. `AddMaster` and later hierarchy
  stages have no operation in yserver and no check.
- *XKB.* `XkbUseCorePtr` (`0x0200`) resolves to pointer 2 for every XKB minor
  with a device mode, following Xorg's `_XkbLookupAnyDevice`
  (`xkb/xkbUtils.c:82`). `XkbDfltXIId` (`0x0400`) resolves to pointer 2 on
  `GetNamedIndicator` and `SetNamedIndicator`, following Xorg's
  `_XkbLookupLedDevice` (`:143`); on keyboard minors Xorg's
  `_XkbLookupKeyboard` (`:99`) treats it as the core keyboard, which yserver
  maps to master keyboard 3. On `SelectEvents`, `Bell`, `GetDeviceInfo` and
  `SetDeviceInfo`, Xorg leaves `0x0400` unmapped; checking keyboard 3 there is
  a yserver rule. `XkbUseCoreKbd` (`0x0100`), yserver's reported XKB id 1 and
  concrete keyboard ids (slaves included) also map to master keyboard 3,
  because yserver has one XKB description; XKB id 1 is distinct from XI's
  selector 1. In the shared path the selector read is bounded; the device
  access check only occurs with a policy. A body shorter than two bytes
  (possible on minors 22, 23 and 25) defaults to keyboard 3. Nested mode asks about the same resolved device
  before its first local effect or forwarding the unchanged selector to the
  host, which interprets it as its own; this proxy admission check is a
  yserver rule.

  On keyboard, Bell and LED requests, `XkbUseCorePtr` resolving to pointer 2
  (and `XkbDfltXIId` on LED minors 15/16) is checked on pointer 2, then answers
  XKB `BadKeyboard` with `XkbErr_BadClass` and error value
  `(0xfe << 24) | selector`, matching Xorg's selector lookup and class check
  (`xkb/xkb.c` `CHK_*_DEVICE`; `xkb/xkbUtils.c:94-162`). The local
  `PerClientFlags` path follows the same class error and uses Xorg's
  `XkbErr_BadDevice`/`XkbErr_BadClass` reasons `0xff`/`0xfe`. `SelectEvents`,
  `GetDeviceInfo` and `SetDeviceInfo` continue operating on pointer 2 without
  this keyboard-class error.

  Inside the XKB handler, each request's length is checked first (the
  extension-dispatch check and an unknown minor's `BadRequest` come before
  it): an exact length for Xorg's
  `REQUEST_SIZE_MATCH` requests, with or without a policy, and the existing
  minimum for the others (none for ListComponents, GetKbdByName and
  SetDeviceInfo, a yserver gap left as is). Then initialization, then the
  device. On the local `PerClientFlags` path a missing device answers
  `BadDevice` before the check and a device of the wrong class answers
  `BadClass` after it. Each request is checked once on its resolved device,
  with Xorg's mode (`xkb/xkb.c`): `GetKbdByName` asks `GET_ATTR | MANAGE`,
  even when it only queries (`:6018`); `PerClientFlags` asks
  `GET_ATTR | SET_ATTR` (`:5802`); `UseExtension` has no device operand. There
  are no secondary checks on slaves, because yserver keeps one XKB
  description.
- *Device properties* follow Xorg's sites: listing asks `LIST_PROP`, reading
  `GET_PROP`, changing and deleting `SET_PROP`, and a read with delete asks
  `SET_PROP` alone (`Xi/xiproperty.c:862,956`).

**Client.** These requests ask the client hook for the client that owns the
operand, live or retained, after the operand's own resource check (resource first,
then client, as in `dix/dixutils.c:270,274`), which keeps
its current resolver and mode: `KillClient` asks `DESTROY` (`dix/dispatch.c:3353`), and keeps PR 3's
narrow lookup and its `BadValue` (`core_loop/process_request/misc.rs:568`); `XISetClientPointer`
asks `MANAGE` and `XIGetClientPointer` `GET_ATTR`; SYNC `SetPriority` asks
`SET_ATTR` and `GetPriority` `GET_ATTR`; `SetCloseDownMode` asks `MANAGE` on the
requesting client itself (`dix/dispatch.c:3430`), before its mode `BadValue`, as Xorg does. `KillClient(AllTemporary)` and
a `None` operand to the XI or SYNC requests ask no client hook. An operand owned
by `SERVER_OWNER` keeps its resource check and asks no client hook. A denied
client operand returns the policy's error; a policy that wants to hide the
client returns `BadValue` itself, as Xnamespace's client hook does (XLibre
`Xext/namespace/hook-client.c:24`). Xorg turns
both XI client-pointer denials into `BadWindow` (`Xi/xisetclientpointer.c:85`,
`Xi/xigetclientpointer.c:70`); returning the policy's full error is a yserver
rule.

X-Resource follows XLibre's `READ` sites (XLibre `Xext/xres/xres.c:192,242,300,431,442`),
over live client id ranges, including unoccupied ids. A singleton request that
is denied returns the policy's error, where XLibre forces `BadValue(xid)`.
`QueryClientIds` leaves denied clients out, even when a specifier names one.

RECORD's client checks are a yserver rule: Xorg has none in `record/record.c`.
Each client a context records asks `READ`. An exact client base or a valid real
XID that is denied fails `CreateContext` or `RegisterClients` with the policy's
error; a real XID keeps PR 3's resource check before it. `CurrentClients` and
`AllClients` leave denied clients out. `UnregisterClients`, `GetContext` and the
recorded stream keep their existing checks. `FutureClients` is asked when each
new client is admitted, after its `Connected` notification and before RECORD
adds it or writes `ClientStarted`, with the client that installed the future
registration as the actor and no request opcodes. If that client has
disconnected, the registration is not expanded. A denial leaves the new client
out of the context and its admission unchanged.

**Remaining server sites.** `GrabServer` asks `GRAB` (`os/connection.c:872`);
`ListFonts`, `ListFontsWithInfo` and `GetFontPath` ask `GET_ATTR`
(`dix/dixfonts.c:811,1064,1776`); `SetFontPath` framing includes Xorg's
surplus-bytes `BadLength` when at least four bytes remain after its strings
(`dix/dispatch.c:3375-3392`), then asks `MANAGE` (`dix/dixfonts.c:1687`). The host sites from #321
are unchanged. XKB `SetDebuggingFlags` and XFixes `SetClientDisconnectMode`
have no yserver handler, so no site; yserver has no `-ac` switch, so there is
no counterpart to Xorg's host-management bypass in `AuthorizedClient`
(`os/access.c:1298`).

Every addition above, including lookups, scans, snapshots, redaction and RECORD's
admission check, runs only when a policy is installed. RECORD always records the
FutureClients registrar, with or without a policy. With no policy the replies,
their order and the error precedence are unchanged, and no device or client
check reaches input activation or replay. The no-policy wire changes
are XKB exact-length `BadLength`, the corrected local `PerClientFlags`
`XkbErr_BadDevice`/`XkbErr_BadClass` reason bytes (`0xff`/`0xfe`), core-pointer
keyboard/Bell/LED `BadKeyboard` with `XkbErr_BadClass`, and Xorg's
SetFontPath surplus-byte `BadLength`; each applies with no policy as a protocol
or Xorg-parity fix. A `SelectEvents` subscription on `XkbUseCorePtr` receives no
keyboard interest-list notifications, matching Xorg where the core pointer has
no XKB state.

**Client state.** The policy is told three things, in this order of a client's
life:

1. Connected, before its first request is dispatched, with its `ClientState.peer`
   and its admission record.
2. Connection gone, before its `ClientState` is removed. Its retained resources
   keep their original owner, so the owner id can still appear in later checks.
3. Owner gone, when the retained client is finally closed down: `KillClient` on
   one of its resources, `KillClient(AllTemporary)`, or a reset. This is Xorg's
   `ClientStateGone` for a retained client (`dix/dispatch.c:3478-3560`); freeing
   its resources one by one does not end it, as in Xorg. Every client whose
   close-down mode is `RetainPermanent` or `RetainTemporary` becomes a zombie at
   disconnect, whether or not it holds resources, and hears owner gone when the
   retained owner is finally torn down;
   a client in `DestroyAll` mode hears it right after connection gone.

A reset keeps the same policy objects and tells them the generation ended, so
they drop what they hold per client.

### The existing transport gate

`reject_non_local_extension_request` is not a permission policy. Its rules come
from the transport, it must apply with no policy installed, and it answers with
a specific error per extension and minor. It runs after the maximum-length
`BadLength` and after the dispatch check, as in Xorg, whose locality tests are
inside the handlers (`dix/dispatch.c:546-552`), so an extension hidden from a
client answers the same `BadRequest` over any transport.

## The series

Each PR lands with its own gate and leaves behaviour unchanged for every client.

| PR | Content | Reachable in production |
|---|---|---|
| 1 | Interface, policy list, reset carry-over, context skeleton, lifecycle, admission record, server hook at the #321 sites | Sites run, list empty |
| 2 | Extension access and dispatch checks | Same |
| 3 | **Complete:** Resource and property checks, including creation and several-target requests; XRes and RECORD client specifiers deferred to PR 5 | Sites run, list empty |
| 4 | Send and receive checks, with `EventSubject` | Same |
| 5 | Device and client checks, remaining server sites | Same |

PR 5 closes the access-control layer: every site this spec names is checked, and
no policy is installed. The deny branches run only in tests until the first
policy lands.

### SECURITY is its own series

This spec first planned SECURITY as PR 6, in one step. It is now a separate
series with its own spec (`2026-12-20-security-extension-design.md`), because
its scope grew: it decides extension by extension what an untrusted client may
use, showing the ones ordinary applications need and hiding the rest. Xorg shows an untrusted client only XC-MISC
and BIG-REQUESTS (`Xext/security.c:66-71`), and toolkits and browsers degrade
without the rest. Opening an extension to untrusted clients means isolating
every path through it, which does not fit in one PR.

What this spec fixed for PR 6 holds for that series. No part of SECURITY is
reachable in production until its last PR: hiding it from discovery alone would
not be enough, since dispatch selects handlers by opcode. Until then its requests
behave as they do today and no generated credential can be issued or admitted, so
no client can hold an untrusted cookie while only part of its isolation is
enforced. Dispatch and credential issue land last.

### Gate before untrusted credentials

The hooks alone do not establish SECURITY's boundary. Two Xorg behaviours that
are not checks keep other clients' pixels away from an untrusted client:

- An untrusted client's windows cannot have background None
  (`Xext/security.c:749-752`, `forcedBG`): on Xorg a None background shows
  whatever was on screen, which may belong to another client.
- `GetImage` on a window is censored (`XaceCensorImage`, `Xext/xace.c:207-313`,
  called from `dix/dispatch.c` and `Xext/shm.c`): the parts of the image outside
  the window's `borderClip` are overwritten, so windows that cover it do not
  show. This is not part of SECURITY: Xorg does it for every client, trusted or
  not, and the protocol leaves obscured contents undefined anyway.

Read checks deny `GetImage` on the root window and on other clients' windows,
as SECURITY's access masks do (`Xext/security.c:81-86`). What they cannot cover
is another client's pixels reached through a drawable the untrusted client is
allowed to read.

So the SECURITY policy spec, before the PR that issues untrusted credentials,
must state for each of the two either how yserver provides it or which
operations are denied to untrusted clients instead. For censoring, providing it
can mean doing it for every client, as Xorg does, with no policy hook. The spec
includes a test that an untrusted client cannot read a trusted client's pixels.

It covers every path that returns pixels from a window and that SECURITY's
extension rules leave open to untrusted clients. Xorg's SECURITY shows them only
XC-MISC and BIG-REQUESTS (`Xext/security.c:66-71`), so by default the paths
are core `GetImage`, `CopyArea` and `CopyPlane`; each extension the SECURITY
spec chooses to expose adds its own.

yserver differs from Xorg in ways that spec must measure rather than assume:
each window has its own storage, filled with a default colour when its
background is None (`resources/pixmap_props.rs`,
`core_loop/process_request/windows.rs`), so the screen does not show through
as on Xorg; and `GetImage` reads the backend's copy of the window or of its
redirected ancestor (`core_loop/process_request/drawing.rs`), whose content
from overlapping windows owned by other clients must be established. Inferiors
owned by another client are a yserver question only: Xorg's `borderClip`
includes them, so Xorg does not censor them either.

Selections stay deferred, as in Non-goals.

## Testing

Per PR, for the sites that PR adds:

- **Bytes unchanged:** the existing suite passes unmodified, including the
  transport gate's and #321's tests, with an empty list.
- **Every site denies:** a table-driven test through `process_request`, one row
  per request or event family, installs a denying policy and asserts the site's
  result from the table above. Single-target requests also assert nothing reached
  the backend and the state is unchanged.
- **Every site asks:** a recording policy asserts each request presents the
  expected client, object, mode and context.
- **Several policies:** on a single-target request, with allow then deny and
  deny then allow, the operation is denied both ways, the first denier's error
  is reported, and a policy after a denier is not asked. Lifecycle notifications
  reach all of them.
- **Several targets:** with an empty list, and with an allow-all policy,
  `DestroySubwindows` emits today's bytes. With a policy that denies one child,
  every child is unmapped, the children destroyed before the denied one stay
  destroyed, the denied child and the rest keep their windows unmapped, and the
  request returns no error. A propagated send stops at the denied window; a
  denied list entry is left out of the reply.
- **Revocation:** a recording policy allows, then denies, on the same client and
  object; the second request and the next delivery see the denial.
- **Reset:** policies installed before `run_core` and before a reset are present
  after it, in order, and hear generation end; #321's host list carry-over test
  still passes.
- **Admission:** two file cookies give two distinct credentials, each stable across
  connections; a session cookie and a host-list fallback give their own record,
  through the setup path. Nothing exposes the secret.
- **Ownership:** the resolver answers for each checked type, retained resources
  included, and `KillClient` on a colormap keeps its `BadValue`.
- **Inline notifications:** a denied selected event is dropped and the reply and
  the remaining events are byte-identical.
- **Lifecycle:** the policy sees connected, connection gone, owner gone and
  generation end in that order, with a retained owner in between.
- **Server work is not checked:** a denying policy leaves hit testing, reset,
  disconnect and rootless window management working.
- **Hot paths:** a benchmark of a tiny drawing request and event fanout, with an
  empty list and with one policy, to replace the current inference with numbers.

Each new test gets the mutation that makes it fail, and the suites run under CPU
load. No hardware run is expected beyond one regression pass on AMD and NVIDIA,
since behaviour must not change before SECURITY.

## Known costs

- Until the SECURITY series lands, no policy is active in production and the
  deny branches run only in tests.
- Size is an estimate from a source audit, not a measured patch: 1,500 to 3,000
  production lines across the series, plus tests. SECURITY's rules are additional.
- Clipboard isolation remains unfinished, as stated in Non-goals.

## Answered by the maintainer

1. One list where any policy can deny is right; WM and compositor privileges
   are recognized by each policy they matter to, and a grant never overrides
   another policy's denial.
2. `DestroySubwindows` follows Xorg's ordering with or without a policy;
   child-by-child destruction is a separate discussion.
3. Untrusted credentials wait for a policy spec that says how background None
   and `GetImage` censoring are provided, or which operations are denied
   instead, over the pixel paths open to untrusted clients.

## Provenance

Read for behaviour and scope, with no code copied: Xorg xorg-server 21.1.24
(`dix/window.c`, `dix/dispatch.c`, `Xext/security.c`, `Xext/xace.c`, MIT
licensed) and XLibre `Xext/xace.c`,
`Xext/xace.h`, `include/dixaccess.h`, `dix/`, `Xext/security/security.c` and
`Xext/namespace/` (X11/MIT licensed; the namespace files are offered under
`X11 OR MIT OR AGPL-3.0-or-later`, used here under MIT). No copyleft source was
consulted.
