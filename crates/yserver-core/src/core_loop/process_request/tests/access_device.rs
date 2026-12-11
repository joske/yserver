use super::{
    access_notify_support::{
        NOTIFY_RECEIVER_ALLOWED, NOTIFY_RECEIVER_DENIED, NotifyFixture, Streams,
    },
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
    data: Option<u8>,
}
type DeviceCall = (ClientId, u16, AccessMode, Option<RequestOpcodes>);
#[derive(Clone, Copy)]
struct DenialScript {
    device_mode: Option<(u16, AccessMode)>,
    error: DenyError,
    errors_by_call: Option<&'static [DenyError]>,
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
    floating_keyboard_syncs: usize,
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
    request: DeviceRequest,
    body: &[u8],
) -> RequestOutcome {
    fixture
        .request(
            CLIENT,
            sequence,
            RequestHeader {
                opcode: request.opcodes.major,
                data: request.data.unwrap_or(request.opcodes.minor),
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
            fixture.backend.change_keyboard_mapping_calls,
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
        Some(fixture.install_policy(move |index, call| {
            if deny
                && call.hook == ExtensionHook::Device
                && script.device_mode.is_none_or(|(device, mode)| {
                    call.device == Some(device) && call.mode == Some(mode)
                })
            {
                Decision::Deny(
                    script
                        .errors_by_call
                        .and_then(|errors| errors.get(index).copied())
                        .unwrap_or(script.error),
                )
            } else {
                Decision::Allow
            }
        }))
    } else {
        None
    };

    let syncs_before_requests = fixture.backend.sync_floating_keyboard_states_calls;
    for (index, request) in row.requests.iter().enumerate() {
        let body = (request.body)(&mut fixture);
        let outcome = dispatch_request(
            &mut fixture,
            SequenceNumber(11 + u16::try_from(index).unwrap()),
            *request,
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
    let syncs_after_requests = fixture.backend.sync_floating_keyboard_states_calls;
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
        floating_keyboard_syncs: syncs_after_requests - syncs_before_requests,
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
        requests: vec![DeviceRequest {
            opcodes,
            body,
            data: None,
        }],
        denial: DenialScript {
            device_mode: (device != u16::MAX).then_some((device, mode)),
            error: DENIAL,
            errors_by_call: None,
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

fn core_opcodes(major: u8) -> RequestOpcodes {
    RequestOpcodes { major, minor: 0 }
}

fn no_body(_fixture: &mut NotifyFixture) -> Vec<u8> {
    Vec::new()
}

fn pointer_mapping_body(_fixture: &mut NotifyFixture) -> Vec<u8> {
    (1..=10).rev().collect()
}

fn keyboard_mapping_body(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![8, 1, 0, 0]
}

fn change_keyboard_mapping_body(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [8, 1, 0, 0, 0x41, 0, 0, 0].to_vec()
}

fn change_keyboard_control_body(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [0x80_u32.to_le_bytes(), 0_u32.to_le_bytes()].concat()
}

fn invalid_keyboard_control_body(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [1_u32.to_le_bytes(), 101_u32.to_le_bytes()].concat()
}

fn change_pointer_control_body(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [
        5_i16.to_le_bytes(),
        3_i16.to_le_bytes(),
        7_i16.to_le_bytes(),
        [1, 1],
    ]
    .concat()
}

fn motion_events_body(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [
        crate::resources::ROOT_WINDOW.0.to_le_bytes().as_slice(),
        0_u32.to_le_bytes().as_slice(),
        u32::MAX.to_le_bytes().as_slice(),
    ]
    .concat()
}

fn setup_keyboard_mapping(fixture: &mut NotifyFixture, _device: u16) {
    fixture.state.keys_down[1] = 1 << 1; // Keycode 9 is held.
    fixture.state.modifier_mapping_override = Some((1, vec![8, 0, 0, 0, 0, 0, 0, 0]));
}

fn setup_xkb_modifier_mapping(fixture: &mut NotifyFixture, _device: u16) {
    fixture.backend =
        crate::backend::recording::RecordingBackend::new().with_modifier_mapping_xkb();
    fixture.backend.xkb_info_result = Some((crate::nested::XKB_MAJOR_OPCODE, 85, 0));
    crate::core_loop::xkb_select::xkb_select_events(&mut fixture.state, CLIENT.0, 0x0100, 0x0002);
    fixture.state.keys_down[1] = 1 << 1;
    fixture.state.modifier_mapping_override = Some((1, vec![8, 0, 0, 0, 0, 0, 0, 0]));
}

fn setup_keyboard_control(fixture: &mut NotifyFixture, _device: u16) {
    fixture.backend.xkb_info_result = Some((crate::nested::XKB_MAJOR_OPCODE, 85, 0));
    crate::core_loop::xkb_select::xkb_select_events(&mut fixture.state, CLIENT.0, 0x0100, 0x0008);
}

fn observe_pointer_mapping(fixture: &mut NotifyFixture, _device: u16) {
    fixture.dispatch(CLIENT, 20, 117, 0, &[]);
}

fn observe_pointer_control(fixture: &mut NotifyFixture, _device: u16) {
    fixture.dispatch(CLIENT, 20, 106, 0, &[]);
}

fn observe_keyboard_control(fixture: &mut NotifyFixture, _device: u16) {
    fixture.dispatch(CLIENT, 20, 103, 0, &[]);
}

fn observe_keyboard_mapping(fixture: &mut NotifyFixture, _device: u16) {
    fixture.dispatch(CLIENT, 20, 101, 0, &[8, 1, 0, 0]);
}

fn observe_modifier_mapping(fixture: &mut NotifyFixture, _device: u16) {
    fixture.dispatch(CLIENT, 20, 119, 0, &[]);
}

fn query_keymap_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    // Mutation: zero QueryKeymap on Allow instead of returning the held-key bitmap.
    // Also catches treating BadValue denial as the BadAccess redaction exception.
    assert_eq!(
        runs[1].output.request_streams[0].1[9], 0x02,
        "Mutation: redact the QueryKeymap bitmap even when access is allowed"
    );
    let mut bytes = Vec::new();
    x11::write_query_keymap_reply(
        &mut bytes,
        ClientByteOrder::LittleEndian,
        SequenceNumber(11),
    )
    .unwrap();
    x11::write_error(
        &mut bytes,
        ClientByteOrder::LittleEndian,
        SequenceNumber(12),
        row.denial.errors_by_call.unwrap()[1].code,
        row.denial.errors_by_call.unwrap()[1].value,
        0,
        row.requests[1].opcodes.major,
    )
    .unwrap();
    DeviceOutput {
        request_streams: vec![
            (CLIENT, bytes),
            (ClientId(2), Vec::new()),
            (ClientId(3), Vec::new()),
        ],
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
    }
}

fn empty_modifier_mapping_denial(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    // Mutation: set keycodes_per_modifier=1 in the shared empty-reply encoder.
    let bytes = vec![
        1, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ];
    DeviceOutput {
        request_streams: vec![
            (CLIENT, bytes),
            (ClientId(2), Vec::new()),
            (ClientId(3), Vec::new()),
        ],
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
    }
}

fn modifier_mapping_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    // Mutation: leak XkbMapNotify on denial without writing the map or calling the backend.
    let allowed = &runs[1].output.request_streams[0].1;
    assert!(
        allowed
            .chunks_exact(32)
            .any(|event| event[0] == 85 && event[1] == x11::XKB_MAP_NOTIFY_TYPE),
        "Mutation: omit XkbMapNotify from an allowed modifier-map write"
    );
    assert!(
        allowed
            .chunks_exact(32)
            .any(|event| event[0] == 34 && event[1] == 0),
        "allowed XKB modifier-map writes emit core MappingNotify"
    );
    DeviceOutput {
        request_streams: denied_error_stream(row),
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
    }
}

fn keyboard_control_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    // Mutation: let the invalid ChangeKeyboardControl request reach backend synchronization.
    assert_eq!(
        (
            runs[0].floating_keyboard_syncs,
            runs[1].floating_keyboard_syncs,
            runs[2].floating_keyboard_syncs,
        ),
        (1, 1, 0),
        "only the allowed valid update synchronizes floating keyboards",
    );
    // Mutation: update repeat state and emit ControlsNotify before honoring denial.
    assert!(
        runs[1].output.request_streams[0]
            .1
            .chunks_exact(32)
            .any(|event| event[0] == 85 && event[1] == x11::XKB_CONTROLS_NOTIFY_TYPE),
        "Mutation: omit ControlsNotify after an allowed repeat-state change"
    );
    let mut bytes = Vec::new();
    for sequence in [11, 12] {
        x11::write_error(
            &mut bytes,
            ClientByteOrder::LittleEndian,
            SequenceNumber(sequence),
            row.denial.error.code,
            row.denial.error.value,
            0,
            row.requests[0].opcodes.major,
        )
        .unwrap();
    }
    DeviceOutput {
        request_streams: vec![
            (CLIENT, bytes),
            (ClientId(2), Vec::new()),
            (ClientId(3), Vec::new()),
        ],
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
    }
}

#[test]
fn empty_big_change_keyboard_control_returns_bad_length_before_device_policy() {
    // Mutation: ask MANAGE before the empty-body BadLength guard on a two-unit BIG-REQUESTS frame.
    let mut fixture = NotifyFixture::new();
    fixture
        .state
        .clients
        .get_mut(&CLIENT.0)
        .expect("fixture client")
        .big_requests_enabled = true;
    let calls = fixture.install_policy(|_, _| Decision::Deny(DENIAL));
    let request_bytes = [102, 0, 0, 0, 2, 0, 0, 0];
    let (header, body) = x11::read_request(
        &mut std::io::Cursor::new(request_bytes),
        ClientByteOrder::LittleEndian,
        true,
    )
    .unwrap()
    .expect("two-unit BIG-REQUESTS frame");
    assert_eq!(header.length_units, 2);
    assert!(body.is_empty());

    fixture
        .request(CLIENT, SequenceNumber(11), header, &body)
        .expect("request through production dispatcher");
    let reply = fixture.drain(CLIENT);

    assert_eq!(reply[1], x11::error::BAD_LENGTH);
    assert!(device_calls(&calls.lock().unwrap()).is_empty());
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

#[test]
fn core_controls_and_mappings_use_device_policy() {
    const KEYMAP_DENIALS: [DenyError; 2] = [
        DenyError {
            code: x11::error::BAD_ACCESS,
            value: 0x00de_ac01,
        },
        DENIAL,
    ];
    let mut query_keymap = row(
        "QueryKeymap redaction",
        setup_keyboard_mapping,
        core_opcodes(44),
        no_body,
        3,
        AccessMode::READ,
        no_action,
    );
    query_keymap.requests.push(query_keymap.requests[0]);
    query_keymap.expected_calls = vec![expected_call(3, AccessMode::READ, core_opcodes(44)); 2];
    query_keymap.denial.error = KEYMAP_DENIALS[0];
    query_keymap.denial.errors_by_call = Some(&KEYMAP_DENIALS);
    query_keymap.expected_denial = Some(query_keymap_denial);

    let mut set_modifier_mapping = row(
        "SetModifierMapping",
        setup_xkb_modifier_mapping,
        core_opcodes(118),
        body_set_modifier_mapping,
        3,
        AccessMode::MANAGE,
        observe_modifier_mapping,
    );
    set_modifier_mapping.requests[0].data = Some(1);
    set_modifier_mapping.expected_denial = Some(modifier_mapping_denial);

    let mut change_keyboard_mapping = row(
        "ChangeKeyboardMapping",
        no_action,
        core_opcodes(100),
        change_keyboard_mapping_body,
        3,
        AccessMode::MANAGE,
        observe_keyboard_mapping,
    );
    change_keyboard_mapping.requests[0].data = Some(1);

    let mut bell = row(
        "Bell",
        no_action,
        core_opcodes(104),
        no_body,
        3,
        AccessMode::BELL,
        no_action,
    );
    bell.requests[0].data = Some(70);

    let mut change_pointer_control = row(
        "ChangePointerControl",
        no_action,
        core_opcodes(105),
        change_pointer_control_body,
        2,
        AccessMode::MANAGE,
        observe_pointer_control,
    );
    change_pointer_control.requests[0].data = Some(0);

    let mut change_keyboard_control = row(
        "ChangeKeyboardControl",
        setup_keyboard_control,
        core_opcodes(102),
        invalid_keyboard_control_body,
        3,
        AccessMode::MANAGE,
        observe_keyboard_control,
    );
    change_keyboard_control.requests[0].data = Some(0);
    change_keyboard_control.requests.push(DeviceRequest {
        opcodes: core_opcodes(102),
        body: change_keyboard_control_body,
        data: Some(0),
    });
    change_keyboard_control.expected_calls =
        vec![expected_call(3, AccessMode::MANAGE, core_opcodes(102)); 2];
    change_keyboard_control.expected_denial = Some(keyboard_control_denial);

    let mut set_pointer_mapping = row(
        "SetPointerMapping",
        no_action,
        core_opcodes(116),
        pointer_mapping_body,
        2,
        AccessMode::MANAGE,
        observe_pointer_mapping,
    );
    set_pointer_mapping.requests[0].data = Some(10);

    let mut get_keyboard_mapping = row(
        "GetKeyboardMapping",
        no_action,
        core_opcodes(101),
        keyboard_mapping_body,
        3,
        AccessMode::GET_ATTR,
        no_action,
    );
    get_keyboard_mapping.requests[0].data = Some(0);

    let mut get_pointer_mapping = row(
        "GetPointerMapping",
        no_action,
        core_opcodes(117),
        no_body,
        2,
        AccessMode::GET_ATTR,
        no_action,
    );
    get_pointer_mapping.requests[0].data = Some(0);

    let mut get_pointer_control = row(
        "GetPointerControl",
        no_action,
        core_opcodes(106),
        no_body,
        2,
        AccessMode::GET_ATTR,
        no_action,
    );
    get_pointer_control.requests[0].data = Some(0);

    let mut get_keyboard_control = row(
        "GetKeyboardControl",
        no_action,
        core_opcodes(103),
        no_body,
        3,
        AccessMode::GET_ATTR,
        no_action,
    );
    get_keyboard_control.requests[0].data = Some(0);

    let mut get_modifier_mapping = row(
        "GetModifierMapping empty denial",
        setup_keyboard_mapping,
        core_opcodes(119),
        no_body,
        3,
        AccessMode::GET_ATTR,
        no_action,
    );
    get_modifier_mapping.expected_denial = Some(empty_modifier_mapping_denial);

    let mut get_motion_events = row(
        "GetMotionEvents",
        no_action,
        core_opcodes(39),
        motion_events_body,
        2,
        AccessMode::READ,
        no_action,
    );
    get_motion_events.requests[0].data = Some(0);

    device_rows(&[
        query_keymap, // Mutation: use GET_ATTR for keymap reads, or always zero every denial.
        get_pointer_mapping, // Mutation: authorize GetPointerMapping with keyboard 3.
        get_pointer_control, // Mutation: authorize pointer control reads with keyboard 3.
        get_keyboard_mapping, // Mutation: authorize the shared keymap read with pointer 2.
        get_keyboard_control, // Mutation: authorize shared keyboard controls with pointer 2.
        get_modifier_mapping, // Mutation: ignore GET_ATTR denial or return the existing map.
        set_pointer_mapping, // Mutation: check MANAGE after emitting MappingNotify.
        change_pointer_control, // Mutation: check MANAGE after changing pointer controls.
        set_modifier_mapping, // Mutation: check MANAGE after the modifier map write.
        change_keyboard_mapping, // Mutation: repeat MANAGE once for each effective slave.
        change_keyboard_control, // Mutation: let the dispatcher reject percent=101 before MANAGE.
        bell,         // Mutation: use MANAGE rather than BELL for Bell.
        get_motion_events, // Mutation: use GET_ATTR rather than READ for motion history.
    ]);
}

fn xi1_device_body(device: u8) -> Vec<u8> {
    vec![device, 0, 0, 0]
}

fn body_motion_events(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [0_u32.to_le_bytes(), u32::MAX.to_le_bytes(), [4, 0, 0, 0]].concat()
}

fn body_xi1_device5(_fixture: &mut NotifyFixture) -> Vec<u8> {
    xi1_device_body(5)
}

fn body_xi1_device6(_fixture: &mut NotifyFixture) -> Vec<u8> {
    xi1_device_body(6)
}

fn body_xi1_device4(_fixture: &mut NotifyFixture) -> Vec<u8> {
    xi1_device_body(4)
}

fn body_xi1_device2(_fixture: &mut NotifyFixture) -> Vec<u8> {
    xi1_device_body(2)
}

fn body_xi1_keymap(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![5, 8, 1, 0]
}

fn body_xi1_change_keymap(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![5, 8, 1, 1, 0x41, 0, 0, 0]
}

fn body_xi1_modifier_mapping(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![5, 0, 0, 0]
}

fn body_xi1_set_modifier_mapping(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![5, 1, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0]
}

fn body_xi1_set_modifier_mapping_master(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![3, 1, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0]
}

fn body_xi1_set_button_mapping(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![4, 3, 0, 0, 3, 2, 1, 0]
}

fn body_xi1_set_button_mapping_keyboard(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![5, 3, 0, 0, 3, 2, 1, 0]
}

fn body_xi1_set_valuators(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [vec![2, 0, 1, 0], 17_i32.to_le_bytes().to_vec()].concat()
}

fn body_xi1_set_device_mode(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![6, 1, 0, 0]
}

fn body_xi1_device_control(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![1, 0, 6, 0]
}

fn body_xi1_change_device_control(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [
        vec![1, 0, 6, 0, 1, 0, 12, 0, 0, 1, 0, 0],
        0_i32.to_le_bytes().to_vec(),
    ]
    .concat()
}

fn body_xi1_change_keyboard_feedback(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = vec![0; 28];
    body[0] = 1;
    body[4] = 5;
    body[14] = 50;
    body
}

fn body_xi1_change_pointer_feedback(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = vec![0; 20];
    body[0] = 1;
    body[4] = 6;
    body[5] = 1;
    body[14..16].copy_from_slice(&5_i16.to_le_bytes());
    body
}

fn body_xi1_device_bell_invalid(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![5, 0, 0, 101]
}

fn setup_device_modifier_mapping(fixture: &mut NotifyFixture, _device: u16) {
    fixture
        .state
        .xi1_modifier_map
        .insert(5, (1, vec![8, 0, 0, 0, 0, 0, 0, 0]));
    select_xi1_mapping_event(fixture, 5);
}

fn select_xi1_mapping_event(fixture: &mut NotifyFixture, device: u16) {
    select_xi1_mapping_event_for(fixture, CLIENT, device);
}

fn select_xi1_mapping_event_for(fixture: &mut NotifyFixture, client: ClientId, device: u16) {
    let event_type = crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_MAPPING_NOTIFY_OFFSET;
    fixture
        .state
        .clients
        .get_mut(&client.0)
        .expect("fixture client")
        .xi1_event_classes
        .insert((u32::from(device) << 8) | u32::from(event_type));
}

fn setup_device_button_mapping(fixture: &mut NotifyFixture, device: u16) {
    select_xi1_mapping_event(fixture, device);
}

fn setup_key_mapping_change(fixture: &mut NotifyFixture, _device: u16) {
    fixture.state.keymap_overrides.insert(8, vec![0x42]);
    for client in [CLIENT, NOTIFY_RECEIVER_DENIED, NOTIFY_RECEIVER_ALLOWED] {
        select_xi1_mapping_event_for(fixture, client, 5);
    }
}

fn setup_device_control(fixture: &mut NotifyFixture, device: u16) {
    setup_physical_pointer(fixture, device);
    fixture.state.xi1_resolution.insert(6, vec![[5, 0, 0]; 4]);
}

fn setup_modifier_mapping_change(fixture: &mut NotifyFixture, device: u16) {
    fixture.state.modifier_mapping_override = Some((1, vec![8, 0, 0, 0, 0, 0, 0, 0]));
    select_xi1_mapping_event(fixture, device);
}

fn setup_modifier_mapping_change_master(fixture: &mut NotifyFixture, _device: u16) {
    setup_modifier_mapping_change(fixture, 3);
}

fn setup_modifier_mapping_change_xkb(fixture: &mut NotifyFixture, device: u16) {
    setup_xkb_modifier_mapping(fixture, device);
    select_xi1_mapping_event(fixture, 5);
}

fn observe_xi1_modifier_mapping(fixture: &mut NotifyFixture, device: u16) {
    let body = [u8::try_from(device).expect("XI1 device id"), 0, 0, 0];
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 26, &body);
}

fn observe_xi1_button_mapping(fixture: &mut NotifyFixture, _device: u16) {
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 28, &xi1_device_body(4));
}

fn observe_xi1_key_mapping(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_keymap(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 24, &body);
}

fn observe_xi1_keyboard_feedback(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_device5(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 22, &body);
}

fn observe_xi1_pointer_feedback(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_device6(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 22, &body);
}

fn observe_xi1_pointer_control(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_device_control(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 34, &body);
}

fn observe_xi1_state_device2(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_device2(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 30, &body);
}

fn observe_xi1_state_device6(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_device6(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 30, &body);
}

#[test]
fn xi1_device_state_controls_and_mappings_use_device_policy() {
    let mut set_device_modifier_mapping = row(
        "SetDeviceModifierMapping shared map",
        setup_modifier_mapping_change,
        xi_opcodes(27),
        body_xi1_set_modifier_mapping,
        5,
        AccessMode::GET_ATTR,
        observe_xi1_modifier_mapping,
    );
    set_device_modifier_mapping.expected_calls = vec![
        expected_call(5, AccessMode::MANAGE, xi_opcodes(27)),
        expected_call(3, AccessMode::READ, xi_opcodes(27)),
        expected_call(3, AccessMode::GET_ATTR, xi_opcodes(27)),
    ];
    set_device_modifier_mapping.denial.device_mode = Some((3, AccessMode::GET_ATTR));

    let mut set_device_modifier_mapping_read_denial = row(
        "SetDeviceModifierMapping busy-test read denial",
        setup_device_modifier_mapping,
        xi_opcodes(27),
        body_xi1_set_modifier_mapping,
        5,
        AccessMode::READ,
        observe_xi1_modifier_mapping,
    );
    set_device_modifier_mapping_read_denial.expected_calls = vec![
        expected_call(5, AccessMode::MANAGE, xi_opcodes(27)),
        expected_call(3, AccessMode::READ, xi_opcodes(27)),
    ];
    set_device_modifier_mapping_read_denial.denial.device_mode = Some((3, AccessMode::READ));

    let mut set_device_modifier_mapping_xkb_denial = row(
        "SetDeviceModifierMapping shared XKB store",
        setup_modifier_mapping_change_xkb,
        xi_opcodes(27),
        body_xi1_set_modifier_mapping,
        5,
        AccessMode::MANAGE,
        observe_xi1_modifier_mapping,
    );
    set_device_modifier_mapping_xkb_denial.expected_calls =
        vec![expected_call(3, AccessMode::MANAGE, xi_opcodes(27))];
    set_device_modifier_mapping_xkb_denial.denial.device_mode = Some((3, AccessMode::MANAGE));

    let set_device_modifier_mapping_master = row(
        "SetDeviceModifierMapping on master",
        setup_modifier_mapping_change_master,
        xi_opcodes(27),
        body_xi1_set_modifier_mapping_master,
        3,
        AccessMode::MANAGE,
        observe_xi1_modifier_mapping,
    );

    let mut device_bell = row(
        "DeviceBell lookup order",
        no_action,
        xi_opcodes(32),
        body_xi1_device_bell_invalid,
        5,
        AccessMode::BELL,
        no_action,
    );
    device_bell.denial.error = DenyError {
        code: x11::error::BAD_ACCESS,
        value: DENIAL.value,
    };

    device_rows(&[
        row(
            "GetDeviceMotionEvents",
            no_action,
            xi_opcodes(10),
            body_motion_events,
            2,
            AccessMode::READ,
            no_action,
        ), // Mutation: check the wire slave instead of the shared motion store.
        row(
            "QueryDeviceState",
            no_action,
            xi_opcodes(30),
            body_xi1_device5,
            5,
            AccessMode::READ,
            no_action,
        ), // Mutation: use GET_ATTR for the device state read.
        row(
            "GetDeviceButtonMapping before class rejection",
            no_action,
            xi_opcodes(28),
            body_xi1_device5,
            5,
            AccessMode::GET_ATTR,
            no_action,
        ), // Mutation: move GET_ATTR after the keyboard's button-class BadMatch.
        row(
            "SetDeviceButtonMapping before class rejection",
            no_action,
            xi_opcodes(29),
            body_xi1_set_button_mapping_keyboard,
            5,
            AccessMode::MANAGE,
            no_action,
        ), // Mutation: move MANAGE after the keyboard's button-class BadMatch.
        row(
            "GetDeviceButtonMapping",
            no_action,
            xi_opcodes(28),
            body_xi1_device4,
            4,
            AccessMode::GET_ATTR,
            no_action,
        ), // Mutation: check the pointer master instead of concrete button state.
        row(
            "SetDeviceButtonMapping",
            setup_device_button_mapping,
            xi_opcodes(29),
            body_xi1_set_button_mapping,
            4,
            AccessMode::MANAGE,
            observe_xi1_button_mapping,
        ), // Mutation: check MANAGE after the button map write.
        row(
            "SetDeviceValuators",
            no_action,
            xi_opcodes(33),
            body_xi1_set_valuators,
            2,
            AccessMode::SET_ATTR,
            observe_xi1_state_device2,
        ), // Mutation: ask MANAGE rather than SET_ATTR for valuator writes.
        row(
            "GetDeviceControl",
            setup_physical_pointer,
            xi_opcodes(34),
            body_xi1_device_control,
            6,
            AccessMode::GET_ATTR,
            no_action,
        ), // Mutation: use MANAGE rather than GET_ATTR for device controls.
        row(
            "ChangeDeviceControl",
            setup_device_control,
            xi_opcodes(35),
            body_xi1_change_device_control,
            6,
            AccessMode::MANAGE,
            observe_xi1_pointer_control,
        ), // Mutation: check MANAGE after the resolution update.
        row(
            "OpenDevice",
            no_action,
            xi_opcodes(3),
            body_xi1_device5,
            5,
            AccessMode::USE,
            no_action,
        ), // Mutation: omit USE on OpenDevice.
        row(
            "CloseDevice",
            no_action,
            xi_opcodes(4),
            body_xi1_device5,
            5,
            AccessMode::USE,
            no_action,
        ), // Mutation: omit USE on CloseDevice.
        row(
            "SetDeviceMode",
            setup_physical_pointer,
            xi_opcodes(5),
            body_xi1_set_device_mode,
            6,
            AccessMode::SET_ATTR,
            observe_xi1_state_device6,
        ), // Mutation: check after setting the mode.
        row(
            "GetDeviceKeyMapping shared map",
            no_action,
            xi_opcodes(24),
            body_xi1_keymap,
            3,
            AccessMode::GET_ATTR,
            no_action,
        ), // Mutation: authorize the slave keymap request on its wire id 5.
        row(
            "ChangeDeviceKeyMapping shared map",
            setup_key_mapping_change,
            xi_opcodes(25),
            body_xi1_change_keymap,
            3,
            AccessMode::MANAGE,
            observe_xi1_key_mapping,
        ), // Mutation: use wire slave 5 instead of shared keyboard master 3.
        // Mutation: emit the XI1 mapping notify or call the backend before denying.
        row(
            "GetFeedbackControl keyboard",
            no_action,
            xi_opcodes(22),
            body_xi1_device5,
            3,
            AccessMode::GET_ATTR,
            no_action,
        ), // Mutation: authorize the shared keyboard feedback on slave 5.
        row(
            "GetFeedbackControl pointer",
            setup_physical_pointer,
            xi_opcodes(22),
            body_xi1_device6,
            2,
            AccessMode::GET_ATTR,
            no_action,
        ), // Mutation: authorize pointer feedback on physical slave 6.
        row(
            "ChangeFeedbackControl keyboard",
            no_action,
            xi_opcodes(23),
            body_xi1_change_keyboard_feedback,
            3,
            AccessMode::MANAGE,
            observe_xi1_keyboard_feedback,
        ), // Mutation: check after changing shared keyboard feedback.
        row(
            "ChangeFeedbackControl pointer",
            setup_physical_pointer,
            xi_opcodes(23),
            body_xi1_change_pointer_feedback,
            2,
            AccessMode::MANAGE,
            observe_xi1_pointer_feedback,
        ), // Mutation: check after changing shared pointer feedback.
        device_bell, // Mutation: return BadValue for invalid percent instead of the policy error.
        row(
            "GetDeviceModifierMapping per-device",
            setup_device_modifier_mapping,
            xi_opcodes(26),
            body_xi1_modifier_mapping,
            5,
            AccessMode::GET_ATTR,
            no_action,
        ), // Mutation: always check shared master 3 despite the per-device map on 5.
        row(
            "GetDeviceModifierMapping shared fallback",
            no_action,
            xi_opcodes(26),
            body_xi1_modifier_mapping,
            3,
            AccessMode::GET_ATTR,
            no_action,
        ), // Mutation: check wire id 5 instead of shared master 3 for the fallback map.
        set_device_modifier_mapping, // Mutation: ignore denial from the fallback-map GET_ATTR check.
        set_device_modifier_mapping_read_denial, // Mutation: ignore denial from the modifier-map busy-test READ.
        set_device_modifier_mapping_master, // Mutations: request fallback GET_ATTR 3 after MANAGE 3; write device 3's map before denying MANAGE 3.
        set_device_modifier_mapping_xkb_denial, // Mutation: check the wire device instead of the XKB-owned shared write target.
    ]);
}

fn body_set_modifier_mapping(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![10, 0, 0, 0, 0, 0, 0, 0]
}

fn body_unknown_device(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![0xe7, 0x03, 0, 0]
}

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}
