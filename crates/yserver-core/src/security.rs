use std::{
    collections::HashSet,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use yserver_protocol::x11::{self, AtomId, ClientId, ResourceId};

mod objects;
use objects::{root_mode, server_mode};
mod requests;
pub(crate) use requests::{Class, VISIBLE_EXTENSIONS, classify};

use crate::{
    access::{
        ACCESS, AccessContext, AccessMode, AccessPolicy, Admission, Decision, DenyError,
        RequestOpcodes, ResourceKind, ResourceTarget, SelectionKind,
    },
    peer::PeerIdentity,
    resources::SERVER_OWNER,
};

const CREATE_WINDOW: RequestOpcodes = RequestOpcodes { major: 1, minor: 0 };
const DESTROY_WINDOW: RequestOpcodes = RequestOpcodes { major: 4, minor: 0 };
const REPARENT_WINDOW: RequestOpcodes = RequestOpcodes { major: 7, minor: 0 };
const CHANGE_PROPERTY: RequestOpcodes = RequestOpcodes {
    major: 18,
    minor: 0,
};
const DELETE_PROPERTY: RequestOpcodes = RequestOpcodes {
    major: 19,
    minor: 0,
};
const POLY_TEXT_8: RequestOpcodes = RequestOpcodes {
    major: 74,
    minor: 0,
};
const POLY_TEXT_16: RequestOpcodes = RequestOpcodes {
    major: 75,
    minor: 0,
};
const XI_SET_CLIENT_POINTER: RequestOpcodes = RequestOpcodes {
    major: 137,
    minor: 44,
};

/// Access policy enforcing isolation for untrusted clients.
///
/// Inactive (and lock-free on the request path) until an untrusted client
/// connects; stays active until the last untrusted owner is gone or the
/// generation ends.
#[derive(Default)]
pub struct SecurityPolicy {
    untrusted: Mutex<HashSet<ClientId>>,
    count: AtomicUsize,
}

impl SecurityPolicy {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_untrusted(&self, client: ClientId) -> bool {
        if self.count.load(Ordering::Acquire) == 0 {
            return false;
        }
        self.untrusted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&client)
    }
}

impl AccessPolicy for SecurityPolicy {
    fn is_active(&self) -> bool {
        self.count.load(Ordering::Acquire) != 0
    }

    fn core_dispatch(&self, _ctx: &AccessContext<'_>, client: ClientId, opcode: u8) -> Decision {
        if self.is_untrusted(client) && matches!(classify(opcode, 0), Class::Denied) {
            Decision::Deny(DenyError {
                code: x11::error::BAD_ACCESS,
                value: 0,
            })
        } else {
            Decision::Allow
        }
    }

    fn fail_with_status(
        &self,
        _ctx: &AccessContext<'_>,
        client: ClientId,
        opcodes: RequestOpcodes,
    ) -> bool {
        self.is_untrusted(client)
            && (matches!(
                classify(opcodes.major, opcodes.minor),
                Class::DeniedWithStatus
            ) || matches!(opcodes, CHANGE_PROPERTY | DELETE_PROPERTY))
    }

    fn extension_access(
        &self,
        _ctx: &AccessContext<'_>,
        client: ClientId,
        extension: &str,
    ) -> Decision {
        if self.is_untrusted(client) && !VISIBLE_EXTENSIONS.contains(&extension) {
            Decision::Deny(DenyError {
                code: x11::error::BAD_REQUEST,
                value: 0,
            })
        } else {
            Decision::Allow
        }
    }

    fn extension_dispatch(
        &self,
        ctx: &AccessContext<'_>,
        client: ClientId,
        extension: &str,
    ) -> Decision {
        if !self.is_untrusted(client) {
            return Decision::Allow;
        }
        let denied = !VISIBLE_EXTENSIONS.contains(&extension)
            || ctx
                .request()
                .is_none_or(|op| matches!(classify(op.major, op.minor), Class::Denied));
        if denied {
            Decision::Deny(DenyError {
                code: x11::error::BAD_REQUEST,
                value: 0,
            })
        } else {
            Decision::Allow
        }
    }

    fn resource(
        &self,
        ctx: &AccessContext<'_>,
        client: ClientId,
        target: &ResourceTarget,
        mode: AccessMode,
    ) -> Decision {
        if target.creation.is_some() {
            return Decision::Allow;
        }
        let deny = Decision::Deny(DenyError {
            code: x11::error::BAD_ACCESS,
            value: target.id.0,
        });
        if !self.is_untrusted(client) {
            // A trusted client may not leave its own objects inside these.
            if !ctx
                .target_owner(target)
                .is_some_and(|owner| self.is_untrusted(owner))
            {
                return Decision::Allow;
            }
            let req = ctx.request();
            let denied = match target.kind {
                ResourceKind::Window => {
                    mode.contains(AccessMode::ADD)
                        && matches!(req, Some(CREATE_WINDOW | REPARENT_WINDOW))
                }
                ResourceKind::Gc => {
                    mode.contains(AccessMode::SET_ATTR)
                        || matches!(req, Some(POLY_TEXT_8 | POLY_TEXT_16))
                }
                ResourceKind::Picture => mode.contains(AccessMode::SET_ATTR),
                ResourceKind::SyncAlarm => mode.contains(AccessMode::WRITE),
                _ => false,
            };
            return if denied { deny } else { Decision::Allow };
        }
        if target.kind == ResourceKind::Window && ctx.is_root(target.id) {
            return if ctx
                .request()
                .and_then(root_mode)
                .is_some_and(|allowed| allowed.contains(mode))
            {
                Decision::Allow
            } else {
                deny
            };
        }
        let Some(owner) = ctx.target_owner(target) else {
            return deny;
        };
        if owner == SERVER_OWNER {
            let allowed = if target.kind == ResourceKind::SyncCounter {
                (target.id.0 == x11::sync::SERVERTIME_COUNTER).then_some(AccessMode::READ)
            } else {
                server_mode(target.kind)
            };
            return if allowed.is_some_and(|allowed| allowed.contains(mode)) {
                Decision::Allow
            } else {
                deny
            };
        }
        let req = ctx.request();
        if self.is_untrusted(owner) {
            return if req == Some(XI_SET_CLIENT_POINTER) && owner != client {
                deny
            } else {
                Decision::Allow
            };
        }
        if target.kind == ResourceKind::Window
            && ((mode == AccessMode::RECEIVE
                && req.and_then(root_mode) == Some(AccessMode::RECEIVE))
                || (mode == AccessMode::REMOVE && req == Some(DESTROY_WINDOW)))
        {
            return Decision::Allow;
        }
        deny
    }

    /// `root_mode` lets only these two requests write on the root. They
    /// succeed without effect, except for the atom Qt writes and waits for.
    fn property(
        &self,
        ctx: &AccessContext<'_>,
        client: ClientId,
        window: ResourceId,
        property: AtomId,
        _mode: AccessMode,
    ) -> Decision {
        if self.is_untrusted(client)
            && ctx.is_root(window)
            && matches!(ctx.request(), Some(CHANGE_PROPERTY | DELETE_PROPERTY))
            && ctx.atom_name(property) != Some("_QT_GET_TIMESTAMP")
        {
            Decision::Deny(DenyError {
                code: x11::error::BAD_ACCESS,
                value: property.0,
            })
        } else {
            Decision::Allow
        }
    }

    fn client(
        &self,
        _ctx: &AccessContext<'_>,
        client: ClientId,
        target: ClientId,
        _mode: AccessMode,
    ) -> Decision {
        if self.is_untrusted(client) && !self.is_untrusted(target) {
            Decision::Deny(ACCESS)
        } else {
            Decision::Allow
        }
    }

    fn filter_selection(
        &self,
        ctx: &AccessContext<'_>,
        client: ClientId,
        window: ResourceId,
        kind: SelectionKind,
        mask: u64,
    ) -> Option<u64> {
        if !self.is_untrusted(client) {
            return Some(mask);
        }
        let is_root = ctx.is_root(window);
        if !is_root
            && ctx
                .owner(window, ResourceKind::Window)
                .is_some_and(|owner| self.is_untrusted(owner))
        {
            return Some(mask);
        }
        objects::filter_selection(is_root, kind, mask)
    }

    fn client_connected(
        &self,
        _ctx: &AccessContext<'_>,
        client: ClientId,
        _peer: &PeerIdentity,
        admission: &Admission,
    ) {
        if !admission.is_untrusted() {
            return;
        }
        let mut set = self.untrusted.lock().unwrap_or_else(|e| e.into_inner());
        if set.insert(client) {
            self.count.store(set.len(), Ordering::Release);
        }
    }

    fn owner_gone(&self, client: ClientId) {
        let mut set = self.untrusted.lock().unwrap_or_else(|e| e.into_inner());
        if set.remove(&client) {
            self.count.store(set.len(), Ordering::Release);
        }
    }

    fn generation_ended(&self) {
        let mut set = self.untrusted.lock().unwrap_or_else(|e| e.into_inner());
        if !set.is_empty() {
            set.clear();
            self.count.store(0, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access::{AccessContext, AccessPolicy, Admission, CredentialId, CredentialSource, Trust},
        core_loop::auth::AuthTransport,
        peer::PeerIdentity,
        server::ServerState,
    };
    use yserver_protocol::x11::ClientId;

    fn generated(trust: Trust) -> Admission {
        Admission::Cookie {
            credential: CredentialId::from_counter(1),
            source: CredentialSource::Generated { trust },
        }
    }

    fn peer() -> PeerIdentity {
        PeerIdentity {
            transport: AuthTransport::Unix,
            addr: None,
            cred: None,
        }
    }

    #[test]
    fn only_generated_untrusted_is_untrusted() {
        let cases = [
            (
                "file",
                Admission::Cookie {
                    credential: CredentialId::from_counter(1),
                    source: CredentialSource::File,
                },
                false,
            ),
            (
                "session",
                Admission::Cookie {
                    credential: CredentialId::from_counter(2),
                    source: CredentialSource::Session,
                },
                false,
            ),
            ("host access", Admission::HostAccess, false),
            ("internal", Admission::Internal, false),
            ("generated trusted", generated(Trust::Trusted), false),
            ("generated untrusted", generated(Trust::Untrusted), true),
        ];
        for (name, admission, expected) in cases {
            assert_eq!(admission.is_untrusted(), expected, "{name}");
        }
    }

    #[test]
    fn activity_follows_untrusted_owners() {
        let state = ServerState::new();
        let ctx = AccessContext::new(&state, None);
        let policy = SecurityPolicy::new();
        let p = peer();
        let (trusted, u1, u2) = (ClientId(1), ClientId(2), ClientId(3));

        policy.client_connected(&ctx, trusted, &p, &generated(Trust::Trusted));
        assert!(!policy.is_active());
        assert!(!policy.is_untrusted(trusted));
        policy.owner_gone(trusted);
        assert!(!policy.is_active());

        policy.client_connected(&ctx, u1, &p, &generated(Trust::Untrusted));
        assert!(policy.is_active());
        assert!(policy.is_untrusted(u1));

        policy.connection_gone(&ctx, u1);
        assert!(policy.is_active());
        assert!(policy.is_untrusted(u1));

        policy.owner_gone(u1);
        assert!(!policy.is_active());
        assert!(!policy.is_untrusted(u1));

        policy.client_connected(&ctx, u1, &p, &generated(Trust::Untrusted));
        policy.client_connected(&ctx, u2, &p, &generated(Trust::Untrusted));
        policy.owner_gone(u1);
        policy.owner_gone(trusted);
        assert!(policy.is_active());
        assert!(!policy.is_untrusted(u1));
        assert!(policy.is_untrusted(u2));

        policy.generation_ended();
        assert!(!policy.is_active());
        assert!(!policy.is_untrusted(u2));
    }
}
