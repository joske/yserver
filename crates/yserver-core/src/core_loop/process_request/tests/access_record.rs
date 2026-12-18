use super::{
    access_notify_support::expected_receive,
    extensions::{ExtensionHook, RecordedExtensionCheck, RecordingExtensionPolicy},
    *,
};
use crate::access::{
    AccessMode, Creation, Decision, DenyError, EventDescription, EventSubject, RequestOpcodes,
    ResourceKind, ResourceTarget,
};
use yserver_protocol::x11::{ResourceId, record as x11rec};

const CLIENT: ClientId = ClientId(1);
const CLIENT_TWO: ClientId = ClientId(2);
const CLIENT_THREE: ClientId = ClientId(3);
const CONTEXT: ResourceId = ResourceId(0x0010_8001);
const NEW_CONTEXT: ResourceId = ResourceId(0x0010_8002);
const CLIENT_BASE: u32 = 0x0100_0000;
const CLIENT_TWO_BASE: u32 = 0x0200_0000;
const CLIENT_THREE_BASE: u32 = 0x0300_0000;
const ALL_CONTEXT_FOUR: &[u32] = &[
    0,
    CLIENT_TWO_BASE,
    CLIENT_THREE_BASE,
    x11rec::FUTURE_CLIENTS,
    0x0400_0000,
];
const DENY_ERROR: DenyError = DenyError {
    code: x11::error::BAD_ACCESS,
    value: 0xA55A_1234,
};

struct RecordAccessFixture {
    state: ServerState,
    peers: Vec<(ClientId, UnixStream)>,
    backend: RecordingBackend,
}

fn record_access_fixture() -> RecordAccessFixture {
    let mut state = ServerState::new();
    let peer = install_client(&mut state, CLIENT.0);
    RecordAccessFixture {
        state,
        peers: vec![(CLIENT, peer)],
        backend: RecordingBackend::new(),
    }
}

fn add_client(fixture: &mut RecordAccessFixture, client: ClientId, base: u32) {
    let peer = install_client(&mut fixture.state, client.0);
    set_client_range(fixture, client, base);
    fixture.peers.push((client, peer));
}

fn set_client_range(fixture: &mut RecordAccessFixture, client: ClientId, base: u32) {
    let client_state = fixture
        .state
        .clients
        .get_mut(&client.0)
        .expect("installed client");
    client_state.resource_id_base = base;
    client_state.resource_id_mask = 0x00ff_ffff;
}

fn run_record_request(
    fixture: &mut RecordAccessFixture,
    client: ClientId,
    sequence: u16,
    minor: u8,
    body: &[u8],
) -> Vec<u8> {
    process_request(
        &mut fixture.state,
        &mut fixture.backend,
        client,
        SequenceNumber(sequence),
        RequestHeader {
            opcode: crate::nested::RECORD_MAJOR_OPCODE,
            data: minor,
            length_units: u32::try_from(1 + body.len() / 4).unwrap(),
        },
        body,
        None,
    )
    .expect("RECORD request through process_request");
    let peer = fixture
        .peers
        .iter_mut()
        .find_map(|(id, peer)| (*id == client).then_some(peer))
        .expect("client peer");
    read_all_available(peer)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn context_request_body(context: ResourceId) -> Vec<u8> {
    context.0.to_le_bytes().to_vec()
}

fn register_body(context: ResourceId, specs: &[u32], ranges: &[x11rec::Range]) -> Vec<u8> {
    let mut body = Vec::with_capacity(
        x11rec::REGISTER_FIXED_BODY + specs.len() * 4 + ranges.len() * x11rec::RANGE_SIZE,
    );
    put_u32(&mut body, context.0);
    body.extend_from_slice(&[0; 4]);
    put_u32(&mut body, u32::try_from(specs.len()).unwrap());
    put_u32(&mut body, u32::try_from(ranges.len()).unwrap());
    for spec in specs {
        put_u32(&mut body, *spec);
    }
    for range in ranges {
        range.encode(ClientByteOrder::LittleEndian, &mut body);
    }
    body
}

fn unregister_body(context: ResourceId, specs: &[u32]) -> Vec<u8> {
    let mut body = Vec::with_capacity(x11rec::UNREGISTER_FIXED_BODY + specs.len() * 4);
    put_u32(&mut body, context.0);
    put_u32(&mut body, u32::try_from(specs.len()).unwrap());
    for spec in specs {
        put_u32(&mut body, *spec);
    }
    body
}

fn create_context(
    fixture: &mut RecordAccessFixture,
    client: ClientId,
    context: ResourceId,
    specs: &[u32],
    ranges: &[x11rec::Range],
) {
    let bytes = run_record_request(
        fixture,
        client,
        1,
        x11rec::CREATE_CONTEXT,
        &register_body(context, specs, ranges),
    );
    assert!(
        bytes.is_empty(),
        "CreateContext should be silent: {bytes:02x?}"
    );
}

fn resource_target(
    id: ResourceId,
    kind: ResourceKind,
    creation: Option<Creation>,
) -> ResourceTarget {
    ResourceTarget {
        id,
        kind,
        creation,
        owner: None,
    }
}

fn resource_calls(calls: &[RecordedExtensionCheck]) -> Vec<&RecordedExtensionCheck> {
    calls
        .iter()
        .filter(|call| call.hook == ExtensionHook::Resource)
        .collect()
}

fn assert_policy_error(bytes: &[u8], sequence: u16, minor: u8) {
    assert_eq!(bytes.len(), 32, "expected one policy error: {bytes:02x?}");
    assert_eq!(bytes[0], 0, "expected X error packet");
    assert_eq!(bytes[1], DENY_ERROR.code);
    assert_eq!(
        u16::from_le_bytes(bytes[2..4].try_into().unwrap()),
        sequence
    );
    assert_eq!(
        u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        DENY_ERROR.value,
        "policy error value must be forwarded verbatim"
    );
    assert_eq!(
        u16::from_le_bytes(bytes[8..10].try_into().unwrap()),
        u16::from(minor)
    );
    assert_eq!(bytes[10], crate::nested::RECORD_MAJOR_OPCODE);
}

fn assert_recorded_resource(
    call: &RecordedExtensionCheck,
    client: ClientId,
    target: ResourceTarget,
    mode: AccessMode,
    minor: u8,
    owner: Option<ClientId>,
    target_owner: Option<ClientId>,
) {
    assert_eq!(call.hook, ExtensionHook::Resource);
    assert_eq!(call.client, client);
    assert_eq!(call.target, Some(target));
    assert_eq!(call.mode, Some(mode));
    assert_eq!(
        call.request,
        Some(RequestOpcodes {
            major: crate::nested::RECORD_MAJOR_OPCODE,
            minor,
        })
    );
    assert_eq!(call.owner, owner);
    assert_eq!(call.target_owner, target_owner);
}

#[derive(Clone, Copy)]
struct ContextSite {
    label: &'static str,
    minor: u8,
    context: ResourceId,
    mode: AccessMode,
    creates: bool,
}

fn context_sites() -> Vec<ContextSite> {
    vec![
        ContextSite {
            label: "CreateContext",
            minor: x11rec::CREATE_CONTEXT,
            context: NEW_CONTEXT,
            mode: AccessMode::CREATE,
            creates: true,
        },
        ContextSite {
            label: "RegisterClients",
            minor: x11rec::REGISTER_CLIENTS,
            context: CONTEXT,
            mode: AccessMode::USE,
            creates: false,
        },
        ContextSite {
            label: "UnregisterClients",
            minor: x11rec::UNREGISTER_CLIENTS,
            context: CONTEXT,
            mode: AccessMode::USE,
            creates: false,
        },
        ContextSite {
            label: "GetContext",
            minor: x11rec::GET_CONTEXT,
            context: CONTEXT,
            mode: AccessMode::USE,
            creates: false,
        },
        ContextSite {
            label: "EnableContext",
            minor: x11rec::ENABLE_CONTEXT,
            context: CONTEXT,
            mode: AccessMode::USE,
            creates: false,
        },
        ContextSite {
            label: "DisableContext",
            minor: x11rec::DISABLE_CONTEXT,
            context: CONTEXT,
            mode: AccessMode::USE,
            creates: false,
        },
        ContextSite {
            label: "FreeContext",
            minor: x11rec::FREE_CONTEXT,
            context: CONTEXT,
            mode: AccessMode::USE,
            creates: false,
        },
    ]
}

fn context_site_body(site: ContextSite) -> Vec<u8> {
    match site.minor {
        x11rec::CREATE_CONTEXT | x11rec::REGISTER_CLIENTS => register_body(site.context, &[], &[]),
        x11rec::UNREGISTER_CLIENTS => unregister_body(site.context, &[]),
        _ => context_request_body(site.context),
    }
}

fn install_deny_policy(
    fixture: &mut RecordAccessFixture,
    target: ResourceTarget,
    mode: AccessMode,
    calls: &Arc<Mutex<Vec<RecordedExtensionCheck>>>,
) {
    fixture
        .state
        .install_access_policy(Arc::new(RecordingExtensionPolicy::denying_resource(
            Arc::clone(calls),
            target.id,
            Some(mode),
            DENY_ERROR,
        )));
}

#[test]
fn record_context_denials_match_the_site_table() {
    // Mutation: omit any listed RECORD context check; that row's policy-error assertion must fail.
    for site in context_sites() {
        let mut fixture = record_access_fixture();
        if !site.creates {
            create_context(&mut fixture, CLIENT, CONTEXT, &[], &[]);
        }
        let target = resource_target(
            site.context,
            ResourceKind::RecordContext,
            site.creates.then_some(Creation {
                parent: None,
                owner: CLIENT,
            }),
        );
        let calls = Arc::new(Mutex::new(Vec::new()));
        install_deny_policy(&mut fixture, target, site.mode, &calls);
        let before = format!("{:?}", fixture.state.record);

        let bytes = run_record_request(
            &mut fixture,
            CLIENT,
            2,
            site.minor,
            &context_site_body(site),
        );

        assert_policy_error(&bytes, 2, site.minor);
        assert_eq!(
            format!("{:?}", fixture.state.record),
            before,
            "{} changed RECORD state after denial",
            site.label
        );
        assert!(
            fixture.backend.calls().is_empty(),
            "{} reached backend",
            site.label
        );
        let calls = calls.lock().unwrap();
        let resources = resource_calls(&calls);
        assert_eq!(resources.len(), 1, "{} resource checks", site.label);
        assert_recorded_resource(
            resources[0],
            CLIENT,
            target,
            site.mode,
            site.minor,
            (!site.creates).then_some(CLIENT),
            (!site.creates).then_some(CLIENT),
        );
    }
}

#[test]
fn record_context_asks_match_the_site_table() {
    // Mutation: change any site's mode or omit its extension minor opcode; the row assertion must fail.
    for site in context_sites() {
        let mut fixture = record_access_fixture();
        if !site.creates {
            create_context(&mut fixture, CLIENT, CONTEXT, &[], &[]);
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        fixture
            .state
            .install_access_policy(Arc::new(RecordingExtensionPolicy::new(
                Decision::Allow,
                Arc::clone(&calls),
            )));

        let bytes = run_record_request(
            &mut fixture,
            CLIENT,
            2,
            site.minor,
            &context_site_body(site),
        );

        assert_ne!(
            bytes.first(),
            Some(&0),
            "{} unexpectedly failed",
            site.label
        );
        let calls = calls.lock().unwrap();
        let resources = resource_calls(&calls);
        assert_eq!(resources.len(), 1, "{} resource checks", site.label);
        let target = resource_target(
            site.context,
            ResourceKind::RecordContext,
            site.creates.then_some(Creation {
                parent: None,
                owner: CLIENT,
            }),
        );
        assert_recorded_resource(
            resources[0],
            CLIENT,
            target,
            site.mode,
            site.minor,
            (!site.creates).then_some(CLIENT),
            (!site.creates).then_some(CLIENT),
        );
    }
}

#[test]
fn record_resource_spec_extension_resource_is_asked() {
    // Mutation: use the core-only resolver; this SyncCounter GET_ATTR assertion must fail.
    let mut fixture = record_access_fixture();
    add_client(&mut fixture, CLIENT_TWO, CLIENT_TWO_BASE);
    set_client_range(&mut fixture, CLIENT, CLIENT_BASE);
    let counter = ResourceId(CLIENT_TWO_BASE | 0x8001);
    fixture.state.sync_counters.insert(
        counter.0,
        crate::server::SyncCounter {
            owner: CLIENT_TWO,
            value: 7,
        },
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    fixture
        .state
        .install_access_policy(Arc::new(RecordingExtensionPolicy::new(
            Decision::Allow,
            Arc::clone(&calls),
        )));

    let bytes = run_record_request(
        &mut fixture,
        CLIENT,
        1,
        x11rec::CREATE_CONTEXT,
        &register_body(ResourceId(CLIENT_BASE | 0x8001), &[counter.0], &[]),
    );

    assert!(bytes.is_empty(), "CreateContext failed: {bytes:02x?}");
    let calls = calls.lock().unwrap();
    let resources = resource_calls(&calls);
    assert_eq!(resources.len(), 2, "specifier and context creation checks");
    assert_recorded_resource(
        resources[0],
        CLIENT,
        resource_target(counter, ResourceKind::SyncCounter, None),
        AccessMode::GET_ATTR,
        x11rec::CREATE_CONTEXT,
        Some(CLIENT_TWO),
        Some(CLIENT_TWO),
    );
    assert_recorded_resource(
        resources[1],
        CLIENT,
        resource_target(
            ResourceId(CLIENT_BASE | 0x8001),
            ResourceKind::RecordContext,
            Some(Creation {
                parent: None,
                owner: CLIENT,
            }),
        ),
        AccessMode::CREATE,
        x11rec::CREATE_CONTEXT,
        None,
        None,
    );
}

#[test]
fn record_resource_specifier_asks_match_the_site_table() {
    // Mutation: omit any per-specifier check; its request row must lose the GET_ATTR record.
    let sites = [
        ("CreateContext", x11rec::CREATE_CONTEXT),
        ("RegisterClients", x11rec::REGISTER_CLIENTS),
        ("UnregisterClients", x11rec::UNREGISTER_CLIENTS),
    ];
    for (label, minor) in sites {
        let mut fixture = record_access_fixture();
        add_client(&mut fixture, CLIENT_TWO, CLIENT_TWO_BASE);
        set_client_range(&mut fixture, CLIENT, CLIENT_BASE);
        let context = ResourceId(CLIENT_BASE | 0x8001);
        if minor != x11rec::CREATE_CONTEXT {
            create_context(&mut fixture, CLIENT, context, &[CLIENT_BASE], &[]);
        }
        let counter = ResourceId(CLIENT_TWO_BASE | 0x8001);
        fixture.state.sync_counters.insert(
            counter.0,
            crate::server::SyncCounter {
                owner: CLIENT_TWO,
                value: 7,
            },
        );
        let calls = Arc::new(Mutex::new(Vec::new()));
        fixture
            .state
            .install_access_policy(Arc::new(RecordingExtensionPolicy::new(
                Decision::Allow,
                Arc::clone(&calls),
            )));
        let body = if minor == x11rec::UNREGISTER_CLIENTS {
            unregister_body(context, &[counter.0])
        } else {
            register_body(context, &[counter.0], &[])
        };

        let bytes = run_record_request(&mut fixture, CLIENT, 2, minor, &body);

        assert_ne!(bytes.first(), Some(&0), "{label} failed: {bytes:02x?}");
        let calls = calls.lock().unwrap();
        let resources = resource_calls(&calls);
        if minor == x11rec::CREATE_CONTEXT {
            assert_eq!(resources.len(), 2, "{label} checks");
            assert_recorded_resource(
                resources[0],
                CLIENT,
                resource_target(counter, ResourceKind::SyncCounter, None),
                AccessMode::GET_ATTR,
                minor,
                Some(CLIENT_TWO),
                Some(CLIENT_TWO),
            );
            assert_recorded_resource(
                resources[1],
                CLIENT,
                resource_target(
                    context,
                    ResourceKind::RecordContext,
                    Some(Creation {
                        parent: None,
                        owner: CLIENT,
                    }),
                ),
                AccessMode::CREATE,
                minor,
                None,
                None,
            );
        } else {
            assert_eq!(resources.len(), 2, "{label} checks");
            assert_recorded_resource(
                resources[0],
                CLIENT,
                resource_target(context, ResourceKind::RecordContext, None),
                AccessMode::USE,
                minor,
                Some(CLIENT),
                Some(CLIENT),
            );
            assert_recorded_resource(
                resources[1],
                CLIENT,
                resource_target(counter, ResourceKind::SyncCounter, None),
                AccessMode::GET_ATTR,
                minor,
                Some(CLIENT_TWO),
                Some(CLIENT_TWO),
            );
        }
    }
}

#[test]
fn record_resource_specifier_denials_match_the_site_table() {
    // Mutation: ignore a specifier denial; UnregisterClients must preserve its registered client and range.
    for (label, minor) in [
        ("CreateContext", x11rec::CREATE_CONTEXT),
        ("RegisterClients", x11rec::REGISTER_CLIENTS),
        ("UnregisterClients", x11rec::UNREGISTER_CLIENTS),
    ] {
        let mut fixture = record_access_fixture();
        add_client(&mut fixture, CLIENT_TWO, CLIENT_TWO_BASE);
        set_client_range(&mut fixture, CLIENT, CLIENT_BASE);
        let context = ResourceId(CLIENT_BASE | 0x8001);
        if minor != x11rec::CREATE_CONTEXT {
            create_context(&mut fixture, CLIENT, context, &[CLIENT_BASE], &[]);
        }
        let counter = ResourceId(CLIENT_TWO_BASE | 0x8001);
        fixture.state.sync_counters.insert(
            counter.0,
            crate::server::SyncCounter {
                owner: CLIENT_TWO,
                value: 7,
            },
        );
        if minor == x11rec::UNREGISTER_CLIENTS {
            let range = x11rec::Range {
                core_requests: (1, 2),
                ..Default::default()
            };
            let setup = run_record_request(
                &mut fixture,
                CLIENT,
                2,
                x11rec::REGISTER_CLIENTS,
                &register_body(context, &[counter.0], &[range]),
            );
            assert!(setup.is_empty(), "Unregister setup failed: {setup:02x?}");
        }
        let before = format!("{:?}", fixture.state.record);
        let report_before =
            (minor != x11rec::CREATE_CONTEXT).then(|| get_context_report(&mut fixture, context));
        let calls = Arc::new(Mutex::new(Vec::new()));
        install_deny_policy(
            &mut fixture,
            resource_target(counter, ResourceKind::SyncCounter, None),
            AccessMode::GET_ATTR,
            &calls,
        );
        let body = if minor == x11rec::UNREGISTER_CLIENTS {
            unregister_body(context, &[counter.0])
        } else {
            register_body(context, &[counter.0], &[])
        };
        let sequence = if minor == x11rec::UNREGISTER_CLIENTS {
            3
        } else {
            2
        };

        let bytes = run_record_request(&mut fixture, CLIENT, sequence, minor, &body);

        assert_policy_error(&bytes, sequence, minor);
        assert_eq!(
            format!("{:?}", fixture.state.record),
            before,
            "{label} changed context state"
        );
        if let Some(report_before) = report_before {
            assert_eq!(
                get_context_report(&mut fixture, context),
                report_before,
                "{label} lists changed"
            );
        } else {
            assert!(
                !fixture.state.record.contains(context.0),
                "{label} inserted a context"
            );
        }
        assert!(
            fixture.backend.calls().is_empty(),
            "{label} reached backend"
        );
    }
}

#[test]
fn record_client_base_spec_is_not_asked() {
    // Mutation: check a client-base spec as a resource; its SyncCounter alias must expose the extra ask.
    let mut fixture = record_access_fixture();
    add_client(&mut fixture, CLIENT_TWO, CLIENT_TWO_BASE);
    set_client_range(&mut fixture, CLIENT, CLIENT_BASE);
    fixture.state.sync_counters.insert(
        CLIENT_TWO_BASE,
        crate::server::SyncCounter {
            owner: CLIENT_TWO,
            value: 7,
        },
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    fixture
        .state
        .install_access_policy(Arc::new(RecordingExtensionPolicy::new(
            Decision::Allow,
            Arc::clone(&calls),
        )));

    let bytes = run_record_request(
        &mut fixture,
        CLIENT,
        1,
        x11rec::CREATE_CONTEXT,
        &register_body(ResourceId(CLIENT_BASE | 0x8001), &[CLIENT_TWO_BASE], &[]),
    );

    assert!(bytes.is_empty(), "CreateContext failed: {bytes:02x?}");
    let calls = calls.lock().unwrap();
    let resources = resource_calls(&calls);
    assert_eq!(resources.len(), 1, "only the new context is checked");
    assert_recorded_resource(
        resources[0],
        CLIENT,
        resource_target(
            ResourceId(CLIENT_BASE | 0x8001),
            ResourceKind::RecordContext,
            Some(Creation {
                parent: None,
                owner: CLIENT,
            }),
        ),
        AccessMode::CREATE,
        x11rec::CREATE_CONTEXT,
        None,
        None,
    );
}

fn get_context_report(fixture: &mut RecordAccessFixture, context: ResourceId) -> Vec<u8> {
    run_record_request(
        fixture,
        CLIENT,
        9,
        x11rec::GET_CONTEXT,
        &context_request_body(context),
    )
}

const CREATE: u8 = x11rec::CREATE_CONTEXT;
const REGISTER: u8 = x11rec::REGISTER_CLIENTS;
const UNREGISTER: u8 = x11rec::UNREGISTER_CLIENTS;
type AccessCalls = Arc<Mutex<Vec<RecordedExtensionCheck>>>;

fn reg(
    f: &mut RecordAccessFixture,
    (seq, minor, context, specs): (u16, u8, ResourceId, &[u32]),
) -> Vec<u8> {
    run_record_request(f, CLIENT, seq, minor, &register_body(context, specs, &[]))
}

fn denied_reg(
    f: &mut RecordAccessFixture,
    calls: &AccessCalls,
    row: (u16, u8, ResourceId, &[u32], &[ClientId]),
) {
    let (seq, minor, context, specs, targets) = row;
    calls.lock().unwrap().clear();
    assert_policy_error(&reg(f, (seq, minor, context, specs)), seq, minor);
    assert_client_calls(calls, targets, minor);
}

fn bad_reg(
    f: &mut RecordAccessFixture,
    calls: &AccessCalls,
    (seq, context, spec, code): (u16, ResourceId, u32, u8),
) {
    assert_eq!(reg(f, (seq, REGISTER, context, &[spec]))[1], code);
    assert_client_calls(calls, &[], REGISTER);
}

fn unreg(f: &mut RecordAccessFixture, (seq, context, specs): (u16, ResourceId, &[u32])) -> Vec<u8> {
    run_record_request(f, CLIENT, seq, UNREGISTER, &unregister_body(context, specs))
}

fn context_op(
    f: &mut RecordAccessFixture,
    (client, seq, context): (ClientId, u16, ResourceId),
) -> Vec<u8> {
    run_record_request(
        f,
        client,
        seq,
        x11rec::ENABLE_CONTEXT,
        &context_request_body(context),
    )
}

fn resource_pos(trace: &[RecordedExtensionCheck], id: ResourceId, mode: AccessMode) -> usize {
    trace
        .iter()
        .position(|c| c.target.is_some_and(|t| t.id == id && c.mode == Some(mode)))
        .unwrap()
}

fn install_client_policy(f: &mut RecordAccessFixture, calls: &AccessCalls, denied: &[ClientId]) {
    f.state.host_access.policies.clear();
    calls.lock().unwrap().clear();
    let denied = denied.to_vec();
    f.state
        .install_access_policy(Arc::new(RecordingExtensionPolicy::custom(
            Arc::clone(calls),
            "",
            move |_, c| {
                (c.hook == ExtensionHook::Client
                    && (denied.contains(&c.client) || c.owner.is_some_and(|t| denied.contains(&t))))
                .then_some(DENY_ERROR)
                .map_or(Decision::Allow, Decision::Deny)
            },
        )));
}

fn assert_client_calls(calls: &AccessCalls, targets: &[ClientId], minor: u8) {
    let recorded = calls.lock().unwrap();
    let actual = recorded
        .iter()
        .filter(|c| c.hook == ExtensionHook::Client)
        .collect::<Vec<_>>();
    assert!(
        actual.len() == targets.len()
            && actual.iter().zip(targets).all(|(c, target)| {
                c.client == CLIENT
                    && c.owner == Some(*target)
                    && c.mode == Some(AccessMode::READ)
                    && c.request
                        == Some(RequestOpcodes {
                            major: crate::nested::RECORD_MAJOR_OPCODE,
                            minor,
                        })
            }),
        "RECORD Client hook trace: {actual:?}"
    );
}

fn assert_context_clients(
    f: &mut RecordAccessFixture,
    context: ResourceId,
    enabled: bool,
    clients: &[u32],
) {
    let empty: &[x11rec::Range] = &[];
    let infos: Vec<(u32, &[x11rec::Range])> =
        clients.iter().map(|&client| (client, empty)).collect();
    assert_eq!(
        get_context_report(f, context),
        x11rec::encode_get_context_reply(
            ClientByteOrder::LittleEndian,
            SequenceNumber(9),
            enabled,
            0,
            &infos,
        )
    );
}

fn reset_policy(f: &mut RecordAccessFixture, calls: &AccessCalls) {
    f.state.host_access.policies.clear();
    calls.lock().unwrap().clear();
}

fn prepare_future_context(f: &mut RecordAccessFixture) {
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    add_client(f, CLIENT_TWO, CLIENT_TWO_BASE);
    add_client(f, CLIENT_THREE, CLIENT_THREE_BASE);
    create_context(f, CLIENT, CONTEXT, &[], &[]);
    let range = x11rec::Range {
        client_started: 1,
        ..Default::default()
    };
    let body = register_body(CONTEXT, &[x11rec::FUTURE_CLIENTS], &[range]);
    run_record_request(f, CLIENT_TWO, 2, x11rec::REGISTER_CLIENTS, &body);
    drop(context_op(f, (CLIENT_THREE, 3, CONTEXT)));
}

fn prepare_all_clients_context(f: &mut RecordAccessFixture) {
    add_client(f, CLIENT_TWO, CLIENT_TWO_BASE);
    add_client(f, CLIENT_THREE, CLIENT_THREE_BASE);
    create_context(f, CLIENT, CONTEXT, &[], &[]);
    let all = register_body(CONTEXT, &[x11rec::ALL_CLIENTS], &[]);
    for (client, seq) in [(CLIENT_TWO, 2), (CLIENT, 3)] {
        run_record_request(f, client, seq, x11rec::REGISTER_CLIENTS, &all);
    }
}

fn report_has(f: &mut RecordAccessFixture, context: ResourceId, client: u32) -> bool {
    get_context_report(f, context)
        .windows(4)
        .any(|bytes| bytes == client.to_le_bytes())
}

fn admit_client(
    f: &mut RecordAccessFixture,
    id: ClientId,
    base: u32,
    registered: Option<bool>,
) -> Vec<u8> {
    add_client(f, id, base);
    crate::core_loop::record::client_started(&mut f.state, id, &[0x5a; 4]);
    if let Some(registered) = registered {
        assert_eq!(report_has(f, CONTEXT, base), registered);
    }
    let peer = &mut f
        .peers
        .iter_mut()
        .find(|entry| entry.0 == CLIENT_THREE)
        .expect("recorder peer")
        .1;
    read_all_available(peer)
}

fn assert_admission_calls(calls: &AccessCalls, expected: &[(ClientId, ClientId)]) {
    let actual = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.hook == ExtensionHook::Client)
        .map(|c| (c.client, c.owner, c.mode, c.request))
        .collect::<Vec<_>>();
    let expected = expected
        .iter()
        .map(|(actor, target)| (*actor, Some(*target), Some(AccessMode::READ), None))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected, "admission trace differs");
}

#[test]
fn record_future_clients_uses_registrar_for_admission() {
    // Mutations: ask the context owner, pass request opcodes, check after push, or emit ClientStarted on denial.
    use super::access_notify_support::split_frames;

    let mut allowed = record_access_fixture();
    prepare_future_context(&mut allowed);
    let calls = Arc::new(Mutex::new(Vec::new()));
    install_client_policy(&mut allowed, &calls, &[]);
    let stream = admit_client(&mut allowed, ClientId(4), 0x0400_0000, Some(true));
    assert_admission_calls(&calls, &[(CLIENT_TWO, ClientId(4))]);
    let frames = split_frames(&stream, ClientByteOrder::LittleEndian);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0][1], x11rec::CLIENT_STARTED);
    assert_eq!(
        u32::from_le_bytes(frames[0][12..16].try_into().unwrap()),
        0x0400_0000
    );
    let mut denied = record_access_fixture();
    prepare_future_context(&mut denied);
    install_client_policy(&mut denied, &calls, &[CLIENT_TWO]);
    let denied_stream = admit_client(&mut denied, ClientId(4), 0x0400_0000, Some(false));
    assert_admission_calls(&calls, &[(CLIENT_TWO, ClientId(4))]);
    assert!(denied.state.clients.contains_key(&ClientId(4).0));
    assert!(denied_stream.is_empty());
}

#[test]
fn record_future_clients_skips_absent_or_gone_registrar_only_with_policy() {
    // Mutations: use is_none_or for registrar lookup, drop !registrar.gone, apply liveness without a policy, or use the live owner.
    use crate::core_loop::process_disconnect::process_disconnect;

    let mut live = record_access_fixture();
    prepare_future_context(&mut live);
    let live_stream = admit_client(&mut live, ClientId(4), 0x0400_0000, Some(true));

    let mut gone = record_access_fixture();
    prepare_future_context(&mut gone);
    process_disconnect(&mut gone.state, &mut gone.backend, CLIENT_TWO);
    assert_eq!(
        admit_client(&mut gone, ClientId(4), 0x0400_0000, Some(true)),
        live_stream
    );

    let calls = Arc::new(Mutex::new(Vec::new()));
    for disconnected in [true, false] {
        let mut f = record_access_fixture();
        prepare_future_context(&mut f);
        if disconnected {
            process_disconnect(&mut f.state, &mut f.backend, CLIENT_TWO);
        } else {
            f.state.clients.get_mut(&CLIENT_TWO.0).unwrap().gone = true;
        }
        install_client_policy(&mut f, &calls, &[]);
        let _ = admit_client(&mut f, ClientId(4), 0x0400_0000, Some(false));
        assert_admission_calls(&calls, &[]);
    }
}

#[test]
fn record_future_clients_keeps_latest_all_clients_registrar_per_context() {
    // Mutations: omit client 4 in the AllClients report, skip its hook, retain the first registrar, or apply the second context's denial to both.
    let mut solo = record_access_fixture();
    prepare_all_clients_context(&mut solo);
    let calls = Arc::new(Mutex::new(Vec::new()));
    install_client_policy(&mut solo, &calls, &[]);
    let _ = admit_client(&mut solo, ClientId(4), 0x0400_0000, None);
    assert_admission_calls(&calls, &[(CLIENT, ClientId(4))]);
    assert_context_clients(&mut solo, CONTEXT, false, ALL_CONTEXT_FOUR);

    let mut f = record_access_fixture();
    prepare_all_clients_context(&mut f);

    create_context(&mut f, CLIENT, NEW_CONTEXT, &[], &[]);
    let future = register_body(NEW_CONTEXT, &[x11rec::FUTURE_CLIENTS], &[]);
    run_record_request(&mut f, CLIENT_TWO, 4, x11rec::REGISTER_CLIENTS, &future);
    install_client_policy(&mut f, &calls, &[CLIENT_TWO]);
    let _ = admit_client(&mut f, ClientId(4), 0x0400_0000, None);
    assert_admission_calls(&calls, &[(CLIENT, ClientId(4)), (CLIENT_TWO, ClientId(4))]);
    assert_context_clients(&mut f, CONTEXT, false, ALL_CONTEXT_FOUR);
    assert_context_clients(&mut f, NEW_CONTEXT, false, &[x11rec::FUTURE_CLIENTS]);
}

#[test]
fn register_denied_spec_keeps_lists() {
    // Mutation: ignore the denied spec check; GetContext must report the newly registered client.
    let mut fixture = record_access_fixture();
    add_client(&mut fixture, CLIENT_TWO, CLIENT_TWO_BASE);
    set_client_range(&mut fixture, CLIENT, CLIENT_BASE);
    let range = x11rec::Range {
        core_requests: (1, 2),
        ..Default::default()
    };
    let context = ResourceId(CLIENT_BASE | 0x8001);
    create_context(&mut fixture, CLIENT, context, &[CLIENT_BASE], &[range]);
    let before = get_context_report(&mut fixture, context);
    let counter = ResourceId(CLIENT_TWO_BASE | 0x8001);
    fixture.state.sync_counters.insert(
        counter.0,
        crate::server::SyncCounter {
            owner: CLIENT_TWO,
            value: 7,
        },
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    install_deny_policy(
        &mut fixture,
        resource_target(counter, ResourceKind::SyncCounter, None),
        AccessMode::GET_ATTR,
        &calls,
    );

    let bytes = run_record_request(
        &mut fixture,
        CLIENT,
        2,
        x11rec::REGISTER_CLIENTS,
        &register_body(context, &[counter.0], &[]),
    );

    assert_policy_error(&bytes, 2, x11rec::REGISTER_CLIENTS);
    let register_calls = calls.lock().unwrap().clone();
    assert_eq!(get_context_report(&mut fixture, context), before);
    assert!(
        fixture.backend.calls().is_empty(),
        "denied RegisterClients reached backend"
    );
    let resources = resource_calls(&register_calls);
    assert_eq!(resources.len(), 2, "context and denied spec checks");
    assert_recorded_resource(
        resources[0],
        CLIENT,
        resource_target(context, ResourceKind::RecordContext, None),
        AccessMode::USE,
        x11rec::REGISTER_CLIENTS,
        Some(CLIENT),
        Some(CLIENT),
    );
    assert_recorded_resource(
        resources[1],
        CLIENT,
        resource_target(counter, ResourceKind::SyncCounter, None),
        AccessMode::GET_ATTR,
        x11rec::REGISTER_CLIENTS,
        Some(CLIENT_TWO),
        Some(CLIENT_TWO),
    );
    assert_client_calls(&calls, &[], x11rec::REGISTER_CLIENTS);
}

#[test]
fn record_denied_first_spec_before_second_spec_error() {
    // Mutation: defer all specifier checks until after the loop; the recorder BadMatch would win.
    let mut fixture = record_access_fixture();
    add_client(&mut fixture, CLIENT_TWO, CLIENT_TWO_BASE);
    add_client(&mut fixture, CLIENT_THREE, CLIENT_THREE_BASE);
    set_client_range(&mut fixture, CLIENT, CLIENT_BASE);
    let context = ResourceId(CLIENT_BASE | 0x8001);
    create_context(&mut fixture, CLIENT, context, &[], &[]);
    let enable_bytes = run_record_request(
        &mut fixture,
        CLIENT_TWO,
        2,
        x11rec::ENABLE_CONTEXT,
        &context_request_body(context),
    );
    assert_eq!(enable_bytes.len(), 32, "EnableContext start marker");
    let counter = ResourceId(CLIENT_THREE_BASE | 0x8001);
    fixture.state.sync_counters.insert(
        counter.0,
        crate::server::SyncCounter {
            owner: CLIENT_THREE,
            value: 7,
        },
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    install_deny_policy(
        &mut fixture,
        resource_target(counter, ResourceKind::SyncCounter, None),
        AccessMode::GET_ATTR,
        &calls,
    );
    let before = format!("{:?}", fixture.state.record);
    let recorder_resource = CLIENT_TWO_BASE | 0x8002;

    let bytes = run_record_request(
        &mut fixture,
        CLIENT,
        3,
        x11rec::REGISTER_CLIENTS,
        &register_body(context, &[counter.0, recorder_resource], &[]),
    );

    assert_policy_error(&bytes, 3, x11rec::REGISTER_CLIENTS);
    assert_eq!(
        format!("{:?}", fixture.state.record),
        before,
        "denied RegisterClients changed context state"
    );
    let calls = calls.lock().unwrap();
    let resources = resource_calls(&calls);
    assert_eq!(resources.len(), 2, "context and denied first spec checks");
    assert_recorded_resource(
        resources[0],
        CLIENT,
        resource_target(context, ResourceKind::RecordContext, None),
        AccessMode::USE,
        x11rec::REGISTER_CLIENTS,
        Some(CLIENT),
        Some(CLIENT),
    );
    assert_recorded_resource(
        resources[1],
        CLIENT,
        resource_target(counter, ResourceKind::SyncCounter, None),
        AccessMode::GET_ATTR,
        x11rec::REGISTER_CLIENTS,
        Some(CLIENT_THREE),
        Some(CLIENT_THREE),
    );
}

#[test]
fn create_context_denied_creates_nothing() {
    // Mutation: move CREATE after insertion; the same-server retry must then fail with BadIDChoice.
    let mut fixture = record_access_fixture();
    let context = ResourceId(CLIENT_BASE | 0x8001);
    set_client_range(&mut fixture, CLIENT, CLIENT_BASE);
    let target = resource_target(
        context,
        ResourceKind::RecordContext,
        Some(Creation {
            parent: None,
            owner: CLIENT,
        }),
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    install_deny_policy(&mut fixture, target, AccessMode::CREATE, &calls);

    let bytes = run_record_request(
        &mut fixture,
        CLIENT,
        1,
        x11rec::CREATE_CONTEXT,
        &register_body(context, &[], &[]),
    );

    assert_policy_error(&bytes, 1, x11rec::CREATE_CONTEXT);
    assert!(
        !fixture.state.record.contains(context.0),
        "denied context was inserted"
    );
    assert!(
        fixture.backend.calls().is_empty(),
        "denied CreateContext reached backend"
    );

    // Remove the denial and retry on the same server; the denied XID must remain reusable.
    fixture.state.host_access.policies.clear();
    let retry = run_record_request(
        &mut fixture,
        CLIENT,
        2,
        x11rec::CREATE_CONTEXT,
        &register_body(context, &[], &[]),
    );
    assert!(
        retry.is_empty(),
        "free context id could not be reused: {retry:02x?}"
    );
    assert!(fixture.state.record.contains(context.0));
}

#[test]
fn enable_context_denied_before_bad_match() {
    // Mutation: check USE after the already-enabled BadMatch; the request must then return BadMatch.
    let mut fixture = record_access_fixture();
    create_context(&mut fixture, CLIENT, CONTEXT, &[], &[]);
    let enabled = run_record_request(
        &mut fixture,
        CLIENT,
        2,
        x11rec::ENABLE_CONTEXT,
        &context_request_body(CONTEXT),
    );
    assert_eq!(enabled.len(), 32, "EnableContext start marker");
    let target = resource_target(CONTEXT, ResourceKind::RecordContext, None);
    let calls = Arc::new(Mutex::new(Vec::new()));
    install_deny_policy(&mut fixture, target, AccessMode::USE, &calls);
    let before = format!("{:?}", fixture.state.record);

    let bytes = run_record_request(
        &mut fixture,
        CLIENT,
        3,
        x11rec::ENABLE_CONTEXT,
        &context_request_body(CONTEXT),
    );

    assert_policy_error(&bytes, 3, x11rec::ENABLE_CONTEXT);
    assert_eq!(format!("{:?}", fixture.state.record), before);
    assert!(crate::core_loop::record::client_is_recording(
        &fixture.state,
        CLIENT
    ));
    let calls = calls.lock().unwrap();
    let resources = resource_calls(&calls);
    assert_eq!(
        resources.len(),
        1,
        "EnableContext must check before BadMatch"
    );
    assert_recorded_resource(
        resources[0],
        CLIENT,
        target,
        AccessMode::USE,
        x11rec::ENABLE_CONTEXT,
        Some(CLIENT),
        Some(CLIENT),
    );
}

#[test]
fn record_explicit_xid_and_bad_specifiers_use_client_access() {
    // Mutations: wrong actor/mode, write-before-denial on occupied XID, ignored denial, bad order, or pre-error check.
    let mut f = record_access_fixture();
    add_client(&mut f, CLIENT_TWO, CLIENT_TWO_BASE);
    set_client_range(&mut f, CLIENT, CLIENT_BASE);
    let range = x11rec::Range {
        core_requests: (1, 2), // Mutation: clear this existing range on client denial.
        ..Default::default()
    };
    let context = ResourceId(CLIENT_TWO_BASE | 0x8003);
    let denied = ResourceId(CLIENT_BASE | 0x8002);
    create_context(&mut f, CLIENT_TWO, context, &[CLIENT_BASE], &[range]);
    let before = get_context_report(&mut f, context);
    let calls = Arc::new(Mutex::new(Vec::new()));
    install_client_policy(&mut f, &calls, &[CLIENT_TWO]);
    denied_reg(
        &mut f,
        &calls,
        (1, CREATE, denied, &[CLIENT_TWO_BASE], &[CLIENT_TWO]),
    );
    assert!(!f.state.record.contains(denied.0));
    denied_reg(
        &mut f,
        &calls,
        (2, REGISTER, context, &[CLIENT_TWO_BASE], &[CLIENT_TWO]),
    );
    assert_eq!(get_context_report(&mut f, context), before);
    let xid = ResourceId(CLIENT_TWO_BASE | 0x8001);
    f.state.sync_counters.insert(
        xid.0,
        crate::server::SyncCounter {
            owner: CLIENT_TWO,
            value: 7,
        },
    );
    install_client_policy(&mut f, &calls, &[CLIENT_TWO]);
    denied_reg(
        &mut f,
        &calls,
        (3, REGISTER, context, &[xid.0], &[CLIENT_TWO]),
    );
    assert_eq!(get_context_report(&mut f, context), before);
    install_client_policy(&mut f, &calls, &[]);
    assert!(reg(&mut f, (4, REGISTER, context, &[xid.0])).is_empty());
    let trace = calls.lock().unwrap();
    assert!(
        resource_pos(&trace, context, AccessMode::USE)
            < resource_pos(&trace, xid, AccessMode::GET_ATTR)
            && resource_pos(&trace, xid, AccessMode::GET_ATTR)
                < trace
                    .iter()
                    .position(|c| c.hook == ExtensionHook::Client)
                    .unwrap()
    );
    drop(trace);
    assert_client_calls(&calls, &[CLIENT_TWO], REGISTER);
    install_client_policy(&mut f, &calls, &[CLIENT_TWO]);
    bad_reg(
        &mut f,
        &calls,
        (5, context, CLIENT_TWO_BASE | 0x8004, x11::error::BAD_VALUE),
    );
    assert_eq!(context_op(&mut f, (CLIENT_TWO, 6, context)).len(), 32);
    bad_reg(
        &mut f,
        &calls,
        (7, context, CLIENT_TWO_BASE, x11::error::BAD_MATCH),
    );
}

#[test]
fn record_expansion_and_unregister_filtering() {
    // Mutations: filter only All, map order, abort on denial, omit FutureClients, check-then-skip CurrentClients, context-owner actor, check recorder, or gate UnregisterClients.
    let mut f = record_access_fixture();
    add_client(&mut f, CLIENT_TWO, CLIENT_TWO_BASE);
    add_client(&mut f, CLIENT_THREE, CLIENT_THREE_BASE);
    let map = f.state.clients.keys().copied().collect::<Vec<_>>();
    for (i, id) in map.iter().enumerate() {
        set_client_range(&mut f, ClientId(*id), (3 - i as u32) * 0x0100_0000);
    }
    let order = map.iter().rev().copied().map(ClientId).collect::<Vec<_>>();
    let context = ResourceId(f.state.clients[&CLIENT.0].resource_id_base | 0x8002);
    let current_context = ResourceId(f.state.clients[&CLIENT_TWO.0].resource_id_base | 0x8003);
    create_context(&mut f, CLIENT_TWO, current_context, &[], &[]);
    let calls = Arc::new(Mutex::new(Vec::new()));
    install_client_policy(&mut f, &calls, &[CLIENT_TWO]);
    assert!(reg(&mut f, (1, CREATE, context, &[x11rec::ALL_CLIENTS])).is_empty());
    assert_client_calls(&calls, &order, CREATE);
    let bases = order
        .iter()
        .filter(|id| **id != CLIENT_TWO)
        .map(|id| f.state.clients[&id.0].resource_id_base)
        .chain([x11rec::FUTURE_CLIENTS])
        .collect::<Vec<_>>();
    assert_context_clients(&mut f, context, false, &bases);
    assert_eq!(
        context_op(&mut f, (CLIENT_THREE, 2, current_context)).len(),
        32
    );
    install_client_policy(&mut f, &calls, &[CLIENT_TWO]);
    assert!(
        reg(
            &mut f,
            (3, REGISTER, current_context, &[x11rec::CURRENT_CLIENTS])
        )
        .is_empty()
    );
    let current = order
        .iter()
        .copied()
        .filter(|id| *id != CLIENT_THREE)
        .collect::<Vec<_>>();
    assert_client_calls(&calls, &current, REGISTER);
    let client_base = f.state.clients[&CLIENT.0].resource_id_base;
    assert_context_clients(&mut f, current_context, true, &[client_base]);
    reset_policy(&mut f, &calls);
    let c2 = f.state.clients[&CLIENT_TWO.0].resource_id_base;
    let c3 = f.state.clients[&CLIENT_THREE.0].resource_id_base;
    let removal = ResourceId(f.state.clients[&CLIENT.0].resource_id_base | 0x8004);
    create_context(&mut f, CLIENT, removal, &[c2, c3], &[]);
    install_client_policy(&mut f, &calls, &[CLIENT, CLIENT_TWO, CLIENT_THREE]);
    assert!(unreg(&mut f, (4, removal, &[c2])).is_empty());
    assert_context_clients(&mut f, removal, false, &[c3]);
    assert!(unreg(&mut f, (5, removal, &[x11rec::CURRENT_CLIENTS])).is_empty());
    assert_context_clients(&mut f, removal, false, &[]);
    assert_client_calls(&calls, &[], UNREGISTER);
}

#[test]
fn record_device_copies_checked_per_recorder() {
    use super::access_notify_support::{receive_trace, split_frames};
    use crate::core_loop::{
        process_disconnect::process_disconnect,
        record::{RecordedDeviceEvent, client_started, record_device_event, take_failed_recorders},
    };

    let context_request = |f: &mut RecordAccessFixture, client, sequence, minor, context| {
        run_record_request(f, client, sequence, minor, &context_request_body(context))
    };
    let drain = |f: &mut RecordAccessFixture, client| {
        read_all_available(
            f.peers
                .iter_mut()
                .find_map(|(id, peer)| (*id == client).then_some(peer))
                .expect("client peer"),
        )
    };

    let mut f = record_access_fixture();
    f.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    set_client_range(&mut f, CLIENT, CLIENT_BASE);
    add_client(&mut f, CLIENT_TWO, CLIENT_TWO_BASE);
    add_client(&mut f, CLIENT_THREE, CLIENT_THREE_BASE);
    let a = ResourceId(CLIENT_BASE | 0x8001);
    let b = ResourceId(CLIENT_BASE | 0x8002);
    let range = x11rec::Range {
        device_events: (2, 6),
        client_started: 1,
        client_died: 1,
        ..Default::default()
    };
    create_context(&mut f, CLIENT, b, &[CLIENT_BASE], &[range]);
    let registration = register_body(b, &[CLIENT_TWO_BASE], &[range]);
    run_record_request(&mut f, CLIENT, 2, x11rec::REGISTER_CLIENTS, &registration);
    let drive = |f: &mut RecordAccessFixture| {
        let mut stream = context_request(f, CLIENT_THREE, 10, x11rec::ENABLE_CONTEXT, b);
        for event_type in [2, 4] {
            record_device_event(
                &mut f.state,
                RecordedDeviceEvent {
                    event_type,
                    detail: 8,
                    repeat: false,
                    time: 7,
                    root_x: 11,
                    root_y: 13,
                    state: 0,
                },
            );
        }
        context_request(f, CLIENT, 3, x11rec::DISABLE_CONTEXT, b);
        stream.extend(drain(f, CLIENT_THREE));
        stream
    };
    let plain = drive(&mut f);
    create_context(&mut f, CLIENT, a, &[x11rec::FUTURE_CLIENTS], &[range]);
    let calls = Arc::new(Mutex::new(Vec::new()));
    f.state
        .install_access_policy(Arc::new(RecordingExtensionPolicy::custom(
            Arc::clone(&calls),
            "",
            |_, c| {
                (c.hook == ExtensionHook::Receive && c.client == CLIENT_TWO)
                    .then_some(DENY_ERROR)
                    .map_or(Decision::Allow, Decision::Deny)
            },
        )));
    let mut denied = context_request(&mut f, CLIENT_TWO, 10, x11rec::ENABLE_CONTEXT, a);
    let allowed = drive(&mut f);
    add_client(&mut f, ClientId(4), 0x0400_0000);
    client_started(&mut f.state, ClientId(4), &[]);
    process_disconnect(&mut f.state, &mut f.backend, ClientId(4));
    context_request(&mut f, CLIENT, 7, x11rec::DISABLE_CONTEXT, a);
    denied.extend(drain(&mut f, CLIENT_TWO));

    // Mutations: ask the owner, use Global/a fixed device, deduplicate RCAPs, gate all contexts, gate lifecycle writes, or mark denial as failed; the trace/stream/failure checks catch them.
    assert!(take_failed_recorders(&mut f.state).is_empty());
    let expected = [(2, 3), (4, 2)]
        .into_iter()
        .flat_map(|(event, device)| {
            [CLIENT_TWO, CLIENT_THREE, CLIENT_THREE].map(|client| {
                expected_receive(
                    client,
                    None,
                    EventSubject::Device(device),
                    EventDescription::core(event),
                )
            })
        })
        .collect::<Vec<_>>();
    assert!(receive_trace("record copies", "policy", &calls.lock().unwrap()) == expected);
    assert_eq!(allowed, plain);
    // Mutation: replace ClientDied with a 32-byte BadWindow error; its category alone is still 3.
    assert_eq!(
        split_frames(&denied, ClientByteOrder::LittleEndian)
            .iter()
            .map(|frame| (frame[0], frame[1]))
            .collect::<Vec<_>>(),
        [
            (1, x11rec::START_OF_DATA),
            (1, x11rec::CLIENT_STARTED),
            (1, x11rec::CLIENT_DIED),
            (1, x11rec::END_OF_DATA)
        ]
    );
}
