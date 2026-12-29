use std::{
    collections::HashSet,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use yserver_protocol::x11::{self, ClientId};

mod requests;
pub(crate) use requests::{Class, VISIBLE_EXTENSIONS, classify};

use crate::{
    access::{AccessContext, AccessPolicy, Admission, Decision, DenyError, RequestOpcodes},
    peer::PeerIdentity,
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
            && matches!(
                classify(opcodes.major, opcodes.minor),
                Class::DeniedWithStatus
            )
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
