use super::{
    access_notify_support::{
        NOTIFY_RECEIVER_ALLOWED, NOTIFY_RECEIVER_DENIED, NotifyFixture, Streams,
        create_notify_window, split_frames,
    },
    extensions::{ExtensionHook, RecordedExtensionCheck},
    route_t3_config_request, seed_pointer_for_t3,
};
use crate::{
    access::{AccessMode, Decision, DenyError, RequestOpcodes},
    backend::recording::RecordedCall,
    core_loop::{
        process_request::RequestOutcome,
        run::{PendingBackendRequests, XiConfigLane},
    },
    xinput::{XI2_PROPERTY_EVENT_MASK, XiProperty},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    hash::Hash,
    sync::atomic::{AtomicUsize, Ordering},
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

pub(super) type BodyBuilder = fn(&mut NotifyFixture) -> Vec<u8>;
pub(super) type FixtureAction = fn(&mut NotifyFixture, u16);

#[derive(Clone, Copy)]
struct DeviceRequest {
    opcodes: RequestOpcodes,
    body: BodyBuilder,
    data: Option<u8>,
}
pub(super) type DeviceCall = (ClientId, u16, AccessMode, Option<RequestOpcodes>);
#[derive(Clone, Copy)]
pub(super) struct DenialScript {
    pub(super) hook: ExtensionHook,
    pub(super) device_mode: Option<(u16, AccessMode)>,
    pub(super) deny_matching_device_call: Option<usize>,
    pub(super) error: DenyError,
    errors_by_call: Option<&'static [DenyError]>,
}
pub(super) struct DeviceRow {
    pub(super) name: &'static str,
    device: u16,
    setup: FixtureAction,
    requests: Vec<DeviceRequest>,
    pub(super) denial: DenialScript,
    observe: FixtureAction,
    pub(super) expected_calls: Vec<DeviceCall>,
    pub(super) expected_denied_calls: Option<Vec<DeviceCall>>,
    pub(super) expected_denial: Option<fn(&DeviceRow, [&DeviceRun; 3]) -> DeviceOutput>,
    pub(super) expected_wire_error: Option<(u8, u32)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DeviceOutput {
    pub(super) request_streams: Streams,
    observe_streams: Streams,
    pub(super) effects: String,
    pub(super) barriers: Vec<(u32, u32)>,
}
pub(super) struct DeviceRun {
    pub(super) output: DeviceOutput,
    pre_observe_streams: Streams,
    pub(super) before_effects: String,
    pub(super) pixmaps_before_requests: BTreeSet<u32>,
    pub(super) pixmaps_after_requests: BTreeSet<u32>,
    pub(super) zombie_clients_after_requests: HashMap<u32, u8>,
    pub(super) before_barriers: Vec<(u32, u32)>,
    pub(super) calls: Vec<RecordedExtensionCheck>,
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
pub(super) fn no_action(_fixture: &mut NotifyFixture, _device: u16) {}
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
fn sorted<K: Eq + Hash + Ord, V>(map: &HashMap<K, V>) -> BTreeMap<&K, &V> {
    map.iter().collect()
}
fn effects(fixture: &NotifyFixture, disconnects: &[ClientId]) -> String {
    let pixmaps = fixture
        .state
        .resources
        .pixmaps_iter()
        .map(|pixmap| pixmap.id.0)
        .collect::<BTreeSet<_>>();
    format!(
        "pixmaps={pixmaps:?}; {:?}",
        (
            fixture.state.clients.keys().collect::<BTreeSet<_>>(),
            sorted(&fixture.state.zombie_clients),
            sorted(&fixture.state.close_down_modes),
            fixture.state.server_grab_owner,
            disconnects,
            (
                fixture.backend.calls(),
                fixture.backend.change_keyboard_mapping_calls,
                &fixture.backend.started_device_configs,
                fixture.backend.warped_to,
            ),
            (
                &fixture.state.active_pointer_grab,
                &fixture.state.active_keyboard_grab,
                sorted(&fixture.state.xi2_pointer_grabs),
                sorted(&fixture.state.xi2_keyboard_grabs),
                sorted(&fixture.state.xi2_detached_masters),
                &fixture.state.button_grabs,
                &fixture.state.key_grabs,
                &fixture.state.xi1_passive_grabs,
                sorted(&fixture.state.xi1_active_grabs),
                sorted(&fixture.state.xi1_frozen),
                &fixture.backend.grab_cursor_calls
            ),
            (
                sorted(&fixture.state.xkb_interests),
                sorted(&fixture.state.xkb_clients),
                &fixture.state.keyboard_control,
                fixture.backend.xkb_mods,
                fixture.backend.locked_group
            )
        )
    )
}
fn device_calls(calls: &[RecordedExtensionCheck]) -> Vec<DeviceCall> {
    policy_calls(calls, ExtensionHook::Device)
}
fn policy_target(call: &RecordedExtensionCheck, hook: ExtensionHook) -> u16 {
    match hook {
        ExtensionHook::Device => call.device.unwrap_or(u16::MAX),
        ExtensionHook::Client => call
            .owner
            .map_or(u16::MAX, |owner| u16::try_from(owner.0).unwrap_or(u16::MAX)),
        ExtensionHook::Server => 0,
        _ => u16::MAX,
    }
}
fn policy_calls(calls: &[RecordedExtensionCheck], hook: ExtensionHook) -> Vec<DeviceCall> {
    calls
        .iter()
        .filter(|call| call.hook == hook)
        .map(|call| {
            (
                call.client,
                policy_target(call, hook),
                call.mode.expect("mode"),
                call.request,
            )
        })
        .collect()
}
fn assert_policy_calls(run: &DeviceRun, row: &DeviceRow, label: &str) {
    assert_eq!(
        policy_calls(&run.calls, row.denial.hook),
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
fn barrier_snapshot(fixture: &NotifyFixture) -> Vec<(u32, u32)> {
    let barriers: BTreeMap<_, _> = fixture
        .state
        .pointer_barriers
        .iter()
        .map(|(&id, barrier)| (id, barrier.release_event_id))
        .collect();
    barriers.into_iter().collect()
}
fn wire_error(bytes: &[u8]) -> (u8, u32) {
    if bytes.len() < 8 {
        // Let the device row name a missing error frame in its assertion.
        return (u8::MAX, u32::MAX);
    }
    let value = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    (bytes[1], value)
}
fn run_row(row: &DeviceRow, policy: bool, deny: bool) -> DeviceRun {
    let mut fixture = NotifyFixture::new();
    fixture.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
    (row.setup)(&mut fixture, row.device);
    let before_barriers = barrier_snapshot(&fixture);
    let clients = peers(&fixture);
    let _ = drain_streams(&mut fixture, &clients);
    let (pre_observe_streams, before_effects, pre_observer_call_start) = if policy {
        (Vec::new(), String::new(), 0)
    } else {
        let call_start = fixture.backend.calls.lock().unwrap().len();
        (row.observe)(&mut fixture, row.device);
        (
            drain_streams(&mut fixture, &clients),
            effects(&fixture, &[]),
            call_start,
        )
    };

    if !policy {
        let mut call_index = 0;
        fixture.backend.calls.lock().unwrap().retain(|call| {
            let keep = call_index < pre_observer_call_start
                || !matches!(
                    call,
                    RecordedCall::GetKeyboardMapping { .. } | RecordedCall::GetModifierMapping
                );
            call_index += 1;
            keep
        });
    }

    let calls = if policy {
        let script = row.denial;
        let matching_device_calls = AtomicUsize::new(0);
        Some(fixture.install_policy(move |index, call| {
            let matching_device = call.hook == script.hook
                && script.device_mode.is_none_or(|(device, mode)| {
                    policy_target(call, script.hook) == device && call.mode == Some(mode)
                });
            let matching_ordinal =
                matching_device.then(|| matching_device_calls.fetch_add(1, Ordering::Relaxed));
            if deny
                && matching_device
                && script
                    .deny_matching_device_call
                    .is_none_or(|ordinal| matching_ordinal == Some(ordinal))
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

    let pixmaps_before_requests = fixture
        .state
        .resources
        .pixmaps_iter()
        .map(|pixmap| pixmap.id.0)
        .collect();
    let syncs_before_requests = fixture.backend.sync_floating_keyboard_states_calls;
    let mut disconnects = Vec::new();
    for (index, request) in row.requests.iter().enumerate() {
        let body = (request.body)(&mut fixture);
        let outcome = dispatch_request(
            &mut fixture,
            SequenceNumber(11 + u16::try_from(index).unwrap()),
            *request,
            &body,
        );
        if let RequestOutcome::Disconnect(client) = outcome {
            disconnects.push(client);
        } else if let RequestOutcome::PendingXiConfig(request) = outcome {
            assert!(
                !deny,
                "{}: denied request entered the config lane",
                row.name
            );
            run_config_request(&mut fixture, request);
        }
    }
    let syncs_after_requests = fixture.backend.sync_floating_keyboard_states_calls;
    let pixmaps_after_requests = fixture
        .state
        .resources
        .pixmaps_iter()
        .map(|pixmap| pixmap.id.0)
        .collect();
    let zombie_clients_after_requests = fixture.state.zombie_clients.clone();
    let request_streams = drain_streams(&mut fixture, &clients);
    fixture.state.host_access.policies.clear();
    (row.observe)(&mut fixture, row.device);
    let observe_streams = drain_streams(&mut fixture, &clients);
    let output = DeviceOutput {
        request_streams,
        observe_streams,
        effects: effects(&fixture, &disconnects),
        barriers: barrier_snapshot(&fixture),
    };
    DeviceRun {
        output,
        pre_observe_streams,
        before_effects,
        pixmaps_before_requests,
        pixmaps_after_requests,
        zombie_clients_after_requests,
        before_barriers,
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

        assert_eq!(allow.output, plain.output, "{}: allow-all output", row.name);
        if let Some(expected) = row.expected_wire_error {
            let bytes = &plain.output.request_streams[0].1;
            assert_eq!(wire_error(bytes), expected, "{}", row.name);
        }
        assert_policy_calls(&allow, row, "allow-all");
        let expected = row
            .expected_denied_calls
            .as_deref()
            .unwrap_or(&row.expected_calls);
        assert_eq!(
            policy_calls(&denied.calls, row.denial.hook),
            expected,
            "{} denied calls",
            row.name
        );

        let expected_denied = if let Some(expectation) = row.expected_denial {
            expectation(row, [&plain, &allow, &denied])
        } else if row.denial.device_mode.is_some() {
            expected_device_denial(row, [&plain, &allow, &denied])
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

pub(super) fn row(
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
            hook: ExtensionHook::Device,
            device_mode: (device != u16::MAX).then_some((device, mode)),
            deny_matching_device_call: None,
            error: DENIAL,
            errors_by_call: None,
        },
        observe,
        expected_calls,
        expected_denied_calls: None,
        expected_denial: None,
        expected_wire_error: None,
    }
}

pub(super) fn row_with_data(mut row: DeviceRow, data: u8) -> DeviceRow {
    row.requests[0].data = Some(data);
    row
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

pub(super) fn core_opcodes(major: u8) -> RequestOpcodes {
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
        barriers: runs[0].before_barriers.clone(),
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
        barriers: runs[0].before_barriers.clone(),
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
        barriers: runs[0].before_barriers.clone(),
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
        barriers: runs[0].before_barriers.clone(),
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
    let unknown = row(
        "XI2 unknown device precedence",
        no_action,
        xi_opcodes(56),
        body_unknown_device,
        u16::MAX,
        AccessMode::LIST_PROP,
        no_action,
    );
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

    // Mutation: move fetch_merged_keymap above GET_ATTR.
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
        ), // Mutations: check wire id 5 or read the backend map before GET_ATTR 3.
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

fn body_xi_query_device(device: u16) -> Vec<u8> {
    let mut body = device.to_le_bytes().to_vec();
    body.extend_from_slice(&[0; 2]);
    body
}

fn body_xi_intern_button_left(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = vec![11, 0, 0, 0];
    body.extend_from_slice(b"Button Left");
    body.push(0);
    body
}

fn body_xi_select_masks(masks: &[(u16, u32)]) -> Vec<u8> {
    let mut body = Vec::with_capacity(8 + masks.len() * 8);
    body.extend_from_slice(&crate::resources::ROOT_WINDOW.0.to_le_bytes());
    body.extend_from_slice(&u16::try_from(masks.len()).unwrap().to_le_bytes());
    body.extend_from_slice(&[0; 2]);
    for (device, mask) in masks {
        body.extend_from_slice(&device.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&mask.to_le_bytes());
    }
    body
}

fn body_xi_selected_events(_fixture: &mut NotifyFixture) -> Vec<u8> {
    crate::resources::ROOT_WINDOW.0.to_le_bytes().to_vec()
}

fn body_xi1_selected_events(_fixture: &mut NotifyFixture) -> Vec<u8> {
    crate::resources::ROOT_WINDOW.0.to_le_bytes().to_vec()
}

fn body_xi1_dont_propagate(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let repeated = super::access_input_support::xi1_pointer_class_for(
        4,
        crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET,
    );
    let classes = [repeated, repeated, (5u32 << 8) | 9];
    super::xi1_select_extension_event_body(crate::resources::ROOT_WINDOW.0, &classes)
}

fn body_xi1_send_event(_fixture: &mut NotifyFixture) -> Vec<u8> {
    const DESTINATION: u32 = 0x4000_0001;
    let mut event = [0u8; 32];
    event[0] = crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET;
    super::xi1::xi1_send_extension_event_body(
        DESTINATION,
        4,
        false,
        &event,
        &[(5u32 << 8) | 9, (5u32 << 8) | 9], // repeated NoExtensionEvent on device 5
    )
}

fn body_xi1_send_event_then_invalid_class(_fixture: &mut NotifyFixture) -> Vec<u8> {
    const DESTINATION: u32 = 0x4000_0001;
    let mut event = [0u8; 32];
    event[0] = crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET;
    super::xi1::xi1_send_extension_event_body(
        DESTINATION,
        4,
        false,
        &event,
        &[(5u32 << 8) | 9, (5u32 << 8) | 9, (255u32 << 8) | 9],
    )
}

fn setup_xi1_send_target(fixture: &mut NotifyFixture, _device: u16) {
    create_notify_window(
        fixture,
        ClientId(2),
        yserver_protocol::x11::ResourceId(0x4000_0001),
        100,
        100,
    );
}

fn body_xtest_xi_button_press(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = vec![0u8; 32];
    body[0] = crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET;
    body[1] = 1;
    // Mutation: authorize the raw event byte 0x84 instead of masked device id 4.
    body[31] = 0x84; // The device byte includes the XI1 MORE_EVENTS bit.
    body
}

fn body_xtest_core_button_press(_fixture: &mut NotifyFixture) -> Vec<u8> {
    // Mutation: add a device check only for a full 32-byte core event.
    let mut body = vec![0; 32];
    body[0] = yserver_protocol::x11::xtest::FAKE_BUTTON_PRESS;
    body[1] = 1;
    body
}

fn setup_query_redaction(fixture: &mut NotifyFixture, _device: u16) {
    seed_pointer_for_t3(&mut fixture.state);
    let pointer = fixture
        .state
        .xi_devices
        .device_mut(crate::core_loop::process_request::tests::TEST_PHYSICAL_POINTER_ID)
        .expect("physical pointer");
    pointer.buttons_down = 1;
    pointer.scroll_axis_values = [5, 2];
}

fn observe_xi2_selected_events(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi_selected_events(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 60, &body);
}

fn observe_xi1_selected_events(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_selected_events(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 7, &body);
}

fn observe_xi1_dont_propagate(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_selected_events(fixture);
    fixture.dispatch(CLIENT, 20, XI_MAJOR, 9, &body);
}

fn setup_xi2_selected_events(fixture: &mut NotifyFixture, _device: u16) {
    fixture.dispatch(
        CLIENT,
        1,
        XI_MAJOR,
        46,
        &body_xi_select_masks(&[(4, 1), (2, 1), (1, 1)]),
    );
    fixture.drain(CLIENT);
}

fn setup_xi2_selected_events_with_unplugged_device(fixture: &mut NotifyFixture, device: u16) {
    setup_physical_pointer(fixture, device);
    fixture.dispatch(
        CLIENT,
        1,
        XI_MAJOR,
        46,
        &body_xi_select_masks(&[(6, 1), (2, 1), (1, 1)]),
    );
    fixture.drain(CLIENT);
    assert!(fixture.state.xi_unregister_facet(6).is_some());
}

fn without_xi2_device(reply: &[u8], target: u16) -> Vec<u8> {
    // The requested selector's denied record is last in the existing registry
    // order. These fixed records are XIQueryDevice's keyboard class records.
    let record_len = match target {
        3 => 1_036, // master keyboard: 12 + padded 21-byte name + 1000-byte key class
        5 => 1_040, // XTEST keyboard: 12 + padded 27-byte name + 1000-byte key class
        _ => panic!("unexpected last XI device {target}"),
    };
    let record_start = reply.len() - record_len;
    assert_eq!(
        u16::from_le_bytes([reply[record_start], reply[record_start + 1]]),
        target
    );
    let mut filtered = reply[..record_start].to_vec();
    let count = u16::from_le_bytes([reply[8], reply[9]]) - 1;
    filtered[8..10].copy_from_slice(&count.to_le_bytes());
    let length = u32::try_from((filtered.len() - 32) / 4).unwrap();
    filtered[4..8].copy_from_slice(&length.to_le_bytes());
    filtered
}

fn without_xi1_device5(reply: &[u8], _target: u16) -> Vec<u8> {
    // ListInputDevices emits four 8-byte infos, then class blocks by device:
    // 36, 8, 36, 8 bytes. Device 5 is last; its final 27-byte name is last.
    assert_eq!(reply[8], 4);
    assert_eq!(reply[32 + 3 * 8 + 4], 5);
    assert_eq!(reply[222], 27);
    let mut payload = Vec::with_capacity(176);
    payload.extend_from_slice(&reply[32..56]); // device infos 2, 3, 4
    payload.extend_from_slice(&reply[64..144]); // their class blocks
    payload.extend_from_slice(&reply[152..222]); // their names
    payload.push(0);
    while !payload.len().is_multiple_of(4) {
        payload.push(0);
    }
    let mut filtered = reply[..32].to_vec();
    filtered.extend_from_slice(&payload);
    filtered[8] = 3;
    let length = u32::try_from(payload.len() / 4).unwrap();
    filtered[4..8].copy_from_slice(&length.to_le_bytes());
    filtered
}

fn without_xi2_selected_device(reply: &[u8], target: u16) -> Vec<u8> {
    assert_eq!(target, 4);
    // Mutation: rewrite surviving selected device id 2 as id 3.
    assert_eq!(u16::from_le_bytes([reply[32], reply[33]]), 1);
    assert_eq!(u16::from_le_bytes([reply[40], reply[41]]), 2);
    assert_eq!(
        u16::from_le_bytes([reply[reply.len() - 8], reply[reply.len() - 7]]),
        target
    );
    let mut filtered = reply[..reply.len() - 8].to_vec();
    filtered[8..10].copy_from_slice(&2u16.to_le_bytes());
    let length = u32::try_from((filtered.len() - 32) / 4).unwrap();
    filtered[4..8].copy_from_slice(&length.to_le_bytes());
    filtered
}

fn expected_omit_device(
    runs: [&DeviceRun; 3],
    target: u16,
    filter: fn(&[u8], u16) -> Vec<u8>,
) -> DeviceOutput {
    let mut expected = runs[1].output.clone();
    let reply = &mut expected
        .request_streams
        .iter_mut()
        .find(|(client, _)| *client == CLIENT)
        .unwrap()
        .1;
    *reply = filter(reply, target);
    expected.observe_streams = runs[0].pre_observe_streams.clone();
    expected.effects = runs[0].before_effects.clone();
    expected
}

fn expected_query_intern_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let mut expected = runs[0].output.clone();
    let plain = &runs[0]
        .output
        .request_streams
        .iter()
        .find(|(client, _)| *client == CLIENT)
        .unwrap()
        .1;
    let frames = split_frames(plain, ClientByteOrder::LittleEndian);
    assert_eq!(frames.len(), 2, "query reply followed by InternAtom reply");
    let mut intern_reply = frames[1].to_vec();
    assert_eq!(intern_reply.len(), 32);
    assert_ne!(&intern_reply[8..12], &[0; 4]);
    intern_reply[8..12].fill(0);
    let mut expected_bytes = denied_error_stream(row)[0].1.clone();
    expected_bytes.extend_from_slice(&intern_reply);
    expected
        .request_streams
        .iter_mut()
        .find(|(client, _)| *client == CLIENT)
        .unwrap()
        .1 = expected_bytes;
    expected.observe_streams = runs[0].pre_observe_streams.clone();
    expected.effects = runs[0].before_effects.clone();
    expected
}

fn expected_query_redaction(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let mut expected = runs[1].output.clone();
    let reply = &mut expected
        .request_streams
        .iter_mut()
        .find(|(client, _)| *client == CLIENT)
        .unwrap()
        .1;
    // Physical device 6 is last in this fixture: 12-byte info, padded name,
    // then its classes. Its seven-class physical descriptor occupies 264 bytes.
    let class_start = reply.len() - 304 + 40;
    assert_eq!(
        u16::from_le_bytes([reply[reply.len() - 304], reply[reply.len() - 303]]),
        6
    );
    // Mutation: the no-policy comparison cannot distinguish minimum -1 from zero.
    assert_eq!(&reply[class_start + 8..class_start + 12], &[0x02, 0, 0, 0]);
    assert_eq!(
        i32::from_le_bytes(
            reply[class_start + 40 + 2 * 44 + 28..class_start + 40 + 2 * 44 + 32]
                .try_into()
                .unwrap()
        ),
        5,
        "the allowed physical scroll value is live before redaction"
    );
    reply[class_start + 8..class_start + 12].fill(0);
    for axis in 0..4 {
        let value = class_start + 40 + axis * 44 + 28;
        reply[value..value + 4].copy_from_slice(&(-1i32).to_le_bytes());
    }
    expected.observe_streams = runs[0].pre_observe_streams.clone();
    expected.effects = runs[0].before_effects.clone();
    expected
}

fn expected_selected_device_omission(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    expected_omit_device(runs, 4, without_xi2_selected_device)
}

fn expected_send_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert!(
        !runs[2]
            .calls
            .iter()
            .any(|call| call.hook == ExtensionHook::Send),
        "{}: device denial must stop before Send hook",
        row.name
    );
    DeviceOutput {
        request_streams: denied_error_stream(row),
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
        barriers: runs[0].before_barriers.clone(),
    }
}

fn expected_send_write_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert!(
        runs[1]
            .calls
            .iter()
            .any(|call| call.hook == ExtensionHook::Send),
        "{}: allow run reaches the Send hook",
        row.name
    );
    let target_frame = &runs[1]
        .output
        .request_streams
        .iter()
        .find(|(client, _)| *client == ClientId(2))
        .unwrap()
        .1;
    assert_eq!(
        target_frame.len(),
        32,
        "{}: allow run reaches target",
        row.name
    );
    expected_send_denial(row, runs)
}

pub(super) fn expected_device_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    DeviceOutput {
        request_streams: denied_error_stream(row),
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
        barriers: runs[0].before_barriers.clone(),
    }
}

fn expected_xi1_dont_propagate_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let calls = &runs[1].calls;
    let window = crate::resources::ROOT_WINDOW;
    let resource = calls
        .iter()
        .position(|call| {
            call.hook == ExtensionHook::Resource
                && call.target.is_some_and(|target| {
                    target.id == window && target.kind == crate::access::ResourceKind::Window
                })
                && call.mode == Some(AccessMode::SET_ATTR)
        })
        .expect("window SET_ATTR check in allow-all trace");
    let device = calls
        .iter()
        .position(|call| {
            call.hook == ExtensionHook::Device
                && call.device == Some(5)
                && call.mode == Some(AccessMode::USE)
        })
        .expect("device 5 USE check in allow-all trace");
    assert!(resource < device, "window SET_ATTR precedes class USE");
    expected_device_denial(row, runs)
}

fn expected_xtest_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert!(
        runs[0]
            .output
            .effects
            .contains("HostPointer { x: 0, y: 0, button: 272, pressed: true }"),
        "{}: no-policy XI FakeInput reaches the backend input path",
        row.name
    );
    DeviceOutput {
        request_streams: denied_error_stream(row),
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
        barriers: runs[0].before_barriers.clone(),
    }
}

#[test]
fn xi_discovery_queries_use_device_policy() {
    const DISCOVERY_DEVICES: [u16; 4] = [2, 3, 4, 5];
    // Mutation: intern "Button Left" before the concrete GET_ATTR denial.
    let mut concrete = row(
        "XIQueryDevice concrete GET_ATTR before atom intern",
        no_action,
        xi_opcodes(48),
        |_fixture| body_xi_query_device(5),
        5,
        AccessMode::GET_ATTR,
        no_action,
    );
    concrete.requests.push(DeviceRequest {
        opcodes: core_opcodes(16),
        body: body_xi_intern_button_left,
        data: Some(1),
    });
    concrete.expected_calls = vec![
        expected_call(5, AccessMode::GET_ATTR, xi_opcodes(48)),
        expected_call(5, AccessMode::READ, xi_opcodes(48)),
    ];
    concrete.expected_denied_calls =
        Some(vec![expected_call(5, AccessMode::GET_ATTR, xi_opcodes(48))]);
    concrete.expected_denial = Some(expected_query_intern_denial);

    // Mutation: return an error for a wildcard denial instead of omitting device 5.
    let mut wildcard = row(
        "XIQueryDevice wildcard omits denied device",
        no_action,
        xi_opcodes(48),
        |_| body_xi_query_device(0),
        5,
        AccessMode::GET_ATTR,
        no_action,
    );
    // Mutation: interleave a device's READ check into the GET_ATTR pass.
    wildcard.expected_calls = DISCOVERY_DEVICES
        .iter()
        .map(|&device| expected_call(device, AccessMode::GET_ATTR, xi_opcodes(48)))
        .chain(
            DISCOVERY_DEVICES
                .iter()
                .map(|&device| expected_call(device, AccessMode::READ, xi_opcodes(48))),
        )
        .collect();
    wildcard.expected_denied_calls = Some(
        DISCOVERY_DEVICES
            .iter()
            .map(|&device| expected_call(device, AccessMode::GET_ATTR, xi_opcodes(48)))
            .chain(
                DISCOVERY_DEVICES
                    .iter()
                    .filter(|&&device| device != 5)
                    .map(|&device| expected_call(device, AccessMode::READ, xi_opcodes(48))),
            )
            .collect(),
    );
    wildcard.expected_denial = Some(|_row, runs| expected_omit_device(runs, 5, without_xi2_device));

    // Mutation: keep a GET_ATTR-denied device in ListInputDevices.
    let mut list = row(
        "ListInputDevices omits denied device",
        no_action,
        xi_opcodes(2),
        no_body,
        5,
        AccessMode::GET_ATTR,
        no_action,
    );
    list.expected_calls = DISCOVERY_DEVICES
        .iter()
        .map(|&device| expected_call(device, AccessMode::GET_ATTR, xi_opcodes(2)))
        .collect();
    list.expected_denial = Some(|_row, runs| expected_omit_device(runs, 5, without_xi1_device5));

    // Mutation: omit device 3 only for selector 0 and return it for selector 1.
    let mut masters = row(
        "XIQueryDevice master selector omits denied keyboard",
        no_action,
        xi_opcodes(48),
        |_| body_xi_query_device(1),
        3,
        AccessMode::GET_ATTR,
        no_action,
    );
    masters.expected_calls = vec![
        expected_call(2, AccessMode::GET_ATTR, xi_opcodes(48)),
        expected_call(3, AccessMode::GET_ATTR, xi_opcodes(48)),
        expected_call(2, AccessMode::READ, xi_opcodes(48)),
        expected_call(3, AccessMode::READ, xi_opcodes(48)),
    ];
    masters.expected_denied_calls = Some(vec![
        expected_call(2, AccessMode::GET_ATTR, xi_opcodes(48)),
        expected_call(3, AccessMode::GET_ATTR, xi_opcodes(48)),
        expected_call(2, AccessMode::READ, xi_opcodes(48)),
    ]);
    masters.expected_denial = Some(|_row, runs| expected_omit_device(runs, 3, without_xi2_device));

    // Mutation: redact class data before slave substitution or redact other records.
    let mut redaction = row(
        "XIQueryDevice READ redaction",
        setup_query_redaction,
        xi_opcodes(48),
        |_| body_xi_query_device(0),
        6,
        AccessMode::READ,
        no_action,
    );
    redaction.expected_calls = DISCOVERY_DEVICES
        .iter()
        .map(|&device| expected_call(device, AccessMode::GET_ATTR, xi_opcodes(48)))
        .chain(
            [6].into_iter()
                .map(|device| expected_call(device, AccessMode::GET_ATTR, xi_opcodes(48))),
        )
        .chain(
            [2, 3, 4, 5, 6]
                .into_iter()
                .map(|device| expected_call(device, AccessMode::READ, xi_opcodes(48))),
        )
        .collect();
    redaction.expected_denial = Some(expected_query_redaction);

    device_rows(&[concrete, wildcard, list, masters, redaction]);
}

#[test]
fn xi_selection_requests_use_device_policy() {
    // Mutation: install device 4's mask before checking denied device 5.
    // Mutation: remove shared USE de-duplication for repeated device 4.
    let mut select = row(
        "XISelectEvents preflights concrete masks",
        no_action,
        xi_opcodes(46),
        |_| body_xi_select_masks(&[(4, 1), (4, 1), (5, 1)]),
        5,
        AccessMode::USE,
        observe_xi2_selected_events,
    );
    select.expected_calls = vec![
        expected_call(4, AccessMode::USE, xi_opcodes(46)),
        expected_call(5, AccessMode::USE, xi_opcodes(46)),
    ];

    // Mutation: check the XIAllDevices/XIAllMasterDevices selectors as devices.
    let wildcard_select = row(
        "XISelectEvents wildcard masks skip device checks",
        no_action,
        xi_opcodes(46),
        |_| body_xi_select_masks(&[(0, 1), (1, 1)]),
        u16::MAX,
        AccessMode::USE,
        observe_xi2_selected_events,
    );

    // Mutation: check GET_ATTR on id 2 instead of skipping selector/master ids.
    let mut selected = row(
        "XIGetSelectedEvents omits denied concrete id",
        setup_xi2_selected_events,
        xi_opcodes(60),
        body_xi_selected_events,
        4,
        AccessMode::GET_ATTR,
        no_action,
    );
    selected.expected_denial = Some(expected_selected_device_omission);

    // Mutation: return a stale selection and call GET_ATTR after its device was unregistered.
    let unplugged = row(
        "XIGetSelectedEvents omits unregistered concrete id without a policy call",
        setup_xi2_selected_events_with_unplugged_device,
        xi_opcodes(60),
        body_xi_selected_events,
        u16::MAX,
        AccessMode::GET_ATTR,
        no_action,
    );

    // Mutation: install DevicePresence before the USE preflight or repeat USE for device 4.
    let mut select_extension = row(
        "SelectExtensionEvent preflight precedes presence",
        no_action,
        xi_opcodes(6),
        |_| {
            let classes = [
                256u32 << 8,
                super::access_input_support::xi1_pointer_class_for(
                    4,
                    crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET,
                ),
                super::access_input_support::xi1_pointer_class_for(
                    4,
                    crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET,
                ),
                (5u32 << 8)
                    | u32::from(
                        crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET,
                    ),
            ];
            super::xi1_select_extension_event_body(crate::resources::ROOT_WINDOW.0, &classes)
        },
        5,
        AccessMode::USE,
        observe_xi1_selected_events,
    );
    select_extension.expected_calls = vec![
        expected_call(4, AccessMode::USE, xi_opcodes(6)),
        expected_call(5, AccessMode::USE, xi_opcodes(6)),
    ];

    // Mutation: check the decoded map and skip NoExtensionEvent on device 5.
    // Mutation: remove shared USE de-duplication for repeated device 4.
    let mut dont_propagate = row(
        "ChangeDeviceDontPropagateList checks raw zero-mask class",
        no_action,
        xi_opcodes(8),
        body_xi1_dont_propagate,
        5,
        AccessMode::USE,
        observe_xi1_dont_propagate,
    );
    dont_propagate.expected_calls = vec![
        expected_call(4, AccessMode::USE, xi_opcodes(8)),
        expected_call(5, AccessMode::USE, xi_opcodes(8)),
    ];

    let mut dont_propagate_before_invalid = row(
        "ChangeDeviceDontPropagateList checks each class before the next",
        no_action,
        xi_opcodes(8), // Mutation: defer USE or run it before window SET_ATTR.
        |_| {
            let key_press = (5u32 << 8)
                | u32::from(
                    crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET,
                );
            let invalid_device = u32::from(u16::MAX) << 8;
            let classes = [key_press, invalid_device | (key_press & 0xff)];
            super::xi1_select_extension_event_body(crate::resources::ROOT_WINDOW.0, &classes)
        },
        5,
        AccessMode::USE,
        no_action,
    );
    dont_propagate_before_invalid.expected_denial = Some(expected_xi1_dont_propagate_denial);

    device_rows(&[
        select,
        wildcard_select,
        selected,
        unplugged,
        select_extension,
        dont_propagate,
        dont_propagate_before_invalid,
    ]);
}

#[test]
fn xi1_send_extension_event_device_checks_precede_send() {
    // Mutation: ignore WRITE denial and proceed to USE or the Send hook.
    // Mutation: remove shared USE de-duplication for repeated device 5.
    let mut write_denial = row(
        "SendExtensionEvent WRITE before USE",
        setup_xi1_send_target,
        xi_opcodes(31),
        body_xi1_send_event,
        4,
        AccessMode::WRITE,
        no_action,
    );
    write_denial.expected_calls = vec![
        expected_call(4, AccessMode::WRITE, xi_opcodes(31)),
        expected_call(5, AccessMode::USE, xi_opcodes(31)),
    ];
    write_denial.expected_denied_calls =
        Some(vec![expected_call(4, AccessMode::WRITE, xi_opcodes(31))]);
    write_denial.expected_denial = Some(expected_send_write_denial);

    // Mutation: invoke Send before the class-device USE decision.
    let mut use_denial = row(
        "SendExtensionEvent USE before Send hook",
        setup_xi1_send_target,
        xi_opcodes(31),
        body_xi1_send_event,
        5,
        AccessMode::USE,
        no_action,
    );
    use_denial.expected_calls = vec![
        expected_call(4, AccessMode::WRITE, xi_opcodes(31)),
        expected_call(5, AccessMode::USE, xi_opcodes(31)),
    ];
    use_denial.expected_denial = Some(expected_send_denial);

    // Mutation: defer USE on the valid first class until after a later invalid class.
    // Mutation: remove shared USE de-duplication for repeated device 5.
    let mut use_before_bad_class = row(
        "SendExtensionEvent USE precedes later BadClass",
        setup_xi1_send_target,
        xi_opcodes(31),
        body_xi1_send_event_then_invalid_class,
        5,
        AccessMode::USE,
        no_action,
    );
    use_before_bad_class.expected_calls = vec![
        expected_call(4, AccessMode::WRITE, xi_opcodes(31)),
        expected_call(5, AccessMode::USE, xi_opcodes(31)),
    ];
    use_before_bad_class.expected_denial = Some(expected_send_denial);

    device_rows(&[write_denial, use_denial, use_before_bad_class]);
}

#[test]
fn xtest_fake_input_checks_only_xi_device_injection() {
    // Mutation: inject XI FakeInput before WRITE denial; the backend input record must stay empty.
    let mut xi = row(
        "XTEST XI FakeInput WRITE before injection",
        no_action,
        RequestOpcodes {
            major: 146,
            minor: 2,
        },
        body_xtest_xi_button_press,
        4,
        AccessMode::WRITE,
        no_action,
    );
    xi.requests[0].data = Some(yserver_protocol::x11::xtest::FAKE_INPUT);
    xi.expected_denial = Some(expected_xtest_denial);

    // Mutation: ask WRITE for a core FakeInput event.
    let mut core = row(
        "XTEST core FakeInput has no device check",
        no_action,
        RequestOpcodes {
            major: 146,
            minor: 2,
        },
        body_xtest_core_button_press,
        u16::MAX,
        AccessMode::WRITE,
        no_action,
    );
    core.requests[0].data = Some(yserver_protocol::x11::xtest::FAKE_INPUT);

    device_rows(&[xi, core]);
}

const POINTER_CHILD: x11::ResourceId = x11::ResourceId(0x0051_0002);
const FOCUS_A: x11::ResourceId = x11::ResourceId(0x0051_0003);
const FOCUS_B: x11::ResourceId = x11::ResourceId(0x0051_0004);

fn setup_query_pointer_redaction(fixture: &mut NotifyFixture, _device: u16) {
    create_notify_window(fixture, CLIENT, POINTER_CHILD, 40, 40);
    let child = fixture.state.resources.window_mut(POINTER_CHILD).unwrap();
    child.x = 10;
    child.y = 10;
    child.map_state = crate::resources::MapState::Viewable;
    fixture.backend.query_pointer_position = (20, 25);
    fixture.backend.query_pointer_mask = 0x0100;
}

fn body_query_pointer_root(_fixture: &mut NotifyFixture) -> Vec<u8> {
    crate::resources::ROOT_WINDOW.0.to_le_bytes().to_vec()
}

fn expected_query_pointer_redaction(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    // Mutation: clear root/same-screen, or leave any child, coordinate or mask field visible.
    let plain = &runs[0].output.request_streams[0].1;
    assert_eq!(plain.len(), 32, "{}: QueryPointer reply length", row.name);
    assert_eq!(
        u32::from_le_bytes(plain[12..16].try_into().unwrap()),
        POINTER_CHILD.0
    );
    assert_ne!(
        &plain[16..24],
        &[0; 8],
        "{}: seeded pointer coordinates",
        row.name
    );
    assert_eq!(&plain[24..26], &0x0100_u16.to_le_bytes());
    let redacted = [
        1, 1, 11, 0, 0, 0, 0, 0, // reply type, same-screen, sequence, length
        0, 1, 0, 0, // root stays ROOT_WINDOW (0x100)
        0, 0, 0, 0, // child is cleared
        0, 0, 0, 0, // root coordinates are cleared
        0, 0, 0, 0, // window coordinates are cleared
        0, 0, 0, 0, 0, 0, 0, 0, // mask and padding are cleared
    ];
    DeviceOutput {
        request_streams: vec![
            (CLIENT, redacted.to_vec()),
            (ClientId(2), Vec::new()),
            (ClientId(3), Vec::new()),
        ],
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
        barriers: runs[0].before_barriers.clone(),
    }
}

fn body_xi_query_pointer_ignored_id(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = crate::resources::ROOT_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&4_u16.to_le_bytes());
    body.extend_from_slice(&[0; 2]);
    body
}

fn body_xi_change_cursor_ignored_id(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = crate::resources::ROOT_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&0_u32.to_le_bytes());
    body.extend_from_slice(&4_u16.to_le_bytes());
    body.extend_from_slice(&[0; 2]);
    body
}

fn expected_denial_did_not_match(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    runs[0].output.clone()
}

fn body_core_warp(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = vec![0; 8];
    body.extend_from_slice(&0_i16.to_le_bytes());
    body.extend_from_slice(&0_i16.to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    body.extend_from_slice(&30_i16.to_le_bytes());
    body.extend_from_slice(&40_i16.to_le_bytes());
    body
}

fn body_core_warp_missing_window(fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = body_core_warp(fixture);
    body[4..8].copy_from_slice(&0x00de_ad10_u32.to_le_bytes());
    body
}

fn setup_warp_source(fixture: &mut NotifyFixture, _device: u16) {
    create_notify_window(fixture, CLIENT, FOCUS_A, 100, 80);
    fixture
        .state
        .resources
        .window_mut(FOCUS_A)
        .unwrap()
        .map_state = crate::resources::MapState::Viewable;
    fixture.state.pointer_root = (50, 40);
}

fn body_core_warp_out_of_bounds_source(fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = body_core_warp(fixture);
    body[..4].copy_from_slice(&FOCUS_A.0.to_le_bytes());
    body[12..14].copy_from_slice(&10_u16.to_le_bytes());
    body[14..16].copy_from_slice(&10_u16.to_le_bytes());
    body
}

fn body_xi_warp_for(device: u16) -> Vec<u8> {
    super::xi2::xi_warp_body(0, 0, 0.0, 0.0, 0, 0, 30.0, 40.0, device)
}

fn body_xi_warp(_fixture: &mut NotifyFixture) -> Vec<u8> {
    body_xi_warp_for(2)
}

fn body_xi_warp_missing_window(fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = body_xi_warp(fixture);
    body[4..8].copy_from_slice(&0x00de_ad10_u32.to_le_bytes());
    body
}

fn body_xi_warp_out_of_bounds_source(fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = body_xi_warp(fixture);
    body[..4].copy_from_slice(&FOCUS_A.0.to_le_bytes());
    body[16..18].copy_from_slice(&10_u16.to_le_bytes());
    body[18..20].copy_from_slice(&10_u16.to_le_bytes());
    body
}

fn body_xi_warp_bad_device(_fixture: &mut NotifyFixture) -> Vec<u8> {
    body_xi_warp_for(4)
}

fn core_warp_row(name: &'static str, body: BodyBuilder) -> DeviceRow {
    row(
        name,
        setup_warp_source,
        core_opcodes(41),
        body,
        2,
        AccessMode::WRITE,
        no_action,
    )
}

fn xi_warp_row(name: &'static str, body: BodyBuilder, device: u16) -> DeviceRow {
    row(
        name,
        setup_warp_source,
        xi_opcodes(41),
        body,
        device,
        AccessMode::WRITE,
        no_action,
    )
}

fn setup_focus_windows(fixture: &mut NotifyFixture, _device: u16) {
    for window in [FOCUS_A, FOCUS_B] {
        create_notify_window(fixture, CLIENT, window, 100, 80);
        fixture
            .state
            .resources
            .window_mut(window)
            .unwrap()
            .map_state = crate::resources::MapState::Viewable;
    }
    fixture.state.core_focus = crate::server::CoreFocus {
        raw: FOCUS_A.0,
        revert_to: 0,
        time: 0,
    };
    let mask = crate::core_loop::process_request::FOCUS_CHANGE_MASK;
    for id in [CLIENT, NOTIFY_RECEIVER_DENIED] {
        let client = fixture.state.clients.get_mut(&id.0).unwrap();
        for window in [FOCUS_A, FOCUS_B] {
            client.event_masks.insert(window, mask);
            if id == NOTIFY_RECEIVER_DENIED {
                client.xi2_masks.insert((window, 0), (1 << 9) | (1 << 10));
            }
        }
    }
}

fn setup_slave_focus(fixture: &mut NotifyFixture, device: u16) {
    setup_focus_windows(fixture, device);
    let first = crate::server::XI_FIRST_EVENT;
    let peer = fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_DENIED.0)
        .expect("focus notification peer");
    for window in [FOCUS_A, FOCUS_B] {
        let classes = peer.xi1_window_event_classes.entry(window).or_default();
        for offset in [
            crate::xinput::XI_DEVICE_FOCUS_IN_OFFSET,
            crate::xinput::XI_DEVICE_FOCUS_OUT_OFFSET,
        ] {
            classes.insert((u32::from(device) << 8) | u32::from(first + offset));
        }
    }
    fixture.state.xi1_device_focus.insert(
        device,
        crate::server::Xi1DeviceFocus {
            focus: FOCUS_A.0,
            revert_to: 0,
            time: 0,
        },
    );
}

fn body_core_set_focus(_fixture: &mut NotifyFixture) -> Vec<u8> {
    [FOCUS_B.0.to_le_bytes(), 0_u32.to_le_bytes()].concat()
}

fn body_xi_set_focus_master(_fixture: &mut NotifyFixture) -> Vec<u8> {
    super::xi2::xi_set_focus_body(FOCUS_B.0, 0, 3)
}

fn body_xi_set_focus_slave(_fixture: &mut NotifyFixture) -> Vec<u8> {
    super::xi2::xi_set_focus_body(FOCUS_B.0, 0, 5)
}

fn body_xi1_set_device_focus(_fixture: &mut NotifyFixture) -> Vec<u8> {
    let mut body = FOCUS_B.0.to_le_bytes().to_vec();
    body.extend_from_slice(&0_u32.to_le_bytes());
    body.extend_from_slice(&[0, 5]);
    body.extend_from_slice(&[0; 2]);
    body
}

fn observe_core_focus(fixture: &mut NotifyFixture, _device: u16) {
    fixture.dispatch(CLIENT, 5, 43, 0, &[]);
}

fn body_xi1_get_device_focus(_fixture: &mut NotifyFixture) -> Vec<u8> {
    vec![5, 0, 0, 0]
}

fn observe_xi1_focus(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_get_device_focus(fixture);
    fixture.dispatch(CLIENT, 5, XI_MAJOR, 20, &body);
}

fn observe_xi2_focus(fixture: &mut NotifyFixture, _device: u16) {
    let body = body_xi1_get_device_focus(fixture);
    fixture.dispatch(CLIENT, 5, XI_MAJOR, 50, &body);
}

fn assert_focus_is_a(streams: &Streams, row: &DeviceRow) {
    let bytes = &streams
        .iter()
        .find(|(client, _)| *client == CLIENT)
        .expect("focus readback client")
        .1;
    assert_eq!(bytes.len(), 32, "{}: focus readback reply", row.name);
    assert_eq!(
        u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
        FOCUS_A.0
    );
}

fn expected_core_focus_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert_focus_is_a(&runs[0].pre_observe_streams, row);
    DeviceOutput {
        request_streams: vec![
            (CLIENT, Vec::new()),
            (ClientId(2), Vec::new()),
            (ClientId(3), Vec::new()),
        ],
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
        barriers: runs[0].before_barriers.clone(),
    }
}

fn expected_xi_focus_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert_focus_is_a(&runs[0].pre_observe_streams, row);
    DeviceOutput {
        request_streams: denied_error_stream(row),
        observe_streams: runs[0].pre_observe_streams.clone(),
        effects: runs[0].before_effects.clone(),
        barriers: runs[0].before_barriers.clone(),
    }
}

#[test]
fn focus_pointer_and_cursor_requests_use_device_policy() {
    let mut query_pointer_bad_access = row(
        "QueryPointer BadAccess redaction",
        setup_query_pointer_redaction,
        core_opcodes(38),
        body_query_pointer_root,
        2,
        AccessMode::READ,
        no_action,
    );
    query_pointer_bad_access.denial.error = DenyError {
        code: x11::error::BAD_ACCESS,
        value: 0x00de_ac02,
    };
    query_pointer_bad_access.expected_denial = Some(expected_query_pointer_redaction);

    let mut query_pointer_bad_value = row(
        "QueryPointer BadValue is an error",
        setup_query_pointer_redaction,
        core_opcodes(38),
        body_query_pointer_root,
        2,
        AccessMode::READ,
        no_action,
    );
    query_pointer_bad_value.denial.error = DenyError {
        code: x11::error::BAD_VALUE,
        value: 0x00de_ac03,
    };

    let mut xi_query_pointer = row(
        "XIQueryPointer checks master pointer",
        no_action,
        xi_opcodes(40),
        body_xi_query_pointer_ignored_id,
        2,
        AccessMode::READ,
        no_action,
    );
    xi_query_pointer.denial.error.code = x11::error::BAD_ACCESS;
    let mut xi_query_pointer_allow_master = row(
        "XIQueryPointer ignores wire id",
        no_action,
        xi_opcodes(40),
        body_xi_query_pointer_ignored_id,
        2,
        AccessMode::READ,
        no_action,
    );
    xi_query_pointer_allow_master.denial.device_mode = Some((4, AccessMode::READ));
    xi_query_pointer_allow_master.expected_denial = Some(expected_denial_did_not_match);

    let xi_change_cursor = row(
        "XIChangeCursor checks master pointer",
        no_action,
        xi_opcodes(42),
        body_xi_change_cursor_ignored_id,
        2,
        AccessMode::SET_ATTR,
        no_action,
    );
    let mut xi_change_cursor_allow_master = row(
        "XIChangeCursor ignores wire id",
        no_action,
        xi_opcodes(42),
        body_xi_change_cursor_ignored_id,
        2,
        AccessMode::SET_ATTR,
        no_action,
    );
    xi_change_cursor_allow_master.denial.device_mode = Some((4, AccessMode::SET_ATTR));
    xi_change_cursor_allow_master.expected_denial = Some(expected_denial_did_not_match);

    let core_warp = core_warp_row("core WarpPointer", body_core_warp);
    let core_warp_missing_window = core_warp_row(
        "core WarpPointer missing window",
        body_core_warp_missing_window,
    );
    let core_warp_out_of_bounds_source = core_warp_row(
        "core WarpPointer outside source",
        body_core_warp_out_of_bounds_source,
    );
    let xi_warp = xi_warp_row("XI WarpPointer", body_xi_warp, 2);
    let xi_warp_missing_window = xi_warp_row(
        "XI WarpPointer missing window",
        body_xi_warp_missing_window,
        2,
    );
    let xi_warp_out_of_bounds_source = xi_warp_row(
        "XI WarpPointer outside source",
        body_xi_warp_out_of_bounds_source,
        2,
    );
    let xi_warp_bad_device = xi_warp_row(
        "XI WarpPointer bad device",
        body_xi_warp_bad_device,
        u16::MAX,
    );

    let get_core_focus = row(
        "GetInputFocus checks keyboard focus",
        no_action,
        core_opcodes(43),
        no_body,
        3,
        AccessMode::GET_FOCUS,
        no_action,
    );
    let xi1_get_focus = row(
        "GetDeviceFocus checks concrete keyboard",
        setup_slave_focus,
        xi_opcodes(20),
        body_xi1_get_device_focus,
        5,
        AccessMode::GET_FOCUS,
        no_action,
    );
    let xi2_get_focus = row(
        "XIGetFocus checks concrete keyboard",
        setup_slave_focus,
        xi_opcodes(50),
        body_xi1_get_device_focus,
        5,
        AccessMode::GET_FOCUS,
        no_action,
    );

    let mut core_set_focus = row(
        "SetInputFocus denial is silent and unchanged",
        setup_focus_windows,
        core_opcodes(42),
        body_core_set_focus,
        3,
        AccessMode::SET_FOCUS,
        observe_core_focus,
    );
    core_set_focus.requests[0].data = Some(0);
    core_set_focus.expected_denial = Some(expected_core_focus_denial);
    let mut xi2_set_focus = row(
        "XISetFocus denial is an error",
        setup_focus_windows,
        xi_opcodes(49),
        body_xi_set_focus_master,
        3,
        AccessMode::SET_FOCUS,
        observe_core_focus,
    );
    xi2_set_focus.expected_denial = Some(expected_xi_focus_denial);
    let xi1_set_focus = row(
        "SetDeviceFocus denial is an error",
        setup_slave_focus,
        xi_opcodes(21),
        body_xi1_set_device_focus,
        5,
        AccessMode::SET_FOCUS,
        observe_xi1_focus,
    );
    let mut xi2_set_focus_slave = row(
        "XISetFocus checks concrete slave keyboard under policy",
        setup_slave_focus,
        xi_opcodes(49),
        body_xi_set_focus_slave,
        5,
        AccessMode::SET_FOCUS,
        observe_xi2_focus,
    );
    xi2_set_focus_slave.expected_denial = Some(expected_xi_focus_denial);

    device_rows(&[
        query_pointer_bad_access, // Mutation: read pointer before denial; clear root/same-screen or retain child, coords or mask.
        query_pointer_bad_value, // Mutation: redact every denial or read the pointer before returning BadValue.
        xi_query_pointer, // Mutation: treat BadAccess as XI success, check wire id 4, or read backend state before denial.
        xi_query_pointer_allow_master, // Mutation: allow wire id 4 to authorize master 2.
        xi_change_cursor, // Mutation: check wire id 4 or define the cursor before denying master 2.
        xi_change_cursor_allow_master, // Mutation: allow wire id 4 to authorize master 2.
        core_warp,        // Mutation: check once per attached device or after the warp.
        core_warp_out_of_bounds_source, // Mutation: put WRITE inside the core source-visibility success path.
        core_warp_missing_window,       // Mutation: move WRITE below the core window lookups.
        xi_warp, // Mutation: check after device validation but after the warp.
        xi_warp_out_of_bounds_source, // Mutation: put WRITE inside the XI source-visibility success path.
        xi_warp_missing_window,       // Mutation: move WRITE below XI window lookup.
        xi_warp_bad_device,           // Mutation: move WRITE above XIWarpPointer's BadDevice gate.
        get_core_focus,               // Mutation: ask GET_ATTR instead of GET_FOCUS.
        xi1_get_focus,                // Mutation: ask GET_ATTR instead of GET_FOCUS.
        xi2_get_focus,                // Mutation: ask GET_ATTR instead of GET_FOCUS.
        core_set_focus, // Mutation: return an error or change focus/emit FocusIn/Out before denial.
        xi2_set_focus, // Mutation: emit a non-XI major, succeed, or send XI2 focus events before denial.
        xi2_set_focus_slave, // Mutation: hard-code device 3 or emit XI2 focus events before denial.
        xi1_set_focus, // Mutation: leave XI1 SetDeviceFocus unchecked or emit XI1 focus events before denial.
    ]);
}
