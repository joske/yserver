use super::{
    access_notify_support::{NotifyFixture, Streams},
    extensions::{ExtensionHook, RecordedExtensionCheck},
    route_t3_config_request, seed_pointer_for_t3,
};
use crate::{
    access::{AccessMode, Decision, DenyError, RequestOpcodes},
    core_loop::{
        process_request::RequestOutcome,
        run::{PendingBackendRequests, XiConfigLane},
    },
    xinput::{XI2_PROPERTY_EVENT_MASK, XiProperty},
};
use yserver_protocol::x11::{
    self, AtomId, ClientByteOrder, ClientId, RequestHeader, SequenceNumber,
};

const CLIENT: ClientId = ClientId(1);
const XI_MAJOR: u8 = crate::nested::XI2_MAJOR_OPCODE;
const PROPERTY_NAME: &str = "YSERVER_DEVICE_ACCESS_TEST";
const ACCEL_PROPERTY_NAME: &str = "libinput Accel Speed";
const L: AccessMode = AccessMode::LIST_PROP;
const G: AccessMode = AccessMode::GET_PROP;
const S: AccessMode = AccessMode::SET_PROP;
const XI1_PROPERTY_EVENT: u8 =
    crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_PROPERTY_NOTIFY_OFFSET;
const DENIAL: DenyError = DenyError {
    code: x11::error::BAD_VALUE, // Mutation: emitter substitutes BadAccess for the policy code.
    value: 0x00de_ad01,
};

type BodyBuilder = fn(&mut NotifyFixture) -> Vec<u8>;
type FixtureAction = fn(&mut NotifyFixture, u16);

#[derive(Clone, Copy)]
struct DeviceRequest {
    opcodes: RequestOpcodes,
    body: BodyBuilder,
}
type DeviceCall = (ClientId, u16, AccessMode, Option<RequestOpcodes>);
#[derive(Clone, Copy)]
struct DenialScript {
    device_mode: Option<(u16, AccessMode)>,
    error: DenyError,
}
pub(super) struct DeviceRow {
    name: &'static str,
    device: u16,
    setup: FixtureAction,
    requests: Vec<DeviceRequest>,
    denial: DenialScript,
    observe: FixtureAction,
    expected_calls: Vec<DeviceCall>,
    expected_denied_calls: Option<Vec<DeviceCall>>,
    expected_denial: Option<fn(&DeviceRow, [&DeviceRun; 3]) -> DeviceOutput>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DeviceOutput {
    request_streams: Streams,
    observe_streams: Streams,
    effects: String,
}
struct DeviceRun {
    output: DeviceOutput,
    pre_observe_streams: Streams,
    before_effects: String,
    calls: Vec<RecordedExtensionCheck>,
}
fn expected_call(device: u16, mode: AccessMode, opcodes: RequestOpcodes) -> DeviceCall {
    (CLIENT, device, mode, Some(opcodes))
}
fn xi_opcodes(minor: u8) -> RequestOpcodes {
    RequestOpcodes {
        major: XI_MAJOR,
        minor,
    }
}

fn dispatch_request(
    fixture: &mut NotifyFixture,
    sequence: SequenceNumber,
    opcodes: RequestOpcodes,
    body: &[u8],
) -> RequestOutcome {
    fixture
        .request(
            CLIENT,
            sequence,
            RequestHeader {
                opcode: opcodes.major,
                data: opcodes.minor,
                length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
            },
            body,
        )
        .expect("request through production dispatcher")
}
fn property(fixture: &mut NotifyFixture) -> AtomId {
    AtomId(fixture.state.atoms.intern(PROPERTY_NAME, false).0)
}
fn seed_regular_property(fixture: &mut NotifyFixture, device: u16) {
    let property = property(fixture);
    let xi_device = fixture
        .state
        .xi_devices
        .device_mut(device)
        .expect("XI test device");
    xi_device.properties.insert(
        property,
        XiProperty {
            type_atom: crate::xinput::XA_INTEGER,
            format: 8,
            data: vec![0x31],
            read_only: false,
            deletable: true,
        },
    );
    select_property_events(fixture, device);
}
fn select_property_events(fixture: &mut NotifyFixture, device: u16) {
    let client = fixture
        .state
        .clients
        .get_mut(&CLIENT.0)
        .expect("fixture client");
    let root = crate::resources::ROOT_WINDOW;
    client
        .xi2_masks
        .insert((root, device), u64::from(XI2_PROPERTY_EVENT_MASK));
    client
        .xi1_event_classes
        .insert((u32::from(device) << 8) | u32::from(XI1_PROPERTY_EVENT));
}

fn setup_physical_pointer(fixture: &mut NotifyFixture, _device: u16) {
    seed_pointer_for_t3(&mut fixture.state);
    select_property_events(
        fixture,
        crate::core_loop::process_request::tests::TEST_PHYSICAL_POINTER_ID,
    );
}
fn body_xi1_list(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![5, 0, 0, 0]
}
fn body_xi1_get(fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = words(&[property(fixture).0, crate::xinput::XA_INTEGER.0, 0, 16]);
    body.extend_from_slice(&[5, 0, 0, 0]);
    body
}
fn body_xi1_get_delete(fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = body_xi1_get(fixture);
    body[17] = 1;
    body
}
fn body_xi1_change(fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = words(&[property(fixture).0, crate::xinput::XA_INTEGER.0]);
    body.extend_from_slice(&[5, 8, crate::xinput::XI_PROP_MODE_REPLACE, 0]);
    body.extend_from_slice(&words(&[1]));
    body.extend_from_slice(&[0x52, 0, 0, 0]);
    body
}
fn body_xi1_delete(fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = words(&[property(fixture).0]);
    body.extend_from_slice(&[5, 0, 0, 0]);
    body
}
fn body_xi2_list(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![3, 0, 0, 0]
}
fn body_xi2_get_for(device: u16, delete: bool, property: AtomId, type_atom: u32) -> Vec<u8> {
    let mut body = device.to_le_bytes().to_vec();
    body.extend_from_slice(&[u8::from(delete), 0]);
    body.extend(words(&[property.0, type_atom, 0, 16]));
    body
}
fn body_xi2_get_regular(fixture: &mut NotifyFixture, device: u16, delete: bool) -> Vec<u8> {
    body_xi2_get_for(
        device,
        delete,
        property(fixture),
        crate::xinput::XA_INTEGER.0,
    )
}
fn body_xi2_get(fixture: &mut NotifyFixture) -> Vec<u8> {
    body_xi2_get_regular(fixture, 3, false)
}
fn body_xi2_get_delete(fixture: &mut NotifyFixture) -> Vec<u8> {
    body_xi2_get_regular(fixture, 3, true)
}
fn body_xi2_change_for(fixture: &mut NotifyFixture, device: u16) -> Vec<u8> {
    super::xi2_change_property_body(
        device,
        crate::xinput::XI_PROP_MODE_REPLACE,
        8,
        property(fixture).0,
        crate::xinput::XA_INTEGER.0,
        &[0x52],
    )
}
fn body_xi2_change(fixture: &mut NotifyFixture) -> Vec<u8> {
    body_xi2_change_for(fixture, 3)
}
fn body_xi2_delete_for(fixture: &mut NotifyFixture, device: u16) -> Vec<u8> {
    let mut body = device.to_le_bytes().to_vec();
    body.extend_from_slice(&[0, 0]);
    body.extend(words(&[property(fixture).0]));
    body
}
fn body_xi2_delete(fixture: &mut NotifyFixture) -> Vec<u8> {
    body_xi2_delete_for(fixture, 3)
}
fn accel_property(fixture: &NotifyFixture) -> AtomId {
    fixture
        .state
        .atoms
        .id_for(ACCEL_PROPERTY_NAME)
        .expect("seeded accel atom")
}
fn body_xi2_config_change(fixture: &mut NotifyFixture) -> Vec<u8> {
    let property = accel_property(fixture);
    super::xi2_change_property_body(
        crate::core_loop::process_request::tests::TEST_PHYSICAL_POINTER_ID,
        crate::xinput::XI_PROP_MODE_REPLACE,
        32,
        property.0,
        fixture.state.float_atom.0,
        &0.25_f32.to_le_bytes(),
    )
}
fn body_xi2_get_accel(fixture: &mut NotifyFixture, device: u16) -> Vec<u8> {
    let property = accel_property(fixture);
    body_xi2_get_for(device, false, property, fixture.state.float_atom.0)
}
fn observe_property_for(fixture: &mut NotifyFixture, device: u16) {
    let body = body_xi2_get_regular(fixture, device, false);
    fixture.dispatch(CLIENT, 5, XI_MAJOR, 59, &body);
}
fn observe_accel_property(fixture: &mut NotifyFixture, device: u16) {
    // Mutation: silently change libinput Accel Speed before returning denial.
    let body = body_xi2_get_accel(fixture, device);
    fixture.dispatch(CLIENT, 5, XI_MAJOR, 59, &body);
}
fn no_action(_fixture: &mut NotifyFixture, _device: u16) {}
fn peers(fixture: &NotifyFixture) -> Vec<ClientId> {
    let mut clients = fixture
        .peers
        .keys()
        .copied()
        .map(ClientId)
        .collect::<Vec<_>>();
    clients.sort_by_key(|client| client.0);
    clients
}
fn drain_streams(fixture: &mut NotifyFixture, clients: &[ClientId]) -> Streams {
    clients
        .iter()
        .map(|client| (*client, fixture.drain(*client)))
        .collect()
}
fn effects(fixture: &NotifyFixture) -> String {
    format!(
        "{:?}",
        (
            fixture.backend.calls(),
            &fixture.backend.started_device_configs,
            fixture.backend.warped_to
        )
    )
}
fn device_calls(calls: &[RecordedExtensionCheck]) -> Vec<DeviceCall> {
    calls
        .iter()
        .filter(|call| call.hook == ExtensionHook::Device)
        .map(|call| {
            (
                call.client,
                call.device.expect("device"),
                call.mode.expect("mode"),
                call.request,
            )
        })
        .collect()
}
fn assert_device_calls(run: &DeviceRun, row: &DeviceRow, label: &str) {
    assert_eq!(
        device_calls(&run.calls),
        row.expected_calls,
        "{} {label} calls",
        row.name
    );
}
fn run_config_request(
    fixture: &mut NotifyFixture,
    request: crate::core_loop::message::XiConfigRequest,
) {
    let (mut inventory, _) = super::inventory_for_t3_source(&fixture.state);
    let mut pending = PendingBackendRequests::default();
    let mut lane = XiConfigLane::default();
    route_t3_config_request(
        &mut fixture.state,
        &mut fixture.backend,
        &mut inventory,
        &mut pending,
        &mut lane,
        request,
    );
}
fn denied_error_stream(row: &DeviceRow) -> Streams {
    let request = row.requests[0];
    let error = row.denial.error;
    let mut bytes = Vec::with_capacity(32);
    x11::write_error(
        &mut bytes,
        ClientByteOrder::LittleEndian,
        SequenceNumber(11),
        error.code,
        error.value,
        u16::from(if request.opcodes.major < 128 {
            0
        } else {
            request.opcodes.minor
        }),
        request.opcodes.major,
    )
    .unwrap();
    vec![
        (CLIENT, bytes),
        (ClientId(2), Vec::new()),
        (ClientId(3), Vec::new()),
    ]
}
fn run_row(row: &DeviceRow, policy: bool, deny: bool) -> DeviceRun {
    let mut fixture = NotifyFixture::new();
    fixture.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    (row.setup)(&mut fixture, row.device);
    let clients = peers(&fixture);
    let _ = drain_streams(&mut fixture, &clients);

    let (pre_observe_streams, before_effects) = if policy {
        (Vec::new(), String::new())
    } else {
        (row.observe)(&mut fixture, row.device);
        (drain_streams(&mut fixture, &clients), effects(&fixture))
    };

    let calls = if policy {
        let script = row.denial;
        Some(fixture.install_policy(move |_, call| {
            if deny
                && call.hook == ExtensionHook::Device
                && script.device_mode.is_none_or(|(device, mode)| {
                    call.device == Some(device) && call.mode == Some(mode)
                })
            {
                Decision::Deny(script.error)
            } else {
                Decision::Allow
            }
        }))
    } else {
        None
    };

    for (index, request) in row.requests.iter().enumerate() {
        let body = (request.body)(&mut fixture);
        let outcome = dispatch_request(
            &mut fixture,
            SequenceNumber(11 + u16::try_from(index).unwrap()),
            request.opcodes,
            &body,
        );
        if let RequestOutcome::PendingXiConfig(request) = outcome {
            assert!(
                !deny,
                "{}: denied request entered the config lane",
                row.name
            );
            run_config_request(&mut fixture, request);
        }
    }
    let request_streams = drain_streams(&mut fixture, &clients);
    fixture.state.host_access.policies.clear();
    (row.observe)(&mut fixture, row.device);
    let observe_streams = drain_streams(&mut fixture, &clients);
    let output = DeviceOutput {
        request_streams,
        observe_streams,
        effects: effects(&fixture),
    };
    DeviceRun {
        output,
        pre_observe_streams,
        before_effects,
        calls: calls.map_or_else(Vec::new, |calls| calls.lock().unwrap().clone()),
    }
}
/// The shared row runner for plans 1a/1b. Device calls are checked separately
/// from wire output and effects; callbacks receive all runs and raw hook traces.
pub(super) fn device_rows(rows: &[DeviceRow]) {
    for row in rows {
        let plain = run_row(row, false, false);
        let allow = run_row(row, true, false);
        let denied = run_row(row, true, true);

        assert_eq!(allow.output, plain.output, "{}: allow-all parity", row.name);
        assert_device_calls(&allow, row, "allow-all");
        let expected = row
            .expected_denied_calls
            .as_deref()
            .unwrap_or(&row.expected_calls);
        assert_eq!(
            device_calls(&denied.calls),
            expected,
            "{} denied calls",
            row.name
        );

        let expected_denied = if let Some(expectation) = row.expected_denial {
            expectation(row, [&plain, &allow, &denied])
        } else if row.denial.device_mode.is_some() {
            DeviceOutput {
                request_streams: denied_error_stream(row),
                observe_streams: plain.pre_observe_streams.clone(),
                effects: plain.before_effects.clone(),
            }
        } else {
            plain.output.clone()
        };
        assert_eq!(
            denied.output, expected_denied,
            "{}: denied outcome",
            row.name
        );
    }
}

fn row(
    name: &'static str,
    setup: FixtureAction,
    opcodes: RequestOpcodes,
    body: BodyBuilder,
    device: u16,
    mode: AccessMode,
    observe: FixtureAction,
) -> DeviceRow {
    let expected_calls = (device != u16::MAX)
        .then(|| expected_call(device, mode, opcodes))
        .into_iter()
        .collect();
    DeviceRow {
        name,
        device,
        setup,
        requests: vec![DeviceRequest { opcodes, body }],
        denial: DenialScript {
            device_mode: (device != u16::MAX).then_some((device, mode)),
            error: DENIAL,
        },
        observe,
        expected_calls,
        expected_denied_calls: None,
        expected_denial: None,
    }
}
fn drow(
    name: &'static str,
    minor: u8,
    body: BodyBuilder,
    device: u16,
    mode: AccessMode,
) -> DeviceRow {
    row(
        name,
        seed_regular_property,
        xi_opcodes(minor),
        body,
        device,
        mode,
        observe_property_for,
    )
}

#[test]
fn xi_device_property_requests_use_device_policy() {
    // Mutation: omit or substitute the current RequestOpcodes at a device hook.
    let mut unknown = row(
        "XI2 unknown device precedence",
        no_action,
        xi_opcodes(56),
        body_unknown_device,
        u16::MAX,
        AccessMode::LIST_PROP,
        no_action,
    );
    unknown.requests[0].opcodes.major = 5;
    unknown.requests[0].opcodes.minor = 42;
    // Mutation: encode core request data as the error minor opcode.
    assert_eq!(&denied_error_stream(&unknown)[0].1[8..10], &[0, 0]);
    unknown.requests[0].opcodes = xi_opcodes(56);
    let rows = [
        drow("XI1 list", 36, body_xi1_list, 5, L), // Mutation: list uses GET_PROP.
        drow("XI1 get", 39, body_xi1_get, 5, G),   // Mutation: get uses the wrong mode.
        drow("XI1 change", 37, body_xi1_change, 5, S), // Mutation: check after the write.
        drow("XI1 delete", 38, body_xi1_delete, 5, S), // Mutation: delete uses GET_PROP.
        drow("XI2 list", 56, body_xi2_list, 3, L), // Mutation: list uses GET_PROP.
        drow("XI2 get", 59, body_xi2_get, 3, G),   // Mutation: get uses the wrong mode.
        drow("XI2 change", 57, body_xi2_change, 3, S), // Mutation: check after the write.
        drow("XI2 delete", 58, body_xi2_delete, 3, S), // Mutation: delete uses GET_PROP.
        drow("XI1 get delete", 39, body_xi1_get_delete, 5, S), // Mutation: ask GET_PROP | SET_PROP.
        drow("XI2 get delete", 59, body_xi2_get_delete, 3, S), // Mutation: ask GET_PROP | SET_PROP.
        row(
            "XI2 accel property config",
            setup_physical_pointer,
            xi_opcodes(57),
            body_xi2_config_change,
            crate::core_loop::process_request::tests::TEST_PHYSICAL_POINTER_ID,
            AccessMode::SET_PROP,
            observe_accel_property,
        ),
        unknown, // Mutation: check the unknown id before lookup.
    ];
    device_rows(&rows);
}

fn body_unknown_device(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![0xe7, 0x03, 0, 0]
}

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}
