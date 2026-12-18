use super::{
    access_input::assert_policy_error,
    access_notify_support::NotifyFixture,
    access_resources::words,
    extensions::{ExtensionHook, RecordedExtensionCheck},
};
use crate::{
    access::{AccessMode, Decision, DenyError, RequestOpcodes},
    nested::X_RESOURCE_MAJOR_OPCODE as MAJOR,
};
use std::sync::{Arc, Mutex};
use yserver_protocol::x11::{self, ClientId, ResourceId, x_resource as xres};

const ONE: ClientId = ClientId(1);
const TWO: ClientId = ClientId(2);
const THREE: ClientId = ClientId(3);
const BASES: [u32; 3] = [0x0100_0000, 0x0200_0000, 0x0300_0000];
const DENY: DenyError = DenyError {
    code: x11::error::BAD_ACCESS,
    value: 0x00de_ad03,
};

fn fixture() -> NotifyFixture {
    let mut f = NotifyFixture::new();
    for (id, base) in [(ONE, BASES[0]), (TWO, BASES[1]), (THREE, BASES[2])] {
        let c = f.state.clients.get_mut(&id.0).unwrap();
        c.resource_id_base = base;
        c.resource_id_mask = 0x00ff_ffff;
    }
    f
}

fn query(f: &mut NotifyFixture, seq: u16, minor: u8, body: &[u8]) -> Vec<u8> {
    f.dispatch(ONE, seq, MAJOR, minor, body);
    f.drain(ONE)
}

fn policy(
    f: &mut NotifyFixture,
    deny: Option<ClientId>,
) -> Arc<Mutex<Vec<RecordedExtensionCheck>>> {
    f.install_policy(move |_, call| {
        if call.hook == ExtensionHook::Client && deny.is_none_or(|id| call.owner == Some(id)) {
            Decision::Deny(DENY)
        } else {
            Decision::Allow
        }
    })
}

fn client_checks(calls: &[RecordedExtensionCheck], want: &[(u32, u32, u8)]) {
    let actual: Vec<_> = calls
        .iter()
        .filter(|c| c.hook == ExtensionHook::Client)
        .map(|c| {
            (
                c.client.0,
                c.owner.expect("Client target").0,
                c.mode,
                c.request,
            )
        })
        .collect();
    let expected: Vec<_> = want
        .iter()
        .map(|&(actor, target, minor)| {
            (
                actor,
                target,
                Some(AccessMode::READ),
                Some(RequestOpcodes {
                    major: MAJOR,
                    minor,
                }),
            )
        })
        .collect();
    assert_eq!(actual, expected);
}

fn seed_gc(f: &mut NotifyFixture) {
    f.state
        .resources
        .seed_gc_for_test(TWO, ResourceId(BASES[1] + 1));
}

#[test]
fn query_clients_filters_denied_client() {
    // Mutations: abort the list, target the requester, or pass the wrong mode/request.
    let mut none = fixture();
    let baseline = query(&mut none, 1, xres::QUERY_CLIENTS, &[]);
    let mut allow = fixture();
    allow.install_policy(|_, _| Decision::Allow);
    assert_eq!(query(&mut allow, 1, xres::QUERY_CLIENTS, &[]), baseline);
    let mut f = fixture();
    let calls = policy(&mut f, Some(TWO));
    let reply = query(&mut f, 1, xres::QUERY_CLIENTS, &[]);
    assert_eq!(u32::from_le_bytes(reply[8..12].try_into().unwrap()), 2);
    assert_eq!(&reply[32..36], &BASES[0].to_le_bytes());
    assert_eq!(&reply[40..44], &BASES[2].to_le_bytes());
    client_checks(&calls.lock().unwrap(), &[(1, 1, 1), (1, 2, 1), (1, 3, 1)]);
}

#[test]
fn singleton_queries_check_resolved_client_ranges() {
    // Mutations: check before lookup, after resource counting, skip the error, or use occupancy.
    for minor in [
        xres::QUERY_CLIENT_RESOURCES,
        xres::QUERY_CLIENT_PIXMAP_BYTES,
    ] {
        let mut none = fixture();
        seed_gc(&mut none);
        let base = query(&mut none, 1, minor, &words(&[BASES[1]]));
        let unused = query(&mut none, 2, minor, &words(&[BASES[1] + 5]));
        let invalid = query(&mut none, 3, minor, &words(&[0x0400_0000]));
        let mut allow = fixture();
        seed_gc(&mut allow);
        let calls = allow.install_policy(|_, _| Decision::Allow);
        assert_eq!(query(&mut allow, 1, minor, &words(&[BASES[1]])), base);
        assert_eq!(query(&mut allow, 2, minor, &words(&[BASES[1] + 5])), unused);
        assert_eq!(query(&mut allow, 3, minor, &words(&[0x0400_0000])), invalid);
        assert_eq!(invalid[1], x11::error::BAD_VALUE);
        assert_eq!(
            u32::from_le_bytes(invalid[4..8].try_into().unwrap()),
            0x0400_0000
        );
        client_checks(&calls.lock().unwrap(), &[(1, 2, minor), (1, 2, minor)]);
        let mut denied = fixture();
        seed_gc(&mut denied);
        assert!(denied.state.atoms.id_for("GC").is_none());
        let calls = policy(&mut denied, Some(TWO));
        let bytes = query(&mut denied, 1, minor, &words(&[BASES[1]]));
        assert_policy_error(&bytes, MAJOR, minor, DENY, "X-Resource singleton");
        client_checks(&calls.lock().unwrap(), &[(1, 2, minor)]);
        if minor == xres::QUERY_CLIENT_RESOURCES {
            assert!(denied.state.atoms.id_for("GC").is_none());
        }
    }
}

#[test]
fn query_client_ids_filters_merged_client_once() {
    // Mutations: keep the denied client, check per specifier, or drop other merged masks.
    let specs = words(&[
        3,
        BASES[1],
        xres::CLIENT_XID_MASK,
        BASES[2],
        xres::CLIENT_XID_MASK,
        0,
        xres::LOCAL_CLIENT_PID_MASK,
    ]);
    let mut none = fixture();
    let baseline = query(&mut none, 1, xres::QUERY_CLIENT_IDS, &specs);
    let mut allow = fixture();
    allow.install_policy(|_, _| Decision::Allow);
    assert_eq!(
        query(&mut allow, 1, xres::QUERY_CLIENT_IDS, &specs),
        baseline
    );
    let mut f = fixture();
    let calls = policy(&mut f, Some(TWO));
    let reply = query(&mut f, 1, xres::QUERY_CLIENT_IDS, &specs);
    let mut expected = baseline[..48].to_vec();
    expected.extend_from_slice(&baseline[76..]);
    expected[4..8].copy_from_slice(&11u32.to_le_bytes());
    expected[8..12].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(reply, expected);
    let only_two = words(&[1, BASES[1], xres::CLIENT_XID_MASK]);
    let empty = query(&mut f, 2, xres::QUERY_CLIENT_IDS, &only_two);
    assert_eq!(empty.len(), 32);
    assert_eq!(empty[0], 1);
    assert_eq!(u32::from_le_bytes(empty[8..12].try_into().unwrap()), 0);
    client_checks(
        &calls.lock().unwrap(),
        &[(1, 1, 4), (1, 2, 4), (1, 3, 4), (1, 2, 4)],
    );
}

#[test]
fn query_version_and_resource_bytes_skip_client_checks() {
    // Mutation: add a blanket Client check at the top of the handler.
    let mut none = fixture();
    let version = query(&mut none, 1, xres::QUERY_VERSION, &[]);
    let sizes = query(&mut none, 2, xres::QUERY_RESOURCE_BYTES, &[]);
    let mut f = fixture();
    let calls = policy(&mut f, None);
    assert_eq!(query(&mut f, 1, xres::QUERY_VERSION, &[]), version);
    assert_eq!(query(&mut f, 2, xres::QUERY_RESOURCE_BYTES, &[]), sizes);
    client_checks(&calls.lock().unwrap(), &[]);
}
