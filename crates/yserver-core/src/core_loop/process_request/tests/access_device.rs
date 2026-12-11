use super::{
    access_notify_support::{NotifyFixture, Streams},
    extensions::{ExtensionHook, RecordedExtensionCheck},
    route_t3_config_request, seed_pointer_for_t3,
};
use crate::{
    access::{AccessMode, Decision, DenyError, RequestOpcodes},
    core_loop::{
        process_request::{RequestOutcome, XI2_FIRST_ERROR},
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
const L: AccessMode = AccessMode::LIST_PROP;
const G: AccessMode = AccessMode::GET_PROP;
const S: AccessMode = AccessMode::SET_PROP;
const XI1_PROPERTY_EVENT: u8 =
    crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_PROPERTY_NOTIFY_OFFSET;
const DENIAL: DenyError = DenyError {
    code: x11::error::BAD_ACCESS,
    value: 0x00de_ad01,
};

type BodyBuilder = fn(&mut NotifyFixture) -> Vec<u8>;
type FixtureAction = fn(&mut NotifyFixture, u16);

#[derive(Clone, Copy)]
struct DeviceRequest {
    client: ClientId,
    sequence: SequenceNumber,
    minor: u8,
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
    expected_error: Option<DenyError>,
    expected_plain_error: Option<(u8, u32)>,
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

fn expected_call(device: u16, mode: AccessMode, minor: u8) -> DeviceCall {
    (
        CLIENT,
        device,
        mode,
        Some(RequestOpcodes {
            major: XI_MAJOR,
            minor,
        }),
    )
}

fn dispatch_request(
    fixture: &mut NotifyFixture,
    client: ClientId,
    sequence: SequenceNumber,
    minor: u8,
    body: &[u8],
) -> RequestOutcome {
    fixture
        .request(
            client,
            sequence,
            RequestHeader {
                opcode: XI_MAJOR,
                data: minor,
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
    client.xi2_masks.insert(
        (crate::resources::ROOT_WINDOW, device),
        u64::from(XI2_PROPERTY_EVENT_MASK),
    );
    client
        .xi1_event_classes
        .insert((u32::from(device) << 8) | u32::from(XI1_PROPERTY_EVENT));
}

fn setup_regular(fixture: &mut NotifyFixture, device: u16) {
    seed_regular_property(fixture, device);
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

fn body_xi2_list(fixture: &mut NotifyFixture) -> Vec<u8> {
    let _ = fixture;
    vec![3, 0, 0, 0]
}

fn body_xi2_get_for(fixture: &mut NotifyFixture, device: u16, delete: bool) -> Vec<u8> {
    let mut body = device.to_le_bytes().to_vec();
    body.extend_from_slice(&[u8::from(delete), 0]);
    body.extend(words(&[
        property(fixture).0,
        crate::xinput::XA_INTEGER.0,
        0,
        16,
    ]));
    body
}

fn body_xi2_get(fixture: &mut NotifyFixture) -> Vec<u8> {
    body_xi2_get_for(fixture, 3, false)
}

fn body_xi2_get_delete(fixture: &mut NotifyFixture) -> Vec<u8> {
    body_xi2_get_for(fixture, 3, true)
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

fn body_xi2_config_change(fixture: &mut NotifyFixture) -> Vec<u8> {
    let property = fixture
        .state
        .atoms
        .id_for("libinput Accel Speed")
        .expect("seeded accel atom");
    super::xi2_change_property_body(
        crate::core_loop::process_request::tests::TEST_PHYSICAL_POINTER_ID,
        crate::xinput::XI_PROP_MODE_REPLACE,
        32,
        property.0,
        fixture.state.float_atom.0,
        &0.25_f32.to_le_bytes(),
    )
}

fn observe_property_for(fixture: &mut NotifyFixture, device: u16) {
    let body = body_xi2_get_for(fixture, device, false);
    fixture.dispatch(CLIENT, 5, XI_MAJOR, 59, &body);
}

fn observe_nothing(_fixture: &mut NotifyFixture, _device: u16) {}
fn no_setup(_fixture: &mut NotifyFixture, _device: u16) {}

fn peers(fixture: &NotifyFixture) -> Vec<ClientId> {
    let mut clients: Vec<_> = fixture.peers.keys().copied().map(ClientId).collect();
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
    route_t3_config_request(
        &mut fixture.state,
        &mut fixture.backend,
        &mut inventory,
        &mut PendingBackendRequests::default(),
        &mut XiConfigLane::default(),
        request,
    );
}

fn denied_error_stream(row: &DeviceRow) -> Streams {
    let request = row.requests[0];
    let error = row.expected_error.expect("denial error");
    let mut bytes = Vec::with_capacity(32);
    x11::write_error(
        &mut bytes,
        ClientByteOrder::LittleEndian,
        request.sequence,
        error.code,
        error.value,
        u16::from(request.minor),
        XI_MAJOR,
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

    (row.observe)(&mut fixture, row.device);
    let pre_observe_streams = drain_streams(&mut fixture, &clients);
    let before_effects = effects(&fixture);

    let calls = if policy {
        let script = row.denial;
        Some(fixture.install_policy(move |_, call| {
            let matches = call.hook == ExtensionHook::Device
                && script.device_mode.is_none_or(|(device, mode)| {
                    call.device == Some(device) && call.mode == Some(mode)
                });
            if deny && matches {
                Decision::Deny(script.error)
            } else {
                Decision::Allow
            }
        }))
    } else {
        None
    };

    for request in &row.requests {
        let body = (request.body)(&mut fixture);
        let outcome = dispatch_request(
            &mut fixture,
            request.client,
            request.sequence,
            request.minor,
            &body,
        );
        match outcome {
            RequestOutcome::PendingXiConfig(request) if !deny => {
                run_config_request(&mut fixture, request);
            }
            RequestOutcome::PendingXiConfig(_) => {
                panic!(
                    "{}: denied device request entered the config lane",
                    row.name
                );
            }
            _ => {}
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
/// from wire output and effects, so hook traces never affect no-policy parity.
pub(super) fn device_rows(rows: &[DeviceRow]) {
    for row in rows {
        assert_eq!(
            row.requests.len(),
            1,
            "{}: one request per decision row",
            row.name
        );
        let plain = run_row(row, false, false);
        let allow = run_row(row, true, false);
        let denied = run_row(row, true, true);

        if let Some((code, value)) = row.expected_plain_error {
            let error = &plain.output.request_streams[0].1;
            assert_eq!(
                (
                    error.len(),
                    error[1],
                    x11::read_u32(ClientByteOrder::LittleEndian, &error[4..8])
                ),
                (32, code, value),
                "{}: no-policy X error",
                row.name
            );
        }

        assert_eq!(allow.output, plain.output, "{}: allow-all parity", row.name);
        assert_device_calls(&allow, row, "allow-all");
        assert_device_calls(&denied, row, "denied");

        let expected_denied = if row.expected_error.is_some() {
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
    minor: u8,
    body: BodyBuilder,
    device: u16,
    mode: AccessMode,
    observe: FixtureAction,
) -> DeviceRow {
    DeviceRow {
        name,
        device,
        setup,
        requests: vec![DeviceRequest {
            client: CLIENT,
            sequence: SequenceNumber(11),
            minor,
            body,
        }],
        denial: DenialScript {
            device_mode: (device != u16::MAX).then_some((device, mode)),
            error: DENIAL,
        },
        observe,
        expected_calls: if device == u16::MAX {
            Vec::new()
        } else {
            vec![expected_call(device, mode, minor)]
        },
        expected_error: (device != u16::MAX).then_some(DENIAL),
        expected_plain_error: None,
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
        setup_regular,
        minor,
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
        no_setup,
        56,
        body_unknown_device,
        u16::MAX,
        AccessMode::LIST_PROP,
        observe_nothing,
    );
    unknown.expected_plain_error = Some((XI2_FIRST_ERROR, 999));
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
            57,
            body_xi2_config_change,
            crate::core_loop::process_request::tests::TEST_PHYSICAL_POINTER_ID,
            AccessMode::SET_PROP,
            observe_property_for,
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
