mod randr;
#[cfg(test)]
mod tests;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::Instant,
};

use log::trace;
use yserver_protocol::x11::{
    self, AtomId, ClientByteOrder, ClientId, ResourceId, SequenceNumber, glx, shape, xfixes,
};

use crate::{
    randr::{RandrOutputProperty, RandrState},
    resources::{COMPOSITE_OVERLAY_WINDOW, ROOT_WINDOW, ResourceTable},
    transport::Transport,
};

pub const FIRST_CLIENT_BASE: u32 = 0x0010_0000;
pub const PER_CLIENT_MASK: u32 = 0x000F_FFFF;

// Client 0's XID space (`0..FIRST_CLIENT_BASE`) in bounded ranges, so no
// allocator can grow into another's ids.

/// Fixed server XIDs (root, colormaps, visuals, COW, ...) and the small
/// fixed RANDR ids of the surface and nested backends.
pub const SERVER_FIXED_XID_FIRST: u32 = 0x0000_0001;
pub const SERVER_FIXED_XID_LAST: u32 = 0x0000_0FFF;
/// The rootless selection bridge's requestor windows, one per conversion
/// (`rootless/selection.rs`).
pub const ROOTLESS_REQUESTOR_XID_FIRST: u32 = 0x0000_1000;
pub const ROOTLESS_REQUESTOR_XID_LAST: u32 = 0x0000_FFFF;
/// RANDR providers, outputs, CRTCs and modes a backend allocates (KMS).
pub const RANDR_BACKEND_XID_FIRST: u32 = 0x0001_0000;
pub const RANDR_BACKEND_XID_LAST: u32 = 0x0007_FFFF;
/// RANDR user modes (CreateMode).
pub const RANDR_USER_MODE_XID_FIRST: u32 = 0x0008_0000;
pub const RANDR_USER_MODE_XID_LAST: u32 = 0x000F_FFFF;

const _: () = {
    assert!(SERVER_FIXED_XID_FIRST <= SERVER_FIXED_XID_LAST);
    assert!(SERVER_FIXED_XID_LAST < ROOTLESS_REQUESTOR_XID_FIRST);
    assert!(ROOTLESS_REQUESTOR_XID_FIRST <= ROOTLESS_REQUESTOR_XID_LAST);
    assert!(ROOTLESS_REQUESTOR_XID_LAST < RANDR_BACKEND_XID_FIRST);
    assert!(RANDR_BACKEND_XID_FIRST <= RANDR_BACKEND_XID_LAST);
    assert!(RANDR_BACKEND_XID_LAST < RANDR_USER_MODE_XID_FIRST);
    assert!(RANDR_USER_MODE_XID_FIRST <= RANDR_USER_MODE_XID_LAST);
    assert!(RANDR_USER_MODE_XID_LAST < FIRST_CLIENT_BASE);
    let fixed = [
        crate::resources::ROOT_WINDOW,
        crate::resources::ROOT_COLORMAP,
        crate::resources::ROOT_VISUAL,
        crate::resources::COMPOSITE_OVERLAY_WINDOW,
        crate::resources::ARGB_VISUAL,
        crate::resources::ARGB_COLORMAP,
        crate::resources::GLMARK_VISUAL,
        crate::resources::SINGLE_BUFFER_VISUAL,
        crate::resources::SCREEN_SAVER_WINDOW,
        crate::resources::ROOTLESS_WM_CHECK_WINDOW,
        crate::resources::ROOTLESS_SELECTION_WINDOW,
        crate::resources::DEFAULT_FONT,
    ];
    let mut i = 0;
    while i < fixed.len() {
        assert!(fixed[i].0 >= SERVER_FIXED_XID_FIRST && fixed[i].0 <= SERVER_FIXED_XID_LAST);
        i += 1;
    }
};

/// First event code reserved for the XInput extension (XI1 + XI2 share
/// one contiguous block; the constant has an `XI2_` prefix in
/// [`crate::nested`] for historical reasons). Re-exported here under an
/// XI-version-neutral name so the XI1 `SelectExtensionEvent` plumbing in
/// `process_request.rs` can derive `XEventClass` low bytes
/// (`first_event + event_code`) without naming the misleading `XI2_*`
/// symbol.
///
/// `DevicePropertyNotify` (XI1 event code 16) therefore lives at
/// `XI_FIRST_EVENT + XI_DEVICE_PROPERTY_NOTIFY_OFFSET = 82`.
pub(crate) const XI_FIRST_EVENT: u8 = crate::nested::XI2_FIRST_EVENT;

/// One root-coordinate sample in the bounded pointer motion history shared by
/// core GetMotionEvents and XI1 GetDeviceMotionEvents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerMotionRecord {
    pub time: u32,
    pub root_x: i16,
    pub root_y: i16,
}

#[derive(Debug)]
pub struct IdAllocator {
    next_base: u32,
    /// Bases of fully-disconnected clients whose resources were torn
    /// down (`close_mode = DestroyAll`). Reused before bumping
    /// `next_base` so XID-heavy workloads (xts5 XIproto opens a fresh
    /// connection per protocol-validation TP and burned through bases
    /// after ~4096 reconnects, hitting the u32 ceiling) keep going.
    /// The lowest is reused first, as Xorg's `NextAvailableClient` takes
    /// the lowest free client index (dix/dispatch.c `nextFreeClientID`).
    /// Released bases of *retained* clients (CloseDownMode
    /// `RetainPermanent`/`RetainTemporary`) are NOT pushed here — the
    /// resources owned by those bases stay live in the resource table
    /// and a fresh client reusing the base would collide with them.
    free_bases: BTreeSet<u32>,
}

impl IdAllocator {
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_base: FIRST_CLIENT_BASE,
            free_bases: BTreeSet::new(),
        }
    }

    /// Returns `(resource_id_base, resource_id_mask)` for a new client.
    /// Reuses the lowest previously-released base if one is available; otherwise
    /// bumps the monotonic counter. Returns `None` only when the free
    /// list is empty AND the next monotonic base would overflow `u32`
    /// — in practice unreachable for any realistic workload now that
    /// disconnect recycles bases.
    pub fn allocate(&mut self) -> Option<(u32, u32)> {
        if let Some(base) = self.free_bases.pop_first() {
            return Some((base, PER_CLIENT_MASK));
        }
        let base = self.next_base;
        let next = base.checked_add(FIRST_CLIENT_BASE)?;
        self.next_base = next;
        Some((base, PER_CLIENT_MASK))
    }

    /// Return a previously-allocated base to the free list for reuse
    /// by future `allocate` calls. The caller is responsible for
    /// ensuring all resources owned by `base` are destroyed first —
    /// see [`crate::core_loop::process_disconnect`] for the
    /// retain-aware caller.
    pub fn release(&mut self, base: u32) {
        // Sanity: only recycle bases we actually handed out.
        // `(base & !PER_CLIENT_MASK) == base` (mask-aligned) and
        // `base >= FIRST_CLIENT_BASE` (above the server's own range).
        if (base & PER_CLIENT_MASK) != 0 || base < FIRST_CLIENT_BASE {
            log::warn!("IdAllocator::release: ignoring invalid base 0x{base:x}");
            return;
        }
        self.free_bases.insert(base);
    }

    /// `id` is owned by the holder of `(base, mask)` iff `(id & !mask) == base`.
    #[must_use]
    pub fn validate_owned(id: u32, base: u32, mask: u32) -> bool {
        (id & !mask) == base
    }
}

impl Default for IdAllocator {
    fn default() -> Self {
        Self::new()
    }
}

/// Xorg's per-client XKB state (`ClientRec`, xkb/xkb.c): XKB initialization,
/// `PerClientFlags`, and the event detail masks Xorg keeps per client rather
/// than per device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XkbClientState {
    /// `_XkbClientInitialized`: a successful XkbUseExtension. Every other
    /// XKB request answers BadAccess without it.
    pub initialized: bool,
    /// `_XkbClientIsAncient`: XkbUseExtension asked for version 0.65.
    pub ancient: bool,
    /// `mapNotifyMask`: the XkbMapNotify details (map parts) selected.
    pub map_notify_mask: u16,
    /// `newKeyboardNotifyMask`: the XkbNewKeyboardNotify details selected.
    pub new_keyboard_notify_mask: u16,
    /// XKB `PerClientFlags` value (`XkbPCF_AllFlagsMask` subset).
    /// Kept with the existing client-owned XKB state so it is removed with
    /// the client and cannot leak between connections.
    pub per_client_flags: u32,
    /// `PerClientFlags` AutoResetControls state, reported in its reply.
    pub auto_reset_ctrls: u32,
    pub auto_reset_ctrl_values: u32,
}

impl XkbClientState {
    /// Whether this client requested XKB DetectableAutoRepeat.
    #[must_use]
    pub(crate) fn wants_detectable_auto_repeat(self) -> bool {
        // XkbPCF_DetectableAutoRepeatMask.
        self.per_client_flags & 1 != 0
    }
}

/// One client's interest in one XKB device (`XkbInterestRec`): the
/// XkbSelectEvents detail mask of every event but MapNotify and
/// NewKeyboardNotify (which Xorg keeps per client, [`XkbClientState`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XkbInterest {
    pub state: u16,
    pub controls: u32,
    pub indicator_state: u32,
    pub indicator_map: u32,
    pub names: u16,
    pub compat: u8,
    pub bell: u8,
    pub action_message: u8,
    pub access_x: u16,
    pub extension_device: u16,
}

#[derive(Debug, Default)]
pub struct AtomTable {
    by_name: HashMap<String, AtomId>,
    names: HashMap<u32, String>,
    next_id: u32,
}

impl AtomTable {
    #[must_use]
    pub fn new() -> Self {
        Self {
            by_name: HashMap::new(),
            names: HashMap::new(),
            next_id: 69, // X11 predefined atoms are 1..=68; custom atoms start here
        }
    }

    pub fn intern(&mut self, name: &str, only_if_exists: bool) -> AtomId {
        if let Some(atom) = x11::well_known_atom(name) {
            return atom;
        }
        if let Some(atom) = self.by_name.get(name).copied() {
            return atom;
        }
        if only_if_exists {
            return AtomId(0);
        }
        let atom = AtomId(self.next_id);
        self.next_id += 1;
        self.by_name.insert(name.to_owned(), atom);
        self.names.insert(atom.0, name.to_owned());
        atom
    }

    /// Read-only name → atom lookup (does NOT intern). Returns `None` if
    /// the atom has never been interned. Used by diagnostics that need an
    /// EWMH atom id without a `&mut` borrow.
    #[must_use]
    pub fn id_for(&self, name: &str) -> Option<AtomId> {
        x11::well_known_atom(name).or_else(|| self.by_name.get(name).copied())
    }

    #[must_use]
    pub fn name(&self, atom: AtomId) -> Option<&str> {
        x11::well_known_atom_name(atom).or_else(|| self.names.get(&atom.0).map(String::as_str))
    }

    #[must_use]
    pub fn exists(&self, atom: AtomId) -> bool {
        atom.0 != 0
            && (x11::well_known_atom_name(atom).is_some() || self.names.contains_key(&atom.0))
    }

    /// Intern `name` as atom `atom`, as a server that already interned it
    /// at that id would have: false (and nothing changes) when the name or
    /// the id is taken, or the id is a predefined one. Replaying recorded
    /// requests (#171's xkbcomp captures) needs their atoms to mean the
    /// same names.
    pub fn intern_at(&mut self, atom: AtomId, name: &str) -> bool {
        if atom.0 < 69
            || x11::well_known_atom(name).is_some()
            || self.by_name.contains_key(name)
            || self.names.contains_key(&atom.0)
        {
            return false;
        }
        self.by_name.insert(name.to_owned(), atom);
        self.names.insert(atom.0, name.to_owned());
        if atom.0 >= self.next_id {
            self.next_id = atom.0 + 1;
        }
        true
    }

    /// Register a synthetic name-atom pair at a caller-chosen id. Used
    /// only by tests that need a specific numeric atom (e.g. 100/200
    /// fixtures predating the T3 BadAtom guard); production code goes
    /// through [`Self::intern`] which assigns ids sequentially.
    #[cfg(test)]
    pub(crate) fn register_for_test(&mut self, atom: AtomId, name: &str) {
        self.by_name.insert(name.to_owned(), atom);
        self.names.insert(atom.0, name.to_owned());
        if atom.0 >= self.next_id {
            self.next_id = atom.0 + 1;
        }
    }
}

#[derive(Debug, Clone)]
pub struct PassiveButtonGrab {
    pub owner: ClientId,
    /// 0 for a core GrabButton (master semantics), otherwise the exact XI2
    /// device requested by XIPassiveGrabDevice.
    pub device_id: u16,
    pub grab_window: ResourceId,
    /// 0 = AnyButton
    pub button: u8,
    /// 0x8000 = AnyModifier
    pub modifiers: u16,
    /// X11 `GrabButton` / XI2 passive-grab `owner_events` flag.
    /// When true, events on windows owned by the grab client should
    /// still be delivered normally instead of being redirected to
    /// `grab_window`.
    pub owner_events: bool,
    pub event_mask: u32,
    pub pointer_mode: u8,
    /// 0 = GrabModeSync: the grab activation also freezes the
    /// KEYBOARD on the grab's behalf (Xorg CheckGrabForSyncs).
    pub keyboard_mode: u8,
    /// Window the pointer is confined to while the grab is active
    /// (0 = none) — X11 GrabButton `confine_to`.
    pub confine_to: ResourceId,
    /// True when the grab was established through the XI2 protocol
    /// (XIPassiveGrabDevice) rather than core GrabButton. Grab
    /// redirection delivers to the owner in the protocol the grab
    /// was established with (Xorg `DeliverGrabbedEvent` consults the
    /// grab's own xi2mask, which is empty for core grabs) — sending
    /// XI2 XGE events to a core-only Xlib client NULL-derefs libXi's
    /// wire handler when the client linked libXi without ever doing
    /// XIQueryVersion (xts5 Xlib11/ButtonPress TP10 crashed there).
    pub via_xi2: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassiveGrabPass {
    Slave(u16),
    Master,
}

#[derive(Debug, Clone)]
pub struct KeyGrab {
    pub owner: ClientId,
    /// 0 for a core GrabKey (master semantics), otherwise the exact XI2
    /// device requested by XIPassiveGrabDevice.
    pub device_id: u16,
    pub grab_window: ResourceId,
    /// 0 == AnyKey
    pub keycode: u8,
    /// 0x8000 == AnyModifier; otherwise the literal modifier-state mask
    pub modifiers: u16,
    pub owner_events: bool,
    /// 0 = Synchronous, 1 = Asynchronous
    pub pointer_mode: u8,
    /// 0 = Synchronous, 1 = Asynchronous
    pub keyboard_mode: u8,
    /// True when established via XI2 (XIPassiveGrabDevice keycode
    /// grab) rather than core GrabKey — see
    /// [`PassiveButtonGrab::via_xi2`] for the delivery-protocol rule.
    pub via_xi2: bool,
    /// First word of the XIPassiveGrabDevice event mask (XI2 event types
    /// 0..=31, which covers every key and raw key type); 0 for a core
    /// GrabKey. Becomes the activated grab's [`ActiveKeyboardGrab::xi2_mask`].
    pub xi2_mask: u32,
}

#[derive(Debug, Clone, Copy)]
pub enum ActiveKeyboardGrabSource {
    /// from GrabKeyboard
    Explicit,
    /// activated by a passive GrabKey on the matching keycode press
    PassiveKey { keycode: u8 },
}

#[derive(Debug, Clone, Copy)]
pub struct ActiveKeyboardGrab {
    pub owner: ClientId,
    pub grab_window: ResourceId,
    pub source: ActiveKeyboardGrabSource,
    /// X11 `owner_events`: when true, key events that would naturally
    /// be reported to one of the grab client's windows are reported
    /// normally instead of being redirected to `grab_window` (Xorg
    /// `DeliverGrabbedEvent`).
    pub owner_events: bool,
    /// True when established via XI2 (XIGrabDevice on the master
    /// keyboard, or an activated XI2 passive key grab) — see
    /// [`PassiveButtonGrab::via_xi2`] for the delivery-protocol rule.
    pub via_xi2: bool,
    /// The grab's XI2 event mask (Xorg `GrabRec.xi2mask`, first word:
    /// event types 0..=31). Consulted where Xorg's `DeliverOneGrabbedEvent`
    /// reads it — today the XI2 raw key events, which reach an XI2 grab
    /// owner only if its grab mask selects them. 0 for core grabs.
    pub xi2_mask: u32,
}

/// XI 1.x passive device grab (GrabDeviceKey / GrabDeviceButton).
#[derive(Debug, Clone, Copy)]
pub struct Xi1PassiveGrab {
    pub owner: ClientId,
    pub deviceid: u16,
    pub grab_window: ResourceId,
    /// keycode or button; 0 == AnyKey / AnyButton
    pub detail: u8,
    /// 0x8000 == AnyModifier; otherwise the literal modifier mask
    pub modifiers: u16,
    pub owner_events: bool,
    /// 0 = Synchronous, 1 = Asynchronous (this device)
    pub this_mode: u8,
    /// 0 = Synchronous, 1 = Asynchronous (other devices)
    pub other_mode: u8,
    /// true: key grab; false: button grab
    pub is_key: bool,
    /// The mask of the grabbed device's event classes in the request
    /// (Xorg `CreateMaskFromList`, `tmp[grabbed_device]`).
    pub event_mask: u32,
}

/// XI 1.x active device grab (GrabDevice, or an activated passive
/// device grab).
#[derive(Debug, Clone, Copy)]
pub struct Xi1ActiveGrab {
    pub owner: ClientId,
    pub deviceid: u16,
    pub grab_window: ResourceId,
    pub owner_events: bool,
    pub this_mode: u8,
    pub other_mode: u8,
    /// True when a DeviceButtonPress selection created the grab implicitly.
    pub implicit: bool,
    /// The mask the grab-window copy of an event is filtered through: the
    /// grab window's XI1 classes at implicit activation (Xorg `deviceMask`),
    /// otherwise the grab request's classes (`eventMask`,
    /// `dix/events.c:4368-4372`).
    pub device_mask: u32,
    /// Some(detail) when activated from a passive key/button grab —
    /// auto-released when that detail is released.
    pub passive_detail: Option<u8>,
}

/// An owned selection, Xorg's `Selection` (`include/selection.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionOwner {
    /// The owner window; `ResourceId(0)` (None) once released. Xorg keeps
    /// the record with its `lastTimeChanged` after SetSelectionOwner(None),
    /// the setter's disconnect and the window's destruction
    /// (`dix/selection.c:113-139`, `:204-207`).
    pub window: ResourceId,
    /// `lastTimeChanged` in ms, the resolved time of the `SetSelectionOwner`
    /// that set it; `selection_timestamp` in `XFixesSelectionNotify`
    /// (`xfixes/select.c:89`).
    pub last_time_changed: u32,
    /// The client whose `SetSelectionOwner` set it, which need not own
    /// `window` (`dix/selection.c:220`); `None` (`NullClient`) once released.
    /// SelectionClear and SelectionRequest go to it, and its disconnect
    /// clears the selection with ClientClose
    /// (`DeleteClientFromAnySelections`, `dix/selection.c:128-139`).
    pub client: Option<ClientId>,
}

/// Core keyboard focus state — Xorg `FocusClassRec` (win/revert/time)
/// for the virtual core keyboard.
#[derive(Debug, Clone, Copy)]
pub struct CoreFocus {
    /// Raw wire focus value: `0` = None, `1` = PointerRoot, anything
    /// else a window xid.
    pub raw: u32,
    /// 0 = RevertToNone, 1 = RevertToPointerRoot, 2 = RevertToParent.
    pub revert_to: u8,
    /// Last focus-change time — SetInputFocus requests with an earlier
    /// time are ignored (Xorg `focus->time`).
    pub time: u32,
}

impl Default for CoreFocus {
    /// Xorg initial focus (dix/devices.c `InitFocusClassDeviceStruct`):
    /// PointerRoot with RevertToNone.
    fn default() -> Self {
        Self {
            raw: 1,
            revert_to: 0,
            time: 0,
        }
    }
}

/// XI 1.x per-device freeze bookkeeping for synchronous grabs.
#[derive(Debug, Default)]
pub struct Xi1Freeze {
    /// Per-device sync state — Xorg `GrabInfoRec.sync.state`
    /// (include/inputstr.h:504-511). `FrozenNoEvent`/`FrozenWithEvent`
    /// freeze the device outright; `FreezeNextEvent`/`FreezeBothNextEvent`
    /// arm a re-freeze on the next key/button event delivered through
    /// the grab (`FreezeThisEventIfNeededForSyncGrab`,
    /// dix/events.c:4420-4447).
    pub state: Xi1SyncState,
    /// Frozen on behalf of ANOTHER device's sync grab — Xorg
    /// `sync.other != NullGrab`. Stores that grab's owning client; in
    /// the two-device model the source grab is always the paired
    /// device's (or its bridged core grab), so owner identity is exact.
    pub other: Option<ClientId>,
    /// The event stored when `state == FrozenWithEvent` — the replay
    /// source for AllowDeviceEvents(ReplayThisDevice) (Xorg
    /// `sync.event`).
    pub stored: Option<QueuedInputEvent>,
}

/// A withheld input event awaiting replay. Each variant retains the form in
/// which the event was already processed, so replay can enter its native
/// routing path without reconstructing coordinates or XI1 focus metadata.
#[derive(Debug, Clone)]
pub enum QueuedInputEvent {
    HostPointer(crate::host_x11::HostPointerEvent),
    HostPointerMaster(crate::host_x11::HostPointerEvent, Option<(u8, i32)>),
    HostKey(crate::host_x11::HostKeyEvent),
    /// A key already processed through the per-device/master guards. Keep the
    /// accepted master edge with frozen delivery so thaw cannot infer a new
    /// transition from later held state, and retain the synthetic-repeat marker.
    HostKeyTransition(crate::host_x11::HostKeyEvent, bool, bool),
    Xi1Routed(Xi1QueuedEvent),
    /// The master-keyboard form of an XI2 raw key event, queued behind a
    /// frozen keyboard in input order (Xorg enqueues the master's
    /// `ET_RawKeyPress` / `ET_RawKeyRelease` like any other event).
    RawKey(crate::core_loop::key_fanout::RawKeyEvent),
}

/// One device-tagged entry in Xorg's global `syncEvents.pending` equivalent.
#[derive(Debug, Clone)]
pub struct PendingSyncEvent {
    pub device: u16,
    pub event: QueuedInputEvent,
}

/// Clears `ServerState::playing_sync_events` even if replay returns early or
/// unwinds. The pointer is valid for the local call scope that arms it.
pub(crate) struct SyncReplayGuard(*mut bool);

impl SyncReplayGuard {
    /// # Safety
    /// `flag` must outlive the returned guard and must not be concurrently
    /// accessed. The server is single-threaded and callers keep this local.
    pub(crate) unsafe fn arm(flag: &mut bool) -> Self {
        *flag = true;
        Self(std::ptr::from_mut(flag))
    }
}

impl Drop for SyncReplayGuard {
    fn drop(&mut self) {
        // SAFETY: guaranteed by `arm`'s caller contract.
        unsafe { *self.0 = false };
    }
}

impl Xi1Freeze {
    /// Xorg `ComputeFreezes` predicate: a device is frozen when it is
    /// directly frozen OR held on behalf of another device's grab.
    #[must_use]
    pub fn frozen(&self) -> bool {
        self.other.is_some() || self.state >= Xi1SyncState::FrozenNoEvent
    }
}

/// Xorg `GrabInfoRec.sync.state` values (include/inputstr.h:504-511).
/// `NOT_GRABBED`/`THAWED` collapse to [`Xi1SyncState::Thawed`] — both
/// mean "not frozen, nothing armed". Ordering is load-bearing:
/// `>= FrozenNoEvent` is Xorg's `>= FROZEN` check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Xi1SyncState {
    #[default]
    Thawed,
    /// AllowDeviceEvents(SyncThisDevice): thawed until the next
    /// key/button event delivered via the grab, then FrozenWithEvent.
    FreezeNextEvent,
    /// AllowDeviceEvents(SyncAll): like FreezeNextEvent, but the next
    /// delivered event also re-freezes the paired device.
    FreezeBothNextEvent,
    /// Sync grab established, no event stored (active GrabDevice).
    FrozenNoEvent,
    /// Frozen with the triggering event stored (passive sync grab
    /// activation, or FreezeNextEvent tripping) — Replay material.
    FrozenWithEvent,
}

/// XI 1.x per-device focus state (SetDeviceFocus / GetDeviceFocus).
///
/// `focus` is the raw wire value: `0` = None, `1` = PointerRoot, `3` =
/// FollowKeyboard (XI.h), anything else a window xid. Keyboard devices
/// default to PointerRoot / RevertToNone, matching Xorg
/// `InitFocusClassDeviceStruct` (dix/devices.c:1494-1495).
#[derive(Debug, Clone, Copy)]
pub struct Xi1DeviceFocus {
    pub focus: u32,
    /// 0 = RevertToNone, 1 = RevertToPointerRoot, 2 = RevertToParent,
    /// 3 = RevertToFollowKeyboard.
    pub revert_to: u8,
    /// Last-focus-change time (server ms).
    pub time: u32,
}

impl Default for Xi1DeviceFocus {
    fn default() -> Self {
        Self {
            focus: 1, // PointerRoot
            revert_to: 0,
            time: 0,
        }
    }
}

/// XI 1.x per-device input state reported by DeviceStateNotify — the
/// port of Xorg's `dev->key->down` / `dev->button->down` bitmasks and
/// the valuator mode set via SetDeviceMode. Maintained by
/// `xi1_route_device_event` (the single point every XI1 key/button
/// event flows through, frozen-queue replays included).
/// Default: nothing down, Relative mode (0) — matches the
/// ListInputDevices valuator class.
#[derive(Debug, Clone, Copy, Default)]
pub struct Xi1DeviceInputState {
    /// Key-down bitmask, one bit per keycode (keycode N → byte N/8,
    /// bit N%8) — Xorg `KeyClassRec.down`.
    pub keys_down: [u8; 32],
    /// Button-down bitmask, same layout — Xorg `ButtonClassRec.down`.
    pub buttons_down: [u8; 32],
    /// Valuator mode: Relative=0 / Absolute=1 (XI.h). Set by
    /// SetDeviceMode; reported in DeviceStateNotify `classes_reported`
    /// bits above `ModeBitsShift`.
    pub valuator_mode: u8,
    /// Current axis values — Xorg `ValuatorClassRec.axisVal`. Real
    /// motion writes the sprite position into axes 0/1; device-motion
    /// fakes write their explicit axis payload (device fakes do NOT
    /// move the sprite — verified against Xephyr). Reported by
    /// DeviceStateNotify / QueryDeviceState / motion deviceValuator
    /// chains.
    pub valuators: [i32; 4],
}

/// How the final SelectExtensionEvent step of `xi1_route_device_event`
/// resolves its target — the XI1 analogue of Xorg's
/// `DeliverFocusedEvent` (dix/events.c:4202). Grab/freeze handling is
/// unaffected by this; only the no-grab selection delivery is gated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Xi1FocusRoute {
    /// Unbounded selection walk up from `natural_target` (pointer
    /// events; keyboard focus PointerRoot).
    Walk,
    /// Selection walk from `natural_target` bounded at (inclusive) the
    /// focus window — the focus is an ancestor of the pointer window,
    /// so propagation must stop at the focus boundary.
    WalkUpTo(ResourceId),
    /// Deliver to exactly this window's selectors, no propagation —
    /// the pointer is outside the focus subtree, so the event reports
    /// relative to the focus window itself.
    WindowOnly(ResourceId),
    /// Device focus is None: discard (no selection delivery).
    Drop,
}

/// A device input event in delivery-ready form — what the XI1 fanout
/// needs to route one event, and what freeze queues hold for replay.
#[derive(Debug, Clone, Copy)]
pub struct Xi1QueuedEvent {
    pub deviceid: u16,
    /// Absolute XI1 wire event code (XI_FIRST_EVENT + offset).
    pub evcode: u8,
    pub detail: u8,
    /// This key event belongs to the synthetic software auto-repeat pair.
    /// Pointer events and ordinary device keys keep false.
    pub synthetic_repeat: bool,
    pub time: u32,
    pub root_x: i16,
    pub root_y: i16,
    pub state_mask: u16,
    /// Natural (hit/focus) target the selection walk starts from.
    pub natural_target: ResourceId,
    /// Device-focus gating for the selection-walk step.
    pub focus_route: Xi1FocusRoute,
    /// Explicit axis payload for device-motion fakes
    /// (XTestFakeDeviceMotionEvent): carried into the deviceValuator
    /// chain and written to the device's stored axis values. `None`
    /// for real motion (axes 0/1 = sprite position).
    pub axes: Option<Xi1MotionAxes>,
    /// AllowDeviceEvents(ReplayThisDevice) reprocessing hint: passive
    /// grabs at or above this window are skipped, "as though they were
    /// not present" (Xorg replays via CheckDeviceGrabs starting one
    /// below `syncEvents.replayWin`). `None` for normal routing.
    pub replay_floor: Option<ResourceId>,
}

/// Axis payload of a faked device motion (first_valuator, count,
/// values) — Xorg keeps these in the event's valuator mask.
#[derive(Debug, Clone, Copy)]
pub struct Xi1MotionAxes {
    pub first: u8,
    pub count: u8,
    pub values: [i32; 6],
}

#[derive(Debug, Clone, Copy)]
pub struct ActivePointerGrab {
    pub owner: ClientId,
    pub grab_window: ResourceId,
    pub event_mask: u16,
    /// 0 = inherit
    pub cursor: ResourceId,
    pub time: u32,
    /// X11 `GrabPointer` / XI2 `XIGrabDevice` `owner_events` flag.
    /// When true, pointer events on windows owned by the grab client
    /// are delivered normally (to the deepest natural window) rather
    /// than redirected to `grab_window`. This is how GTK3 menus
    /// expect motion + click events to flow during a popup grab —
    /// the panel button stays "hover-tracked" until the pointer
    /// crosses into the popup itself, at which point natural
    /// `EnterNotify`/`LeaveNotify` fire and GTK3 transitions menu
    /// state. With `owner_events=false`, every event is reported
    /// against `grab_window` with no propagation.
    pub owner_events: bool,
    /// True when established via XI2 (XIGrabDevice) rather than core
    /// GrabPointer — see [`PassiveButtonGrab::via_xi2`] for the
    /// delivery-protocol rule.
    pub via_xi2: bool,
    /// True when this grab was established implicitly by a delivered
    /// ButtonPress (Xorg `ActivateImplicitGrab`, dix/events.c:2150-2193:
    /// `grabinfo->implicitGrab`), rather than by GrabPointer/XIGrabDevice
    /// or a passive button grab. An implicit grab is a REAL active grab —
    /// request handlers (GrabPointer AlreadyGrabbed, UngrabPointer,
    /// ChangeActivePointerGrab, AllowEvents, disconnect) treat it exactly
    /// like an owned grab, which is Xorg's shared-`deviceGrab.grab` model.
    /// Only the auto-release path keys on it: the pointer fanout tears it
    /// down after the final ButtonRelease is delivered under it
    /// (Xi/exevents.c:1931-1958).
    pub implicit: bool,
    /// True when this grab was activated by a passive button grab
    /// (Xorg `grabinfo->fromPassiveGrab`). Passive and implicit grabs
    /// share the auto-release lifetime; explicit grabs live until ungrabbed.
    pub passive: bool,
    /// XI2 evtype mask (bit = evtype) gating XI2 delivery under this grab
    /// — Xorg `GrabRec.xi2mask`. Snapshot semantics: for an implicit grab
    /// this is the event window's MERGED xi2 selection captured at
    /// activation (Xorg ActivateImplicitGrab: xi2mask_merge(tempGrab->
    /// xi2mask, inputMasks->xi2mask), events.c:2183-2189). XIGrabDevice
    /// snapshots the request's XI2 event-type mask; core GrabPointer sets 0
    /// (never consulted: the XI2 redirect delivers nothing for via_xi2=false
    /// grabs).
    pub xi2_mask: u64,
}

/// XComposite redirect mode: `Automatic` (update=0) or `Manual` (update=1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositeRedirectMode {
    Manual,
    Automatic,
}

/// Backend-derived facts snapshotted into `ServerState` once at startup.
///
/// This type exists so the snapshot cannot be forgotten. Both
/// entry-point constructors take it by value, so a `ServerState` built
/// by `yserver::run` or `yserver_core::nested::run` cannot exist
/// without one. Before it, each `run()` assigned these fields by hand
/// and an omission at either site compiled, passed every unit test, and
/// silently shipped the defaults.
///
/// Deliberately free of any `Backend` dependency: `backend` depends on
/// `server`, not the reverse. The constructor that reads a `Backend`
/// lives in `crate::backend`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendCapabilities {
    /// From `Backend::dpms_capable`. Wrapped in `DpmsState::new`.
    pub dpms_capable: bool,
    /// From `Backend::supports_dmabuf_export`. Gates whether
    /// `GLX_EXT_texture_from_pixmap` is advertised.
    pub glx_tfp_supported: bool,
    /// From `Backend::glx_vendor_names`, after `YSERVER_GLX_VENDOR` is
    /// applied.
    pub glx_vendor_names: String,
}

/// Global DPMS extension state. Mirrors Xorg's per-server (not
/// per-screen) DPMS data model. `kms_capable` is snapshotted from
/// the backend at init and never changes; `enabled` mirrors Xorg's
/// `DPMSEnabled` and starts equal to `kms_capable` (Xorg
/// `Xext/dpms.c:587`).
#[derive(Debug, Clone)]
pub struct DpmsState {
    pub kms_capable: bool,
    pub enabled: bool,
    /// 0=On, 1=Standby, 2=Suspend, 3=Off.
    pub power_level: u8,
    /// 0 means "this level disabled" (Xorg `os/WaitFor.c:403-410`).
    pub standby_ms: u32,
    pub suspend_ms: u32,
    pub off_ms: u32,
    pub last_activity: Instant,
    /// Client IDs that issued `DPMSSelectInput(DPMS_INFO_NOTIFY_MASK)`.
    pub selected_by: HashSet<ClientId>,
}

impl DpmsState {
    /// Initial state — built lazily from the backend's
    /// `dpms_capable()` at `ServerState::new(...)` time. Defaults
    /// match Xorg: timeouts = `ScreenSaverTime` (600s) ×3.
    #[must_use]
    pub fn new(kms_capable: bool) -> Self {
        Self {
            kms_capable,
            enabled: kms_capable,
            power_level: 0, // On
            standby_ms: 600_000,
            suspend_ms: 600_000,
            off_ms: 600_000,
            last_activity: Instant::now(),
            selected_by: HashSet::new(),
        }
    }
}

/// Activation state of the screensaver. `Cycle` is used only as the
/// `notify_state` argument to `emit_screen_saver_notify` from the
/// periodic cycle path; it never appears in
/// `ScreenSaverState.active`, which only holds `Off` or `On`.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum ScreenSaverActive {
    Off,
    On,
    Cycle,
}

/// Global MIT-SCREEN-SAVER state. Mirrors Xorg's per-server (not
/// per-screen) saver data model. The idle clock lives on `DpmsState`
/// (`last_activity`) — both extensions read the same "time of last
/// input" baseline.
#[derive(Debug, Clone)]
pub struct ScreenSaverState {
    /// `SetScreenSaver` `timeout` field, in milliseconds. 0 = idle
    /// timer disabled.
    pub timeout_ms: u32,
    /// `SetScreenSaver` `interval` field. We don't implement Internal
    /// saver tiling, but `GetScreenSaver` echoes the stored value and
    /// `interval_ms` drives the `ScreenSaverNotify(state=Cycle)` re-fire
    /// while active.
    pub interval_ms: u32,
    /// Echo-only — `GetScreenSaver` round-trip. No behavioural effect.
    pub prefer_blanking: bool,
    /// Echo-only — `GetScreenSaver` round-trip.
    pub allow_exposures: bool,

    /// Current activation. Holds only `Off` / `On`; never `Cycle`.
    pub active: ScreenSaverActive,
    /// True when the most recent transition came from
    /// `ForceScreenSaver` or from DPMS→SS coupling. Mirrors the
    /// `forced` byte on `ScreenSaverNotify` wire events.
    pub forced: bool,

    /// Per-client `SelectInput` mask. OR of `SCREEN_SAVER_NOTIFY_MASK`
    /// (0x01) and `SCREEN_SAVER_CYCLE_MASK` (0x02). Xorg's
    /// `ProcScreenSaverSelectInput` (`saver.c:695-713`) does NOT
    /// validate bits — any value is stored verbatim; only the two
    /// mask bits gate delivery. `mask == 0` removes the entry.
    /// QueryInfo's `event_mask` reply field is the CALLING client's
    /// mask (`saver.c:220-231`), not the union.
    pub selected_by: HashMap<ClientId, u32>,

    /// Per-client outstanding `Suspend(true)` count. Effective
    /// "suspended" = `!suspend_counts.is_empty()`. `Suspend(false)`
    /// decrements saturating to 0 (matches Xorg's silent
    /// `FreeResource` on spurious free); on hitting 0 the entry is
    /// dropped. `process_disconnect` drops the entry entirely.
    pub suspend_counts: HashMap<ClientId, u32>,

    /// Instant the next `ScreenSaverNotify(state=Cycle)` should fire.
    /// Set to `Some(now + interval_ms)` whenever `active` transitions
    /// to `On` (when `interval_ms > 0`); advanced each cycle fire;
    /// cleared when `active` returns to `Off`. Mirrors Xorg
    /// `WaitFor.c:473-476`.
    pub next_cycle: Option<Instant>,

    /// `SetAttributes`: the window one client wants shown while the saver
    /// is on (Xorg `ScreenSaverAttrRec`, `Xext/saver.c:734-1073`).
    pub attributes: Option<SaverAttributes>,
    /// That window ([`crate::resources::SCREEN_SAVER_WINDOW`]) exists.
    pub window_shown: bool,
}

/// What `ScreenSaverSetAttributes` stores: a `CreateWindow` for the saver
/// window, child of the root, owned by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaverAttributes {
    pub client: ClientId,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub border_width: u16,
    pub class: u8,
    pub depth: u8,
    pub visual: u32,
    pub value_mask: u32,
    pub values: Vec<u32>,
}

impl ScreenSaverState {
    /// Defaults match Xorg `dix/globals.c:96-99`:
    /// `defaultScreenSaverTime` = `defaultScreenSaverInterval` = 600s,
    /// `defaultScreenSaverBlanking = PreferBlanking`,
    /// `defaultScreenSaverAllowExposures = AllowExposures`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            timeout_ms: 600_000,
            interval_ms: 600_000,
            prefer_blanking: true,
            allow_exposures: true,
            active: ScreenSaverActive::Off,
            forced: false,
            selected_by: HashMap::new(),
            suspend_counts: HashMap::new(),
            next_cycle: None,
            attributes: None,
            window_shown: false,
        }
    }
}

impl Default for ScreenSaverState {
    fn default() -> Self {
        Self::new()
    }
}

/// Core keyboard control state (`ChangeKeyboardControl` /
/// `GetKeyboardControl` / `Bell`). Defaults mirror Xorg's
/// `defaultKeyboardControl` (`dix/globals.c:63` + `include/input.h`
/// `DEFAULT_*`).
#[derive(Debug, Clone)]
pub struct KeyboardControlState {
    /// 0..=100. `DEFAULT_KEYBOARD_CLICK` = 0.
    pub key_click_percent: u8,
    /// 0..=100. `DEFAULT_BELL` = 50.
    pub bell_percent: u8,
    /// Hz. `DEFAULT_BELL_PITCH` = 400.
    pub bell_pitch: u16,
    /// Milliseconds. `DEFAULT_BELL_DURATION` = 100.
    pub bell_duration: u16,
    /// Global auto-repeat. `DEFAULT_AUTOREPEAT` = TRUE.
    pub global_auto_repeat: bool,
    /// Per-key auto-repeat bitmap (keycode N → byte N>>3, bit N&7).
    pub auto_repeats: [u8; 32],
    /// Keys whose auto-repeat a client set with `ChangeKeyboardControl`
    /// (same layout). XKB no longer re-derives their bit on a mapping
    /// change: Xorg's `XkbDisableComputedAutoRepeats` marks them
    /// `XkbExplicitAutoRepeatMask`.
    pub auto_repeats_explicit: [u8; 32],
    /// LED bitmask (led N → bit N-1). `DEFAULT_LEDS` = all off.
    pub led_mask: u32,
    /// XKB RepeatKeys delay before the first repeat, ms (`repeat_delay`,
    /// set by XKB SetControls). [`XKB_DEFAULT_REPEAT_DELAY`] at startup.
    pub repeat_delay: u16,
    /// XKB RepeatKeys interval between repeats, ms (`repeat_interval`).
    /// [`XKB_DEFAULT_REPEAT_INTERVAL`] at startup.
    pub repeat_interval: u16,
}

/// Xorg `XkbDfltRepeatDelay` (`xkb/xkbAccessX.c:46`); Xvfb's GetControls
/// reports it (`kms/testdata/xorg-repeat-controls.txt`).
pub const XKB_DEFAULT_REPEAT_DELAY: u16 = 660;
/// Xorg `XkbDfltRepeatInterval` (`xkb/xkbAccessX.c:47`).
pub const XKB_DEFAULT_REPEAT_INTERVAL: u16 = 40;

/// Xorg `include/input.h` `DEFAULT_AUTOREPEATS`: keycodes 8..=135
/// repeat, the rest don't.
pub const DEFAULT_AUTO_REPEATS: [u8; 32] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

impl KeyboardControlState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            key_click_percent: 0,
            bell_percent: 50,
            bell_pitch: 400,
            bell_duration: 100,
            global_auto_repeat: true,
            auto_repeats: DEFAULT_AUTO_REPEATS,
            auto_repeats_explicit: [0; 32],
            led_mask: 0,
            repeat_delay: XKB_DEFAULT_REPEAT_DELAY,
            repeat_interval: XKB_DEFAULT_REPEAT_INTERVAL,
        }
    }

    /// Whether `keycode` auto-repeats: the global flag gates everything,
    /// then the per-key bitmap decides (Xorg `kbdfeed->ctrl.autoRepeat`
    /// + `autoRepeats[]`, `key_autorepeats` in dix/getevents.c).
    #[must_use]
    pub fn key_auto_repeats(&self, keycode: u8) -> bool {
        self.global_auto_repeat
            && self.auto_repeats[usize::from(keycode >> 3)] & (1 << (keycode & 7)) != 0
    }
}

impl Default for KeyboardControlState {
    fn default() -> Self {
        Self::new()
    }
}

/// Core pointer control state (`ChangePointerControl` /
/// `GetPointerControl`). Defaults mirror Xorg's
/// `defaultPointerControl` (`dix/globals.c:74`): accel 2/1,
/// threshold 4.
#[derive(Debug, Clone)]
pub struct PointerControlState {
    pub accel_numerator: u16,
    pub accel_denominator: u16,
    pub threshold: u16,
}

impl PointerControlState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            accel_numerator: 2,
            accel_denominator: 1,
            threshold: 4,
        }
    }
}

impl Default for PointerControlState {
    fn default() -> Self {
        Self::new()
    }
}

/// One client's XComposite redirect (Xorg `CompClientWindowRec`), kept in
/// [`ServerState::composite_redirects`]. The `owner` is the client that
/// issued the `RedirectWindow` / `RedirectSubwindows`; its records go with
/// it at disconnect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedirectRecord {
    pub mode: CompositeRedirectMode,
    pub owner: ClientId,
}

/// A `PresentNotifyMSC` request whose target MSC was not yet satisfied at
/// request time. Parked here (instead of dropped) and fired when a pageflip
/// advances the real MSC past the target — see `drain_present_completions`.
/// This is what lets a compositor's `present`-scheduler frame clock (picom)
/// advance at the display refresh rate.
#[derive(Debug, Clone)]
pub struct PendingNotifyMsc {
    /// Owning client — parked requests are purged when it disconnects.
    pub owner: ClientId,
    pub window: u32,
    /// RANDR CRTC XID whose raw clock owns this request. `0` is the
    /// synthetic headless domain.
    pub crtc_id: u32,
    pub crtc_epoch: u64,
    /// Window-to-CRTC offset captured at request acceptance. The request's
    /// raw target is `wire_target + msc_offset`; divisor/remainder remain
    /// unshifted for Xorg parity.
    pub msc_offset: u64,
    pub serial: u32,
    pub target_msc: u64,
    pub divisor: u64,
    pub remainder: u64,
    pub byte_order: ClientByteOrder,
}

/// A Present completion whose wake+events are deferred until the display
/// reaches `effective_target_msc`. `event.present_id` correlates the
/// backend-retained wake primitive to signal at fire time.
#[derive(Debug, Clone)]
pub struct PendingPresentComplete {
    pub event: crate::backend::CompletedPresentEvent,
    /// Raw target MSC in `event.crtc_id`'s clock domain.
    pub effective_target_msc: u64,
    /// Wire `CompleteNotify` mode byte (`COMPLETE_MODE_COPY` /
    /// `COMPLETE_MODE_SKIP`) — threaded through instead of
    /// `fire_present_completion_events_at` hardcoding Copy, so a parked
    /// Skip (supersession, Task 8) rides the same ordered queue as a
    /// normal completion.
    pub mode: u8,
    /// Whether delivery should also release the retained backend wake
    /// (`signal_present_wake`), emit `IdleNotify`, and touch the
    /// `sync_fences` mirror. `false` for a scrapped entry: its wake, idle
    /// fence/syncobj and fence mirror were already handled at scrap time,
    /// and doing any of that a second time would mark a live, re-submitted
    /// buffer free in Mesa's per-pixmap busy tracking (spec §Ordered
    /// completion delivery item 1).
    pub emit_idle: bool,
}

/// Recorded at request time; consumed when the GPU copy completes to decide
/// park-vs-fire. Keyed by `present_id` in `present_complete_gate`.
#[derive(Debug, Clone, Copy)]
pub struct PresentCompleteGate {
    pub crtc_id: u32,
    pub crtc_epoch: u64,
    pub msc_offset: u64,
    /// Raw target MSC in `crtc_id`'s clock domain.
    pub effective_target_msc: u64,
    pub owner: yserver_protocol::x11::ClientId,
    /// Destination window xid (`req.window`, == `event.dst_host_xid`), so a
    /// window-destroy purge can drop a gate whose copy has not completed yet.
    pub dst_window_xid: u32,
}

/// Last raw clocks observed for one Present RANDR CRTC domain.
#[derive(Debug, Clone, Copy)]
pub struct PresentCrtcClock {
    pub epoch: u64,
    pub msc: u64,
    pub ust: u64,
    pub completion: crate::backend::PresentClockSample,
}

impl Default for PresentCrtcClock {
    fn default() -> Self {
        Self {
            epoch: 0,
            msc: 0,
            ust: 0,
            completion: crate::backend::PresentClockSample {
                msc: 0,
                ust: 0,
                source: crate::backend::PresentClockSource::Immediate,
            },
        }
    }
}

/// Xorg-compatible Present clock continuity state for one destination
/// window. When the selected CRTC changes, `msc_offset` is adjusted by
/// `new_raw_msc - old_raw_msc`; requests snapshot it so later switches do
/// not reinterpret work already in flight.
#[derive(Debug, Clone, Copy, Default)]
pub struct PresentWindowMsc {
    pub last_crtc: u32,
    pub last_crtc_epoch: u64,
    pub msc_offset: u64,
    pub last_raw_msc: u64,
}

pub use crate::xinput::XiInputClient;

#[derive(Debug)]
pub struct ServerState {
    pub atoms: AtomTable,
    pub resources: ResourceTable,
    pub clients: HashMap<u32, ClientState>,
    /// Client currently holding the core `GrabServer` lock. The core loop
    /// parks requests from every other client until this owner issues
    /// `UngrabServer` or disconnects, matching Xorg's `grabClient` /
    /// `grabWaiters` scheduling model.
    pub server_grab_owner: Option<ClientId>,
    pub id_allocator: IdAllocator,
    pub start_instant: Instant,
    /// The core's way to the host access list (`xhost`). Survives a reset
    /// with the new generation, like `start_instant`.
    pub host_access: crate::core_loop::auth::HostAccessHandle,
    /// Request metadata visible to core notification Receive checks while a
    /// request is synchronously dispatched.
    pub(crate) receive_request: Option<crate::access::RequestOpcodes>,
    pub randr: RandrState,
    /// RANDR event masks selected via RRSelectInput: (client, window) -> mask.
    pub randr_select_masks: HashMap<(u32, ResourceId), u16>,
    /// Whether `randr.primary_output` was explicitly chosen by a client via
    /// `RRSetOutputPrimary`, rather than automatically seeded from topology.
    /// Rebuilds preserve only explicit choices; automatic defaults may follow
    /// the best currently connected output.
    pub randr_primary_output_explicit: bool,
    /// RANDR output properties, keyed by output id then property atom.
    /// See [`RandrOutputProperty`] for why this lives beside `randr` rather
    /// than inside `RandrState`.
    pub randr_output_properties: HashMap<u32, Vec<(AtomId, RandrOutputProperty)>>,
    pub(crate) startup_output_dpi: i32,
    /// RANDR 1.5 client-defined monitors in `SetMonitor` order. See
    /// [`crate::randr::ClientMonitor`] for why this lives beside `randr`.
    pub randr_client_monitors: Vec<crate::randr::ClientMonitor>,
    /// RANDR user modes (`RRCreateMode`) and the per-output user lists.
    /// Beside `randr` for the same reason as the client monitors: backend
    /// rebuilds must not touch them, and a server reset clears them.
    pub randr_user_modes: crate::randr::RandrUserModes,
    /// One bit per RANDR minor opcode whose unsupported behavior has already
    /// produced a warning. Repeated requests remain visible at debug level
    /// without flooding ordinary desktop layout reapplication logs.
    pub(crate) randr_unsupported_warned_mask: u64,
    /// Xorg's per-client XKB state (`ClientRec.xkbClientFlags`,
    /// `mapNotifyMask`, `newKeyboardNotifyMask`), by client.
    pub xkb_clients: HashMap<u32, XkbClientState>,
    /// Xorg's per-device XKB interest (`XkbInterestRec`, the other
    /// XkbSelectEvents detail masks): (client, device spec) -> masks.
    pub xkb_interests: HashMap<(u32, u16), XkbInterest>,
    /// Selection ownership by selection atom.
    pub selections: HashMap<AtomId, SelectionOwner>,
    /// Last known pointer position in root coordinates, cached from the
    /// pointer fanout. XI2 focus events (FocusIn/FocusOut share the
    /// `xXIEnterEvent` layout and carry the pointer position) are emitted
    /// from request handlers that have no backend handle to query the
    /// pointer; without this cache they ship at (0,0).
    pub pointer_root: (i16, i16),
    /// Authoritative position of the master pointer sprite. Slave and
    /// floating-device input do not advance it; a queued master part advances
    /// it only when that part is processed (`../xserver/Xi/exevents.c:1854-1855,1950`).
    pub master_sprite_root: (i16, i16),
    /// Active pointer grab record (full state including event_mask/cursor/time).
    pub active_pointer_grab: Option<ActivePointerGrab>,
    /// XI2 pointer grabs on exact slave devices. Master and core pointer
    /// grabs continue to use `active_pointer_grab`.
    pub xi2_pointer_grabs: HashMap<u16, ActivePointerGrab>,
    /// XI2 keyboard grabs on exact slave devices. Master and core keyboard
    /// grabs continue to use `active_keyboard_grab`.
    pub xi2_keyboard_grabs: HashMap<u16, ActiveKeyboardGrab>,
    /// Original master for a slave temporarily detached by an explicit
    /// XI2 grab (`dix/events.c::DetachFromMaster`).
    pub xi2_detached_masters: HashMap<u16, u16>,
    /// Per-slave sprite position retained during a floating pointer grab.
    pub floating_pointer_positions: HashMap<u16, (f32, f32)>,
    /// Registered passive button grabs.
    pub button_grabs: Vec<PassiveButtonGrab>,
    /// Canonical Xorg `InputClients` entries, newest first. Duplicate clients
    /// are retained because DevicePresence always prepends a new entry.
    pub xi_input_clients: HashMap<ResourceId, Vec<XiInputClient>>,
    /// Sticky Xorg `inputEvents` aggregate used by `ShouldFreeInputMasks` and
    /// implicit-grab mask snapshots; event bits accumulate until the window's
    /// OtherInputMasks storage is freed.
    pub xi1_window_input_events: HashMap<ResourceId, HashMap<u16, u64>>,
    /// Global withheld-event queue, in arrival order across devices.
    pub sync_pending: std::collections::VecDeque<PendingSyncEvent>,
    /// Xorg `syncEvents.playingEvents`: prevents nested replay passes.
    pub playing_sync_events: bool,
    /// Registered passive key grabs.
    pub key_grabs: Vec<KeyGrab>,
    /// XI 1.x passive device grabs (GrabDeviceKey / GrabDeviceButton).
    pub xi1_passive_grabs: Vec<Xi1PassiveGrab>,
    /// XI 1.x active device grabs, keyed by deviceid. Established by
    /// GrabDevice or by a passive grab activating.
    pub xi1_active_grabs: HashMap<u16, Xi1ActiveGrab>,
    /// XI 1.x last-device-grab time (GrabDevice timestamp validation +
    /// passive-grab activation updates it — XTS XGrabDeviceKey-3).
    pub xi1_last_grab_time: u32,
    /// Core last-pointer-grab time — Xorg `deviceGrab.grabTime` for the
    /// pointer. GrabPointer/UngrabPointer/ChangeActivePointerGrab/
    /// AllowEvents timestamp validation (GrabInvalidTime / no-op).
    pub last_pointer_grab_time: u32,
    /// Core last-keyboard-grab time — Xorg `deviceGrab.grabTime` for
    /// the keyboard (GrabKeyboard/UngrabKeyboard validation).
    pub last_keyboard_grab_time: u32,
    /// Core keyboard focus — Xorg `FocusClassRec` for the virtual core
    /// keyboard. Global across clients (X11 has ONE core focus); the
    /// per-client `focused_window` mirror is kept in sync for legacy
    /// readers.
    pub core_focus: CoreFocus,
    /// Client keysym rows installed via ChangeKeyboardMapping, keyed
    /// by keycode. GetKeyboardMapping merges these over the backend's
    /// keymap (Xorg stores them in the device's key class directly;
    /// the overlay keeps the backend keymap pristine).
    pub keymap_overrides: HashMap<u8, Vec<u32>>,
    /// SetPointerMapping store — logical-button map returned by
    /// GetPointerMapping. None = identity over the core button count.
    pub pointer_mapping_override: Option<Vec<u8>>,
    /// SetModifierMapping store — (keycodes_per_modifier, 8×kpm
    /// keycodes) returned by GetModifierMapping when set.
    pub modifier_mapping_override: Option<(u8, Vec<u8>)>,
    /// Currently-pressed keycodes, one bit per keycode (byte k/8, bit
    /// k%8) — the QueryKeymap bitmap, maintained by the key fanout.
    pub keys_down: [u8; 32],
    /// The keyboard state `XkbStateNotify` last announced, `(group,
    /// (effective, base, latched, locked))`: Xorg's `prev_state`, what the
    /// next StateNotify's `changed` is computed against
    /// (`core_loop::xkb_layout::announce_xkb_state`).
    pub xkb_announced: (u8, (u8, u8, u8, u8)),
    /// The lit indicators `XkbIndicatorStateNotify` last announced.
    pub xkb_announced_indicators: u32,
    /// Window the pointer is currently confined to (0 = none) — set
    /// while an active pointer grab with `confine_to` is in effect
    /// (Xorg `ConfineCursorToWindow`). The pointer fanout clamps
    /// motion to this window's rectangle.
    pub pointer_confine_to: ResourceId,
    /// Currently-pressed pointer buttons, bit b-1 for button b —
    /// fills the button half of the core event state for synthetic
    /// (XTest) events and gates passive-grab activation ("no other
    /// buttons down").
    pub buttons_down: u16,
    /// Re-entrancy guard for the confinement warp: `warp_pointer_root`
    /// synchronously re-enters the pointer fanout with the generated
    /// motion; a coordinate mismatch between the clamp target and the
    /// re-derived event must not warp again (stack overflow).
    pub confine_warp_active: bool,
    /// Re-entrancy / bypass guard for synthetic pointer motion used
    /// by warps and barrier corrective warps.
    pub barrier_bypass: bool,
    /// Last 256 translated pointer-motion samples. Recording happens once at
    /// the authoritative pointer fanout boundary after confinement/barriers.
    pub pointer_motion_history: std::collections::VecDeque<PointerMotionRecord>,
    /// Most recent input event timestamp seen by either fanout —
    /// stands in for "current server time" in XI1 grab time checks.
    pub xi1_last_input_time: u32,
    /// XI 1.x per-device freeze state for synchronous device grabs
    /// (AllowDeviceEvents). Only the XI1 fanout freezes — core / XI2
    /// delivery is unaffected, bounding the blast radius.
    pub xi1_frozen: HashMap<u16, Xi1Freeze>,
    /// XI 1.x per-device focus (SetDeviceFocus). Missing entry =
    /// device default (PointerRoot / RevertToNone).
    pub xi1_device_focus: HashMap<u16, Xi1DeviceFocus>,
    /// XI 1.x per-device key/button-down bitmasks + valuator mode
    /// (DeviceStateNotify source data). Missing entry = nothing down,
    /// Relative mode.
    pub xi1_device_input_state: HashMap<u16, Xi1DeviceInputState>,
    /// XI 1.x per-window do-not-propagate set
    /// (`XChangeDeviceDontPropagateList`). Each class packs
    /// `(deviceid << 8) | event_code` like every other XI1 class.
    /// `XSendExtensionEvent` honours this set during the propagate
    /// walk — see `xi1_send_extension_event_resolve_targets`
    /// (process_request.rs). The Xorg analogue is
    /// `OtherInputMasks.dontPropagateMask[deviceid]`
    /// (xserver.git Xi/getprop.c, exevents.c:2959).
    pub xi1_window_dont_propagate: HashMap<ResourceId, HashSet<u32>>,
    /// XI 1.x per-device pointer-button mapping
    /// (`XSetDeviceButtonMapping`). Index i (0-based) → physical button
    /// (1-based); 0 disables. Missing entry = identity (i → i+1). Xorg
    /// `Xi/setbmap.c::ProcXSetDeviceButtonMapping` keeps this on
    /// `dev->button->map`; we keep it per-device on the server because
    /// the mapping is server state, not connection state.
    pub xi1_button_map: HashMap<u16, Vec<u8>>,
    /// XI 1.x per-device modifier mapping
    /// (`XSetDeviceModifierMapping`). Stores `numKeyPerModifier` and
    /// the 8 × numKeyPerModifier keycode array. Missing entry =
    /// inherit from the backend keymap. Xorg
    /// `Xi/setmmap.c::ProcXSetDeviceModifierMapping`.
    pub xi1_modifier_map: HashMap<u16, (u8, Vec<u8>)>,
    /// XI 1.x per-device per-axis DEVICE_RESOLUTION control values.
    /// Each row is `[resolution, min_resolution, max_resolution]`
    /// for a single valuator (Xorg `dev->valuator->axes[i]`). Missing
    /// or short entries default to zero — xts5 ChangeDeviceControl
    /// 1 / 2 walk the resolution back through `XGetDeviceControl`.
    pub xi1_resolution: HashMap<u16, Vec<[i32; 3]>>,
    /// Active keyboard grab (explicit or passive-induced).
    pub active_keyboard_grab: Option<ActiveKeyboardGrab>,
    /// XFIXES regions owned by clients.
    pub xfixes_regions: HashMap<u32, XFixesRegion>,
    /// XFIXES/XInput pointer barriers owned by clients.
    pub pointer_barriers: HashMap<u32, PointerBarrier>,
    /// XFIXES selection event masks: (client, window, selection atom) -> mask.
    pub xfixes_selection_masks: HashMap<(u32, ResourceId, AtomId), u32>,
    /// XFIXES cursor event masks: (client, window) -> mask.
    pub xfixes_cursor_masks: HashMap<(u32, ResourceId), u32>,
    /// XFIXES major version each client negotiated (Xorg
    /// `XFixesClientRec.major_version`). It gates which requests the
    /// client may send; a client with no entry has not sent `QueryVersion`.
    pub xfixes_client_major: HashMap<u32, u32>,
    /// XFIXES `HideCursor` counts per client (Xorg `CursorHideCountRec`,
    /// one screen). The sprite is hidden while this map is non-empty.
    pub xfixes_cursor_hide_counts: HashMap<u32, u32>,
    /// SHAPE state per window. Missing entries mean the default window rectangle.
    pub shape_windows: HashMap<ResourceId, ShapeWindowState>,
    /// Rootless mode; `None` unless an embedder called `rootless::enable`.
    pub rootless: Option<crate::rootless::Rootless>,
    /// SHAPE select-input state: (client, window) -> enabled.
    pub shape_select_masks: HashMap<(u32, ResourceId), bool>,
    /// Unified pending-present store (spec "Unified pending-present
    /// store"), keyed by `present_id` so a future msc-parked entry (Task
    /// 7 — no `wait_id` at all) fits the same map as today's source-wait
    /// parking. `BTreeMap` on purpose: Task 6's per-window smallest-id
    /// scans need id-order iteration.
    pub present_pending_exec: BTreeMap<u64, PendingPresentEntry>,
    /// `wait_id → present_id` side map: `drain_ready_present_source_waits`
    /// returns backend-owned wait ids, and the destroy/disconnect purges
    /// need to filter by that same id — this keeps both working against
    /// the `present_id`-keyed `present_pending_exec` store above.
    pub present_wait_to_id: HashMap<u64, u64>,
    pub sync_counters: HashMap<u32, SyncCounter>,
    pub sync_alarms: HashMap<u32, SyncAlarm>,
    /// Per-XI2-master-device idle clock. Key = device id (VCP=2, VCK=3
    /// hard-coded in key_fanout.rs:29 / pointer_fanout.rs:30). Updated
    /// by the fanouts on each input event for the affected device.
    /// `dpms.last_activity` continues to track "any device" — that's the
    /// global IDLETIME baseline.
    pub per_device_last_activity: HashMap<u8, Instant>,
    /// Per-counter cache of the IDLETIME value at the last evaluator
    /// pass. Lets the post-poll evaluator compute `(old, new)`
    /// transitions for `trigger_fires`. Keyed by counter id (one of
    /// `IDLETIME_COUNTER` / `IDLETIME_DEVICE_VCP` / `IDLETIME_DEVICE_VCK`).
    /// Populated by `evaluate_idletime_alarms_post_poll` (Task 4) and the input-wake handler (Task 5).
    pub idletime_last_evaluated: HashMap<u32, i64>,
    /// XSync `Fence` resources (Phase 4.2.2). Phase 4.2.2 first cut
    /// stores only the triggered bit + owner; the underlying
    /// `VkSemaphore` for fences imported via DRI3 `FenceFromFD`
    /// (Task 19) lives on the KMS backend's `dri3_sync_resources` map.
    pub sync_fences: HashMap<u32, SyncFence>,
    pub damage_objects: HashMap<u32, DamageObject>,
    /// Clock for [`DamageObject::list_pos`] and [`DamageObject::created`].
    pub damage_list_clock: u64,
    /// Windows realized unpainted whose background goes into the redirect
    /// backing they are about to get.
    pub background_paint_after_backing: HashSet<ResourceId>,
    /// A real DamageNotify was queued after backend drawing. Before client
    /// output is allowed to drain, the core asks the backend to submit that
    /// drawing so an external compositor cannot sample ahead of it.
    pub damage_notify_flush_pending: bool,
    pub composite_redirects: crate::composite_redirects::CompositeRedirects,
    pub present_event_selections: HashMap<u32, PresentEventSelection>,
    /// `PresentNotifyMSC` requests parked for a future MSC, fired when a
    /// pageflip advances past their target (`drain_present_completions`).
    pub present_pending_msc: Vec<PendingNotifyMsc>,
    /// Monotonic Present completion id source (starts at 1; 0 is "unset").
    pub present_next_id: u64,
    /// Monotonic identity source for a numeric window XID's Present lifetime.
    /// Unlike the XID-keyed map below, this counter is never reset when a
    /// window is destroyed, so a later window reusing the same XID cannot be
    /// confused with backend completion events still in flight for the old
    /// resource.
    pub present_next_window_generation: u64,
    /// Active Present lifetime generation for each window that has accepted a
    /// Pixmap/PixmapSynced operation. Removed on window destruction.
    pub present_window_generations: HashMap<u32, u64>,
    /// Per-in-flight-present pacing target, set at request time, consumed at
    /// GPU-copy completion. Keyed by `present_id`.
    pub present_complete_gate: std::collections::HashMap<u64, PresentCompleteGate>,
    /// Completions parked until their target-msc vblank.
    pub present_pending_complete: Vec<PendingPresentComplete>,
    /// Raw general and completion clocks keyed by RANDR CRTC XID. Domain 0
    /// is the synthetic headless clock and normally remains at zero.
    pub present_crtc_clocks: HashMap<(u32, u64), PresentCrtcClock>,
    /// Per-window clock-continuity state. Entries are removed with their
    /// windows; pending requests retain their own offset snapshot.
    pub present_window_msc: HashMap<u32, PresentWindowMsc>,
    /// Diagnostic side-table: client_id → first WM_CLASS string the
    /// client set on any of its windows. Used by perf logs to attribute
    /// hot-path activity (e.g. SHM PutImage bursts) to a recognisable
    /// process name. Updated in the WM_CLASS property handler.
    pub client_wm_class: HashMap<u32, String>,
    /// MIT-SHM segments — keyed by client-supplied `shmseg` ID.
    pub mit_shm_segments: HashMap<u32, MitShmSegment>,
    /// GLX context registry. Indirect-rendering clients allocate one
    /// or more contexts via CreateContext / CreateNewContext /
    /// CreateContextAttribsARB; MakeCurrent picks one by XID and
    /// returns a server-issued contextTag the client uses to label
    /// subsequent rendering requests. Direct clients still go through
    /// this path to receive a valid contextTag.
    pub glx_contexts: HashMap<u32, GlxContext>,
    /// Monotonic counter for GLX `contextTag` values returned by
    /// `MakeCurrent` / `MakeContextCurrent`. Tag 0 is reserved by the
    /// protocol to mean "no context current".
    pub glx_next_context_tag: u32,
    /// GLX drawables (windows, pixmaps, pbuffers) — keyed by the GLX
    /// drawable XID the client chose at create-time.
    pub glx_drawables: HashMap<u32, GlxDrawable>,
    /// Per-client XFree86-VidMode protocol version selected through
    /// `SetClientVersion`. Missing means the legacy v0 reply layout, matching
    /// Xorg's `ClientMajorVersion`.
    pub vidmode_client_versions: HashMap<ClientId, (u16, u16)>,
    /// The screen's VidMode gamma (red, green, blue) as the last `SetGamma`
    /// stored it, which `GetGamma` reports: Xorg's `pScrn->gamma`, a float
    /// each, 1.0 until set.
    pub vidmode_gamma: [f32; 3],
    /// The screen's VidMode gamma table under every CRTC's RANDR ramp, as
    /// the last `SetGamma` or `SetGammaRamp` left it. `None` until the
    /// first: the identity, and the CRTCs load their RANDR ramps alone.
    pub vidmode_gamma_table: Option<crate::backend::gamma::VidModeGammaTable>,
    /// XI version each client announced with XIQueryVersion (Xorg
    /// `XIClientRec.major_version/minor_version`), kept by Xorg's rules:
    /// the first query sets it; a later one raises it only when both are
    /// 2.2 or newer. Absent = never queried (Xorg's 0.0). Xorg consults it
    /// to filter XI2 raw events under a grab (`FilterRawEvents`: an XI 2.0
    /// client gets no raw event from a grabbed device).
    pub xi2_client_versions: HashMap<ClientId, (u16, u16)>,
    /// RANDR version each client last sent in QueryVersion (Xorg
    /// `pRRClient->major_version/minor_version`, the client's own numbers).
    /// Absent = never queried (0.0). `RRClientKnowsRates` (≥ 1.1) picks the
    /// SetScreenConfig request size.
    pub randr_client_versions: HashMap<ClientId, (u32, u32)>,
    /// `GLX_EXT_texture_from_pixmap` is advertised only when the backend
    /// confirmed at init that it can allocate and export a BGRA8 dma-buf.
    /// Set once from `backend.supports_dmabuf_export()` during startup;
    /// read by the GLX string-builder in `process_request.rs`.
    pub glx_tfp_supported: bool,
    /// Vendor-name list answered for `GLX_VENDOR_NAMES_EXT`, snapshotted
    /// from the backend at startup. Space-separated, libglvnd priority
    /// order.
    pub glx_vendor_names: String,
    /// Server-side key auto-repeat state, keyed by the originating XI
    /// keyboard view. A key press on another keyboard cannot replace this
    /// device's repeat. The core loop's poll uses the earliest `next_fire`
    /// to compute its wake-up timeout so an idle server still costs zero CPU.
    pub key_repeats: HashMap<crate::core_loop::InputOrigin, KeyRepeatState>,
    /// Global DPMS extension state (power management).
    pub dpms: DpmsState,
    /// MIT-SCREEN-SAVER extension state.
    pub screensaver: ScreenSaverState,
    /// Core keyboard control (ChangeKeyboardControl/GetKeyboardControl).
    pub keyboard_control: KeyboardControlState,
    /// Core pointer control (ChangePointerControl/GetPointerControl).
    pub pointer_control: PointerControlState,
    /// Per-client close-down mode set by `SetCloseDownMode` (opcode 112).
    /// Absent / 0 = Destroy (default); 1 = RetainPermanent; 2 = RetainTemporary.
    /// Only non-zero entries are stored. Read at disconnect time to decide
    /// whether to free or retain the client's resources.
    pub close_down_modes: HashMap<u32, u8>,
    /// Clients whose connection has closed but whose resources are
    /// retained per their final `SetCloseDownMode`. Maps `client_id →
    /// close_mode` (1 = RetainPermanent, 2 = RetainTemporary). Each
    /// zombie's resources keep their original `owner: ClientId` so
    /// `KillClient(resource_id)` can target the exact creator,
    /// not a shared bucket. `KillClient(AllTemporary)` walks zombies
    /// with mode 2 and frees their resources.
    pub zombie_clients: HashMap<u32, u8>,
    /// COMPOSITE overlay claims — one entry per `XComposite::
    /// GetOverlayWindow`, in call order, recording the owning client.
    ///
    /// This is the **single** authority on how many holds the overlay
    /// has; the backend deliberately counts nothing. Two counters that
    /// can disagree is what leaked the overlay across a compositor
    /// crash. Claims do not decide existence: GetOverlayWindow
    /// materializes whenever the COW record is absent, and
    /// `DestroyWindow(COW)` leaves the claims (Xorg `compwindow.c:624-626`).
    ///
    /// Repeated Gets from one client push repeated entries, matching
    /// Xorg's N-`CompOverlayClientRec` model
    /// (`composite/compoverlay.c` `compCreateOverlayClient`), so
    /// `GetOverlayWindow` is deliberately **not** idempotent: each call
    /// needs its own `ReleaseOverlayWindow`.
    ///
    /// **No claim outlives its owner.** Entries are freed with the client
    /// by
    /// [`crate::core_loop::composite_overlay::release_client_overlay_claims`],
    /// driven from `process_disconnect`, which covers orderly disconnect,
    /// `KillClient` and a crash alike.
    pub cow_claims: Vec<ClientId>,
    /// Sticky, session-fatal: a **final** overlay teardown failed on a
    /// path where nobody is left to retry it — the last claimant had
    /// already departed.
    ///
    /// This is **not** a claim. No client owns it, nothing can release
    /// it, and its only exits are process termination or a reset that
    /// refuses to proceed. It exists because invariant "no claim outlives
    /// its owner" and "the overlay dies with the last claim" cannot both
    /// hold when the teardown itself fails: the claims go, and this owns
    /// the orphaned still-materialized overlay from then on.
    ///
    /// While it holds, `GetOverlayWindow` answers `BadAlloc` rather than
    /// handing a new compositor state inherited from a session that could
    /// not be torn down.
    ///
    /// It lives here rather than on the backend because core owns claim
    /// lifetime, so core owns the record that lifetime broke; and
    /// `ServerState` gives it the right lifetime under `-noreset` — as
    /// long as the server, which is as long as the orphaned overlay.
    pub cow_teardown_failed: bool,
    /// Terminal: a client's windows could not be destroyed (a plan holding
    /// the COW failed to prepare), so its teardown stopped with the client
    /// record, its resources and its resource-ID range still in place. The
    /// core loop shuts the server down at the end of the iteration. Holds
    /// the cause for the shutdown log.
    pub fatal_teardown: Option<String>,
    /// SYNC `Await` / `AwaitFence` in progress, keyed by client id. A client
    /// with an entry is suspended (Xorg `IgnoreClient`): the core loop's
    /// fair request queue keeps its later requests queued until the entry
    /// is removed — the await fired, or the client left.
    pub sync_awaits: HashMap<u32, SyncAwait>,
    /// RECORD contexts (`core_loop::record`).
    pub record: crate::core_loop::record::RecordState,
    /// SERVERTIME value last evaluated against alarms and awaits; the
    /// post-poll pass feeds `(last, now)` through the trigger tests the way
    /// Xorg's `ServertimeWakeupHandler` calls `SyncChangeCounter`.
    pub sync_servertime_last: Option<i64>,
    /// Cumulative XI2 scroll-axis values for the master pointer.
    /// `[0]` is valuator number 2 (vertical scroll), `[1]` is
    /// valuator number 3 (horizontal scroll). Increments by 1 per
    /// logical wheel click, matching the `increment=1.0` advertised
    /// on the XIScrollClass entries in the XIQueryDevice reply. GDK
    /// reads the cumulative value off each XI_Motion-with-scroll-
    /// axis event and computes deltas from the previous sample.
    /// Current XI master-pointer valuator state. Attached-source events
    /// copy their cumulative scroll values here, matching Xorg's UpdateFromMaster.
    pub scroll_axis_value: [i32; 2],
    /// Buttons held by physical pointer sources whose facets could not be
    /// published because XI device IDs were exhausted. These sources still
    /// participate in the attached master pointer's button aggregation.
    pub unpublished_pointer_buttons_down: HashMap<crate::xinput::InputSourceId, u16>,
    /// Key holds owned by each published XI keyboard, including virtual
    /// XTEST and explicit XTEST targets. The saved origin lets source cleanup
    /// submit the matching release through the normal guarded key path.
    pub key_down_by_device: HashMap<u16, HashMap<u8, crate::core_loop::InputOrigin>>,
    /// Key holds for enabled physical keyboard sources whose facet could not
    /// be published because XI IDs were exhausted.
    pub unpublished_keyboard_keys_down:
        HashMap<crate::xinput::InputSourceId, HashMap<u8, crate::core_loop::InputOrigin>>,
    /// Installed colormaps in install order (oldest first). Capacity
    /// is the server's max installed minimum; we only have a single
    /// hardware colormap (TrueColor) so the list mostly mirrors the
    /// current focus colormap. Read by `ListInstalledColormaps` and
    /// mutated by `InstallColormap` / `UninstallColormap`. Seeded with
    /// `ROOT_COLORMAP` at startup per X11 spec ("the default colormap
    /// for the screen is installed when the server first starts up").
    pub installed_colormaps: Vec<ResourceId>,
    /// Central XI registry. It owns the static masters/XTEST devices, live
    /// physical facets, and source metadata. Existing property/query helpers
    /// temporarily use its slice compatibility while consumers migrate.
    pub xi_devices: crate::xinput::XiRegistry,
    /// Xorg `last.slave` for the paired master pointer and keyboard.
    /// Floating, disabled, and removed slaves are cleared before they can be
    /// advertised as the current source again.
    xi_last_pointer_slave: Option<u16>,
    xi_last_keyboard_slave: Option<u16>,
    /// Removed XI facet snapshots waiting for the lifecycle notification
    /// stage. KMS fills this before unregistering the source so the later
    /// notification path retains the exact descriptors that disappeared.
    pub pending_xi_device_removals: Vec<crate::xinput::XiDevice>,
    /// Atom identity for the read-only XTEST marker on virtual devices 4/5.
    pub xtest_device_atom: AtomId,
    /// Atom identity for each device's `Device Enabled` property.
    pub xi_device_enabled_atom: AtomId,
    /// Pre-interned atom for the property-type literal `"FLOAT"`.
    ///
    /// `FLOAT` is **not** a predefined X atom, so the libinput
    /// `Accel Speed` family of properties — which Xorg types
    /// `FLOAT/32` — needs us to intern the name at startup so the
    /// type-atom on the wire never resolves to id 0.
    pub float_atom: AtomId,
    /// Atom identity for each device's `Coordinate Transformation
    /// Matrix` property (`XI_PROP_TRANSFORM` in Xorg).
    pub xi_ctm_atom: AtomId,
}

/// Server-side key auto-repeat for one input origin. Carries the original
/// `HostKeyEvent` so synthetic repeat events retain source, state, and
/// coordinates, plus the `Instant` at which the next repeat should fire.
/// The delay and interval are the XKB RepeatKeys controls in
/// [`KeyboardControlState`].
#[derive(Clone, Copy, Debug)]
pub struct KeyRepeatState {
    pub event: crate::host_x11::HostKeyEvent,
    pub next_fire: std::time::Instant,
}

/// One wait condition of a pending SYNC await (Xorg `SyncAwait`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncAwaitCondition {
    /// `Await` on a counter: `test_value` is already resolved (a relative
    /// wait was added to the counter's value when the request arrived).
    Counter {
        counter: u32,
        test_type: u32,
        test_value: i64,
        event_threshold: i64,
    },
    /// `AwaitFence` on a fence.
    Fence { fence: u32 },
}

impl SyncAwaitCondition {
    /// The counter or fence this condition waits on.
    #[must_use]
    pub fn object(&self) -> u32 {
        match *self {
            Self::Counter { counter, .. } => counter,
            Self::Fence { fence } => fence,
        }
    }
}

/// A suspended client's `Await` / `AwaitFence` (Xorg `SyncAwaitUnion`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SyncAwait {
    pub conditions: Vec<SyncAwaitCondition>,
}

/// GLX context resource. We never run server-side GL — direct-
/// rendering clients use the tag we assign at MakeCurrent to label
/// rendering requests, but no actual GL state is tracked here.
///
/// The remaining fields are what Xorg's `__GLXcontext` answers
/// `QueryContext` (`GLX_EXT_import_context`) and `IsDirect` from
/// (glxcmds.c `DoQueryContext` / `__glXDisp_IsDirect`): the share list,
/// the config's visual and FBConfig IDs, the screen, the render type and
/// the client's `isDirect` flag, all recorded at creation.
#[derive(Clone, Debug)]
pub struct GlxContext {
    pub owner: ClientId,
    pub screen: u32,
    /// X visual of the context's config; 0 for a visual-less FBConfig
    /// (Xorg `ctx->config->visualID`).
    pub visual_id: u32,
    /// FBConfig ID of the context's config; 0 when a GLX 1.0 visual has
    /// no synthesised FBConfig.
    pub fbconfig: u32,
    pub render_type: u32,
    /// `shareList` from the creation request (Xorg `ctx->share_id`).
    pub share_list: u32,
    pub is_direct: bool,
}

/// Which kind of drawable a `GlxDrawable` record wraps. Drives the
/// `GLX_DRAWABLE_TYPE` bit and the per-kind attribute set Xorg reports
/// (glxcmds.c:1890-1914). No `Default` impl on purpose — a missed
/// construction site must be a compile error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlxDrawableKind {
    Window,
    Pixmap,
    Pbuffer,
}

/// GLX drawable resource — `CreateGLXWindow` / `CreateGLXPixmap` /
/// `CreatePbuffer` allocations. Stores the bound X drawable, the
/// FBConfig the client picked, and the attributes Mesa later reads
/// back via `GetDrawableAttributes`.
#[derive(Clone, Debug)]
pub struct GlxDrawable {
    pub owner: ClientId,
    pub kind: GlxDrawableKind,
    pub x_drawable: u32,
    pub fbconfig: u32,
    /// Drawable size. For pbuffers this is the `GLX_PBUFFER_WIDTH`/`HEIGHT`
    /// from `CreatePbuffer`, reported back via `GetDrawableAttributes` as
    /// `GLX_WIDTH`/`GLX_HEIGHT` so Mesa can size the buffer. 0 for
    /// window/pixmap drawables (Mesa sizes those from the X drawable /
    /// `Present::ConfigureNotify`).
    pub width: u32,
    pub height: u32,
    /// `GLX_EVENT_MASK` recorded by `ChangeDrawableAttributes`, reported
    /// back verbatim (glxcmds.c:1494-1503 stores only this attribute).
    pub event_mask: u32,
    /// host_xid resolved at `glXCreatePixmap` acquire time, so release is
    /// robust to the X pixmap being freed first. Without this, a client
    /// calling X11 `FreePixmap` before `glXDestroyPixmap` (a common
    /// compositor ordering) would leave the release sites unable to
    /// re-resolve `x_drawable → host_xid` (the resource is gone), leaking
    /// the export ref forever. `None` for the window/pbuffer cases.
    pub glx_export_host_xid: Option<u32>,
    /// `GLX_TEXTURE_TARGET_EXT` value `GetDrawableAttributes` reports.
    /// Xorg answers `GLX_TEXTURE_2D_EXT` only when `pGlxDraw->target` is
    /// `GL_TEXTURE_2D`, else `GLX_TEXTURE_RECTANGLE_EXT`
    /// (glxcmds.c:1896-1897). A GLX 1.0 `CreateGLXPixmap` never runs
    /// `determineTextureTarget`, so its target stays 0 and Xorg reports
    /// RECTANGLE; Mesa adopts the reported target for a GLX 1.0 pixmap
    /// (glx_pbuffer.c `__glXGetDrawableAttribute`), because
    /// `glXCreateGLXPixmap` takes no attribute list. Every other creation
    /// path records `GLX_TEXTURE_2D_EXT`, the value yserver has always
    /// reported for them.
    pub texture_target: u32,
}

impl ServerState {
    /// Append an access policy. Policies run in installation order.
    pub fn install_access_policy(&mut self, policy: Arc<dyn crate::access::AccessPolicy>) {
        self.host_access.policies.push(policy);
    }

    /// Whether at least one access policy is installed.
    pub(crate) fn policies_installed(&self) -> bool {
        !self.host_access.policies.is_empty()
    }

    fn first_denial(
        &self,
        request: Option<crate::access::RequestOpcodes>,
        ask: impl Fn(
            &dyn crate::access::AccessPolicy,
            &crate::access::AccessContext<'_>,
        ) -> crate::access::Decision,
    ) -> crate::access::Decision {
        let policies = &self.host_access.policies;
        if policies.is_empty() {
            return crate::access::Decision::Allow;
        }

        let context = crate::access::AccessContext::new(self, request);
        for policy in policies {
            match ask(policy.as_ref(), &context) {
                crate::access::Decision::Allow => {}
                denial @ crate::access::Decision::Deny(_) => return denial,
            }
        }
        crate::access::Decision::Allow
    }

    /// The RANDR state clients see: the backend's plus the user modes.
    #[must_use]
    pub fn randr_view(&self) -> crate::randr::RandrView<'_> {
        crate::randr::RandrView::new(&self.randr, &self.randr_user_modes)
    }

    /// Resolve a resource's owner from the store for its exact resource kind.
    /// This remains separate from `ResourceTable::resource_owner`, whose
    /// narrower lookup is part of KillClient's existing BadValue behavior.
    #[must_use]
    pub(crate) fn access_resource_owner(
        &self,
        id: ResourceId,
        kind: crate::access::ResourceKind,
    ) -> Option<ClientId> {
        use crate::access::ResourceKind;

        let server_owner = crate::resources::SERVER_OWNER;
        match kind {
            ResourceKind::Window
            | ResourceKind::Pixmap
            | ResourceKind::Gc
            | ResourceKind::Font
            | ResourceKind::Cursor
            | ResourceKind::Colormap
            | ResourceKind::Picture
            | ResourceKind::GlyphSet
            | ResourceKind::Dri3Syncobj => self.resources.access_owner(id, kind),
            ResourceKind::Region => self.xfixes_regions.get(&id.0).map(|region| region.owner),
            ResourceKind::PointerBarrier => self
                .pointer_barriers
                .get(&id.0)
                .map(|barrier| barrier.owner),
            ResourceKind::SyncCounter => {
                if crate::core_loop::sync_await::is_system_counter(id.0) {
                    Some(server_owner)
                } else {
                    self.sync_counters.get(&id.0).map(|counter| counter.owner)
                }
            }
            ResourceKind::SyncAlarm => self.sync_alarms.get(&id.0).map(|alarm| alarm.owner),
            ResourceKind::SyncFence => self.sync_fences.get(&id.0).map(|fence| fence.owner),
            ResourceKind::Damage => self.damage_objects.get(&id.0).map(|damage| damage.owner),
            ResourceKind::PresentEventSelection => self
                .present_event_selections
                .get(&id.0)
                .map(|selection| selection.owner),
            ResourceKind::ShmSegment => self
                .mit_shm_segments
                .get(&id.0)
                .map(|segment| segment.owner),
            ResourceKind::GlxContext => self.glx_contexts.get(&id.0).map(|context| context.owner),
            ResourceKind::GlxDrawable => {
                self.glx_drawables.get(&id.0).map(|drawable| drawable.owner)
            }
            ResourceKind::RecordContext => self.record.owner(id.0),
            ResourceKind::RandrOutput => self
                .randr
                .outputs
                .iter()
                .any(|output| output.output_id == id.0)
                .then_some(server_owner),
            ResourceKind::RandrCrtc => self
                .randr
                .outputs
                .iter()
                .any(|output| output.crtc_id == id.0)
                .then_some(server_owner),
            // User modes belong to the server too (`rrmode.c:91-92`).
            ResourceKind::RandrMode => self.randr_view().mode_exists(id.0).then_some(server_owner),
            ResourceKind::RandrProvider => self.randr.provider(id.0).map(|_| server_owner),
        }
    }

    /// Ask installed policies whether a client may perform `mode` on a typed resource.
    pub(crate) fn check_resource(
        &self,
        client: ClientId,
        target: &crate::access::ResourceTarget,
        mode: crate::access::AccessMode,
        request: Option<crate::access::RequestOpcodes>,
    ) -> crate::access::Decision {
        if !self.policies_installed() {
            return crate::access::Decision::Allow;
        }
        if client == crate::resources::SERVER_OWNER {
            return crate::access::Decision::Allow;
        }
        self.first_denial(request, |policy, context| {
            policy.resource(context, client, target, mode)
        })
    }

    /// Ask installed policies whether a client may perform `mode` on a device.
    /// With no policies or for `SERVER_OWNER`, this returns without invoking a hook.
    /// Device checks do not perform an XI device lookup.
    /// Each caller owns device validation and chooses the device id to authorize.
    pub(crate) fn check_device(
        &self,
        client: ClientId,
        device: u16,
        mode: crate::access::AccessMode,
        request: Option<crate::access::RequestOpcodes>,
    ) -> crate::access::Decision {
        if !self.policies_installed() {
            return crate::access::Decision::Allow;
        }
        if client == crate::resources::SERVER_OWNER {
            return crate::access::Decision::Allow;
        }
        self.first_denial(request, |policy, context| {
            policy.device(context, client, device, mode)
        })
    }

    /// Ask installed policies whether a client may perform `mode` on a property.
    pub(crate) fn check_property(
        &self,
        client: ClientId,
        window: ResourceId,
        property: AtomId,
        mode: crate::access::AccessMode,
        request: Option<crate::access::RequestOpcodes>,
    ) -> crate::access::Decision {
        if !self.policies_installed() {
            return crate::access::Decision::Allow;
        }
        if client == crate::resources::SERVER_OWNER {
            return crate::access::Decision::Allow;
        }
        self.first_denial(request, |policy, context| {
            policy.property(context, client, window, property, mode)
        })
    }

    /// Ask installed policies whether a client may send this event batch to a window.
    pub(crate) fn check_send(
        &self,
        sender: ClientId,
        window: ResourceId,
        device: Option<u16>,
        events: &crate::access::EventBatch<'_>,
        request: Option<crate::access::RequestOpcodes>,
    ) -> crate::access::Decision {
        if !self.policies_installed() {
            return crate::access::Decision::Allow;
        }
        if sender == crate::resources::SERVER_OWNER {
            return crate::access::Decision::Allow;
        }
        self.first_denial(request, |policy, context| {
            policy.send(context, sender, window, device, events)
        })
    }

    /// Ask installed policies whether a client may receive this event batch for a subject.
    pub(crate) fn check_receive(
        &self,
        recipient: ClientId,
        subject: crate::access::EventSubject,
        events: &crate::access::EventBatch<'_>,
        request: Option<crate::access::RequestOpcodes>,
    ) -> crate::access::Decision {
        if !self.policies_installed() {
            return crate::access::Decision::Allow;
        }
        self.first_denial(request, |policy, context| {
            policy.receive(context, recipient, subject, events)
        })
    }

    /// Ask installed policies about a server operation, stopping at the first denial.
    pub(crate) fn check_server(
        &self,
        client: ClientId,
        mode: crate::access::AccessMode,
        request: Option<crate::access::RequestOpcodes>,
    ) -> crate::access::Decision {
        self.first_denial(request, |policy, context| {
            policy.server(context, client, mode)
        })
    }

    /// Ask installed policies whether an extension is visible in discovery.
    pub(crate) fn check_extension_access(
        &self,
        client: ClientId,
        extension: &str,
        request: Option<crate::access::RequestOpcodes>,
    ) -> crate::access::Decision {
        self.first_denial(request, |policy, context| {
            policy.extension_access(context, client, extension)
        })
    }

    /// Ask installed policies whether a request may be dispatched to an extension.
    pub(crate) fn check_extension_dispatch(
        &self,
        client: ClientId,
        extension: &str,
        request: Option<crate::access::RequestOpcodes>,
    ) -> crate::access::Decision {
        self.first_denial(request, |policy, context| {
            policy.extension_dispatch(context, client, extension)
        })
    }

    /// Notify every installed policy in installation order.
    pub(crate) fn notify_policies(
        &self,
        f: impl Fn(&dyn crate::access::AccessPolicy, &crate::access::AccessContext<'_>),
    ) {
        let policies = &self.host_access.policies;
        if policies.is_empty() {
            return;
        }

        let context = crate::access::AccessContext::new(self, None);
        for policy in policies {
            f(policy.as_ref(), &context);
        }
    }

    /// Install the complete active pointer-grab snapshot.
    pub fn set_pointer_grab(&mut self, grab: ActivePointerGrab) {
        self.active_pointer_grab = Some(grab);
    }

    /// Tear down the active pointer grab.
    pub fn clear_pointer_grab(&mut self) {
        self.active_pointer_grab = None;
    }

    /// Remove an implicit XI2 slave grab without applying explicit-grab
    /// teardown to freezes, cursors, or device attachment.
    pub fn remove_implicit_xi2_pointer_grab(
        &mut self,
        device_id: u16,
    ) -> Option<ActivePointerGrab> {
        if self
            .xi2_pointer_grabs
            .get(&device_id)
            .is_some_and(|grab| grab.implicit)
        {
            self.xi2_pointer_grabs.remove(&device_id)
        } else {
            None
        }
    }

    /// Temporarily float a slave for an explicit XI2 grab, saving its
    /// attachment so deactivation and disconnect can restore it. XTEST 4/5
    /// have no physical facet, but are slaves like the dynamic facets. Xorg
    /// detaches every slave for explicit pointer/keyboard XI2 grabs
    /// (`dix/events.c:1621-1624,1743-1746`); `DetachFromMaster` returns early
    /// only when it is already floating (`dix/events.c:1461-1468`).
    pub fn detach_xi2_slave(&mut self, device_id: u16) -> bool {
        let Some(device) = self.xi_devices.device(device_id) else {
            return false;
        };
        let Some(role) = self.xi_devices.role(device_id) else {
            return false;
        };
        if !device.enabled
            || !matches!(
                role,
                crate::xinput::XiDeviceRole::SlavePointer
                    | crate::xinput::XiDeviceRole::SlaveKeyboard
            )
        {
            return false;
        }
        let Some(master) = device.attached_master else {
            return false;
        };
        self.xi_clear_last_slave(device_id);
        self.xi2_detached_masters.insert(device_id, master);
        if role == crate::xinput::XiDeviceRole::SlavePointer {
            self.floating_pointer_positions.insert(
                device_id,
                (
                    f32::from(self.pointer_root.0),
                    f32::from(self.pointer_root.1),
                ),
            );
        }
        if let Some(device) = self.xi_devices.device_mut(device_id) {
            device.attached_master = None;
        }
        true
    }

    /// Restore the attachment saved by [`Self::detach_xi2_slave`].
    pub fn reattach_xi2_slave(&mut self, device_id: u16) -> bool {
        let Some(detached_master) = self.xi2_detached_masters.remove(&device_id) else {
            return false;
        };
        let Some(device) = self.xi_devices.device_mut(device_id) else {
            self.floating_pointer_positions.remove(&device_id);
            return false;
        };
        if device.enabled {
            device.attached_master = Some(detached_master);
        } else {
            device.attached_master = None;
        }
        self.floating_pointer_positions.remove(&device_id);
        true
    }

    #[must_use]
    pub fn new() -> Self {
        Self::with_geometry(800, 600)
    }

    #[must_use]
    pub fn with_geometry(width: u16, height: u16) -> Self {
        let randr = RandrState::nested(0, width, height);
        Self::with_geometry_and_randr(width, height, randr, crate::randr::DEFAULT_OUTPUT_DPI)
    }

    fn with_geometry_and_randr(width: u16, height: u16, randr: RandrState, dpi: i32) -> Self {
        let mut resources = ResourceTable::new();
        if let Some(root) = resources.window_mut(ROOT_WINDOW) {
            root.width = width;
            root.height = height;
        }
        if let Some(overlay) = resources.window_mut(COMPOSITE_OVERLAY_WINDOW) {
            overlay.width = width;
            overlay.height = height;
        }
        let mut atoms = AtomTable::new();
        // Intern the XI 1.x device-type atoms at server startup so that
        // clients calling InternAtom(only_if_exists=true) at session init
        // (e.g. MATE's settings daemon checking for "TOUCHPAD") find them
        // before calling XListInputDevices.
        atoms.intern(crate::xinput::XI_ATOM_MOUSE, false);
        atoms.intern(crate::xinput::XI_ATOM_KEYBOARD, false);
        atoms.intern(crate::xinput::XI_ATOM_TOUCHPAD, false);
        let xtest_device_atom = atoms.intern(crate::xinput::PROP_XTEST_DEVICE, false);
        let xi_device_enabled_atom = atoms.intern(crate::xinput::PROP_DEVICE_ENABLED, false);
        // FLOAT is not a predefined X atom; intern it now so the
        // libinput accel-speed property family can stamp
        // type=float_atom on its wire replies without a per-request
        // intern dance.
        let float_atom = atoms.intern("FLOAT", false);
        let xi_ctm_atom = atoms.intern(crate::xinput::PROP_COORDINATE_TRANSFORM_MATRIX, false);
        let mut xi_devices = crate::xinput::XiRegistry::new();
        for device_id in [
            crate::xinput::DEVICEID_MASTER_POINTER,
            crate::xinput::DEVICEID_MASTER_KEYBOARD,
            crate::xinput::DEVICEID_XTEST_POINTER,
            crate::xinput::DEVICEID_XTEST_KEYBOARD,
        ] {
            xi_devices
                .device_mut(device_id)
                .expect("XiRegistry creates all four base devices")
                .properties
                .insert(
                    xi_device_enabled_atom,
                    crate::xinput::XiProperty {
                        type_atom: crate::xinput::XA_INTEGER,
                        format: 8,
                        data: vec![1],
                        read_only: false,
                        deletable: false,
                    },
                );
            // Xorg installs the CTM on every input device at
            // AddInputDevice (devices.c); writes still require a
            // valuator class, so the keyboard devices keep a read-only
            // de facto matrix like Xorg's.
            let device = xi_devices
                .device_mut(device_id)
                .expect("XiRegistry creates all four base devices");
            crate::xinput::seed_transform_matrix_property(device, xi_ctm_atom, float_atom);
        }
        for device_id in [
            crate::xinput::DEVICEID_XTEST_POINTER,
            crate::xinput::DEVICEID_XTEST_KEYBOARD,
        ] {
            xi_devices
                .device_mut(device_id)
                .expect("XiRegistry creates both XTEST devices")
                .properties
                .insert(
                    xtest_device_atom,
                    crate::xinput::XiProperty {
                        type_atom: crate::xinput::XA_INTEGER,
                        format: 8,
                        data: vec![1],
                        read_only: true,
                        deletable: false,
                    },
                );
        }
        let mut state = Self {
            atoms,
            resources,
            clients: HashMap::new(),
            server_grab_owner: None,
            id_allocator: IdAllocator::new(),
            start_instant: Instant::now(),
            host_access: crate::core_loop::auth::HostAccessHandle::default(),
            receive_request: None,
            randr,
            randr_select_masks: HashMap::new(),
            randr_primary_output_explicit: false,
            randr_output_properties: HashMap::new(),
            startup_output_dpi: dpi,
            randr_client_monitors: Vec::new(),
            randr_user_modes: crate::randr::RandrUserModes::default(),
            randr_unsupported_warned_mask: 0,
            xkb_clients: HashMap::new(),
            xkb_interests: HashMap::new(),
            selections: HashMap::new(),
            pointer_root: (0, 0),
            master_sprite_root: (0, 0),
            active_pointer_grab: None,
            xi2_pointer_grabs: HashMap::new(),
            xi2_keyboard_grabs: HashMap::new(),
            xi2_detached_masters: HashMap::new(),
            floating_pointer_positions: HashMap::new(),
            button_grabs: Vec::new(),
            xi_input_clients: HashMap::new(),
            xi1_window_input_events: HashMap::new(),
            sync_pending: std::collections::VecDeque::new(),
            playing_sync_events: false,
            key_grabs: Vec::new(),
            xi1_passive_grabs: Vec::new(),
            xi1_active_grabs: HashMap::new(),
            xi1_last_grab_time: 0,
            last_pointer_grab_time: 0,
            last_keyboard_grab_time: 0,
            core_focus: CoreFocus::default(),
            keymap_overrides: HashMap::new(),
            pointer_mapping_override: None,
            modifier_mapping_override: None,
            keys_down: [0u8; 32],
            xkb_announced: (0, (0, 0, 0, 0)),
            xkb_announced_indicators: 0,
            pointer_confine_to: ResourceId(0),
            buttons_down: 0,
            confine_warp_active: false,
            barrier_bypass: false,
            pointer_motion_history: std::collections::VecDeque::new(),
            xi1_last_input_time: 0,
            xi1_frozen: HashMap::new(),
            xi1_device_focus: HashMap::new(),
            xi1_device_input_state: HashMap::new(),
            xi1_window_dont_propagate: HashMap::new(),
            xi1_button_map: HashMap::new(),
            xi1_modifier_map: HashMap::new(),
            xi1_resolution: HashMap::new(),
            active_keyboard_grab: None,
            xfixes_regions: HashMap::new(),
            pointer_barriers: HashMap::new(),
            xfixes_selection_masks: HashMap::new(),
            xfixes_cursor_masks: HashMap::new(),
            xfixes_client_major: HashMap::new(),
            xfixes_cursor_hide_counts: HashMap::new(),
            shape_windows: HashMap::new(),
            rootless: None,
            shape_select_masks: HashMap::new(),
            present_pending_exec: BTreeMap::new(),
            present_wait_to_id: HashMap::new(),
            sync_counters: HashMap::new(),
            sync_alarms: HashMap::new(),
            per_device_last_activity: HashMap::new(),
            idletime_last_evaluated: HashMap::new(),
            sync_fences: HashMap::new(),
            damage_objects: HashMap::new(),
            damage_list_clock: 0,
            background_paint_after_backing: HashSet::new(),
            damage_notify_flush_pending: false,
            composite_redirects: crate::composite_redirects::CompositeRedirects::default(),
            present_event_selections: HashMap::new(),
            present_pending_msc: Vec::new(),
            present_next_id: 1,
            present_next_window_generation: 1,
            present_window_generations: HashMap::new(),
            present_complete_gate: std::collections::HashMap::new(),
            present_pending_complete: Vec::new(),
            present_crtc_clocks: HashMap::new(),
            present_window_msc: HashMap::new(),
            client_wm_class: HashMap::new(),
            mit_shm_segments: HashMap::new(),
            glx_contexts: HashMap::new(),
            glx_next_context_tag: 1,
            glx_drawables: HashMap::new(),
            vidmode_client_versions: HashMap::new(),
            vidmode_gamma: [1.0; 3],
            vidmode_gamma_table: None,
            xi2_client_versions: HashMap::new(),
            randr_client_versions: HashMap::new(),
            glx_tfp_supported: false,
            glx_vendor_names: glx::VENDOR_NAMES.to_string(),
            sync_awaits: HashMap::new(),
            record: crate::core_loop::record::RecordState::default(),
            sync_servertime_last: None,
            key_repeats: HashMap::new(),
            dpms: DpmsState::new(false),
            screensaver: ScreenSaverState::new(),
            keyboard_control: KeyboardControlState::new(),
            pointer_control: PointerControlState::new(),
            close_down_modes: HashMap::new(),
            zombie_clients: HashMap::new(),
            cow_claims: Vec::new(),
            cow_teardown_failed: false,
            fatal_teardown: None,
            scroll_axis_value: [0; 2],
            unpublished_pointer_buttons_down: HashMap::new(),
            key_down_by_device: HashMap::new(),
            unpublished_keyboard_keys_down: HashMap::new(),
            installed_colormaps: vec![crate::resources::ROOT_COLORMAP],
            xi_devices,
            xi_last_pointer_slave: None,
            xi_last_keyboard_slave: None,
            pending_xi_device_removals: Vec::new(),
            xtest_device_atom,
            xi_device_enabled_atom,
            float_atom,
            xi_ctm_atom,
        };
        state.sync_randr_output_properties();
        state
    }

    /// Allocate the next monotonic Present completion id (never 0).
    pub fn next_present_id(&mut self) -> u64 {
        let id = self.present_next_id;
        self.present_next_id = self.present_next_id.wrapping_add(1).max(1);
        id
    }

    /// Return the active Present lifetime identity for `window`, allocating a
    /// fresh nonzero generation when this is the first accepted Present since
    /// the window was created (or recreated with a reused numeric XID).
    pub fn present_window_generation(&mut self, window: u32) -> u64 {
        if let Some(&generation) = self.present_window_generations.get(&window) {
            return generation;
        }
        let generation = self.present_next_window_generation;
        self.present_next_window_generation = self
            .present_next_window_generation
            .checked_add(1)
            .expect("Present window generation exhausted");
        self.present_window_generations.insert(window, generation);
        generation
    }

    /// Register one physical input source and seed properties on each of its
    /// independent XI facets. Existing sources retain their facet IDs and
    /// property maps; continuation refreshes only values whose entries remain.
    pub fn xi_register_source(&mut self, info: &crate::core_loop::DeviceInfo) -> Vec<u16> {
        let continuation = self.xi_devices.source(info.source_id).is_some();
        let previous_enabled: HashMap<u16, bool> = if continuation {
            [
                self.xi_devices
                    .facet(info.source_id, crate::xinput::XiFacetKind::Keyboard),
                self.xi_devices
                    .facet(info.source_id, crate::xinput::XiFacetKind::PointerTouch),
            ]
            .into_iter()
            .flatten()
            .filter_map(|id| {
                self.xi_devices
                    .device(id)
                    .map(|device| (id, device.enabled))
            })
            .collect()
        } else {
            HashMap::new()
        };
        let ids = self.xi_devices.register(info);
        if !continuation {
            for &id in &ids {
                if let Some(device) = self.xi_devices.device_mut(id) {
                    device.properties.insert(
                        self.xi_device_enabled_atom,
                        crate::xinput::XiProperty {
                            type_atom: crate::xinput::XA_INTEGER,
                            format: 8,
                            data: vec![0],
                            read_only: false,
                            deletable: false,
                        },
                    );
                    crate::xinput::seed_transform_matrix_property(
                        device,
                        self.xi_ctm_atom,
                        self.float_atom,
                    );
                }
            }
        }
        for id in &ids {
            if !self
                .xi_devices
                .device(*id)
                .is_some_and(|device| device.enabled)
            {
                // DisableDevice clears the master's lastSlave reference
                // (devices.c:488-492). A grab's saved attachment is a
                // separate temporary state; it must not survive disable.
                self.xi_clear_last_slave(*id);
                self.xi2_detached_masters.remove(id);
                self.floating_pointer_positions.remove(id);
            } else if previous_enabled.get(id) == Some(&false) {
                // Re-enable from the facet's role-derived home master,
                // discarding any stale grab-position state.
                self.xi2_detached_masters.remove(id);
                self.floating_pointer_positions.remove(id);
            }
        }
        for &id in &ids {
            if continuation {
                let Some(mut seeded) = self.xi_devices.device(id).cloned() else {
                    continue;
                };
                seeded.properties.clear();
                crate::xinput::seed_pointer_properties(
                    &mut seeded,
                    &mut self.atoms,
                    self.float_atom,
                    info,
                );
                if let Some(device) = self.xi_devices.device_mut(id) {
                    for (atom, fresh) in seeded.properties {
                        if let Some(existing) = device.properties.get_mut(&atom) {
                            existing.type_atom = fresh.type_atom;
                            existing.format = fresh.format;
                            existing.data = fresh.data;
                        }
                    }
                }
            } else if let Some(device) = self.xi_devices.device_mut(id) {
                crate::xinput::seed_pointer_properties(
                    device,
                    &mut self.atoms,
                    self.float_atom,
                    info,
                );
            }
        }
        ids
    }

    /// Replace a device's `Device Enabled` byte after an actual enabled-state
    /// transition. Returns the property notification kind expected by the
    /// shared XI1/XI2 property-event emitter.
    pub(crate) fn xi_update_device_enabled_property(
        &mut self,
        device_id: u16,
        enabled: bool,
    ) -> Option<crate::xinput::PropWhat> {
        let atom = self.xi_device_enabled_atom;
        let device = self.xi_devices.device_mut(device_id)?;
        let (what, deletable) = match device.properties.get(&atom) {
            Some(existing) => (crate::xinput::PropWhat::Modified, existing.deletable),
            // XI/xiproperty.c::XICreateDeviceProperty initializes a property
            // recreated after GetProperty(delete) as deletable (lines 575-592).
            None => (crate::xinput::PropWhat::Created, true),
        };
        device.properties.insert(
            atom,
            crate::xinput::XiProperty {
                type_atom: crate::xinput::XA_INTEGER,
                format: 8,
                data: vec![u8::from(enabled)],
                read_only: false,
                deletable,
            },
        );
        Some(what)
    }

    /// Refresh metadata for a retained source while preserving the enabled
    /// facts on its individual facets.
    pub fn xi_refresh_source(&mut self, info: &crate::core_loop::DeviceInfo) -> Vec<u16> {
        let ids = self.xi_devices.refresh_source(info);
        for &id in &ids {
            let Some(mut seeded) = self.xi_devices.device(id).cloned() else {
                continue;
            };
            seeded.properties.clear();
            crate::xinput::seed_pointer_properties(
                &mut seeded,
                &mut self.atoms,
                self.float_atom,
                info,
            );
            if let Some(device) = self.xi_devices.device_mut(id) {
                for (atom, fresh) in seeded.properties {
                    if let Some(existing) = device.properties.get_mut(&atom) {
                        existing.type_atom = fresh.type_atom;
                        existing.format = fresh.format;
                        existing.data = fresh.data;
                    }
                }
            }
        }
        ids
    }

    /// Change one facet's VT/session enabled state. A disable clears the
    /// master last-slave reference but deliberately retains the attachment
    /// until its Disabled hierarchy snapshot has been emitted.
    pub fn xi_set_facet_session_enabled(&mut self, device_id: u16, enabled: bool) -> bool {
        if !enabled {
            self.xi_clear_last_slave(device_id);
        }
        let changed = self
            .xi_devices
            .set_facet_session_enabled(device_id, enabled);
        if enabled && changed {
            self.xi2_detached_masters.remove(&device_id);
            self.floating_pointer_positions.remove(&device_id);
        }
        changed
    }

    /// Change one physical facet's client Device Enabled preference. A
    /// disable clears the master's last-slave reference but retains the
    /// attachment for its Disabled hierarchy snapshot. A re-enable removes
    /// any grab-floating bookkeeping only when session state also makes the
    /// facet enabled.
    pub fn xi_set_facet_client_disabled(&mut self, device_id: u16, disabled: bool) -> bool {
        if disabled {
            self.xi_clear_last_slave(device_id);
        }
        let changed = self
            .xi_devices
            .set_facet_client_disabled(device_id, disabled);
        if !disabled
            && changed
            && self
                .xi_devices
                .device(device_id)
                .is_some_and(|device| device.enabled)
        {
            self.xi2_detached_masters.remove(&device_id);
            self.floating_pointer_positions.remove(&device_id);
        }
        changed
    }

    /// Remove one facet after its Disabled/Removed notifications have been
    /// sent. This keeps a mixed source's other facet live until its own turn.
    pub fn xi_unregister_facet(&mut self, device_id: u16) -> Option<crate::xinput::XiDevice> {
        let device = self.xi_devices.device(device_id)?.clone();
        let source_id = device.source_id?;
        self.xi_clear_last_slave(device_id);

        if let Some(grab) = self.xi2_pointer_grabs.remove(&device_id)
            && let Some(freeze) = self.xi1_frozen.get_mut(&device_id)
            && freeze.other == Some(grab.owner)
        {
            freeze.other = None;
        }
        if let Some(grab) = self.xi2_keyboard_grabs.remove(&device_id)
            && let Some(freeze) = self.xi1_frozen.get_mut(&device_id)
            && freeze.other == Some(grab.owner)
        {
            freeze.other = None;
        }
        self.xi2_detached_masters.remove(&device_id);
        self.floating_pointer_positions.remove(&device_id);
        self.xi1_frozen.remove(&device_id);
        self.xi1_device_focus.remove(&device_id);
        self.xi1_device_input_state.remove(&device_id);
        self.xi1_button_map.remove(&device_id);
        self.xi1_modifier_map.remove(&device_id);
        self.xi1_resolution.remove(&device_id);
        self.xi1_active_grabs.remove(&device_id);
        self.button_grabs.retain(|grab| grab.device_id != device_id);
        self.key_grabs.retain(|grab| grab.device_id != device_id);
        self.xi1_passive_grabs
            .retain(|grab| grab.deviceid != device_id);
        self.sync_pending
            .retain(|pending| pending.device != device_id);
        self.key_down_by_device.remove(&device_id);

        let removed = self.xi_devices.remove_facet(device_id)?;
        if self.xi_devices.source(source_id).is_none() {
            self.unpublished_keyboard_keys_down.remove(&source_id);
            self.unpublished_pointer_buttons_down.remove(&source_id);
        }
        Some(removed)
    }

    /// Finish a physical facet disable after its disabled notification has
    /// been built from the still-attached snapshot (devices.c:532-539).
    pub fn xi_float_disabled_device(&mut self, device_id: u16) {
        let Some(device) = self.xi_devices.device(device_id) else {
            return;
        };
        if device.enabled || device.facet.is_none() {
            return;
        }
        self.xi_clear_last_slave(device_id);
        self.xi2_detached_masters.remove(&device_id);
        self.floating_pointer_positions.remove(&device_id);
        if let Some(device) = self.xi_devices.device_mut(device_id) {
            device.attached_master = None;
        }
    }

    /// Remove one physical source and every facet it currently owns.
    pub fn xi_unregister_source(&mut self, source: crate::xinput::InputSourceId) -> Vec<u16> {
        let ids: Vec<u16> = [
            self.xi_devices
                .facet(source, crate::xinput::XiFacetKind::Keyboard),
            self.xi_devices
                .facet(source, crate::xinput::XiFacetKind::PointerTouch),
        ]
        .into_iter()
        .flatten()
        .collect();
        for id in &ids {
            self.xi_clear_last_slave(*id);
        }
        let removed_descriptors: Vec<crate::xinput::XiDevice> = ids
            .iter()
            .filter_map(|id| self.xi_devices.device(*id).cloned())
            .collect();
        let removed_grabs: Vec<(u16, ClientId)> = ids
            .iter()
            .filter_map(|id| {
                self.xi2_pointer_grabs
                    .get(id)
                    .map(|grab| (*id, grab.owner))
                    .or_else(|| {
                        self.xi2_keyboard_grabs
                            .get(id)
                            .map(|grab| (*id, grab.owner))
                    })
            })
            .collect();
        for (id, owner) in removed_grabs {
            let paired = self.xi_devices.paired_master(id).or_else(|| {
                self.xi2_detached_masters
                    .get(&id)
                    .and_then(|master| self.xi_devices.paired_master(*master))
            });
            if let Some(freeze) = paired.and_then(|paired| self.xi1_frozen.get_mut(&paired))
                && freeze.other == Some(owner)
            {
                freeze.other = None;
            }
        }
        for id in &ids {
            self.xi2_pointer_grabs.remove(id);
            self.xi2_keyboard_grabs.remove(id);
            self.xi2_detached_masters.remove(id);
            self.floating_pointer_positions.remove(id);
            self.xi1_frozen.remove(id);
            self.xi1_device_focus.remove(id);
            self.xi1_device_input_state.remove(id);
            self.xi1_button_map.remove(id);
            self.xi1_modifier_map.remove(id);
            self.xi1_resolution.remove(id);
            self.xi1_active_grabs.remove(id);
        }
        self.button_grabs
            .retain(|grab| !ids.contains(&grab.device_id));
        self.key_grabs.retain(|grab| !ids.contains(&grab.device_id));
        self.xi1_passive_grabs
            .retain(|grab| !ids.contains(&grab.deviceid));
        self.sync_pending
            .retain(|pending| !ids.contains(&pending.device));
        // These bitmaps are keyed outside the device table. Drop them at the
        // unregister boundary so a reused XI id cannot inherit an old
        // keyboard hold. The normal backend path has already sent guarded
        // releases first (Xorg dix/devices.c:2626-2653); this also makes
        // registry teardown remove the per-device held state itself.
        for id in &ids {
            self.key_down_by_device.remove(id);
        }
        self.unpublished_keyboard_keys_down.remove(&source);
        self.unpublished_pointer_buttons_down.remove(&source);
        self.pending_xi_device_removals.extend(removed_descriptors);
        self.xi_devices.remove(source)
    }

    /// Return facet snapshots queued by [`Self::xi_unregister_source`] for
    /// the physical-device notification publisher.
    pub fn take_xi_removed_device_descriptors(&mut self) -> Vec<crate::xinput::XiDevice> {
        std::mem::take(&mut self.pending_xi_device_removals)
    }

    /// Current last attached slave for master pointer 2 or keyboard 3.
    #[must_use]
    pub fn xi_last_slave(&self, master_id: u16) -> Option<u16> {
        match master_id {
            crate::xinput::DEVICEID_MASTER_POINTER => self.xi_last_pointer_slave,
            crate::xinput::DEVICEID_MASTER_KEYBOARD => self.xi_last_keyboard_slave,
            _ => None,
        }
    }

    /// Update Xorg-style `lastSlave` after an input edge. Returns true only
    /// when the attached source actually changed; disabled and floating
    /// devices cannot become a master's current source.
    pub fn xi_record_last_slave(&mut self, master_id: u16, slave_id: u16) -> bool {
        let Some(device) = self.xi_devices.device(slave_id) else {
            return false;
        };
        if !device.enabled || device.attached_master != Some(master_id) {
            return false;
        }
        let expected_role = match master_id {
            crate::xinput::DEVICEID_MASTER_POINTER => crate::xinput::XiDeviceRole::SlavePointer,
            crate::xinput::DEVICEID_MASTER_KEYBOARD => crate::xinput::XiDeviceRole::SlaveKeyboard,
            _ => return false,
        };
        if self.xi_devices.role(slave_id) != Some(expected_role) {
            return false;
        }
        let last_slave = match master_id {
            crate::xinput::DEVICEID_MASTER_POINTER => &mut self.xi_last_pointer_slave,
            crate::xinput::DEVICEID_MASTER_KEYBOARD => &mut self.xi_last_keyboard_slave,
            _ => return false,
        };
        if *last_slave == Some(slave_id) {
            return false;
        }
        *last_slave = Some(slave_id);
        // Xorg UpdateFromMaster copies each present class from the new slave
        // and records that slave ID in the copied class (`Xi/exevents.c:592,
        // 630`). Store the class metadata separately from lastSlave so
        // disable/removal can clear the latter without resetting XIQueryDevice
        // or DeviceChanged's retained class source.
        let class_shape = device.class_shape;
        if let Some(master) = self.xi_devices.device_mut(master_id) {
            master.class_shape = class_shape;
            master.class_sourceid = slave_id;
        }
        true
    }

    /// Clear only the `lastSlave` reference before its slave is disabled,
    /// detached, or removed. Xorg's `DisableDevice` does the same at
    /// `dix/devices.c:488-492`; copied classes and their source IDs remain
    /// stored until a later `DeepCopyDeviceClasses` switch replaces them.
    /// It is harmless when the device was not current.
    pub fn xi_clear_last_slave(&mut self, slave_id: u16) {
        if self.xi_last_pointer_slave == Some(slave_id) {
            self.xi_last_pointer_slave = None;
        }
        if self.xi_last_keyboard_slave == Some(slave_id) {
            self.xi_last_keyboard_slave = None;
        }
    }

    /// The connected clients that count as users of the server: all but
    /// the internal ones.
    #[must_use]
    pub fn counted_clients(&self) -> usize {
        self.clients.values().filter(|c| !c.internal).count()
    }

    #[must_use]
    pub fn timestamp_now(&self) -> u32 {
        // X11 timestamps are 32-bit milliseconds; truncation is intentional.
        let elapsed = self.start_instant.elapsed().as_millis();
        #[allow(clippy::cast_possible_truncation)]
        let ts = elapsed as u32;
        ts
    }

    /// Baseline `Instant` for an IDLETIME-family counter. Falls back to
    /// `dpms.last_activity` (global) for unknown counters so that a
    /// per-device counter query before any device-specific input has
    /// landed still returns a sensible "any device" idle.
    #[must_use]
    pub fn idletime_baseline(&self, counter: u32) -> Instant {
        use yserver_protocol::x11::sync as x11sync;
        match counter {
            x11sync::IDLETIME_DEVICE_VCP => self
                .per_device_last_activity
                .get(&2)
                .copied()
                .unwrap_or(self.dpms.last_activity),
            x11sync::IDLETIME_DEVICE_VCK => self
                .per_device_last_activity
                .get(&3)
                .copied()
                .unwrap_or(self.dpms.last_activity),
            // Global IDLETIME (and any unknown counter routed here).
            _ => self.dpms.last_activity,
        }
    }

    /// Earliest instant any Active IDLETIME alarm could fire from idle
    /// progression alone. Negative-* alarms fire on input wake (handled
    /// by the fanouts), so they don't contribute to this deadline.
    /// Returns `None` when no eligible alarm exists, or when
    /// `XScreenSaverSuspend` has gated the unified timer (Xorg
    /// WaitFor.c:519).
    ///
    /// **Quiescent-state handling.** A `PositiveTransition + delta=0`
    /// alarm that has already fired stays Active but is *quiescent*
    /// until the counter drops below `wait_value` and crosses up again
    /// (which requires an input event resetting `last_activity`). For
    /// such alarms, the deadline only contributes when current idle is
    /// strictly below `wait_value`. Without this check the poll-min
    /// would lock at a past `Instant` forever and spin with
    /// `Duration::ZERO`. `PositiveComparison` is level-triggered: a
    /// `delta=0` Comparison transitions to Inactive on fire (Xorg
    /// `sync.c:548-555`) so it never re-enters this path; a
    /// `delta != 0` Comparison re-arms `wait_value` past the current
    /// value, so by construction `current_idle < wait_value` and the
    /// deadline is in the future.
    #[must_use]
    pub fn idletime_alarm_deadline(&self) -> Option<std::time::Instant> {
        use yserver_protocol::x11::sync as x11sync;
        if !self.screensaver.suspend_counts.is_empty() {
            return None;
        }
        let now = std::time::Instant::now();
        let mut earliest: Option<std::time::Instant> = None;
        for alarm in self.sync_alarms.values() {
            if alarm.state != x11sync::ALARM_STATE_ACTIVE {
                continue;
            }
            if !matches!(
                alarm.counter,
                x11sync::IDLETIME_COUNTER
                    | x11sync::IDLETIME_DEVICE_VCP
                    | x11sync::IDLETIME_DEVICE_VCK
            ) {
                continue;
            }
            let test_type = alarm.check_type;
            if !matches!(
                test_type,
                x11sync::TEST_POSITIVE_TRANSITION | x11sync::TEST_POSITIVE_COMPARISON
            ) {
                continue;
            }
            if alarm.wait_value < 0 {
                continue; // negative wait_value can't be reached by idle (unsigned ms)
            }
            let baseline = self.idletime_baseline(alarm.counter);
            // Quiescent-state skip: drop alarms whose threshold is already
            // at-or-below current idle. They've already fired (Transition)
            // or would re-fire every poll (Comparison) — neither shape
            // contributes a future-instant deadline. They re-enter the
            // deadline only after an input event resets `baseline`, at
            // which point `current_idle < wait_value` again.
            #[allow(clippy::cast_possible_truncation)]
            let current_idle_ms = now
                .duration_since(baseline)
                .as_millis()
                .min(u128::from(u32::MAX)) as i64;
            if current_idle_ms >= alarm.wait_value {
                continue;
            }
            #[allow(clippy::cast_sign_loss)]
            let fire_at = baseline + std::time::Duration::from_millis(alarm.wait_value as u64);
            earliest = Some(earliest.map_or(fire_at, |e| e.min(fire_at)));
        }
        earliest
    }

    /// Earliest instant a DPMS transition could fire. Picks the
    /// smallest non-zero timeout strictly above the current level.
    /// Returns `None` when DPMS is off (either `!enabled` or
    /// `!kms_capable`), when a client has suspended via
    /// `XScreenSaverSuspend` (Xorg `WaitFor.c:519` unified-timer rule),
    /// when there is no higher level to reach, or when every higher
    /// level's timeout is zero (disabled).
    #[must_use]
    pub fn dpms_transition_deadline(&self) -> Option<std::time::Instant> {
        if !self.dpms.enabled || !self.dpms.kms_capable {
            return None;
        }
        // Xorg WaitFor.c:519 — single timer drives both SS and DPMS,
        // not armed when screenSaverSuspended. XScreenSaverSuspend
        // inhibits BOTH the SS timer and the DPMS cascade (mpv /
        // Firefox / vlc rely on this for fullscreen-video-inhibit).
        if !self.screensaver.suspend_counts.is_empty() {
            return None;
        }
        let mut next: Option<u32> = None;
        let mut push = |ms: u32| {
            if ms > 0 {
                next = Some(next.map_or(ms, |n| n.min(ms)));
            }
        };
        let lvl = self.dpms.power_level;
        if lvl < 1 {
            push(self.dpms.standby_ms);
        }
        if lvl < 2 {
            push(self.dpms.suspend_ms);
        }
        if lvl < 3 {
            push(self.dpms.off_ms);
        }
        Some(self.dpms.last_activity + std::time::Duration::from_millis(u64::from(next?)))
    }

    /// Instant the SS idle timer should fire next. None when:
    /// - the timer is disabled (`timeout_ms == 0`),
    /// - a client has suspended via `XScreenSaverSuspend`,
    /// - SS is already active, or
    /// - DPMS has already blanked the panel (Xorg `WaitFor.c:457` —
    ///   the DPMS→SS coupling already handled it; firing the idle
    ///   timer now would be a redundant no-op transition).
    #[must_use]
    pub fn screensaver_idle_deadline(&self) -> Option<std::time::Instant> {
        if self.screensaver.timeout_ms == 0
            || !self.screensaver.suspend_counts.is_empty()
            || matches!(self.screensaver.active, ScreenSaverActive::On)
            || self.dpms.power_level != 0
        {
            return None;
        }
        Some(
            self.dpms.last_activity
                + std::time::Duration::from_millis(u64::from(self.screensaver.timeout_ms)),
        )
    }

    /// Instant the next `ScreenSaverNotify(state=Cycle)` should fire.
    /// None when SS is Off, when a client has suspended, when DPMS
    /// has blanked, or when `next_cycle` is `None` (no cycle
    /// scheduled — `interval_ms == 0` at the activation transition).
    #[must_use]
    pub fn screensaver_cycle_deadline(&self) -> Option<std::time::Instant> {
        if !matches!(self.screensaver.active, ScreenSaverActive::On)
            || !self.screensaver.suspend_counts.is_empty()
            || self.dpms.power_level != 0
        {
            return None;
        }
        self.screensaver.next_cycle
    }

    /// True iff `id` designates ANY live resource in ANY client-XID
    /// namespace: the 9 ResourceTable maps (via
    /// `resources.xid_in_use`) plus the 11 extension maps that
    /// `xid_in_use` does NOT cover. XC-MISC must never report an
    /// occupied id as free — extend this (and the
    /// `xid_occupied_covers_every_namespace` test) when adding an
    /// XID-keyed map. Maps keyed by client ids / host xids /
    /// internal handles do NOT belong here.
    #[must_use]
    pub fn xid_occupied(&self, id: u32) -> bool {
        self.resources.xid_in_use(ResourceId(id))
            || self.xfixes_regions.contains_key(&id)
            || self.pointer_barriers.contains_key(&id)
            || self.sync_counters.contains_key(&id)
            || self.sync_alarms.contains_key(&id)
            || self.sync_fences.contains_key(&id)
            || self.damage_objects.contains_key(&id)
            || self.mit_shm_segments.contains_key(&id)
            || self.glx_contexts.contains_key(&id)
            || self.glx_drawables.contains_key(&id)
            || self.present_event_selections.contains_key(&id)
            || self.record.contains(id)
    }

    /// Sorted, deduped list of occupied XIDs in `base..=base|mask`
    /// across all 20 namespaces. O(total live resources) — called
    /// only on the rare XC-MISC GetXIDRange path.
    #[must_use]
    pub fn used_xids_in(&self, base: u32, mask: u32) -> Vec<u32> {
        let mut out = Vec::new();
        self.resources.collect_xids_in(base, mask, &mut out);
        let in_range = |id: &&u32| (**id & !mask) == base;
        out.extend(self.xfixes_regions.keys().filter(in_range));
        out.extend(self.pointer_barriers.keys().filter(in_range));
        out.extend(self.sync_counters.keys().filter(in_range));
        out.extend(self.sync_alarms.keys().filter(in_range));
        out.extend(self.sync_fences.keys().filter(in_range));
        out.extend(self.damage_objects.keys().filter(in_range));
        out.extend(self.mit_shm_segments.keys().filter(in_range));
        out.extend(self.glx_contexts.keys().filter(in_range));
        out.extend(self.glx_drawables.keys().filter(in_range));
        out.extend(self.present_event_selections.keys().filter(in_range));
        out.extend(self.record.ids().filter(|id| (*id & !mask) == base));
        out.sort_unstable();
        out.dedup();
        out
    }
}

impl Default for ServerState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug)]
pub enum PendingPresentRequest {
    Pixmap(x11::present::PixmapRequest),
    PixmapSynced(x11::present::PixmapSyncedRequest),
}

impl PendingPresentRequest {
    pub(crate) fn window(&self) -> u32 {
        match self {
            Self::Pixmap(req) => req.window,
            Self::PixmapSynced(req) => req.window,
        }
    }

    /// `(x_off, y_off)` — destination offsets, `i16` and possibly
    /// negative. Task 8 supersession coverage math needs these on both
    /// the successor and the predecessor; today only `window()`/`wake()`
    /// exist on this type.
    pub(crate) fn offsets(&self) -> (i16, i16) {
        match self {
            Self::Pixmap(req) => (req.x_off, req.y_off),
            Self::PixmapSynced(req) => (req.x_off, req.y_off),
        }
    }

    /// Client-assigned request serial, echoed on `CompleteNotify`/
    /// `IdleNotify`. Used by `completed_event_for_pending` (Task 8) to
    /// rebuild a `CompletedPresentEvent` for an entry that never reached
    /// `execute_present_pixmap_copy`.
    pub(crate) fn serial(&self) -> u32 {
        match self {
            Self::Pixmap(req) => req.serial,
            Self::PixmapSynced(req) => req.serial,
        }
    }

    /// Client-visible pixmap XID (wire identity, not the backend host
    /// xid) — `CompletedPresentEvent::host_xid` per
    /// `execute_present_pixmap_copy`'s own construction.
    pub(crate) fn pixmap(&self) -> u32 {
        match self {
            Self::Pixmap(req) => req.pixmap,
            Self::PixmapSynced(req) => req.pixmap,
        }
    }
}

/// One row of the unified pending-present store (spec "Unified
/// pending-present store"), keyed by `present_id` in
/// [`ServerState::present_pending_exec`]. Carries two independent
/// readiness conditions — `source_ready` (the dma-buf/acquire wait) and,
/// from Task 7 on, msc-due — plus the entry's own source pin, distinct
/// from the wait-path pin: the wait pin is taken only on the `Deferred`
/// arm and released only by `finish_present_source_wait`; the entry pin
/// is taken at park time and released exactly once by execute/scrap/purge,
/// because the wait-path incref does not fire when the source is already
/// idle at arm time (the common case) and `finish_present_source_wait`
/// drops the wait pin even while the entry stays parked.
#[derive(Clone, Debug)]
pub struct PendingPresentEntry {
    pub pending: PendingPresentPixmap,
    /// The producer-side wait (dma-buf READ sync-file / acquire timeline
    /// point) has signalled. Distinct from msc-due (Task 7).
    pub source_ready: bool,
    /// Newer covered same-target Present that executed while this entry's
    /// source/acquire wait was still pending. Keep waiting for the producer;
    /// once it signals, complete this entry as Skip instead of showing an
    /// older frame after the newer one.
    pub superseded_by_executed_present_id: Option<u64>,
    /// Backend-owned source-wait id, `Some` only while the entry is
    /// parked on `arm_present_source_wait` / `arm_present_syncobj_wait`
    /// returning `Deferred`. Mirrored in `ServerState::present_wait_to_id`.
    pub wait_id: Option<u64>,
    /// Token from `Backend::pin_present_source`, taken at park time.
    /// `None` if the backend could not resolve the source xid.
    pub pin: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct PendingPresentPixmap {
    pub origin: Option<crate::backend::OriginContext>,
    pub client_id: ClientId,
    pub request: PendingPresentRequest,
    /// Wake target captured at request acceptance. For synced Presents this
    /// pins the exact DRM syncobj independently of subsequent XID reuse.
    pub wake: crate::backend::PresentWake,
    pub masked_options: u32,
    /// Arrival-time decision to submit a future-target Async request as a
    /// synced flip. Retained through source, acquire, and MSC deferrals.
    pub future_target_sync: bool,
    pub src_host_xid: u32,
    pub paint_dst_host_xid: u32,
    pub completion_dst_host_xid: u32,
    pub src_width: u16,
    pub src_height: u16,
    /// `None` means a full-pixmap copy. `Some(empty)` is an existing empty
    /// update region and intentionally copies no pixels.
    pub update_rects: Option<Vec<xfixes::RegionRect>>,
    /// Server-generated correlation id for this present's completion.
    pub present_id: u64,
    /// Destination window lifetime identity captured at request acceptance.
    pub window_generation: u64,
    /// RANDR CRTC XID whose raw clock owns this request. `0` is the
    /// synthetic headless domain.
    pub crtc_id: u32,
    pub crtc_epoch: u64,
    /// Per-window offset captured when `crtc_id` was selected. Client MSCs
    /// are raw CRTC MSCs minus this offset.
    pub msc_offset: u64,
    /// Xorg-style target identity in the selected CRTC's raw clock domain.
    /// Clocked async presents retain the current MSC here so same-target
    /// supersession remains possible; `None` means the domain has no usable
    /// clock and must complete without MSC pacing.
    pub effective_target_msc: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XFixesRegion {
    pub owner: ClientId,
    pub(crate) region: crate::region::Region,
}

impl XFixesRegion {
    /// The region's rects, as FetchRegion returns them.
    #[must_use]
    pub fn rects(&self) -> Vec<xfixes::RegionRect> {
        self.region.to_rects()
    }
}

/// XFIXES/XInput pointer barrier (XID resource, client-owned).
/// Mirrors Xorg `struct PointerBarrier` + `PointerBarrierClient` +
/// the single-master-pointer slice of `PointerBarrierDevice`
/// (`Xi/xibarriers.c`). yserver models one master pointer (device 2),
/// so per-device hit state collapses to these scalar fields.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PointerBarrier {
    pub owner: ClientId,
    /// `window` arg: selects screen, echoed as events' `event` window.
    pub window: ResourceId,
    pub x1: i16,
    pub y1: i16,
    pub x2: i16,
    pub y2: i16,
    /// Permitted-direction bitmask (& 0x0f, axis-irrelevant bits stripped).
    pub directions: u32,
    /// Device-id list (empty = all; wildcards 0/1 also = all).
    pub devices: Vec<u16>,
    // runtime hit-state for the master pointer:
    pub hit: bool,
    pub seen: bool,
    pub event_id: u32,
    pub release_event_id: u32,
    pub last_timestamp: u32,
}

/// A window's SHAPE regions, `None` while a kind is unset. Each is kept
/// as a [`Region`](crate::region::Region) between requests, so the SHAPE
/// operations and the clip lists use it as it is.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShapeWindowState {
    bounding: Option<crate::region::Region>,
    clip: Option<crate::region::Region>,
    input: Option<crate::region::Region>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncCounter {
    pub owner: ClientId,
    pub value: i64,
}

/// XSync `Fence` resource. Phase 4.2.2 first cut: server-only
/// triggered bit; the VkSemaphore-backed variant is added by Task 19
/// when `FenceFromFD` imports a sync_file fd. Both flavours share the
/// `triggered` field so QueryFence has a uniform answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncFence {
    pub owner: ClientId,
    pub triggered: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncAlarm {
    pub owner: ClientId,
    pub counter: u32,
    /// Absolute counter value the trigger tests against (Xorg's
    /// `trigger.test_value`). For a Relative alarm this is resolved at
    /// create/change time (counter + value).
    pub wait_value: i64,
    /// The `value-type` last given (Xorg `trigger.value_type`): anything
    /// but Absolute (0) resolves `raw_wait` relative to the counter when a
    /// later ChangeAlarm sets the value or value type.
    pub value_type: u32,
    /// The `value` last given (Xorg `trigger.wait_value`), before
    /// resolution.
    pub raw_wait: i64,
    pub delta: i64,
    /// The `test-type` last given (Xorg `trigger.test_type`): what
    /// QueryAlarm reports and what the delta-sign check and "delta 0 on a
    /// comparison goes Inactive" read. A ChangeAlarm that fails on an
    /// invalid test type still stores it, as Xorg does.
    pub test_type: u32,
    /// The test the trigger actually runs (Xorg's `trigger.CheckTrigger`):
    /// set only when a test type validates, so it can differ from
    /// `test_type` after such a failed ChangeAlarm.
    pub check_type: u32,
    /// Whether the owner receives this alarm's `AlarmNotify` events
    /// (Xorg `pAlarm->events`; what QueryAlarm reports).
    pub events: bool,
    /// `XSyncAlarmState` (Active=0, Inactive=1, Destroyed=2).
    pub state: u8,
    /// Clients other than the owner that selected `AlarmNotify` with the
    /// `events` attribute of a ChangeAlarm, newest first (Xorg
    /// `pAlarm->pEventClients`; `SyncEventSelectForAlarm` prepends).
    pub event_clients: Vec<ClientId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DamageObject {
    pub owner: ClientId,
    pub drawable: ResourceId,
    pub level: u8,
    pub rects: Vec<xfixes::RegionRect>,
    /// Extents of `rects` for a BoundingBox object, so a paint compares
    /// extents without rescanning the region. `None` recomputes them; every
    /// writer of `rects` other than the paint path resets it.
    pub extents: Option<xfixes::RegionRect>,
    /// True when we've already emitted a `DamageNotify` for this Subtract
    /// cycle. The "cycle" begins after `DamageSubtract` clears the
    /// accumulated region. Levels 2 (BoundingBox) and 3 (NonEmpty) emit at
    /// most one event per cycle; resetting this flag is the cycle boundary.
    pub pending_notify_fired: bool,
    /// Geometry carried on the most recently emitted `DamageNotify`.
    /// Coalesced DAMAGE levels report only one notify per cycle, but
    /// window moves/resizes change the `geometry` payload even when
    /// the area is still coalesced. Tracking the last report lets us
    /// emit a follow-up notify when geometry changes mid-cycle.
    pub last_reported_geometry: Option<x11::damage::Rectangle>,
    /// Position in Xorg's per-pixmap damage list: higher is nearer the
    /// head, which reports first (`damageRegionProcessPending`,
    /// `miext/damage/damage.c:285-300`).
    pub list_pos: u64,
    /// Creation order: a window's damage list is newest first
    /// (`DamageRegister`, `miext/damage/damage.c:1765-1773`).
    pub created: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PresentEventSelection {
    pub owner: ClientId,
    pub window: ResourceId,
    pub event_mask: u32,
}

/// `<sys/shm.h>`'s `SHM_RDONLY`, which the libc crate omits for OpenBSD.
#[cfg(target_os = "openbsd")]
const SHM_RDONLY: libc::c_int = 0o10000;
#[cfg(all(unix, not(target_os = "openbsd")))]
const SHM_RDONLY: libc::c_int = libc::SHM_RDONLY;

/// A shared memory segment attached via MIT-SHM. Owns the lifetime of both
/// the file descriptor and the kernel mapping; the `Drop` impl `munmap`s
/// and closes the fd in the right order.
#[derive(Debug)]
pub struct MitShmSegment {
    pub owner: ClientId,
    /// Length of the memory mapping, in bytes.
    pub size: usize,
    /// Whether the client requested a read-only attach. We honour this on
    /// `GetImage` (which writes back into the segment) by failing those
    /// requests with `BadAccess`.
    pub read_only: bool,
    /// Pointer to the start of the mapping. Always non-null while this
    /// `MitShmSegment` is alive.
    addr: *mut libc::c_void,
    /// Backing source — either an FD we close on Drop, or a SysV shmat
    /// mapping we shmdt on Drop.
    #[cfg(unix)]
    backing: MitShmBacking,
}

#[cfg(unix)]
#[derive(Debug)]
enum MitShmBacking {
    /// `AttachFd`: file descriptor that backs `addr` via `mmap`.
    Fd(libc::c_int),
    /// Legacy `Attach`: SysV mapping. `addr` was returned by `shmat(2)`.
    Sysv,
}

// Safe to send across threads: the underlying memory is independent of any
// thread-local state, and we serialize access via `&mut ServerState`.
unsafe impl Send for MitShmSegment {}
unsafe impl Sync for MitShmSegment {}

/// Windows has no MIT-SHM, so no segment is ever made there.
#[cfg(unix)]
impl MitShmSegment {
    /// Map an attached file descriptor. Caller must have verified the FD
    /// references a regular file or memfd; we `fstat` to learn the size.
    ///
    /// On success, takes ownership of `fd` and will close it on `Drop`.
    pub fn from_fd(owner: ClientId, fd: libc::c_int, read_only: bool) -> std::io::Result<Self> {
        // Stat to get size.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::fstat(fd, &mut stat) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(err);
        }
        if stat.st_size <= 0 {
            unsafe { libc::close(fd) };
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "MIT-SHM AttachFd: zero-length segment",
            ));
        }
        let size = stat.st_size as usize;
        let prot = if read_only {
            libc::PROT_READ
        } else {
            libc::PROT_READ | libc::PROT_WRITE
        };
        let addr = unsafe { libc::mmap(std::ptr::null_mut(), size, prot, libc::MAP_SHARED, fd, 0) };
        if addr == libc::MAP_FAILED {
            let err = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(err);
        }
        Ok(Self {
            owner,
            size,
            read_only,
            addr,
            backing: MitShmBacking::Fd(fd),
        })
    }

    /// Attach a SysV shared-memory segment created by the client via
    /// `shmget(2)`. Returns an error when the kernel rejects `shmat` (most
    /// commonly because the client and server live in different IPC
    /// namespaces).
    pub fn from_shmid(owner: ClientId, shmid: u32, read_only: bool) -> std::io::Result<Self> {
        let flags = if read_only { SHM_RDONLY } else { 0 };
        // SAFETY: shmat is fine to call with arbitrary user-provided shmid;
        // it returns (void*)-1 on failure.
        let addr = unsafe { libc::shmat(shmid as libc::c_int, std::ptr::null(), flags) };
        if addr == (-1_isize as *mut libc::c_void) {
            return Err(std::io::Error::last_os_error());
        }
        // Query the segment size via shmctl(IPC_STAT).
        let mut info: libc::shmid_ds = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::shmctl(shmid as libc::c_int, libc::IPC_STAT, &raw mut info) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            unsafe { libc::shmdt(addr) };
            return Err(err);
        }
        // `size_t`, except `int` on OpenBSD.
        #[allow(clippy::useless_conversion)]
        let size = usize::try_from(info.shm_segsz).unwrap_or(0);
        if size == 0 {
            unsafe { libc::shmdt(addr) };
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "MIT-SHM Attach: zero-length segment",
            ));
        }
        Ok(Self {
            owner,
            size,
            read_only,
            addr,
            backing: MitShmBacking::Sysv,
        })
    }
}

impl MitShmSegment {
    /// View into the mapped memory. Lifetime is tied to `&self`, so callers
    /// may only borrow within their own request handler.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `addr` is non-null and valid for `size` bytes for the
        // lifetime of `self` (until Drop). Memory is shared across processes
        // but X server semantics expect us to read the snapshot from our
        // perspective synchronously inside a request handler.
        unsafe { std::slice::from_raw_parts(self.addr.cast::<u8>(), self.size) }
    }

    /// Mutable view into the mapped memory. Returns `None` for read-only
    /// segments — caller should reply `BadAccess`.
    pub fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        if self.read_only {
            return None;
        }
        // SAFETY: same as `as_slice`, plus the segment was mapped with
        // `PROT_WRITE` because `read_only == false`.
        Some(unsafe { std::slice::from_raw_parts_mut(self.addr.cast::<u8>(), self.size) })
    }
}

#[cfg(unix)]
impl Drop for MitShmSegment {
    fn drop(&mut self) {
        unsafe {
            match self.backing {
                MitShmBacking::Fd(fd) => {
                    libc::munmap(self.addr, self.size);
                    libc::close(fd);
                }
                MitShmBacking::Sysv => {
                    libc::shmdt(self.addr);
                }
            }
        }
    }
}

impl Default for SyncAlarm {
    fn default() -> Self {
        Self {
            owner: ClientId(0),
            counter: 0,
            wait_value: 0,
            value_type: 0,
            raw_wait: 0,
            delta: 0,
            test_type: 0,
            check_type: 0,
            events: false,
            state: 0,
            event_clients: Vec::new(),
        }
    }
}

impl ShapeWindowState {
    /// Set (or, with `None`, unset) the shape of `kind`; an unknown kind
    /// is ignored.
    pub(crate) fn set_region(&mut self, kind: u8, region: Option<crate::region::Region>) {
        match kind {
            shape::KIND_BOUNDING => self.bounding = region,
            shape::KIND_CLIP => self.clip = region,
            shape::KIND_INPUT => self.input = region,
            _ => {}
        }
    }

    /// [`ShapeWindowState::set_region`] from arbitrary rects.
    pub fn set_rects(&mut self, kind: u8, rects: Option<Vec<xfixes::RegionRect>>) {
        self.set_region(kind, rects.map(|r| crate::region::Region::from_rects(&r)));
    }

    /// The shape of `kind`, `None` while unset.
    pub(crate) fn region(&self, kind: u8) -> Option<&crate::region::Region> {
        match kind {
            shape::KIND_BOUNDING => self.bounding.as_ref(),
            shape::KIND_CLIP => self.clip.as_ref(),
            shape::KIND_INPUT => self.input.as_ref(),
            _ => None,
        }
    }

    /// The bounding shape.
    pub(crate) fn bounding_region(&self) -> Option<&crate::region::Region> {
        self.bounding.as_ref()
    }

    /// The clip shape.
    pub(crate) fn clip_region(&self) -> Option<&crate::region::Region> {
        self.clip.as_ref()
    }

    #[must_use]
    pub fn bounding(&self) -> Option<Vec<xfixes::RegionRect>> {
        self.rects(shape::KIND_BOUNDING)
    }

    #[must_use]
    pub fn clip(&self) -> Option<Vec<xfixes::RegionRect>> {
        self.rects(shape::KIND_CLIP)
    }

    #[must_use]
    pub fn input(&self) -> Option<Vec<xfixes::RegionRect>> {
        self.rects(shape::KIND_INPUT)
    }

    /// No shape of any kind is set.
    #[must_use]
    pub fn is_unshaped(&self) -> bool {
        self.bounding.is_none() && self.clip.is_none() && self.input.is_none()
    }

    /// The rects of the shape of `kind`, `None` while unset.
    #[must_use]
    pub fn rects(&self, kind: u8) -> Option<Vec<xfixes::RegionRect>> {
        self.region(kind).map(crate::region::Region::to_rects)
    }
}

#[derive(Debug)]
pub struct ClientState {
    pub writer: Arc<Mutex<Transport>>,
    /// Transport-locality policy, matching Xorg's `ClientRec::local`.
    pub is_local: bool,
    /// Whether this connection can carry SCM_RIGHTS descriptors.
    pub fd_passing: bool,
    /// The server's own client (a window shell's clipboard bridge): not
    /// counted as connected for the shell or the last-client reset.
    pub internal: bool,
    /// Who connected, read from the socket at setup. Immutable for the
    /// connection's life.
    pub peer: crate::peer::PeerIdentity,
    /// The authorization path that admitted this client. Immutable after setup.
    pub admission: crate::access::Admission,
    pub byte_order: ClientByteOrder,
    pub last_sequence: Arc<AtomicU16>,
    pub resource_id_base: u32,
    pub resource_id_mask: u32,
    pub event_masks: HashMap<ResourceId, u32>,
    /// Foreign windows the client wants kept alive after disconnect
    /// (X11 ChangeSaveSet semantics).
    pub save_set: HashSet<ResourceId>,
    pub big_requests_enabled: bool,
    /// Derived lookup cache for (window, device) -> XI2 mask. Canonical masks
    /// live in `ServerState::xi_input_clients`; bit n selects XI2 event n.
    pub xi2_masks: HashMap<(ResourceId, u16), u64>,
    /// XI1 `XEventClass` values the client has selected via
    /// `SelectExtensionEvent` (XInput minor 6). Each class encodes
    /// `(deviceid << 8) | event_code` where `event_code` is one of the
    /// 17 XInput event types at `XI_FIRST_EVENT..=XI_FIRST_EVENT + 16`.
    /// Delivery aggregate of server-wide notifications selected per window.
    /// Canonical per-window state lives in `ServerState::xi_input_clients`.
    pub xi1_event_classes: HashSet<u32>,
    /// Derived XI1 class cache by window. Canonical, duplicate-preserving
    /// selections live in `ServerState::xi_input_clients`.
    pub xi1_window_event_classes: HashMap<ResourceId, HashSet<u32>>,
    /// Outbound bytes buffered when the client write fd would block.
    /// Populated in D2.
    pub outbound: std::collections::VecDeque<u8>,
    /// Descriptors that go with bytes in `outbound`.
    pub outbound_fds: crate::core_loop::client_io::OutboundFds,
    /// Whether the core's mio poller currently watches this client's
    /// writer fd for WRITABLE.  Used in I2.
    pub watching_writable: bool,
    /// The duplicate of the writer socket the poller watches: mio cannot
    /// watch a borrowed socket on Windows.
    #[cfg(windows)]
    pub writable_source: Option<mio::net::TcpStream>,
    /// A write to this client failed (peer gone, or `OUTBOUND_CAP`
    /// reached), so its stream can no longer be whole. Set by
    /// `client_io`, never cleared; the core loop disconnects every
    /// flagged client (`client_io::failed_writers`) and nothing more is
    /// written to it meanwhile.
    pub write_failed: bool,
    /// The client is being closed down: nothing more is written to it (Xorg
    /// `clientGone`, `dix/dispatch.c:3518`). The entry stays until the
    /// disconnect removes it.
    pub gone: bool,
    /// Window the client's pointer/key events route through; demoted off
    /// `Arc<Mutex<ResourceId>>` in D3.
    pub focused_window: ResourceId,
    /// Control channel to the per-client reader thread; populated in D4
    /// when the reader is spawned.
    pub reader_control: Option<crossbeam_channel::Sender<ReaderControl>>,
}

/// XI1 notifications which yserver fans out server-wide after a client
/// selects them on any window. The canonical selection remains per window.
pub(crate) fn xi1_class_is_global_notification(class: u32) -> bool {
    #[allow(clippy::cast_possible_truncation)]
    let event_code = class as u8;
    class == crate::xinput::XI1_DEVICE_PRESENCE_CLASS
        || event_code == XI_FIRST_EVENT + crate::xinput::XI_DEVICE_PROPERTY_NOTIFY_OFFSET
        || event_code == XI_FIRST_EVENT + crate::xinput::XI_DEVICE_MAPPING_NOTIFY_OFFSET
        || event_code == XI_FIRST_EVENT + crate::xinput::XI_CHANGE_DEVICE_NOTIFY_OFFSET
}

impl ClientState {
    pub(crate) fn rebuild_xi1_global_event_classes(&mut self) {
        self.xi1_event_classes = self
            .xi1_window_event_classes
            .values()
            .flat_map(|set| set.iter().copied())
            .filter(|class| xi1_class_is_global_notification(*class))
            .collect();
    }
}

/// Messages the core sends to a per-client reader thread.
///
/// `Apply`/`Ignore` are the BigRequests barrier: the reader pauses
/// after sending an Enable request and resumes once the core processed
/// it. `Shutdown` causes the reader to exit (also unparks any reader
/// blocked on a barrier).
#[derive(Debug)]
pub enum ReaderControl {
    /// Enable was processed; reader resumes with `big = true`.
    ApplyBigRequests,
    /// Enable was malformed or the reply path errored; reader
    /// resumes with the previous `big` value.
    IgnoreBigRequests,
    /// One previously accepted request has left the core's pending queues.
    /// Return its wire-size budget so the reader may accept more socket data.
    GrantRequestBytes(usize),
    Shutdown,
}

/// Snapshot of a client's writer for cross-client event fanout.
#[derive(Clone)]
pub struct EventTarget {
    pub writer: Arc<Mutex<Transport>>,
    pub byte_order: ClientByteOrder,
    pub last_sequence: Arc<AtomicU16>,
}

impl ServerState {
    /// Drop the COW's shapes with the overlay: Xorg frees them in
    /// DeleteWindow, so the next overlay starts unshaped. Called by the
    /// destroy executor for a plan holding the COW.
    pub fn destroy_cow_input_shape(&mut self) {
        self.shape_windows.remove(&COMPOSITE_OVERLAY_WINDOW);
    }

    fn event_target_for_client(client: &ClientState) -> EventTarget {
        EventTarget {
            writer: client.writer.clone(),
            byte_order: client.byte_order,
            last_sequence: client.last_sequence.clone(),
        }
    }

    #[must_use]
    pub fn pointer_target_at(
        &self,
        top_level: ResourceId,
        x: i16,
        y: i16,
    ) -> Option<(ResourceId, i16, i16)> {
        let top = self.resources.window(top_level)?;
        if top.map_state == crate::resources::MapState::Unmapped {
            return None;
        }
        let mut best = (top_level, x, y);
        self.pointer_target_at_inner(top_level, x, y, &mut best);
        Some(best)
    }

    /// The window under root `(x, y)`. In rootless mode only the scoped
    /// top-level's subtree is hit (spec §4.4).
    #[must_use]
    pub fn root_pointer_target_at(&self, x: i16, y: i16) -> Option<(ResourceId, i16, i16)> {
        use crate::rootless::PointerScope;
        match self
            .rootless
            .as_ref()
            .map(crate::rootless::Rootless::pointer_scope)
        {
            Some(PointerScope::Nowhere) => Some((ROOT_WINDOW, x, y)),
            Some(PointerScope::Within(top)) => {
                let Some(mut best) = self.hit_test_child(top, x, y) else {
                    return Some((ROOT_WINDOW, x, y));
                };
                self.pointer_target_at_inner(best.0, best.1, best.2, &mut best);
                Some(best)
            }
            Some(PointerScope::Anywhere) | None => self.pointer_target_at(ROOT_WINDOW, x, y),
        }
    }

    #[must_use]
    pub fn direct_child_at(&self, parent: ResourceId, x: i16, y: i16) -> Option<ResourceId> {
        self.hit_test_children(parent, x, y)
            .map(|(child, _, _)| child)
    }

    /// The child CirculateWindow restacks — Xorg `CirculateWindow`
    /// (`dix/window.c:2443`): RaiseLowest (0) takes the lowest mapped child a
    /// mapped sibling above overlaps, LowerHighest (1) the highest mapped
    /// child that overlaps a mapped sibling below. The overlay window stays
    /// out of it, capped on top.
    #[must_use]
    pub fn circulate_candidate(&self, parent: ResourceId, direction: u8) -> Option<ResourceId> {
        let kids: Vec<ResourceId> = self
            .resources
            .children(parent)
            .iter()
            .copied()
            .filter(|w| *w != crate::resources::COMPOSITE_OVERLAY_WINDOW)
            .collect();
        let mapped = |w: ResourceId| {
            self.resources
                .window(w)
                .is_some_and(|w| w.map_state != crate::resources::MapState::Unmapped)
        };
        let overlaps_any = |w: ResourceId, others: &[ResourceId]| {
            others
                .iter()
                .any(|s| mapped(*s) && self.siblings_overlap(w, *s))
        };
        if direction == 0 {
            (0..kids.len())
                .find(|&i| mapped(kids[i]) && overlaps_any(kids[i], &kids[i + 1..]))
                .map(|i| kids[i])
        } else {
            (0..kids.len())
                .rev()
                .find(|&i| mapped(kids[i]) && overlaps_any(kids[i], &kids[..i]))
                .map(|i| kids[i])
        }
    }

    /// Xorg `BOXES_OVERLAP` of two siblings' border-inclusive extents, cut by
    /// their bounding shapes (`ShapeOverlap`, `dix/window.c:1975`).
    fn siblings_overlap(&self, a: ResourceId, b: ResourceId) -> bool {
        let (ra, rb) = (self.sibling_region(a), self.sibling_region(b));
        ra.iter().any(|p| {
            rb.iter()
                .any(|q| p.0 < q.2 && q.0 < p.2 && p.1 < q.3 && q.1 < p.3)
        })
    }

    /// A window's bounding region in its parent's coordinates, as
    /// `(x1, y1, x2, y2)` boxes.
    fn sibling_region(&self, window: ResourceId) -> Vec<(i32, i32, i32, i32)> {
        let Some(w) = self.resources.window(window) else {
            return Vec::new();
        };
        let bw = i32::from(w.border_width);
        let (x1, y1) = (i32::from(w.x), i32::from(w.y));
        let (x2, y2) = (
            x1 + i32::from(w.width) + 2 * bw,
            y1 + i32::from(w.height) + 2 * bw,
        );
        let Some(shape) = self
            .shape_windows
            .get(&window)
            .and_then(|s| s.bounding.as_ref())
        else {
            return vec![(x1, y1, x2, y2)];
        };
        let (ox, oy) = (x1 + bw, y1 + bw);
        shape
            .boxes()
            .iter()
            .map(|r| {
                (
                    (ox + r.x1).max(x1),
                    (oy + r.y1).max(y1),
                    (ox + r.x2).min(x2),
                    (oy + r.y2).min(y2),
                )
            })
            .filter(|b| b.0 < b.2 && b.1 < b.3)
            .collect()
    }

    /// The `focus` flag of a crossing on `window` (core and XI2): the core
    /// focus is PointerRoot, or `window` or one of its ancestors (Xorg
    /// `CoreEnterLeaveEvent` / `DeviceEnterLeaveEvent`, `dix/events.c:4772`).
    #[must_use]
    pub fn crossing_has_focus(&self, window: ResourceId) -> bool {
        match self.core_focus.raw {
            0 => false,
            1 => true,
            focus => {
                let mut current = window;
                for _ in 0..256 {
                    if current.0 == focus {
                        return true;
                    }
                    match self.resources.window(current) {
                        Some(w) if w.parent != current => current = w.parent,
                        _ => return false,
                    }
                }
                false
            }
        }
    }

    #[must_use]
    pub fn top_level_for_target(&self, target: ResourceId) -> ResourceId {
        let mut current = target;
        let mut top = target;
        for _ in 0..256 {
            let Some(window) = self.resources.window(current) else {
                break;
            };
            if window.parent == current || window.parent == ROOT_WINDOW {
                return top;
            }
            top = window.parent;
            current = window.parent;
        }
        top
    }

    fn pointer_target_at_inner(
        &self,
        parent: ResourceId,
        parent_x: i16,
        parent_y: i16,
        best: &mut (ResourceId, i16, i16),
    ) {
        let Some((child_id, child_x, child_y)) = self.hit_test_children(parent, parent_x, parent_y)
        else {
            return;
        };
        *best = (child_id, child_x, child_y);
        self.pointer_target_at_inner(child_id, child_x, child_y, best);
    }

    fn hit_test_children(
        &self,
        parent: ResourceId,
        x: i16,
        y: i16,
    ) -> Option<(ResourceId, i16, i16)> {
        // Strict-Xorg miSpriteTrace: iterate children top-to-bottom and
        // let hit_test_child's window_input_contains gate decide each one.
        // The COW is no special case: like Xorg's it is created unshaped,
        // so it takes the pointer until the compositor empties its input
        // region, and the trace then continues to the next sibling.
        let parent_window = self.resources.window(parent)?;
        for child_id in parent_window.children.iter().rev() {
            if let Some(hit) = self.hit_test_child(*child_id, x, y) {
                return Some(hit);
            }
        }
        None
    }

    fn hit_test_child(
        &self,
        child_id: ResourceId,
        parent_x: i16,
        parent_y: i16,
    ) -> Option<(ResourceId, i16, i16)> {
        let child = self.resources.window(child_id)?;
        if child.map_state == crate::resources::MapState::Unmapped {
            return None;
        }
        // #133 step 8 (P9). Three separate things, and Xorg's
        // `PointInWindowIsVisible` (`dix/window.c:2987`) does all three
        // in one expression:
        //
        //   1. the coordinate handed to the client is relative to the
        //      window's CONTENT origin (`x - pWin->drawable.x`), which
        //      sits `border_width` inside its outer corner — so a point
        //      on the left or top border is NEGATIVE;
        //   2. the containment test is against `pWin->borderClip`, the
        //      OUTER (border-inclusive) region, so the ring hits;
        //   3. the input shape — a THIRD shape, distinct from bounding
        //      and clip (step 5) — is applied in those same content
        //      coordinates.
        //
        // Before this, `child_x = parent_x - child.x` was the offset
        // from the OUTER corner and was then rejected when negative and
        // bounded by `width`/`height`: every hit-spot came out one
        // border width from the widget the client drew (awesome at
        // `border_width = 16`: the maximize button responded to the
        // border 16px above it), and no point on a left or top border
        // could hit at all.
        //
        // Kept identical to `ResourceTable::pointer_target_at_inner`,
        // the mirror implementation.
        let (child_x, child_y) = child.to_content_coords(parent_x, parent_y);
        if !child.outer_contains_content_point(child_x, child_y)
            || !self.window_input_contains(child_id, child_x, child_y)
        {
            return None;
        }
        Some((child_id, child_x, child_y))
    }

    /// Xorg `miSpriteTrace` (`mi/miwindow.c:767`): a set bounding shape
    /// (`PointInBorderSize`) and a set input shape must both hold the point.
    fn window_input_contains(&self, window: ResourceId, x: i16, y: i16) -> bool {
        let Some(shape) = self.shape_windows.get(&window) else {
            return true;
        };
        let holds = |region: &Option<crate::region::Region>| {
            region
                .as_ref()
                .is_none_or(|r| r.contains_point(i32::from(x), i32::from(y)))
        };
        holds(&shape.bounding) && holds(&shape.input)
    }

    /// Diagnostic label for a window: `0x<id>[<WM_CLASS>]`. WM_CLASS is
    /// looked up via the window's owning client in `client_wm_class`
    /// (the side-table the property handler populates). Used by the
    /// click-hit explainer to make traces human-readable.
    #[must_use]
    pub fn debug_window_label(&self, id: ResourceId) -> String {
        let cls = self
            .resources
            .window_owner(id)
            .and_then(|owner| self.client_wm_class.get(&owner.0))
            .map_or_else(|| "?".to_string(), Clone::clone);
        format!("0x{:x}[{cls}]", id.0)
    }

    /// Diagnostic label for a client: `client=<id>[<WM_CLASS>]`. Used by
    /// the click-hit explainer to name the clients a press is actually
    /// delivered to (vs. the window the hit-test resolved).
    #[must_use]
    pub fn debug_client_label(&self, client: ClientId) -> String {
        let cls = self
            .client_wm_class
            .get(&client.0)
            .map_or("?", String::as_str);
        format!("c{}[{cls}]", client.0)
    }

    /// Diagnostic: muffin's intended top-level stacking, read from the
    /// `_NET_CLIENT_LIST_STACKING` property on the root window (EWMH;
    /// stored bottom-to-top, printed here top-to-bottom to match
    /// `debug_explain_pointer_hit`). This is what the WM *intends* the
    /// order to be — comparing it against yserver's resource children
    /// order shows whether a stale click-hit order is yserver mis-applying
    /// a restack (lists disagree) vs. the WM's own model (lists agree but
    /// visual differs). Entries are client windows, labelled by WM_CLASS.
    #[must_use]
    pub fn debug_net_client_list_stacking(&self) -> String {
        let Some(atom) = self.atoms.id_for("_NET_CLIENT_LIST_STACKING") else {
            return "_NET_CLIENT_LIST_STACKING: <atom never interned>".to_string();
        };
        let Some(prop) = self
            .resources
            .window(ROOT_WINDOW)
            .and_then(|root| root.properties.get(&atom))
        else {
            return "_NET_CLIENT_LIST_STACKING: <unset on root>".to_string();
        };
        let labels: Vec<String> = prop
            .data
            .chunks_exact(4)
            .map(|c| {
                let id = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                self.debug_window_label(ResourceId(id))
            })
            .rev() // EWMH is bottom-to-top; show top-to-bottom
            .collect();
        format!(
            "_NET_CLIENT_LIST_STACKING (top→bottom): [{}]",
            labels.join(" ")
        )
    }

    /// Diagnostic: explain how a pointer at root coords `(x, y)` resolves
    /// through the resource-tree hit-test, naming each ROOT child by
    /// WM_CLASS and showing the geometry/map/shape decision per sibling
    /// (top-to-bottom, the order `hit_test_children` walks). Distinguishes
    /// the two click-lands-below candidates: a stale stacking order (the
    /// wrong sibling is on top) vs an input-shape that rejects the point
    /// (the right sibling is geometrically inside but shape-excluded).
    /// Pure read-only; intended to be called only when trace logging is
    /// enabled for a button press.
    #[must_use]
    pub fn debug_explain_pointer_hit(&self, x: i16, y: i16) -> String {
        use std::fmt::Write as _;
        let mut out = format!("hit-explain at root=({x},{y}):");
        let Some(root) = self.resources.window(ROOT_WINDOW) else {
            return "hit-explain: no root window".to_string();
        };
        let mut hit_seen = false;
        for child_id in root.children.iter().rev() {
            let Some(w) = self.resources.window(*child_id) else {
                continue;
            };
            let mapped = w.map_state != crate::resources::MapState::Unmapped;
            // Must use the SAME rule as `hit_test_child` or the
            // explainer lies about why a click landed where it did
            // (#133 step 8): outer-space test, content-space coords.
            let (cx, cy) = w.to_content_coords(x, y);
            let geom_inside = w.outer_contains_content_point(cx, cy);
            let has_shape = self
                .shape_windows
                .get(child_id)
                .and_then(|s| s.input.as_ref())
                .is_some();
            let shape_ok = self.window_input_contains(*child_id, cx, cy);
            let hit = mapped && geom_inside && shape_ok;
            // Annotate the FIRST geometric+shape hit (the one the trace
            // descends into) but DON'T stop — print the entire stack
            // top-to-bottom so we can see where lower windows (e.g. the
            // window the user expected on top) actually sit in the order.
            let marker = if hit && !hit_seen {
                hit_seen = true;
                "  <== FIRST HIT"
            } else if hit {
                "  (also hit, below)"
            } else {
                ""
            };
            let _ = write!(
                out,
                "\n  {} geom=({},{} {}x{}) mapped={mapped} geom_inside={geom_inside} input_shape={} shape_ok={shape_ok}{marker}",
                self.debug_window_label(*child_id),
                w.x,
                w.y,
                w.width,
                w.height,
                if has_shape { "set" } else { "none" },
            );
        }
        match self.root_pointer_target_at(x, y) {
            Some((t, tx, ty)) => {
                let _ = write!(
                    out,
                    "\n  => deepest target {} at ({tx},{ty}) top_level={}",
                    self.debug_window_label(t),
                    self.debug_window_label(self.top_level_for_target(t)),
                );
            }
            None => {
                let _ = write!(out, "\n  => NO TARGET (falls through to root)");
            }
        }
        out
    }

    #[must_use]
    pub fn subscribers(&self, window: ResourceId, mask_bit: u32) -> Vec<EventTarget> {
        self.clients
            .values()
            .filter(|c| !c.gone)
            .filter_map(|c| {
                let mask = c.event_masks.get(&window).copied().unwrap_or(0);
                if mask & mask_bit != 0 {
                    Some(Self::event_target_for_client(c))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Walk up the parent chain from `start`, returning the first window with
    /// any client subscribed to `mask_bit`, the (event_x, event_y) translated
    /// to be relative to that window, and the subscriber list.
    ///
    /// Per X11 protocol, device events propagate up the window tree until a
    /// client has the event selected on the chain. Used for ButtonPress,
    /// ButtonRelease, MotionNotify. Without this walk, a click on a window
    /// that doesn't subscribe (e.g. e16's "Root-bg" cover window over the
    /// root) is dropped instead of bubbling to root where the WM listens.
    #[must_use]
    pub fn pointer_propagation_target(
        &self,
        start: ResourceId,
        start_x: i16,
        start_y: i16,
        mask_bit: u32,
    ) -> Option<(ResourceId, i16, i16, Vec<EventTarget>)> {
        let mut current = start;
        let mut x = start_x;
        let mut y = start_y;
        for _ in 0..256 {
            let subs = self.subscribers(current, mask_bit);
            if !subs.is_empty() {
                return Some((current, x, y, subs));
            }
            let window = self.resources.window(current)?;
            // Root's parent points to itself; stop after probing root.
            if window.parent == current {
                return None;
            }
            // Translate (x, y) from current-relative to
            // parent-relative. `to_parent_coords` is the exact inverse
            // of the hit-test walk's `to_content_coords` and carries
            // the `+ border_width` term (#133 step 8); without it a
            // propagated event's coordinates drift by one border width
            // per level climbed.
            (x, y) = window.to_parent_coords(x, y);
            current = window.parent;
        }
        None
    }

    #[must_use]
    pub fn subscribers_intersecting(
        &self,
        window: ResourceId,
        event_mask: u32,
    ) -> Vec<EventTarget> {
        self.clients
            .values()
            .filter(|c| !c.gone)
            .filter_map(|c| {
                let mask = c.event_masks.get(&window).copied().unwrap_or(0);
                if mask & event_mask != 0 {
                    Some(Self::event_target_for_client(c))
                } else {
                    None
                }
            })
            .collect()
    }

    #[must_use]
    pub fn client_target(&self, client_id: ClientId) -> Option<EventTarget> {
        self.clients
            .get(&client_id.0)
            .filter(|c| !c.gone)
            .map(Self::event_target_for_client)
    }

    /// The owner window and the client that set it (Xorg `pSel->client`).
    #[must_use]
    pub fn selection_owner_target(&self, selection: AtomId) -> Option<(ResourceId, EventTarget)> {
        let owner = self.selections.get(&selection)?;
        let target = self.client_target(owner.client?)?;
        Some((owner.window, target))
    }

    pub fn find_passive_grab(
        &self,
        window: ResourceId,
        button: u8,
        state_mask: u16,
        device_id: u16,
        master_device_id: Option<u16>,
        replay_pass: Option<PassiveGrabPass>,
        replay_floor: Option<ResourceId>,
    ) -> Option<(PassiveButtonGrab, PassiveGrabPass)> {
        // Xorg checks the slave device over the whole sprite trace before
        // checking the master (`../xserver/dix/grabs.c:439-458`). Within a
        // pass, CheckDeviceGrabs walks root-first (`XGrabButton-4`).
        let mut chain = vec![window];
        let mut current = window;
        for _ in 0..256 {
            let Some(w) = self.resources.window(current) else {
                break;
            };
            if w.parent == current {
                break;
            }
            chain.push(w.parent);
            current = w.parent;
        }
        chain.reverse();

        let master_id = master_device_id
            .or_else(|| self.xi_devices.attachment(device_id))
            .or_else(|| {
                (self.xi_devices.role(device_id)
                    == Some(crate::xinput::XiDeviceRole::MasterPointer))
                .then_some(device_id)
            });
        let mut passes = Vec::with_capacity(2);
        if let Some(replay_pass) = replay_pass {
            passes.push(replay_pass);
        } else {
            if self.xi_devices.role(device_id) == Some(crate::xinput::XiDeviceRole::SlavePointer) {
                passes.push(PassiveGrabPass::Slave(device_id));
            }
            if master_id.is_some() {
                passes.push(PassiveGrabPass::Master);
            }
        }

        // Replay starts CheckDeviceGrabs strictly below syncEvents.replayWin
        // (Xorg dix/events.c:1331-1363). If the original grab window is no
        // longer on the event's sprite trace, there are no candidates below it.
        let first_window = replay_floor.map_or(0, |floor| {
            chain
                .iter()
                .position(|candidate| *candidate == floor)
                .map_or(chain.len(), |index| index + 1)
        });

        for pass in passes {
            for current in chain.iter().skip(first_window) {
                let matching = self.button_grabs.iter().rev().find(|grab| {
                    if grab.grab_window != *current {
                        return false;
                    }
                    let device_match = match pass {
                        PassiveGrabPass::Slave(slave_id) => {
                            grab.via_xi2 && (grab.device_id == slave_id || grab.device_id == 0)
                        }
                        PassiveGrabPass::Master => {
                            if grab.via_xi2 {
                                master_id.is_some_and(|master_id| {
                                    grab.device_id == master_id
                                        || grab.device_id == 1
                                        || grab.device_id == 0
                                })
                            } else {
                                true
                            }
                        }
                    };
                    let button_match = grab.button == 0 || grab.button == button;
                    let mod_match =
                        grab.modifiers == 0x8000 || grab.modifiers == (state_mask & 0x00ff);
                    // Xorg checks the first-button rule on the device pass that
                    // owns this candidate (`events.c:4200`). A slave XI2 grab,
                    // including XIAllDevices on its slave pass, sees only that
                    // source's held buttons. Core and master candidates see the
                    // master's aggregate state.
                    let slave_candidate = matches!(pass, PassiveGrabPass::Slave(_));
                    let held_buttons = if slave_candidate {
                        self.xi_devices
                            .device(device_id)
                            .map_or(0, |device| device.buttons_down)
                    } else {
                        self.buttons_down
                    };
                    let no_other_buttons = match button {
                        0 => true,
                        1..=16 => held_buttons & !(1u16 << (button - 1)) == 0,
                        _ => held_buttons == 0,
                    };
                    // Xorg ActivatePointerGrab fails when confine_to is
                    // not viewable — the grab does not activate
                    // (XGrabButton-3).
                    let confine_ok = grab.confine_to.0 == 0
                        || self
                            .resources
                            .window(grab.confine_to)
                            .is_some_and(|w| w.map_state == crate::resources::MapState::Viewable);
                    button_match && mod_match && device_match && no_other_buttons && confine_ok
                });
                if let Some(grab) = matching {
                    return Some((grab.clone(), pass));
                }
            }
        }
        None
    }

    /// X11 passive `GrabKey` lookup.
    ///
    /// Phase-2 subset: matches grabs whose `grab_window` is the focused
    /// window, an ancestor of it, or root. The descendant-containing-pointer
    /// case is deferred until a real client needs it.
    #[must_use]
    pub fn find_key_grab(
        &self,
        window: ResourceId,
        keycode: u8,
        state_mask: u16,
        device_id: u16,
        master_device_id: Option<u16>,
    ) -> Option<&KeyGrab> {
        // Top-down walk (root first) — Xorg CheckDeviceGrabs checks
        // the focus trace from the root down, so an ancestor's grab
        // takes precedence (see find_passive_grab).
        let mut chain = vec![window];
        let mut current = window;
        for _ in 0..256 {
            let Some(w) = self.resources.window(current) else {
                break;
            };
            if w.parent == current {
                break;
            }
            chain.push(w.parent);
            current = w.parent;
        }
        if !chain.contains(&crate::resources::ROOT_WINDOW) {
            chain.push(crate::resources::ROOT_WINDOW);
        }
        for current in chain.into_iter().rev() {
            let attached_master =
                master_device_id.or_else(|| self.xi_devices.attachment(device_id));
            let matching = self.key_grabs.iter().filter_map(|grab| {
                if grab.grab_window != current {
                    return None;
                }
                let key_match = grab.keycode == 0 || grab.keycode == keycode;
                let mod_match = grab.modifiers == 0x8000 || grab.modifiers == (state_mask & 0x00ff);
                let device_match = (grab.device_id == 0 && attached_master.is_some())
                    || grab.device_id == device_id
                    || Some(grab.device_id) == attached_master;
                (key_match && mod_match && device_match).then(|| {
                    let specificity = if grab.device_id == device_id && grab.device_id != 0 {
                        3
                    } else if grab.device_id != 0 {
                        2
                    } else {
                        1
                    };
                    (specificity, grab)
                })
            });
            if let Some((_, grab)) = matching.max_by_key(|(specificity, _)| *specificity) {
                return Some(grab);
            }
        }
        None
    }
}

/// Like `emit_window_event` but operates on a pre-snapshotted target list (use when the lock has
/// already been dropped).
pub fn fanout_event(
    targets: &[EventTarget],
    encode: impl Fn(&mut Vec<u8>, SequenceNumber, ClientByteOrder),
) {
    for target in targets {
        let seq = SequenceNumber(target.last_sequence.load(Ordering::Relaxed));
        let mut buf = Vec::with_capacity(32);
        encode(&mut buf, seq, target.byte_order);
        if let Ok(mut w) = target.writer.lock() {
            let _ = w.write_all(&buf);
        }
    }
}

pub fn fanout_raw_event(targets: &[EventTarget], event: &[u8; 32]) {
    for target in targets {
        let seq = target.last_sequence.load(Ordering::Relaxed);
        let mut buf = *event;
        buf[2] = (seq & 0xff) as u8;
        buf[3] = ((seq >> 8) & 0xff) as u8;
        if let Ok(mut w) = target.writer.lock() {
            let _ = w.write_all(&buf);
        }
    }
}

#[must_use]
pub(crate) fn xi2_mask_for_client(
    client: &ClientState,
    target: ResourceId,
    fallback: ResourceId,
    device_candidates: &[u16],
) -> u64 {
    // Per window, OR the masks a client stored under the concrete device
    // AND the `XIAllMasterDevices(1)` / `XIAllDevices(0)` wildcards —
    // mirroring Xorg's `dix/events.c::EventMaskForClient`. A client may
    // split its selection across device ids (SDL2 selects Motion/Touch/
    // Gesture under XIAllMasterDevices but Button/Enter/Leave under
    // XIAllDevices); returning only the first-matching device's mask
    // dropped every bit it registered under a different id — silently
    // starving lite-xl of all XI_ButtonPress/Release (issue #72: "no
    // mouse interactions work"). Window precedence is preserved: the
    // first window with any selection wins (XI2 has no propagation).
    for window in [target, fallback] {
        let mut mask = 0;
        for deviceid in device_candidates {
            if let Some(m) = client.xi2_masks.get(&(window, *deviceid)) {
                mask |= *m;
            }
        }
        if mask != 0 {
            return mask;
        }
        if fallback == target {
            break;
        }
    }
    0
}

pub fn emit_window_event(
    state: &Mutex<ServerState>,
    window: ResourceId,
    mask_bit: u32,
    encode: impl Fn(&mut Vec<u8>, SequenceNumber, ClientByteOrder),
) {
    let targets = match state.lock() {
        Ok(g) => g.subscribers(window, mask_bit),
        Err(_) => return,
    };
    fanout_event(&targets, encode);
}

#[allow(clippy::too_many_lines)]
pub fn pointer_event_fanout(
    state: &Mutex<ServerState>,
    xid_map: &crate::host_x11::HostXidMap,
    event: crate::host_x11::HostPointerEvent,
) {
    pointer_event_fanout_inner(state, xid_map, event, true);
}

/// Re-routes a thawed ButtonPress as if no passive grab had matched.
/// Called by AllowEvents ReplayPointer. This intentionally does not
/// re-check passive grabs, otherwise the same event would immediately
/// refreeze on the same grab.
pub fn route_button_press_no_grab(
    state: &Mutex<ServerState>,
    xid_map: &crate::host_x11::HostXidMap,
    event: crate::host_x11::HostPointerEvent,
) {
    pointer_event_fanout_inner(state, xid_map, event, false)
}

#[allow(clippy::too_many_lines)]
fn pointer_event_fanout_inner(
    state: &Mutex<ServerState>,
    xid_map: &crate::host_x11::HostXidMap,
    event: crate::host_x11::HostPointerEvent,
    handle_grabs: bool,
) {
    use crate::host_x11::PointerEventKind;
    let xi_pointer_device_id = match state.lock() {
        Ok(state) => match event.origin {
            crate::core_loop::InputOrigin::Physical(source_id) => {
                state.xi_devices.source(source_id).and_then(|info| {
                    info.enabled.then(|| {
                        state
                            .xi_devices
                            .facet(source_id, crate::xinput::XiFacetKind::PointerTouch)
                            .unwrap_or(crate::xinput::DEVICEID_MASTER_POINTER)
                    })
                })
            }
            crate::core_loop::InputOrigin::XTest(device_id) => state
                .xi_devices
                .device(device_id)
                .filter(|device| device.enabled)
                .map(|_| device_id),
            crate::core_loop::InputOrigin::NestedHost => {
                Some(crate::xinput::DEVICEID_MASTER_POINTER)
            }
        },
        Err(_) => return,
    };
    let Some(xi_pointer_device_id) = xi_pointer_device_id else {
        return;
    };
    trace!(
        "pointer_event_fanout: kind={:?} detail={} host_xid=0x{:x} root=({},{}) event=({},{}) state=0x{:x}",
        event.kind,
        event.detail,
        event.host_xid,
        event.root_x,
        event.root_y,
        event.event_x,
        event.event_y,
        event.state
    );

    // Translate root_x/root_y from host-screen coordinates into ynest-root
    // coordinates. The host pump reports root_x/y relative to the host server's
    // root window, but our nested clients see the ynest container as their
    // root, so values must be relative to that. For events on a registered
    // top-level subwindow we have host event_x/y (relative to that subwindow)
    // and the top-level's known position in nested-root, so the translation is
    // straightforward. Without this translation, clients placing popups or
    // tooltips at root_x/root_y end up off-screen by the container's host
    // offset.
    let event = if let Some(top_level_id) = xid_map.get(&event.host_xid).copied() {
        let translated = state.lock().ok().and_then(|g| {
            g.resources
                .window(top_level_id)
                .map(|w| (w.x + event.event_x, w.y + event.event_y))
        });
        if let Some((rx, ry)) = translated {
            crate::host_x11::HostPointerEvent {
                origin: event.origin,
                root_x: rx,
                root_y: ry,
                ..event
            }
        } else {
            event
        }
    } else {
        event
    };

    // Active pointer grab: redirect all button/motion events to grab owner.
    // event_x/event_y must be relative to the grab_window (per X11 spec) so
    // the grab owner can locate which child window (menu item, button…)
    // was clicked. Without this translation a WM-popup grab sees clicks at
    // root coordinates and can't match them against its menu-item children.
    let grab_state = if handle_grabs {
        match state.lock() {
            Ok(g) => g.active_pointer_grab.and_then(|grab| {
                let target = g.client_target(grab.owner)?;
                let (gx, gy) = g.resources.window_absolute_position(grab.grab_window);
                Some((
                    grab.grab_window,
                    grab.owner,
                    target,
                    gx,
                    gy,
                    grab.owner_events,
                ))
            }),
            Err(_) => return,
        }
    } else {
        None
    };
    if let Some((grab_window, _grab_client, target, grab_x, grab_y, owner_events)) = grab_state {
        let seq = SequenceNumber(target.last_sequence.load(Ordering::Relaxed));
        let mut buf = Vec::with_capacity(32);
        let event_x = i32::from(event.root_x)
            .saturating_sub(grab_x)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let event_y = i32::from(event.root_y)
            .saturating_sub(grab_y)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let target_within_grab_window = match state.lock() {
            Ok(g) => {
                let hit_window =
                    g.root_pointer_target_at(event.root_x, event.root_y)
                        .or_else(|| {
                            xid_map.get(&event.host_xid).copied().and_then(|top| {
                                g.pointer_target_at(top, event.event_x, event.event_y)
                            })
                        })
                        .map(|(window, _, _)| window);
                hit_window.is_some_and(|w| {
                    w == grab_window || g.resources.is_descendant_of(w, grab_window)
                })
            }
            Err(_) => false,
        };
        let redirect_to_grab = !owner_events || !target_within_grab_window;
        match event.kind {
            PointerEventKind::ButtonPress => x11::encode_button_press_event(
                &mut buf,
                target.byte_order,
                x11::PointerEvent {
                    sequence: seq,
                    detail: event.detail,
                    time: event.time,
                    root: crate::resources::ROOT_WINDOW,
                    event: grab_window,
                    root_x: event.root_x,
                    root_y: event.root_y,
                    event_x,
                    event_y,
                    child: ResourceId(0),
                    state: event.state,
                },
            ),
            PointerEventKind::ButtonRelease => x11::encode_button_release_event(
                &mut buf,
                target.byte_order,
                x11::PointerEvent {
                    sequence: seq,
                    detail: event.detail,
                    time: event.time,
                    root: crate::resources::ROOT_WINDOW,
                    event: grab_window,
                    root_x: event.root_x,
                    root_y: event.root_y,
                    event_x,
                    event_y,
                    child: ResourceId(0),
                    state: event.state,
                },
            ),
            PointerEventKind::MotionNotify => x11::encode_motion_notify_event(
                &mut buf,
                target.byte_order,
                x11::PointerEvent {
                    sequence: seq,
                    detail: 0,
                    time: event.time,
                    root: crate::resources::ROOT_WINDOW,
                    event: grab_window,
                    root_x: event.root_x,
                    root_y: event.root_y,
                    event_x,
                    event_y,
                    child: ResourceId(0),
                    state: event.state,
                },
            ),
            PointerEventKind::EnterNotify | PointerEventKind::LeaveNotify => return,
        }
        if redirect_to_grab && let Ok(mut w) = target.writer.lock() {
            let _ = w.write_all(&buf);
        }
    }

    if event.kind == PointerEventKind::ButtonRelease
        && let Ok(mut s) = state.lock()
        && s.active_pointer_grab.is_some_and(|grab| grab.passive)
    {
        s.clear_pointer_grab();
        if let Some(freeze) = s.xi1_frozen.get_mut(&xi_pointer_device_id) {
            freeze.stored = None;
            freeze.state = Xi1SyncState::Thawed;
            freeze.other = None;
        }
    }

    // Passive button grab matching for ButtonPress events.
    if handle_grabs && event.kind == PointerEventKind::ButtonPress {
        let top_level_id_opt = xid_map.get(&event.host_xid).copied();
        let matched = top_level_id_opt.and_then(|top| {
            let s = state.lock().ok()?;
            let (hit_window, _, _) = s
                .root_pointer_target_at(event.root_x, event.root_y)
                .or_else(|| s.pointer_target_at(top, event.event_x, event.event_y))
                .unwrap_or((top, event.event_x, event.event_y));
            s.find_passive_grab(
                hit_window,
                event.detail,
                event.state,
                xi_pointer_device_id,
                None,
                None,
                None,
            )
            .map(|(grab, _pass)| (grab, hit_window))
        });
        if let Some(grab) = matched {
            let (grab, hit_window) = grab;
            let target_within_grab_window = match state.lock() {
                Ok(s) => {
                    hit_window == grab.grab_window
                        || s.resources.is_descendant_of(hit_window, grab.grab_window)
                }
                Err(_) => false,
            };
            let redirect_to_grab = !grab.owner_events || !target_within_grab_window;
            let target_opt = match state.lock() {
                Ok(mut s) => {
                    let target = s.client_target(grab.owner);
                    if grab.pointer_mode == 0 {
                        s.xi1_frozen.entry(xi_pointer_device_id).or_default().stored =
                            Some(QueuedInputEvent::HostPointer(event));
                    }
                    s.set_pointer_grab(ActivePointerGrab {
                        owner: grab.owner,
                        grab_window: grab.grab_window,
                        event_mask: (grab.event_mask & u32::from(u16::MAX)) as u16,
                        cursor: ResourceId(0),
                        time: event.time,
                        owner_events: grab.owner_events,
                        via_xi2: grab.via_xi2,
                        implicit: false,
                        passive: true,
                        xi2_mask: if grab.via_xi2 {
                            u64::from(grab.event_mask)
                        } else {
                            0
                        },
                    });
                    target
                }
                Err(_) => return,
            };
            if redirect_to_grab {
                if let Some(target) = target_opt {
                    let seq = SequenceNumber(target.last_sequence.load(Ordering::Relaxed));
                    let mut buf = Vec::with_capacity(32);
                    x11::encode_button_press_event(
                        &mut buf,
                        target.byte_order,
                        x11::PointerEvent {
                            sequence: seq,
                            detail: event.detail,
                            time: event.time,
                            root: crate::resources::ROOT_WINDOW,
                            event: grab.grab_window,
                            root_x: event.root_x,
                            root_y: event.root_y,
                            event_x: event.event_x,
                            event_y: event.event_y,
                            child: ResourceId(0),
                            state: event.state,
                        },
                    );
                    if let Ok(mut w) = target.writer.lock() {
                        let _ = w.write_all(&buf);
                    }
                }
                return;
            }
        }
    }

    let top_level_id = match xid_map.get(&event.host_xid).copied() {
        Some(id) => id,
        None => return,
    };
    let mask_bit: u32 = match event.kind {
        PointerEventKind::ButtonPress => 0x0000_0004,
        PointerEventKind::ButtonRelease => 0x0000_0008,
        PointerEventKind::MotionNotify => {
            // PointerMotion (0x40), plus ButtonMotion (0x2000) and the
            // matching ButtonNMotion bit for each currently held button.
            // event.state bits 8..=12 are Button1..Button5.
            let mut bits: u32 = 0x0000_0040;
            let buttons_held = (event.state >> 8) & 0x1f;
            if buttons_held != 0 {
                bits |= 0x0000_2000;
                for n in 0..5 {
                    if buttons_held & (1 << n) != 0 {
                        bits |= 0x0000_0100 << n;
                    }
                }
            }
            bits
        }
        PointerEventKind::EnterNotify => 0x0000_0010,
        PointerEventKind::LeaveNotify => 0x0000_0020,
    };
    let xi2_evtype: u16 = match event.kind {
        PointerEventKind::ButtonPress => 4,
        PointerEventKind::ButtonRelease => 5,
        PointerEventKind::MotionNotify => 6,
        PointerEventKind::EnterNotify => 7,
        PointerEventKind::LeaveNotify => 8,
    };
    // XI2 raw events fire alongside the device events when a client has
    // selected XI_Raw* on the root window (xeyes uses RawMotion as a
    // cursor-moved trigger, then calls XIQueryPointer for the position).
    let xi2_raw_evtype: Option<u16> = match event.kind {
        PointerEventKind::ButtonPress => Some(15), // XI_RawButtonPress
        PointerEventKind::ButtonRelease => Some(16), // XI_RawButtonRelease
        PointerEventKind::MotionNotify => Some(17), // XI_RawMotion
        PointerEventKind::EnterNotify | PointerEventKind::LeaveNotify => None,
    };

    let (nested_id, event_x, event_y, core_targets, xi2_targets, xi2_raw_targets) = match state
        .lock()
    {
        Ok(g) => {
            let (target, target_x, target_y) = g
                .root_pointer_target_at(event.root_x, event.root_y)
                .or_else(|| g.pointer_target_at(top_level_id, event.event_x, event.event_y))
                .unwrap_or((top_level_id, event.event_x, event.event_y));

            // Walk up the parent chain to the first window any client is
            // subscribed on. Without this, a click on a window that doesn't
            // select pointer events (e.g. e16's full-screen "Root-bg" cover)
            // never bubbles to root where the WM is listening.
            let (nested_id, event_x, event_y, core_targets) = g
                .pointer_propagation_target(target, target_x, target_y, mask_bit)
                .unwrap_or((target, target_x, target_y, Vec::new()));

            let mut xi2_targets = Vec::new();
            let mut xi2_raw_targets = Vec::new();
            if xi2_evtype != 0 {
                for (cid, c) in g.clients.iter().filter(|(_, c)| !c.gone) {
                    let mask = xi2_mask_for_client(
                        c,
                        target,
                        top_level_id,
                        &[
                            xi_pointer_device_id,
                            crate::xinput::DEVICEID_MASTER_POINTER,
                            1,
                            0,
                        ],
                    );
                    trace!(
                        "  xi2 lookup: client={} target=0x{:x} top_level=0x{:x} mask=0x{:x} want_bit={}",
                        cid,
                        target.0,
                        top_level_id.0,
                        mask,
                        1u32 << xi2_evtype
                    );
                    if mask & (1 << xi2_evtype) != 0 {
                        xi2_targets.push(ServerState::event_target_for_client(c));
                    }
                    // XI_Raw* events are typically selected on the root
                    // window; xi2_mask_for_client falls back through
                    // (target, fallback) so a root-window selection on
                    // device 0/1/2 will be found when the cursor is over
                    // any window.
                    if let Some(raw_evtype) = xi2_raw_evtype
                        && mask & (1 << raw_evtype) != 0
                    {
                        xi2_raw_targets.push(ServerState::event_target_for_client(c));
                    }
                    // Also probe the root window for raw events — clients
                    // commonly select XI_Raw* on root with deviceid=1
                    // (XIAllDevices). The lookup above already includes
                    // (target, fallback=top_level); add an explicit root
                    // fallback for raw events specifically.
                    if let Some(raw_evtype) = xi2_raw_evtype {
                        let root_mask = xi2_mask_for_client(
                            c,
                            crate::resources::ROOT_WINDOW,
                            crate::resources::ROOT_WINDOW,
                            &[
                                xi_pointer_device_id,
                                crate::xinput::DEVICEID_MASTER_POINTER,
                                1,
                                0,
                            ],
                        );
                        if root_mask & (1 << raw_evtype) != 0
                            // Avoid double-add if the per-target lookup
                            // also found the same client via the same
                            // selection.
                            && !xi2_raw_targets
                                .iter()
                                .any(|t: &EventTarget| Arc::ptr_eq(&t.writer, &c.writer))
                        {
                            xi2_raw_targets.push(ServerState::event_target_for_client(c));
                        }
                    }
                }
            }

            (
                nested_id,
                event_x,
                event_y,
                core_targets,
                xi2_targets,
                xi2_raw_targets,
            )
        }
        Err(_) => return,
    };
    let focus = state.lock().is_ok_and(|g| g.crossing_has_focus(nested_id));

    for target in core_targets {
        let seq = SequenceNumber(target.last_sequence.load(Ordering::Relaxed));
        let mut buf = Vec::with_capacity(32);
        match event.kind {
            PointerEventKind::ButtonPress => x11::encode_button_press_event(
                &mut buf,
                target.byte_order,
                x11::PointerEvent {
                    sequence: seq,
                    detail: event.detail,
                    time: event.time,
                    root: crate::resources::ROOT_WINDOW,
                    event: nested_id,
                    root_x: event.root_x,
                    root_y: event.root_y,
                    event_x,
                    event_y,
                    child: ResourceId(0),
                    state: event.state,
                },
            ),
            PointerEventKind::ButtonRelease => x11::encode_button_release_event(
                &mut buf,
                target.byte_order,
                x11::PointerEvent {
                    sequence: seq,
                    detail: event.detail,
                    time: event.time,
                    root: crate::resources::ROOT_WINDOW,
                    event: nested_id,
                    root_x: event.root_x,
                    root_y: event.root_y,
                    event_x,
                    event_y,
                    child: ResourceId(0),
                    state: event.state,
                },
            ),
            PointerEventKind::MotionNotify => x11::encode_motion_notify_event(
                &mut buf,
                target.byte_order,
                x11::PointerEvent {
                    sequence: seq,
                    detail: 0,
                    time: event.time,
                    root: crate::resources::ROOT_WINDOW,
                    event: nested_id,
                    root_x: event.root_x,
                    root_y: event.root_y,
                    event_x,
                    event_y,
                    child: ResourceId(0),
                    state: event.state,
                },
            ),
            PointerEventKind::EnterNotify => x11::encode_enter_notify_event(
                &mut buf,
                target.byte_order,
                x11::CrossingEvent {
                    sequence: seq,
                    time: event.time,
                    root: crate::resources::ROOT_WINDOW,
                    event: nested_id,
                    child: ResourceId(event.child),
                    root_x: event.root_x,
                    root_y: event.root_y,
                    event_x,
                    event_y,
                    state: event.state,
                    detail: event.detail,
                    mode: event.crossing_mode,
                    focus,
                },
            ),
            PointerEventKind::LeaveNotify => x11::encode_leave_notify_event(
                &mut buf,
                target.byte_order,
                x11::CrossingEvent {
                    sequence: seq,
                    time: event.time,
                    root: crate::resources::ROOT_WINDOW,
                    event: nested_id,
                    child: ResourceId(event.child),
                    root_x: event.root_x,
                    root_y: event.root_y,
                    event_x,
                    event_y,
                    state: event.state,
                    detail: event.detail,
                    mode: event.crossing_mode,
                    focus,
                },
            ),
        }
        if let Ok(mut w) = target.writer.lock() {
            let _ = w.write_all(&buf);
        }
    }

    for target in xi2_raw_targets {
        let Some(raw_evtype) = xi2_raw_evtype else {
            break;
        };
        let seq = SequenceNumber(target.last_sequence.load(Ordering::Relaxed));
        let mut buf = Vec::with_capacity(68);
        let (val_x, val_y) = state
            .lock()
            .ok()
            .map_or((event.raw_dx, event.raw_dy), |state| {
                let transform =
                    crate::core_loop::pointer_fanout::transform_for_origin(&state, event.origin);
                let (tx, ty) = transform.relative(f64::from(event.raw_dx), f64::from(event.raw_dy));
                #[allow(clippy::cast_possible_truncation)]
                (tx as i32, ty as i32)
            });
        x11::encode_xi2_raw_event(
            &mut buf,
            target.byte_order,
            seq,
            137, // XI2 major opcode
            raw_evtype,
            xi_pointer_device_id,
            event.time,
            u32::from(event.detail),
            xi_pointer_device_id, // sourceid follows the input origin
            // Post-transform delta in axisvalues; raw device delta in
            // axisvalues_raw (see pointer_fanout).
            val_x,
            val_y,
            event.raw_dx,
            event.raw_dy,
        );
        if let Ok(mut w) = target.writer.lock() {
            let _ = w.write_all(&buf);
        }
    }

    // The nested host path has no XKB state machine of its own.
    let xi2_mods = x11::Xi2Mods::from_effective((event.state & 0x00ff) as u8);
    for target in xi2_targets {
        let seq = SequenceNumber(target.last_sequence.load(Ordering::Relaxed));
        let mut buf = Vec::with_capacity(84);
        if matches!(
            event.kind,
            PointerEventKind::EnterNotify | PointerEventKind::LeaveNotify
        ) {
            x11::encode_xi2_crossing_event(
                &mut buf,
                target.byte_order,
                seq,
                137,
                xi2_evtype,
                2,
                event.time,
                crate::resources::ROOT_WINDOW,
                nested_id,
                event.root_x,
                event.root_y,
                event_x,
                event_y,
                xi2_mods,
                0,
                0,
                2,
                focus,
            );
        } else {
            // Pre-D3 legacy emitter (state.fanout_pointer). Mirror the
            // D3 fanout's XIPointerEmulated handling for scroll-wheel
            // emulation; same rationale as in
            // `core_loop::pointer_fanout`.
            let xi2_flags: u32 = if matches!(
                event.kind,
                crate::host_x11::PointerEventKind::ButtonPress
                    | crate::host_x11::PointerEventKind::ButtonRelease
            ) && (4..=7).contains(&event.detail)
            {
                x11::XI_POINTER_EMULATED
            } else {
                0
            };
            x11::encode_xi2_device_event(
                &mut buf,
                target.byte_order,
                seq,
                137, // XI2 major opcode
                xi2_evtype,
                xi_pointer_device_id,
                event.time,
                crate::resources::ROOT_WINDOW,
                nested_id,
                ResourceId(0), // XI2 doesn't propagate; child=None for hit-target events
                event.root_x,
                event.root_y,
                event_x,
                event_y,
                event.state,
                xi2_mods,
                u32::from(event.detail),
                xi_pointer_device_id,
                xi2_flags,
                None,
            );
        }
        if let Ok(mut w) = target.writer.lock() {
            let _ = w.write_all(&buf);
        }
    }
}

/// Highest-first evaluation of "given current level + idle time, what
/// should `power_level` become?" — leapfrogs equal timeouts and skips
/// zero-disabled levels. Matches Xorg `os/WaitFor.c:446-448`.
#[must_use]
pub fn next_dpms_level(current: u8, idle_ms: u32, dpms: &DpmsState) -> u8 {
    if current < 3 && dpms.off_ms > 0 && idle_ms >= dpms.off_ms {
        return 3;
    }
    if current < 2 && dpms.suspend_ms > 0 && idle_ms >= dpms.suspend_ms {
        return 2;
    }
    if current < 1 && dpms.standby_ms > 0 && idle_ms >= dpms.standby_ms {
        return 1;
    }
    current
}
