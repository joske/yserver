use super::{
    access_input::assert_policy_error,
    access_notify_support::NotifyFixture,
    access_resources::words,
    extensions::{ExtensionHook, RecordedExtensionCheck},
};
use crate::{
    access::{AccessMode, Decision, DenyError},
    nested::X_RESOURCE_MAJOR_OPCODE as MAJOR,
};
use std::sync::{Arc, Mutex};
use yserver_protocol::x11::{self, ClientId, ResourceId, x_resource as xres};

type Calls = Arc<Mutex<Vec<RecordedExtensionCheck>>>;

const BASES: [u32; 3] = [0x0100_0000, 0x0200_0000, 0x0300_0000];
const XID: u32 = xres::CLIENT_XID_MASK;
const PID: u32 = xres::LOCAL_CLIENT_PID_MASK;
const DENY: DenyError = DenyError {
    code: x11::error::BAD_ACCESS,
    value: 0x00de_ad03,
};

fn fixture() -> NotifyFixture {
    let mut f = NotifyFixture::new();
    for (id, base) in (1..=3).zip(BASES) {
        let c = f.state.clients.get_mut(&id).unwrap();
        (c.resource_id_base, c.resource_id_mask) = (base, 0x00ff_ffff);
    }
    f
}

fn query(f: &mut NotifyFixture, seq: u16, minor: u8, body: &[u8]) -> Vec<u8> {
    f.dispatch(ClientId(1), seq, MAJOR, minor, body);
    f.drain(ClientId(1))
}

fn query_words(f: &mut NotifyFixture, seq: u16, minor: u8, body: &[u32]) -> Vec<u8> {
    query(f, seq, minor, &words(body))
}

fn policy(f: &mut NotifyFixture, deny: Option<ClientId>) -> Calls {
    f.install_policy(move |_, call| {
        (call.hook == ExtensionHook::Client && deny.is_none_or(|id| call.owner == Some(id)))
            .then_some(DENY)
            .map_or(Decision::Allow, Decision::Deny)
    })
}

fn client_checks(calls: &[RecordedExtensionCheck], minor: u8, targets: &[u32]) {
    let clients = calls.iter().filter(|c| c.hook == ExtensionHook::Client);
    assert_eq!(clients.clone().count(), targets.len());
    for (&target, call) in targets.iter().zip(clients) {
        assert_eq!(call.client, ClientId(1));
        assert_eq!(call.owner, Some(ClientId(target)));
        assert_eq!(call.mode, Some(AccessMode::READ));
        assert_eq!(
            call.request.map(|r| (r.major, r.minor)),
            Some((MAJOR, minor))
        );
    }
}

fn seed_gc(f: &mut NotifyFixture) {
    f.state
        .resources
        .seed_gc_for_test(ClientId(2), ResourceId(BASES[1] + 1));
}

#[test]
fn query_clients_filters_denied_client() {
    // Mutations: abort the list, target the requester, or pass the wrong mode/request.
    let mut allow = fixture();
    let baseline = query(&mut allow, 1, xres::QUERY_CLIENTS, &[]);
    allow.install_policy(|_, _| Decision::Allow);
    assert_eq!(query(&mut allow, 1, xres::QUERY_CLIENTS, &[]), baseline);
    let mut f = fixture();
    let calls = policy(&mut f, Some(ClientId(2)));
    let reply = query(&mut f, 1, xres::QUERY_CLIENTS, &[]);
    assert_eq!(u32::from_le_bytes(reply[8..12].try_into().unwrap()), 2);
    assert_eq!(&reply[32..36], &BASES[0].to_le_bytes());
    assert_eq!(&reply[40..44], &BASES[2].to_le_bytes());
    client_checks(&calls.lock().unwrap(), 1, &[1, 2, 3]);
}

#[test]
fn singleton_queries_check_resolved_client_ranges() {
    // Mutations: check before lookup, after resource counting, skip the error, or use occupancy.
    for minor in xres::QUERY_CLIENT_RESOURCES..=xres::QUERY_CLIENT_PIXMAP_BYTES {
        let mut none = fixture();
        seed_gc(&mut none);
        let base = query(&mut none, 1, minor, &words(&[BASES[1]]));
        let unused = query(&mut none, 2, minor, &words(&[BASES[1] + 5]));
        let invalid = query(&mut none, 3, minor, &words(&[0x0400_0000]));
        let calls = none.install_policy(|_, _| Decision::Allow);
        assert_eq!(query(&mut none, 1, minor, &words(&[BASES[1]])), base);
        assert_eq!(query(&mut none, 2, minor, &words(&[BASES[1] + 5])), unused);
        assert_eq!(query(&mut none, 3, minor, &words(&[0x0400_0000])), invalid);
        assert_eq!(
            (
                invalid[1],
                u32::from_le_bytes(invalid[4..8].try_into().unwrap())
            ),
            (x11::error::BAD_VALUE, 0x0400_0000)
        );
        client_checks(&calls.lock().unwrap(), minor, &[2, 2]);
        let mut denied = fixture();
        seed_gc(&mut denied);
        let calls = policy(&mut denied, Some(ClientId(2)));
        let bytes = query(&mut denied, 1, minor, &words(&[BASES[1]]));
        assert_policy_error(&bytes, MAJOR, minor, DENY, "X-Resource singleton");
        client_checks(&calls.lock().unwrap(), minor, &[2]);
        assert!(minor != xres::QUERY_CLIENT_RESOURCES || denied.state.atoms.id_for("GC").is_none());
    }
}

#[test]
fn query_client_ids_filters_merged_client_once() {
    // Mutations: keep the denied client, check per specifier, or drop other merged masks.
    let specs = words(&[3, BASES[1], XID, BASES[2], XID, 0, PID]);
    let mut f = fixture();
    let baseline = query(&mut f, 1, xres::QUERY_CLIENT_IDS, &specs);
    let calls = policy(&mut f, Some(ClientId(2)));
    let reply = query(&mut f, 1, xres::QUERY_CLIENT_IDS, &specs);
    let mut expected = [&baseline[..48], &baseline[76..]].concat();
    expected[4..12].copy_from_slice(&[11, 0, 0, 0, 3, 0, 0, 0]);
    assert_eq!(reply, expected);
    let empty = query_words(&mut f, 2, xres::QUERY_CLIENT_IDS, &[1, BASES[1], XID]);
    assert!(empty.len() == 32 && empty[0] == 1 && empty[8..12] == [0; 4]);
    client_checks(&calls.lock().unwrap(), 4, &[1, 2, 3, 2]);
}

#[test]
fn query_version_and_resource_bytes_skip_client_checks() {
    // Mutation: add a blanket Client check at the top of the handler.
    let mut none = fixture();
    let baseline = [
        query_words(&mut none, 1, xres::QUERY_VERSION, &[1]),
        query_words(&mut none, 2, xres::QUERY_RESOURCE_BYTES, &[BASES[1], 0]),
    ];
    let calls = policy(&mut none, None);
    assert_eq!(
        [
            query_words(&mut none, 1, xres::QUERY_VERSION, &[1]),
            query_words(&mut none, 2, xres::QUERY_RESOURCE_BYTES, &[BASES[1], 0]),
        ],
        baseline
    );
    client_checks(&calls.lock().unwrap(), 0, &[]);
}
