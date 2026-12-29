//! Synchronous policy hooks for server access decisions.

use std::ops::BitOr;

use yserver_protocol::x11::{AtomId, ClientId, RequestHeader, ResourceId};

use crate::{peer::PeerIdentity, server::ServerState};

/// A policy's answer. `Allow` means this policy does not object.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Allow,
    Deny(DenyError),
}

/// The X error a policy would like the checked site to report.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DenyError {
    pub code: u8,
    pub value: u32,
}

/// `BadAccess` with no associated value.
pub const ACCESS: DenyError = DenyError {
    code: yserver_protocol::x11::error::BAD_ACCESS,
    value: 0,
};

/// Server operation categories passed to policy hooks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AccessMode(u32);

impl AccessMode {
    pub const READ: Self = Self(1 << 0);
    pub const MANAGE: Self = Self(1 << 1);
    pub const WRITE: Self = Self(1 << 2);
    pub const DESTROY: Self = Self(1 << 3);
    pub const CREATE: Self = Self(1 << 4);
    pub const GET_ATTR: Self = Self(1 << 5);
    pub const SET_ATTR: Self = Self(1 << 6);
    pub const LIST_PROP: Self = Self(1 << 7);
    pub const GET_PROP: Self = Self(1 << 8);
    pub const SET_PROP: Self = Self(1 << 9);
    pub const LIST: Self = Self(1 << 10);
    pub const ADD: Self = Self(1 << 11);
    pub const REMOVE: Self = Self(1 << 12);
    pub const HIDE: Self = Self(1 << 13);
    pub const SHOW: Self = Self(1 << 14);
    pub const BLEND: Self = Self(1 << 15);
    pub const USE: Self = Self(1 << 16);
    pub const RECEIVE: Self = Self(1 << 17);
    pub const INSTALL: Self = Self(1 << 18);
    pub const UNINSTALL: Self = Self(1 << 19);
    /// Grab a device (plan 1b).
    pub const GRAB: Self = Self(1 << 20);
    /// Freeze a device (plan 1b).
    pub const FREEZE: Self = Self(1 << 21);
    /// Force a device operation (plan 1b).
    pub const FORCE: Self = Self(1 << 22);
    /// Read the device focus.
    pub const GET_FOCUS: Self = Self(1 << 23);
    /// Change the device focus.
    pub const SET_FOCUS: Self = Self(1 << 24);
    /// Ring the device bell.
    pub const BELL: Self = Self(1 << 25);

    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for AccessMode {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

/// X resource classes exposed to resource access policies.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ResourceKind {
    Window,
    Pixmap,
    Gc,
    Font,
    Cursor,
    Colormap,
    Picture,
    GlyphSet,
    Region,
    PointerBarrier,
    SyncCounter,
    SyncAlarm,
    SyncFence,
    Damage,
    PresentEventSelection,
    ShmSegment,
    GlxContext,
    GlxDrawable,
    Dri3Syncobj,
    RecordContext,
    RandrOutput,
    RandrCrtc,
    RandrMode,
    RandrProvider,
}

/// Resource ownership metadata supplied when a policy checks a creation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Creation {
    pub parent: Option<ResourceId>,
    pub owner: ClientId,
}

/// The typed X resource a policy is asked about.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceTarget {
    pub id: ResourceId,
    pub kind: ResourceKind,
    pub creation: Option<Creation>,
    /// Original owner of a retained resource instance whose XID may have
    /// been reused by another live resource.
    pub owner: Option<ClientId>,
}

/// The event-selection mechanism asking a policy to filter a window mask.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectionKind {
    Core,
    Xi1Class(u32),
    Xi2,
    Randr,
    Shape,
}

/// The window or other target that gives an event its access-control context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventSubject {
    Window(ResourceId),
    Drawable(ResourceId),
    Device(u16),
    Global,
}

/// An event's policy-visible type information.
///
/// A core event has `type_code < 64` and no extension metadata. When
/// `describe_wire_event` returns a type code `>= 64` with no extension
/// metadata, no extension has assigned that code; core `SendEvent` accepts
/// such codes today. A GenericEvent has `type_code == 35` and extension
/// metadata: `major_opcode` is its wire byte 1, and `event_type` is its
/// `evtype`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventDescription {
    /// Event code with the sent-event bit removed. Core event codes are below 64.
    pub type_code: u8,
    /// Extension metadata, or `None` for core and unassigned event codes.
    pub extension: Option<ExtensionEventDescription>,
}

impl EventDescription {
    /// Describe a core event or the no-extension fallback for an unassigned code.
    ///
    /// Core event codes are below 64. For codes `>= 64`, use this only after
    /// the live extension registry finds no assignment; core `SendEvent`
    /// accepts such codes today.
    #[must_use]
    pub const fn core(type_code: u8) -> Self {
        Self {
            type_code: type_code & 0x7f,
            extension: None,
        }
    }

    /// Describe an extension event from its wire type byte and extension metadata.
    ///
    /// `event_type` is the extension event code, an XKB `xkbType`, or the XI2
    /// `evtype` for a GenericEvent (`type_code == 35`).
    #[must_use]
    pub const fn extension(type_code: u8, major_opcode: u8, event_type: u16) -> Self {
        Self {
            type_code: type_code & 0x7f,
            extension: Some(ExtensionEventDescription {
                major_opcode,
                event_type,
            }),
        }
    }
}

/// Extension-specific event information exposed alongside an event type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExtensionEventDescription {
    pub major_opcode: u8,
    pub event_type: u16,
}

/// A borrowed list of event descriptions passed to send and receive policies.
///
/// The batch exposes type metadata rather than event bytes, so a receiver can
/// be checked before the server encodes a client-specific event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventBatch<'a> {
    events: &'a [EventDescription],
}

impl<'a> EventBatch<'a> {
    #[must_use]
    pub const fn new(events: &'a [EventDescription]) -> Self {
        Self { events }
    }

    #[must_use]
    pub const fn events(&self) -> &[EventDescription] {
        self.events
    }
}

/// The request opcodes active at an access check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestOpcodes {
    pub major: u8,
    pub minor: u8,
}

impl RequestOpcodes {
    /// The opcode pair Xorg exposes while dispatching this request.
    /// Core requests use minor opcode zero; extension requests use the
    /// request's data byte as their minor opcode.
    pub const fn for_request(header: RequestHeader) -> Self {
        Self {
            major: header.opcode,
            minor: if header.opcode < 128 { 0 } else { header.data },
        }
    }
}

/// The credential that admitted a client, without retaining its secret.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admission {
    Cookie {
        credential: CredentialId,
        source: CredentialSource,
    },
    HostAccess,
    Internal,
}

impl Admission {
    /// Whether this admission came from a generated untrusted credential.
    #[must_use]
    pub const fn is_untrusted(&self) -> bool {
        matches!(
            self,
            Self::Cookie {
                source: CredentialSource::Generated {
                    trust: Trust::Untrusted,
                },
                ..
            }
        )
    }
}

/// Trust level of a generated credential.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Trust {
    Trusted,
    Untrusted,
}

/// Where an accepted cookie came from.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CredentialSource {
    File,
    Session,
    Generated { trust: Trust },
}

/// An opaque process-local identifier for an accepted credential.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct CredentialId(u64);

impl CredentialId {
    pub(crate) const fn from_counter(value: u64) -> Self {
        Self(value)
    }
}

impl std::fmt::Debug for CredentialId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Facts available to a synchronous policy callback.
pub struct AccessContext<'a> {
    state: &'a ServerState,
    request: Option<RequestOpcodes>,
}

impl<'a> AccessContext<'a> {
    pub(crate) const fn new(state: &'a ServerState, request: Option<RequestOpcodes>) -> Self {
        Self { state, request }
    }

    #[must_use]
    pub fn peer(&self, client: ClientId) -> Option<&PeerIdentity> {
        self.state.clients.get(&client.0).map(|state| &state.peer)
    }

    #[must_use]
    pub fn admission(&self, client: ClientId) -> Option<&Admission> {
        self.state
            .clients
            .get(&client.0)
            .map(|state| &state.admission)
    }

    /// Resolve the owner of an object of exactly this resource kind.
    #[must_use]
    pub fn owner(&self, id: ResourceId, kind: ResourceKind) -> Option<ClientId> {
        self.state.access_resource_owner(id, kind)
    }

    /// Resolve the owner associated with this particular target instance.
    /// Retained resources can outlive their XID, which may now name a
    /// different live object.
    #[must_use]
    pub fn target_owner(&self, target: &ResourceTarget) -> Option<ClientId> {
        target.owner.or_else(|| self.owner(target.id, target.kind))
    }

    /// Whether `window` is this screen's root window.
    #[must_use]
    pub fn is_root(&self, window: ResourceId) -> bool {
        window == crate::resources::ROOT_WINDOW
    }

    /// Resolve an atom's current name without interning it.
    #[must_use]
    pub fn atom_name(&self, atom: AtomId) -> Option<&str> {
        self.state.atoms.name(atom)
    }

    #[must_use]
    pub const fn request(&self) -> Option<RequestOpcodes> {
        self.request
    }
}

/// An ordered, synchronous access policy. Methods run inline on the core loop
/// and must do no I/O or blocking wait.
pub trait AccessPolicy: Send + Sync {
    /// Whether this policy currently participates in access checks.
    /// Inactive policies still receive lifecycle notifications.
    fn is_active(&self) -> bool {
        true
    }

    /// Decide whether a core request may be dispatched.
    fn core_dispatch(&self, _ctx: &AccessContext<'_>, _client: ClientId, _opcode: u8) -> Decision {
        Decision::Allow
    }

    /// Whether a denial of `opcodes` should be reported as a status reply
    /// rather than an X error.
    fn fail_with_status(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _opcodes: RequestOpcodes,
    ) -> bool {
        false
    }

    fn server(&self, _ctx: &AccessContext<'_>, _client: ClientId, _mode: AccessMode) -> Decision {
        Decision::Allow
    }

    /// Decide whether an available extension is visible to a client during
    /// `QueryExtension` or `ListExtensions` discovery.
    fn extension_access(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _extension: &str,
    ) -> Decision {
        Decision::Allow
    }

    /// Decide whether a request may be dispatched to an extension handler.
    /// The request opcodes in `ctx` identify the operation being checked.
    fn extension_dispatch(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _extension: &str,
    ) -> Decision {
        Decision::Allow
    }

    /// Decide whether a client may perform `mode` on a typed resource.
    fn resource(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _target: &ResourceTarget,
        _mode: AccessMode,
    ) -> Decision {
        Decision::Allow
    }

    /// Decide whether a client may perform `mode` on an input device.
    /// `device` is the effective id selected by the request handler.
    fn device(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _device: u16,
        _mode: AccessMode,
    ) -> Decision {
        Decision::Allow
    }

    /// Decide whether a client may perform `mode` on a client, including itself.
    fn client(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _target: ClientId,
        _mode: AccessMode,
    ) -> Decision {
        Decision::Allow
    }

    /// Decide whether a client may perform `mode` on a window property.
    fn property(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _window: ResourceId,
        _property: AtomId,
        _mode: AccessMode,
    ) -> Decision {
        Decision::Allow
    }

    /// Decide whether a client may send an event batch to a window.
    fn send(
        &self,
        _ctx: &AccessContext<'_>,
        _sender: ClientId,
        _window: ResourceId,
        _device: Option<u16>,
        _events: &EventBatch<'_>,
    ) -> Decision {
        Decision::Allow
    }

    /// Decide whether a client may receive an event batch for a subject.
    fn receive(
        &self,
        _ctx: &AccessContext<'_>,
        _recipient: ClientId,
        _subject: EventSubject,
        _events: &EventBatch<'_>,
    ) -> Decision {
        Decision::Allow
    }

    /// Filter an event selection on `window`; `None` refuses it.
    fn filter_selection(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _window: ResourceId,
        _kind: SelectionKind,
        mask: u64,
    ) -> Option<u64> {
        Some(mask)
    }

    fn client_connected(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _peer: &PeerIdentity,
        _admission: &Admission,
    ) {
    }

    fn connection_gone(&self, _ctx: &AccessContext<'_>, _client: ClientId) {}

    fn owner_gone(&self, _client: ClientId) {}

    fn generation_ended(&self) {}
}
