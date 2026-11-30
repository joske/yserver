use super::{
    extensions::{ExtensionHook, RecordedExtensionCheck, RecordingExtensionPolicy},
    *,
};
use crate::{
    access::{Decision, DenyError, EventDescription, EventSubject, RequestOpcodes},
    backend::recording::RecordingBackend,
};
use std::{
    collections::{BTreeMap, HashMap},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use yserver_protocol::x11::{ClientByteOrder, ClientId};

type Streams = Vec<(ClientId, Vec<u8>)>;

pub(super) const NOTIFY_SENDER: ClientId = ClientId(1);
pub(super) const NOTIFY_RECEIVER_DENIED: ClientId = ClientId(2);
pub(super) const NOTIFY_RECEIVER_ALLOWED: ClientId = ClientId(3);
pub(super) const NOTIFY_WINDOW: ResourceId = ResourceId(0x0051_0001);
pub(super) const PROPERTY_CHANGE_MASK: u32 = 1 << 22;

pub(super) fn literal_event_header(
    event_type: u8,
    detail: u8,
    sequence: u16,
    order: ClientByteOrder,
) -> Vec<u8> {
    let mut event = vec![event_type, detail];
    append_event_u16(&mut event, order, sequence);
    event
}

pub(super) fn append_event_u16(event: &mut Vec<u8>, order: ClientByteOrder, value: u16) {
    match order {
        ClientByteOrder::LittleEndian => event.extend_from_slice(&value.to_le_bytes()),
        ClientByteOrder::BigEndian => event.extend_from_slice(&value.to_be_bytes()),
    }
}

pub(super) fn append_event_u32(event: &mut Vec<u8>, order: ClientByteOrder, value: u32) {
    match order {
        ClientByteOrder::LittleEndian => event.extend_from_slice(&value.to_le_bytes()),
        ClientByteOrder::BigEndian => event.extend_from_slice(&value.to_be_bytes()),
    }
}

pub(super) fn finish_literal_event(mut event: Vec<u8>) -> Vec<u8> {
    assert!(event.len() <= 32, "core event fields fit one frame");
    event.resize(32, 0);
    event
}

pub(super) struct NotifyFixture {
    pub state: ServerState,
    pub backend: RecordingBackend,
    pub peers: HashMap<u32, UnixStream>,
}

impl NotifyFixture {
    pub(super) fn new() -> Self {
        let mut state = ServerState::new();
        let peers = [
            NOTIFY_SENDER,
            NOTIFY_RECEIVER_DENIED,
            NOTIFY_RECEIVER_ALLOWED,
        ]
        .into_iter()
        .map(|client| (client.0, install_client(&mut state, client.0)))
        .collect();
        Self {
            state,
            backend: RecordingBackend::new(),
            peers,
        }
    }

    pub(super) fn request(
        &mut self,
        client: ClientId,
        sequence: SequenceNumber,
        header: RequestHeader,
        body: &[u8],
    ) -> io::Result<RequestOutcome> {
        process_request(
            &mut self.state,
            &mut self.backend,
            client,
            sequence,
            header,
            body,
            None,
        )
    }

    pub(super) fn drain(&mut self, client: ClientId) -> Vec<u8> {
        let peer = self.peers.get_mut(&client.0).expect("fixture client peer");
        read_all_or_buffered(&mut self.state, client.0, peer)
    }

    pub(super) fn install_policy(
        &mut self,
        decide: impl Fn(usize, &RecordedExtensionCheck) -> Decision + Send + Sync + 'static,
    ) -> Arc<Mutex<Vec<RecordedExtensionCheck>>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        self.state
            .install_access_policy(Arc::new(RecordingExtensionPolicy::custom(
                Arc::clone(&calls),
                "",
                decide,
            )));
        calls
    }
}

pub(super) fn property_change_body(window: ResourceId, property: AtomId, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(20 + data.len().div_ceil(4) * 4);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&property.0.to_le_bytes());
    body.extend_from_slice(&31_u32.to_le_bytes()); // STRING
    body.extend_from_slice(&[8, 0, 0, 0]);
    body.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    body.extend_from_slice(data);
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    body
}

pub(super) fn select_property_change(fixture: &mut NotifyFixture) {
    fixture.state.resources.create_window(
        NOTIFY_RECEIVER_DENIED,
        yserver_protocol::x11::CreateWindowRequest {
            depth: 24,
            window: NOTIFY_WINDOW,
            parent: crate::resources::ROOT_WINDOW,
            width: 100,
            height: 100,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
    for client in [NOTIFY_RECEIVER_DENIED, NOTIFY_RECEIVER_ALLOWED] {
        fixture
            .state
            .clients
            .get_mut(&client.0)
            .expect("fixture client")
            .event_masks
            .insert(NOTIFY_WINDOW, PROPERTY_CHANGE_MASK);
    }
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_DENIED.0)
        .expect("denied receiver")
        .byte_order = ClientByteOrder::BigEndian;
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_DENIED.0)
        .expect("denied receiver")
        .last_sequence
        .store(0x1234, std::sync::atomic::Ordering::Relaxed);
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_ALLOWED.0)
        .expect("allowed receiver")
        .byte_order = ClientByteOrder::LittleEndian;
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_ALLOWED.0)
        .expect("allowed receiver")
        .last_sequence
        .store(0x5678, std::sync::atomic::Ordering::Relaxed);
    // Fix PropertyNotify's timestamp at zero for literal wire assertions.
    fixture.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
}

pub(super) fn run_property_change(
    fixture: &mut NotifyFixture,
    sequence: u16,
    property: AtomId,
    data: &[u8],
) -> RequestOutcome {
    fixture
        .request(
            NOTIFY_SENDER,
            SequenceNumber(sequence),
            RequestHeader {
                opcode: 18,
                data: 0,
                length_units: u32::try_from(
                    (4 + property_change_body(NOTIFY_WINDOW, property, data).len()) / 4,
                )
                .unwrap(),
            },
            &property_change_body(NOTIFY_WINDOW, property, data),
        )
        .expect("ChangeProperty through production dispatcher")
}

pub(super) fn literal_property_notify(
    order: ClientByteOrder,
    sequence: u16,
    property: AtomId,
) -> Vec<u8> {
    let mut bytes = vec![28, 0]; // PropertyNotify, detail
    match order {
        ClientByteOrder::LittleEndian => {
            bytes.extend_from_slice(&sequence.to_le_bytes());
            bytes.extend_from_slice(&NOTIFY_WINDOW.0.to_le_bytes());
            bytes.extend_from_slice(&property.0.to_le_bytes());
        }
        ClientByteOrder::BigEndian => {
            bytes.extend_from_slice(&sequence.to_be_bytes());
            bytes.extend_from_slice(&NOTIFY_WINDOW.0.to_be_bytes());
            bytes.extend_from_slice(&property.0.to_be_bytes());
        }
    }
    bytes.extend_from_slice(&[0; 20]); // timestamp, state, and pad
    bytes
}

pub(super) fn request_opcodes(major: u8, minor: u8) -> Option<RequestOpcodes> {
    Some(RequestOpcodes { major, minor })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExpectedReceive {
    pub(super) client: ClientId,
    pub(super) request: Option<RequestOpcodes>,
    pub(super) subject: EventSubject,
    pub(super) events: Vec<EventDescription>,
}

#[derive(Clone, Copy)]
pub(super) enum CallOrder {
    Total,
    PerClient,
    Multiset,
}

pub(super) struct ReceiveCase<'a, C> {
    pub(super) name: &'static str,
    /// Build a fresh fixture with no access policy installed and all setup
    /// output drained from every client before returning it.
    pub(super) build: &'a dyn Fn() -> (NotifyFixture, C),
    pub(super) act: &'a dyn Fn(&mut NotifyFixture, &C, &DeniedReceiveLog),
    pub(super) expect: &'a dyn Fn(&C) -> CaseExpect,
}

pub(super) type DeniedReceiveLog = Mutex<Vec<ExpectedReceive>>;

pub(super) type AfterDeny = Box<dyn Fn(&NotifyFixture, &NotifyFixture)>;

pub(super) struct CaseExpect {
    pub(super) streams: Vec<Stream>,
    pub(super) receives: Vec<ExpectedReceive>,
    pub(super) deny_receives: Option<Vec<ExpectedReceive>>,
    pub(super) order: CallOrder,
    pub(super) denied_calls: Vec<ExpectedReceive>,
    /// Clients explicitly allowed to keep identical streams after a verified
    /// denial. Every denied client absent from this list must lose bytes.
    pub(super) unchanged_after_denial: Vec<ClientId>,
    pub(super) deny_first_only: bool,
    // Keep the policy target independent of request context when that context is under test.
    pub(super) deny_match_ignores_request: bool,
    // Run and assert the deny mode before allow-all when the old test was deny-first.
    pub(super) deny_before_allow: bool,
    // Preserve trace-first assertion priority only for rows whose original test checked it first.
    pub(super) trace_before_deny_streams: bool,
    // Defer no-policy streams for scenarios where an unconditional selection mutant
    // would otherwise fail that mode before the named policy assertion.
    pub(super) no_policy_last: bool,
    pub(super) forbidden_hooks: &'static [ExtensionHook],
    pub(super) after_deny: Option<AfterDeny>,
}

impl CaseExpect {
    pub(super) fn new(
        streams: Vec<Stream>,
        receives: Vec<ExpectedReceive>,
        order: CallOrder,
        denied_calls: Vec<ExpectedReceive>,
    ) -> Self {
        Self {
            streams,
            receives,
            deny_receives: None,
            order,
            denied_calls,
            unchanged_after_denial: Vec::new(),
            deny_first_only: false,
            deny_match_ignores_request: false,
            deny_before_allow: false,
            trace_before_deny_streams: false,
            no_policy_last: false,
            forbidden_hooks: &[ExtensionHook::Send],
            after_deny: None,
        }
    }
}

pub(super) struct Stream {
    pub(super) client: ClientId,
    pub(super) bytes: Vec<u8>,
    pub(super) denied: Option<Vec<u8>>,
}

impl Stream {
    pub(super) fn unchanged(client: ClientId, bytes: Vec<u8>) -> Self {
        Self {
            client,
            bytes,
            denied: None,
        }
    }
}

pub(super) fn receive_trace(
    name: &str,
    mode: &str,
    calls: &[RecordedExtensionCheck],
) -> Vec<ExpectedReceive> {
    calls
        .iter()
        .filter(|call| call.hook == ExtensionHook::Receive)
        .map(|call| ExpectedReceive {
            client: call.client,
            request: call.request,
            subject: call
                .receive
                .unwrap_or_else(|| panic!("{name} [{mode}]: Receive call has no subject")),
            events: call
                .events
                .clone()
                .unwrap_or_else(|| panic!("{name} [{mode}]: Receive call has no event list")),
        })
        .collect()
}

fn receive_traces_equal(
    expected: &[ExpectedReceive],
    actual: &[ExpectedReceive],
    order: &CallOrder,
) -> bool {
    match order {
        CallOrder::Total => expected == actual,
        CallOrder::PerClient => {
            if expected.len() != actual.len() {
                return false;
            }
            let mut clients = Vec::new();
            for check in expected.iter().chain(actual) {
                if !clients.contains(&check.client) {
                    clients.push(check.client);
                }
            }
            clients.into_iter().all(|client| {
                let expected_client = expected
                    .iter()
                    .filter(|check| check.client == client)
                    .collect::<Vec<_>>();
                let actual_client = actual
                    .iter()
                    .filter(|check| check.client == client)
                    .collect::<Vec<_>>();
                expected_client == actual_client
            })
        }
        CallOrder::Multiset => {
            if expected.len() != actual.len() {
                return false;
            }
            let mut remaining = actual.to_vec();
            for check in expected {
                let Some(index) = remaining.iter().position(|candidate| candidate == check) else {
                    return false;
                };
                remaining.remove(index);
            }
            remaining.is_empty()
        }
    }
}

fn assert_receive_traces(
    name: &str,
    mode: &str,
    order: CallOrder,
    expected: &[ExpectedReceive],
    actual: &[ExpectedReceive],
    label: &str,
) {
    assert!(
        receive_traces_equal(expected, actual, &order),
        "{name} [{mode}]: {label} differ; expected {expected:?}, got {actual:?}"
    );
}

pub(super) fn assert_receive_trace(
    name: &str,
    mode: &str,
    order: CallOrder,
    expected: &[ExpectedReceive],
    calls: &[RecordedExtensionCheck],
    label: &str,
) {
    let actual = receive_trace(name, mode, calls);
    assert_receive_traces(name, mode, order, expected, &actual, label);
}

fn expected_receive_matches(expected: &ExpectedReceive, call: &RecordedExtensionCheck) -> bool {
    expected_receive_matches_with_request(expected, call, true)
}

fn expected_receive_matches_with_request(
    expected: &ExpectedReceive,
    call: &RecordedExtensionCheck,
    match_request: bool,
) -> bool {
    call.hook == ExtensionHook::Receive
        && call.client == expected.client
        && (!match_request || call.request == expected.request)
        && call.receive == Some(expected.subject)
        && call.events.as_deref() == Some(expected.events.as_slice())
}

fn assert_case(name: &str, mode: &str, condition: bool, message: &str) {
    assert!(condition, "{name} [{mode}]: {message}");
}

fn collect_streams(
    name: &str,
    mode: &str,
    fixture: &mut NotifyFixture,
    expectations: &[Stream],
) -> Vec<(ClientId, Vec<u8>)> {
    let expected_clients = expectations
        .iter()
        .map(|stream| stream.client)
        .collect::<Vec<_>>();
    assert_case(
        name,
        mode,
        expected_clients.len() == fixture.peers.len()
            && fixture
                .peers
                .keys()
                .all(|id| expected_clients.contains(&ClientId(*id))),
        "every fixture peer must have exactly one Stream row",
    );
    let mut actual_streams = Vec::with_capacity(expectations.len());
    for expected in expectations {
        let actual = fixture.drain(expected.client);
        actual_streams.push((expected.client, actual));
    }
    actual_streams
}

fn assert_streams(
    name: &str,
    mode: &str,
    expectations: &[Stream],
    actual_streams: &[(ClientId, Vec<u8>)],
    denied_mode: bool,
) {
    assert_case(
        name,
        mode,
        expectations.len() == actual_streams.len(),
        "each expected Stream has one captured peer stream",
    );
    for (expected, (client, actual)) in expectations.iter().zip(actual_streams) {
        assert_case(
            name,
            mode,
            expected.client == *client,
            "captured peer order differs from Stream rows",
        );
        let bytes = if denied_mode {
            expected.denied.as_ref().unwrap_or(&expected.bytes)
        } else {
            &expected.bytes
        };
        assert_eq!(
            actual.as_slice(),
            bytes.as_slice(),
            "{name} [{mode}]: unexpected bytes for client {}",
            expected.client.0
        );
    }
}

fn assert_healthy_fixture(name: &str, mode: &str, fixture: &NotifyFixture) {
    assert_case(
        name,
        mode,
        fixture
            .peers
            .keys()
            .all(|id| fixture.state.clients.contains_key(id)),
        "notification delivery must keep every fixture client connected",
    );
    assert_case(
        name,
        mode,
        crate::core_loop::client_io::failed_writers(&fixture.state.clients).is_empty(),
        "notification delivery must not queue a writer for disconnect",
    );
}

pub(super) fn assert_forbidden_hooks(
    name: &str,
    mode: &str,
    calls: &[RecordedExtensionCheck],
    forbidden: &[ExtensionHook],
) {
    assert_case(
        name,
        mode,
        calls.iter().all(|call| !forbidden.contains(&call.hook)),
        "a forbidden extension hook was called",
    );
}

fn assert_allow_case(
    name: &str,
    fixture: &NotifyFixture,
    expectations: &CaseExpect,
    streams: &[(ClientId, Vec<u8>)],
    calls: &[RecordedExtensionCheck],
) {
    assert_healthy_fixture(name, "allow-all", fixture);
    assert_streams(name, "allow-all", &expectations.streams, streams, false);
    assert_receive_trace(
        name,
        "allow-all",
        expectations.order,
        &expectations.receives,
        calls,
        "Receive trace",
    );
    assert_forbidden_hooks(name, "allow-all", calls, expectations.forbidden_hooks);
}

pub(super) fn run_with_context<T>(name: &str, mode: &str, action: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(action)) {
        Ok(result) => result,
        Err(payload) => {
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("action panicked with a non-string payload");
            panic!("{name} [{mode}]: {message}");
        }
    }
}

fn assert_denied_stream_change(
    name: &str,
    unchanged_after_denial: &[ClientId],
    client: ClientId,
    allow_bytes: Option<&[u8]>,
    deny_bytes: Option<&[u8]>,
) {
    let bytes_match = allow_bytes == deny_bytes;
    let expected = unchanged_after_denial.contains(&client);
    assert_case(
        name,
        "deny",
        allow_bytes.is_some() && deny_bytes.is_some() && bytes_match == expected,
        if expected {
            "an explicitly unchanged denied recipient must keep identical bytes"
        } else {
            "denied client's bytes unchanged"
        },
    );
}

fn assert_builder_contract(name: &str, mode: &str, fixture: &mut NotifyFixture) {
    let clients = fixture
        .peers
        .keys()
        .copied()
        .map(ClientId)
        .collect::<Vec<_>>();
    let setup_output_drained = clients
        .into_iter()
        .all(|client| fixture.drain(client).is_empty());
    assert_case(
        name,
        mode,
        !fixture.state.policies_installed() && setup_output_drained,
        "ReceiveCase builder must return a policy-free fixture with setup output drained",
    );
}

pub(super) fn check_receive_case<C>(case: &ReceiveCase<'_, C>) {
    check_receive_case_with_deny(case, None);
}

fn check_receive_case_with_deny<C>(case: &ReceiveCase<'_, C>, test_deny: Option<ExpectedReceive>) {
    let no_denied_calls = Mutex::new(Vec::new());
    let (mut no_policy, no_policy_context) =
        run_with_context(case.name, "no policy builder", || (case.build)());
    assert_builder_contract(case.name, "no policy builder", &mut no_policy);
    let no_policy_expect = run_with_context(case.name, "no policy expectation", || {
        (case.expect)(&no_policy_context)
    });
    let no_policy_last = no_policy_expect.no_policy_last;
    let mut check_no_policy = || {
        run_with_context(case.name, "no policy", || {
            (case.act)(&mut no_policy, &no_policy_context, &no_denied_calls);
        });
        assert_healthy_fixture(case.name, "no policy", &no_policy);
        let no_policy_streams = collect_streams(
            case.name,
            "no policy",
            &mut no_policy,
            &no_policy_expect.streams,
        );
        assert_streams(
            case.name,
            "no policy",
            &no_policy_expect.streams,
            &no_policy_streams,
            false,
        );
    };
    if !no_policy_last {
        check_no_policy();
    }

    let (mut allow_all, allow_context) =
        run_with_context(case.name, "allow-all builder", || (case.build)());
    assert_builder_contract(case.name, "allow-all builder", &mut allow_all);
    let allow_expect = run_with_context(case.name, "allow-all expectation", || {
        (case.expect)(&allow_context)
    });
    let allow_calls = allow_all.install_policy(|_, _| Decision::Allow);
    let mut allow_streams = None;
    if !allow_expect.deny_before_allow {
        run_with_context(case.name, "allow-all", || {
            (case.act)(&mut allow_all, &allow_context, &no_denied_calls);
        });
        allow_streams = Some(collect_streams(
            case.name,
            "allow-all",
            &mut allow_all,
            &allow_expect.streams,
        ));
        let allow_log = allow_calls.lock().unwrap().clone();
        assert_allow_case(
            case.name,
            &allow_all,
            &allow_expect,
            allow_streams
                .as_deref()
                .expect("allow-all streams were collected"),
            &allow_log,
        );
    }

    let (mut denied, deny_context) = run_with_context(case.name, "deny builder", || (case.build)());
    assert_builder_contract(case.name, "deny builder", &mut denied);
    let deny_expect = run_with_context(case.name, "deny expectation", || {
        (case.expect)(&deny_context)
    });
    assert_case(
        case.name,
        "deny",
        !deny_expect.denied_calls.is_empty(),
        "a denial row must name at least one Receive call",
    );
    assert_case(
        case.name,
        "deny",
        deny_expect.unchanged_after_denial.iter().all(|client| {
            deny_expect
                .denied_calls
                .iter()
                .any(|denied_call| denied_call.client == *client)
        }),
        "unchanged-after-denial clients must name a verified denied recipient",
    );
    let denied_actual = Arc::new(Mutex::new(Vec::<ExpectedReceive>::new()));
    let denied_actual_for_policy = Arc::clone(&denied_actual);
    let deny_once = AtomicUsize::new(0);
    let denied_calls = deny_expect.denied_calls.clone();
    let deny_first_only = deny_expect.deny_first_only;
    let deny_match_ignores_request = deny_expect.deny_match_ignores_request;
    let deny_log = denied.install_policy(move |_, call| {
        let matches = if let Some(test_deny) = &test_deny {
            expected_receive_matches(test_deny, call)
        } else {
            denied_calls.iter().any(|expected| {
                expected_receive_matches_with_request(expected, call, !deny_match_ignores_request)
            })
        };
        if !matches || (deny_first_only && deny_once.fetch_add(1, Ordering::Relaxed) != 0) {
            return Decision::Allow;
        }
        denied_actual_for_policy
            .lock()
            .unwrap()
            .push(ExpectedReceive {
                client: call.client,
                request: call.request,
                subject: call.receive.expect("matched Receive call has subject"),
                events: call
                    .events
                    .clone()
                    .expect("matched Receive call has events"),
            });
        Decision::Deny(DenyError {
            code: yserver_protocol::x11::error::BAD_ACCESS,
            value: 0,
        })
    });
    run_with_context(case.name, "deny", || {
        (case.act)(&mut denied, &deny_context, denied_actual.as_ref());
    });
    assert_healthy_fixture(case.name, "deny", &denied);
    let deny_log = deny_log.lock().unwrap().clone();
    let actual_denied = denied_actual.lock().unwrap().clone();
    let check_receive_trace = || {
        assert_receive_trace(
            case.name,
            "deny",
            deny_expect.order,
            deny_expect
                .deny_receives
                .as_deref()
                .unwrap_or(&deny_expect.receives),
            &deny_log,
            "Receive trace",
        );
        assert_forbidden_hooks(case.name, "deny", &deny_log, deny_expect.forbidden_hooks);
    };
    let check_denied_calls = || {
        assert_case(
            case.name,
            "deny",
            !actual_denied.is_empty(),
            "deny policy matched no Receive call",
        );
        assert_receive_traces(
            case.name,
            "deny",
            deny_expect.order,
            &deny_expect.denied_calls,
            &actual_denied,
            "denied Receive calls",
        );
    };
    let check_deny_trace = || {
        check_receive_trace();
        check_denied_calls();
    };
    if deny_expect.trace_before_deny_streams {
        check_deny_trace();
    }
    let deny_streams = collect_streams(case.name, "deny", &mut denied, &deny_expect.streams);
    assert_streams(case.name, "deny", &deny_expect.streams, &deny_streams, true);
    if !deny_expect.trace_before_deny_streams {
        check_deny_trace();
    }

    if allow_streams.is_none() {
        run_with_context(case.name, "allow-all", || {
            (case.act)(&mut allow_all, &allow_context, &no_denied_calls);
        });
        allow_streams = Some(collect_streams(
            case.name,
            "allow-all",
            &mut allow_all,
            &allow_expect.streams,
        ));
        let allow_log = allow_calls.lock().unwrap().clone();
        assert_allow_case(
            case.name,
            &allow_all,
            &allow_expect,
            allow_streams
                .as_deref()
                .expect("allow-all streams were collected"),
            &allow_log,
        );
    }
    let allow_streams = allow_streams.expect("allow-all streams were collected");
    for denied_call in &deny_expect.denied_calls {
        let allow_bytes = allow_streams
            .iter()
            .find(|(client, _)| *client == denied_call.client)
            .map(|(_, bytes)| bytes.as_slice());
        let deny_bytes = deny_streams
            .iter()
            .find(|(client, _)| *client == denied_call.client)
            .map(|(_, bytes)| bytes.as_slice());
        assert_denied_stream_change(
            case.name,
            &deny_expect.unchanged_after_denial,
            denied_call.client,
            allow_bytes,
            deny_bytes,
        );
    }
    if let Some(after_deny) = deny_expect.after_deny {
        run_with_context(case.name, "deny", || after_deny(&allow_all, &denied));
    }
    if no_policy_last {
        check_no_policy();
    }
}

// ---- shared Receive row runner -------------------------------------------

pub(super) const DENY: Decision = Decision::Deny(DenyError {
    code: yserver_protocol::x11::error::BAD_ACCESS,
    value: 0,
});

/// How a row compares the recorded Receive trace with its `expect`.
#[derive(Clone, Copy)]
pub(super) enum Order {
    /// Whole trace, in call order: production sorts the calls, or the row derives the order.
    Total,
    /// Calls grouped by client: order is checked within one client, not across clients.
    PerClient,
}

/// One site, driven through its production entry under three policy modes
/// (no policy, allow-all, deny every Receive for `NOTIFY_RECEIVER_DENIED`).
/// `(description, byte offset, bytes)` pins of a row's fields.
pub(super) type FieldPins = Vec<(EventDescription, usize, Vec<u8>)>;

pub(super) struct Row {
    pub(super) name: &'static str,
    pub(super) setup: fn(&mut NotifyFixture),
    pub(super) drive: fn(&mut NotifyFixture),
    /// Receive calls the site makes; evaluated after the drive, so it may read fixture ids.
    pub(super) expect: fn(&NotifyFixture) -> Vec<ExpectedReceive>,
    pub(super) order: Order,
    /// Description of a frame this row checks, or `None` for a frame it does not check.
    pub(super) describe: fn(&NotifyFixture, ClientByteOrder, &[u8]) -> Option<EventDescription>,
    /// `(description, byte offset, bytes)`: fields the site chooses, pinned on each checked
    /// frame of that description, in the recipient's byte order.
    pub(super) fields: fn(&NotifyFixture, ClientByteOrder) -> FieldPins,
    /// End state a Receive denial must leave as allow-all left it.
    pub(super) effects: fn(&NotifyFixture) -> String,
}

/// Splits one client's stream into frames: 32 bytes each, except GenericEvent
/// (type 35), whose length in the client's byte order gives `32 + 4 * length`.
pub(super) fn split_frames(bytes: &[u8], order: ClientByteOrder) -> Vec<&[u8]> {
    let mut frames = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let size = if (rest[0] & 0x7f) == 35 {
            let length: [u8; 4] = rest[4..8].try_into().unwrap();
            let length = match order {
                ClientByteOrder::LittleEndian => u32::from_le_bytes(length),
                ClientByteOrder::BigEndian => u32::from_be_bytes(length),
            };
            32 + 4 * usize::try_from(length).unwrap()
        } else {
            32
        };
        assert!(size <= rest.len(), "truncated event frame");
        let (frame, tail) = rest.split_at(size);
        frames.push(frame);
        rest = tail;
    }
    frames
}

fn by_client(calls: &[ExpectedReceive]) -> BTreeMap<u32, Vec<ExpectedReceive>> {
    let mut grouped: BTreeMap<u32, Vec<ExpectedReceive>> = BTreeMap::new();
    for call in calls {
        grouped.entry(call.client.0).or_default().push(call.clone());
    }
    grouped
}

fn assert_row_trace(
    row: &Row,
    expected: &[ExpectedReceive],
    actual: &[ExpectedReceive],
    mode: &str,
) {
    match row.order {
        Order::Total => assert_eq!(actual, expected, "{} [{mode}]: Receive calls", row.name),
        Order::PerClient => assert_eq!(
            by_client(actual),
            by_client(expected),
            "{} [{mode}]: Receive calls per client",
            row.name
        ),
    }
}

/// Builds the row fresh, runs its drive under `decide` (None = no policy), and
/// returns the fixture, every client's bytes, the Receive trace and the effects.
fn run_row(
    row: &Row,
    decide: Option<fn(&RecordedExtensionCheck) -> Decision>,
) -> (NotifyFixture, Streams, Vec<ExpectedReceive>, String) {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + Duration::from_secs(30);
    (row.setup)(&mut f);
    let mut clients: Vec<ClientId> = f.peers.keys().copied().map(ClientId).collect();
    clients.sort_by_key(|c| c.0);
    for client in &clients {
        f.drain(*client);
    }
    let calls = decide.map(|decide| f.install_policy(move |_, call| decide(call)));
    (row.drive)(&mut f);
    assert!(
        crate::core_loop::client_io::failed_writers(&f.state.clients).is_empty(),
        "{}: delivery queued a disconnect",
        row.name
    );
    let streams = clients.iter().map(|c| (*c, f.drain(*c))).collect();
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace(row.name, "policy", &calls.lock().unwrap())
    });
    let effects = (row.effects)(&f);
    (f, streams, trace, effects)
}

/// Runs a row under the three modes and checks the Receive trace, the frames,
/// the pinned fields, the sequence and the denial's effect on every stream.
pub(super) fn check_row(row: &Row) {
    let name = row.name;
    let (_, plain, _, plain_effects) = run_row(row, None);
    let (allow, streams, trace, allow_effects) = run_row(row, Some(|_| Decision::Allow));
    assert_row_trace(row, &(row.expect)(&allow), &trace, "allow-all");
    assert_eq!(streams, plain, "{name}: allow-all changed the bytes");
    assert_eq!(
        allow_effects, plain_effects,
        "{name}: allow-all changed state"
    );
    assert!(
        trace
            .iter()
            .any(|call| call.client == NOTIFY_RECEIVER_DENIED),
        "{name}: denies nothing"
    );

    let mut matched = Vec::new();
    for (client, bytes) in &streams {
        let state = &allow.state.clients[&client.0];
        let order = state.byte_order;
        let sequence = state.last_sequence.load(Ordering::Relaxed);
        let sequence = match order {
            ClientByteOrder::LittleEndian => sequence.to_le_bytes(),
            ClientByteOrder::BigEndian => sequence.to_be_bytes(),
        };
        let frames = split_frames(bytes, order);
        let delivered: Vec<Vec<EventDescription>> = frames
            .iter()
            .filter_map(|frame| (row.describe)(&allow, order, frame))
            .map(|description| vec![description])
            .collect();
        let checked: Vec<Vec<EventDescription>> = trace
            .iter()
            .filter(|call| call.client == *client)
            .map(|call| call.events.clone())
            .collect();
        assert_eq!(
            delivered, checked,
            "{name}: client {client:?} frames vs checks"
        );
        for frame in &frames {
            if (row.describe)(&allow, order, frame).is_some() {
                assert_eq!(
                    &frame[2..4],
                    sequence.as_slice(),
                    "{name}: client {client:?} sequence"
                );
            }
        }

        let fields = (row.fields)(&allow, order);
        matched.resize(fields.len().max(matched.len()), 0_usize);
        for (index, (description, offset, want)) in fields.iter().enumerate() {
            for frame in &frames {
                if (row.describe)(&allow, order, frame).as_ref() == Some(description) {
                    matched[index] += 1;
                    assert_eq!(
                        &frame[*offset..*offset + want.len()],
                        want.as_slice(),
                        "{name}: client {client:?} {description:?} @{offset}"
                    );
                }
            }
        }
    }
    assert!(
        matched.iter().all(|count| *count > 0),
        "{name}: a pinned field matched no delivered frame"
    );

    let deny = |call: &RecordedExtensionCheck| {
        if call.hook == ExtensionHook::Receive && call.client == NOTIFY_RECEIVER_DENIED {
            DENY
        } else {
            Decision::Allow
        }
    };
    let (denied_fixture, denied, denied_trace, denied_effects) = run_row(row, Some(deny));
    assert_row_trace(row, &(row.expect)(&denied_fixture), &denied_trace, "denial");
    assert_eq!(
        denied_effects, allow_effects,
        "{name}: denial changed state"
    );
    for ((client, allowed), (_, got)) in streams.iter().zip(&denied) {
        let want = if *client == NOTIFY_RECEIVER_DENIED {
            let order = allow.state.clients[&client.0].byte_order;
            split_frames(allowed, order)
                .into_iter()
                .filter(|frame| (row.describe)(&allow, order, frame).is_none())
                .flatten()
                .copied()
                .collect()
        } else {
            allowed.clone()
        };
        assert_eq!(*got, want, "{name}: client {client:?} bytes under denial");
    }
}

#[cfg(test)]
mod split_frame_tests {
    use super::*;

    #[test]
    fn split_frames_honours_generic_event_length() {
        for order in [ClientByteOrder::LittleEndian, ClientByteOrder::BigEndian] {
            let core = vec![0_u8; 32];
            let mut generic = vec![0_u8; 40];
            generic[0] = 35;
            let length = match order {
                ClientByteOrder::LittleEndian => 2_u32.to_le_bytes(),
                ClientByteOrder::BigEndian => 2_u32.to_be_bytes(),
            };
            generic[4..8].copy_from_slice(&length);
            let stream = [core, generic].concat();
            let lengths: Vec<usize> = split_frames(&stream, order)
                .iter()
                .map(|frame| frame.len())
                .collect();
            assert_eq!(lengths, [32, 40], "{order:?}");
        }
    }
}

#[cfg(test)]
mod receive_case_tests {
    use super::*;

    fn equal_byte_hierarchy_case(allow_unchanged_after_denial: bool) {
        let root = ExpectedReceive {
            client: NOTIFY_RECEIVER_DENIED,
            request: request_opcodes(137, 57),
            subject: crate::access::EventSubject::Window(crate::resources::ROOT_WINDOW),
            events: vec![crate::access::EventDescription::extension(35, 137, 11)],
        };
        let build = || {
            let (mut fixture, device_id) = super::super::access_xi_notify::hotplug_fixture();
            super::super::access_xi_notify::select_hierarchy_on_root_and_child(
                &mut fixture,
                NOTIFY_RECEIVER_DENIED,
            );
            (fixture, device_id)
        };
        let act = |fixture: &mut NotifyFixture,
                   device_id: &u16,
                   denied_calls: &Mutex<Vec<ExpectedReceive>>| {
            super::super::access_xi_notify::disable_device(fixture, *device_id);
            if denied_calls.lock().unwrap().contains(&root) {
                // This test-side literal restores the root copy dropped by the real
                // Receive denial, making the runner capture equal client streams.
                let frame = super::super::access_xi_notify::literal_hierarchy_disabled(4);
                let client = fixture
                    .state
                    .clients
                    .get_mut(&NOTIFY_RECEIVER_DENIED.0)
                    .expect("denied hierarchy recipient");
                assert_eq!(
                    crate::core_loop::client_io::write_or_buffer(client, &frame)
                        .expect("append the dropped literal hierarchy frame"),
                    crate::core_loop::client_io::WriteOutcome::Done,
                    "test-side hierarchy frame is written to the denied client's stream"
                );
            }
        };
        let expect = |_: &u16| {
            let child = ExpectedReceive {
                subject: crate::access::EventSubject::Window(
                    super::super::access_xi_notify::CHILD_WINDOW,
                ),
                ..root.clone()
            };
            let frame = super::super::access_xi_notify::literal_hierarchy_disabled(4);
            let equal_wire_stream = [frame.clone(), frame].concat();
            let mut expectations = CaseExpect::new(
                vec![
                    Stream::unchanged(NOTIFY_SENDER, Vec::new()),
                    Stream {
                        client: NOTIFY_RECEIVER_DENIED,
                        bytes: equal_wire_stream,
                        denied: None,
                    },
                    Stream::unchanged(NOTIFY_RECEIVER_ALLOWED, Vec::new()),
                ],
                vec![root.clone(), child],
                CallOrder::Multiset,
                vec![root.clone()],
            );
            if allow_unchanged_after_denial {
                expectations
                    .unchanged_after_denial
                    .push(NOTIFY_RECEIVER_DENIED);
            }
            expectations
        };
        let case = ReceiveCase {
            name: "equal-byte hierarchy runner self-test",
            build: &build,
            act: &act,
            expect: &expect,
        };

        check_receive_case(&case);
    }

    #[test]
    #[should_panic(expected = "denied client's bytes unchanged")]
    fn receive_case_rejects_equal_captured_denial_bytes_by_default() {
        // Mutation: disable the runner's guard against unchanged denied-client bytes.
        equal_byte_hierarchy_case(false);
    }

    #[test]
    fn receive_case_allows_equal_captured_denial_bytes_for_opted_out_client() {
        // Mutation: ignore the row's unchanged_after_denial client opt-out.
        equal_byte_hierarchy_case(true);
    }

    #[test]
    #[should_panic(expected = "deny policy matched no Receive call")]
    fn receive_case_rejects_a_deny_that_matches_nothing() {
        // mutation: allow a denial row to pass without matching any Receive call.
        let build = || {
            let (mut fixture, device_id) = super::super::access_xi_notify::hotplug_fixture();
            super::super::access_xi_notify::select_hierarchy_on_root_and_child(
                &mut fixture,
                NOTIFY_RECEIVER_DENIED,
            );
            (fixture, device_id)
        };
        let act = |fixture: &mut NotifyFixture,
                   device_id: &u16,
                   _: &std::sync::Mutex<Vec<ExpectedReceive>>| {
            super::super::access_xi_notify::disable_device(fixture, *device_id);
        };
        let expect = |_: &u16| {
            let event = crate::access::EventDescription::extension(35, 137, 11);
            let receives = vec![
                ExpectedReceive {
                    client: NOTIFY_RECEIVER_DENIED,
                    request: request_opcodes(137, 57),
                    subject: crate::access::EventSubject::Window(crate::resources::ROOT_WINDOW),
                    events: vec![event],
                },
                ExpectedReceive {
                    client: NOTIFY_RECEIVER_DENIED,
                    request: request_opcodes(137, 57),
                    subject: crate::access::EventSubject::Window(
                        super::super::access_xi_notify::CHILD_WINDOW,
                    ),
                    events: vec![event],
                },
            ];
            CaseExpect::new(
                vec![
                    Stream::unchanged(NOTIFY_SENDER, Vec::new()),
                    Stream {
                        client: NOTIFY_RECEIVER_DENIED,
                        bytes: [
                            super::super::access_xi_notify::literal_hierarchy_disabled(4),
                            super::super::access_xi_notify::literal_hierarchy_disabled(4),
                        ]
                        .concat(),
                        denied: None,
                    },
                    Stream::unchanged(NOTIFY_RECEIVER_ALLOWED, Vec::new()),
                ],
                receives,
                CallOrder::Multiset,
                vec![ExpectedReceive {
                    client: NOTIFY_RECEIVER_DENIED,
                    request: request_opcodes(137, 57),
                    subject: crate::access::EventSubject::Global,
                    events: vec![event],
                }],
            )
        };
        let case = ReceiveCase {
            name: "unmatched denial self-test",
            build: &build,
            act: &act,
            expect: &expect,
        };

        check_receive_case(&case);
    }

    #[test]
    #[should_panic(expected = "denied Receive calls")]
    fn receive_case_distinguishes_equal_root_and_child_copies() {
        // mutation: stop checking which Receive calls the runner denied.
        let root = ExpectedReceive {
            client: NOTIFY_RECEIVER_DENIED,
            request: request_opcodes(137, 57),
            subject: crate::access::EventSubject::Window(crate::resources::ROOT_WINDOW),
            events: vec![crate::access::EventDescription::extension(35, 137, 11)],
        };
        let child = ExpectedReceive {
            subject: crate::access::EventSubject::Window(
                super::super::access_xi_notify::CHILD_WINDOW,
            ),
            ..root.clone()
        };
        let build = || {
            let (mut fixture, device_id) = super::super::access_xi_notify::hotplug_fixture();
            super::super::access_xi_notify::select_hierarchy_on_root_and_child(
                &mut fixture,
                NOTIFY_RECEIVER_DENIED,
            );
            (fixture, device_id)
        };
        let act = |fixture: &mut NotifyFixture,
                   device_id: &u16,
                   _: &std::sync::Mutex<Vec<ExpectedReceive>>| {
            super::super::access_xi_notify::disable_device(fixture, *device_id);
        };
        let expect = |_: &u16| {
            CaseExpect::new(
                vec![
                    Stream::unchanged(NOTIFY_SENDER, Vec::new()),
                    Stream {
                        client: NOTIFY_RECEIVER_DENIED,
                        bytes: [
                            super::super::access_xi_notify::literal_hierarchy_disabled(4),
                            super::super::access_xi_notify::literal_hierarchy_disabled(4),
                        ]
                        .concat(),
                        denied: Some(super::super::access_xi_notify::literal_hierarchy_disabled(
                            4,
                        )),
                    },
                    Stream::unchanged(NOTIFY_RECEIVER_ALLOWED, Vec::new()),
                ],
                vec![root.clone(), child.clone()],
                CallOrder::Multiset,
                vec![root.clone()],
            )
        };
        let case = ReceiveCase {
            name: "root-versus-child denied-call self-test",
            build: &build,
            act: &act,
            expect: &expect,
        };

        // The real disable-device path emits equal-byte root and child copies.
        // Force only the child copy to be denied while the row expects the root.
        check_receive_case_with_deny(&case, Some(child.clone()));
    }
}
