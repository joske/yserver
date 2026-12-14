use super::{
    access_device::{
        self, BodyBuilder, DeviceOutput, DeviceRow, DeviceRun, FixtureAction, core_opcodes,
        no_action, row,
    },
    access_input_support::register_physical_pointer,
    access_notify_support::NotifyFixture,
};
use crate::{
    access::{AccessMode, RequestOpcodes},
    backend::CursorHandle,
    resources::ROOT_WINDOW,
};
use yserver_protocol::x11::{self, ClientId, ResourceId};

const CLIENT: ClientId = ClientId(1);
const OTHER: ClientId = ClientId(2);
const CURSOR: ResourceId = ResourceId(0x0051_0090);
const UNKNOWN_CURSOR: ResourceId = ResourceId(0x0051_0091);
const XI_MAJOR: u8 = crate::nested::XI2_MAJOR_OPCODE;

fn pointer_body(cursor: ResourceId, pointer_mode: u8, keyboard_mode: u8) -> Vec<u8> {
    let mut body = ROOT_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&[0, 0, pointer_mode, keyboard_mode, 0, 0, 0, 0]);
    body.extend_from_slice(&cursor.0.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes());
    body
}
fn keyboard_body(pointer_mode: u8, keyboard_mode: u8) -> Vec<u8> {
    let mut body = ROOT_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&[0, 0, 0, 0, pointer_mode, keyboard_mode, 0, 0]);
    body
}
fn button_body(pointer_mode: u8, keyboard_mode: u8) -> Vec<u8> {
    let mut body = ROOT_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&[0, 0, pointer_mode, keyboard_mode, 0, 0, 0, 0]);
    body.extend_from_slice(&CURSOR.0.to_le_bytes());
    body.extend_from_slice(&[1, 0, 0, 0]);
    body
}
fn key_body(pointer_mode: u8, keyboard_mode: u8) -> Vec<u8> {
    let mut body = ROOT_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&[0, 0, 24, pointer_mode, keyboard_mode, 0, 0, 0]);
    body
}
fn ptr_sync(_f: &mut NotifyFixture) -> Vec<u8> {
    pointer_body(CURSOR, 0, 1)
}
fn ptr_async(_f: &mut NotifyFixture) -> Vec<u8> {
    pointer_body(ResourceId(0), 1, 1)
}
fn pointer_bad(_f: &mut NotifyFixture) -> Vec<u8> {
    pointer_body(UNKNOWN_CURSOR, 1, 1)
}
fn keyboard_sync(_f: &mut NotifyFixture) -> Vec<u8> {
    keyboard_body(1, 0)
}
fn keyboard_async(_f: &mut NotifyFixture) -> Vec<u8> {
    keyboard_body(1, 1)
}
fn button_sync(_f: &mut NotifyFixture) -> Vec<u8> {
    button_body(0, 1)
}
fn btn_async(_f: &mut NotifyFixture) -> Vec<u8> {
    button_body(1, 1)
}
fn key_sync(_f: &mut NotifyFixture) -> Vec<u8> {
    key_body(1, 0)
}
fn seed_cursor(f: &mut NotifyFixture, _device: u16) {
    f.state.resources.create_cursor(CLIENT, CURSOR);
    f.state
        .resources
        .set_cursor_host_xid(CURSOR, CursorHandle::from_raw(0x7101).unwrap());
}
fn send(f: &mut NotifyFixture, client: ClientId, opcode: u8, body: &[u8]) {
    if matches!(opcode, 26 | 31) {
        f.dispatch(client, 3, opcode, 0, body);
        assert_eq!(f.drain(client).get(1), Some(&0), "setup grab must succeed");
    } else {
        super::access_input_support::send(f, client.0, opcode, 0, body);
    }
}
fn active_setup(f: &mut NotifyFixture, device: u16) {
    let (opcode, body) = match device {
        2 => (26, pointer_body(ResourceId(0), 1, 1)),
        _ => (31, keyboard_body(1, 1)),
    };
    send(f, OTHER, opcode, &body);
}
fn button_regrab_setup(f: &mut NotifyFixture, _device: u16) {
    seed_cursor(f, 0);
    send(f, CLIENT, 28, &button_body(1, 1));
}
fn key_regrab_setup(f: &mut NotifyFixture, _device: u16) {
    send(f, CLIENT, 33, &key_body(1, 1));
}
fn btn_conflict(f: &mut NotifyFixture, _device: u16) {
    seed_cursor(f, 0);
    send(f, OTHER, 28, &button_body(1, 1));
}
fn core_row(
    name: &'static str,
    setup: FixtureAction,
    opcode: u8,
    body: BodyBuilder,
    device: u16,
    mode: AccessMode,
) -> DeviceRow {
    let mut row = row(
        name,
        setup,
        core_opcodes(opcode),
        body,
        device,
        mode,
        no_action,
    );
    if matches!(opcode, 26 | 31) {
        row.expected_denial = Some(core_status);
    }
    row
}
fn core_status(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let status = u8::from(row.name.ends_with("status"));
    assert_eq!(&runs[1].output.request_streams[0].1[..2], &[1, status]);
    access_device::expected_device_denial(row, runs)
}
fn bad_cursor_precedence(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let error_code = runs[0].output.request_streams[0].1[1];
    assert_eq!(error_code, x11::error::BAD_CURSOR);
    runs[0].output.clone()
}
fn bad_access_precedence(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let error_code = runs[0].output.request_streams[0].1[1];
    assert_eq!(error_code, x11::error::BAD_ACCESS);
    runs[0].output.clone()
}

#[test]
fn core_grabs_check_device_modes_before_status_or_effects() {
    // Mutations: omit/wrong hook, device or mode, passive FORCE, late effects, status, seed, or precedence.
    let freeze = AccessMode::GRAB | AccessMode::FREEZE;
    let grab = AccessMode::GRAB;
    let pointer_force = AccessMode::GRAB | AccessMode::FORCE;
    let pointer_sync_force = freeze | AccessMode::FORCE;
    let mut bad_cursor = core_row("BadCursor", no_action, 26, pointer_bad, 2, pointer_force);
    bad_cursor.expected_calls.clear();
    bad_cursor.expected_denial = Some(bad_cursor_precedence);
    let mut conflict = core_row("conflict", btn_conflict, 28, btn_async, 2, grab);
    conflict.expected_calls.clear();
    conflict.expected_denial = Some(bad_access_precedence);
    let pointer_status = core_row("ptr status", active_setup, 26, ptr_async, 2, grab);
    let keyboard_status = core_row("kbd status", active_setup, 31, keyboard_async, 3, grab);
    access_device::device_rows(&[
        core_row("pointer", seed_cursor, 26, ptr_sync, 2, pointer_sync_force),
        core_row("keyboard", no_action, 31, keyboard_sync, 3, freeze),
        core_row("button", button_regrab_setup, 28, button_sync, 2, freeze),
        core_row("key", key_regrab_setup, 33, key_sync, 3, freeze),
        pointer_status,
        keyboard_status,
        bad_cursor,
        conflict,
    ]);
}

fn xi_opcodes(minor: u8) -> RequestOpcodes {
    RequestOpcodes {
        major: XI_MAJOR,
        minor,
    }
}
fn xi_row(
    name: &'static str,
    minor: u8,
    setup: FixtureAction,
    body: BodyBuilder,
    device: u16,
    mode: AccessMode,
) -> DeviceRow {
    row(
        name,
        setup,
        xi_opcodes(minor),
        body,
        device,
        mode,
        no_action,
    )
}
macro_rules! xir {
    ($name:expr, $minor:expr, $body:expr, $device:expr, $mode:expr) => {
        xi_row($name, $minor, no_action, $body, $device, $mode)
    };
    ($name:expr, $minor:expr, $setup:expr, $body:expr, $device:expr, $mode:expr) => {
        xi_row($name, $minor, $setup, $body, $device, $mode)
    };
}
fn xi2_grab_body(device: u16, cursor: ResourceId, grab_mode: u8, paired_mode: u8) -> Vec<u8> {
    [
        ROOT_WINDOW.0.to_le_bytes().as_slice(),
        0_u32.to_le_bytes().as_slice(),
        cursor.0.to_le_bytes().as_slice(),
        device.to_le_bytes().as_slice(),
        [grab_mode, paired_mode, 0, 0].as_slice(),
        0_u16.to_le_bytes().as_slice(),
    ]
    .concat()
}
fn g_master(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_grab_body(2, CURSOR, 1, 0)
}
fn g_slave(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_grab_body(4, ResourceId(0), 1, 0)
}
fn g_keyboard(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_grab_body(3, CURSOR, 0, 1)
}
fn g_async(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_grab_body(2, ResourceId(0), 1, 1)
}
fn g_cursor(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_grab_body(2, CURSOR, 1, 1)
}
fn seed_xi2_grab(
    f: &mut NotifyFixture,
    client: ClientId,
    device: u16,
    grab_mode: u8,
    paired_mode: u8,
) {
    let body = xi2_grab_body(device, ResourceId(0), grab_mode, paired_mode);
    f.dispatch(client, 10, XI_MAJOR, 51, &body);
    assert_eq!(f.drain(client)[8], 0, "setup XIGrabDevice succeeds");
}
fn xi2_passive_body(
    device: u16,
    grab_type: u8,
    grab_mode: u8,
    paired_mode: u8,
    detail: u32,
    modifiers: &[u32],
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0_u32.to_le_bytes());
    body.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes());
    body.extend_from_slice(&detail.to_le_bytes());
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&u16::try_from(modifiers.len()).unwrap().to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    body.extend_from_slice(&[grab_type, grab_mode, paired_mode, 0, 0, 0]);
    for modifier in modifiers {
        body.extend_from_slice(&modifier.to_le_bytes());
    }
    body
}
fn p_button(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_passive_body(4, 0, 1, 0, 1, &[0])
}
fn p_wildcard(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_passive_body(1, 0, 0, 1, 1, &[0])
}
fn p_all(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_passive_body(0, 0, 1, 1, 1, &[])
}
fn p_enter(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_passive_body(6, 2, 0, 0, 1, &[0])
}
fn p_many(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_passive_body(3, 1, 1, 0, 24, &[2, 4, 8])
}
fn seed_passive_grab(f: &mut NotifyFixture, body: Vec<u8>) {
    f.dispatch(CLIENT, 10, XI_MAJOR, 54, &body);
    assert_eq!(f.drain(CLIENT)[0], 1, "setup XIPassiveGrabDevice succeeds");
}
fn seed_passive(f: &mut NotifyFixture, device: u16) {
    let body = match device {
        2 => xi2_passive_body(1, 0, 1, 1, 1, &[0]),
        3 => xi2_passive_body(3, 1, 1, 0, 24, &[2]),
        _ => xi2_passive_body(4, 0, 1, 1, 1, &[0]),
    };
    seed_passive_grab(f, body);
}
fn xi_thaw_body(_f: &mut NotifyFixture) -> Vec<u8> {
    [
        0_u32.to_le_bytes().as_slice(),
        2_u16.to_le_bytes().as_slice(),
        [0, 0].as_slice(),
    ]
    .concat()
}
fn passive_ungrab_body(device: u16) -> Vec<u8> {
    [
        ROOT_WINDOW.0.to_le_bytes().as_slice(),
        1_u32.to_le_bytes().as_slice(),
        device.to_le_bytes().as_slice(),
        1_u16.to_le_bytes().as_slice(),
        [0, 0, 0, 0].as_slice(),
        0_u32.to_le_bytes().as_slice(),
    ]
    .concat()
}
fn p_ungrab(_f: &mut NotifyFixture) -> Vec<u8> {
    passive_ungrab_body(4)
}
fn u_wildcard(_f: &mut NotifyFixture) -> Vec<u8> {
    passive_ungrab_body(1)
}
fn seed_other(f: &mut NotifyFixture, _device: u16) {
    super::access_input_support::xi_grab_device(f, OTHER.0, 2, ROOT_WINDOW.0, false, 1);
}
fn seed_owned(f: &mut NotifyFixture, _device: u16) {
    super::access_input_support::xi_grab_device(f, CLIENT.0, 2, ROOT_WINDOW.0, false, 1);
}
fn seed_sync(f: &mut NotifyFixture, _device: u16) {
    seed_xi2_grab(f, CLIENT, 2, 0, 1);
}
fn xi_already_grabbed(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert_eq!(runs[1].output.request_streams[0].1[8], 1);
    access_device::expected_device_denial(_row, runs)
}
fn cursor_use_precedes_grab(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let calls = &runs[1].calls;
    let cursor = calls
        .iter()
        .position(|call| {
            call.hook == super::extensions::ExtensionHook::Resource
                && call.mode == Some(AccessMode::USE)
                && call.target.is_some_and(|target| target.id == CURSOR)
        })
        .expect("cursor USE check in allow-all trace");
    let device = calls
        .iter()
        .position(|call| call.hook == super::extensions::ExtensionHook::Device)
        .expect("XIGrabDevice device check in allow-all trace");
    assert!(
        cursor < device,
        "cursor USE precedes XIGrabDevice device check"
    );
    access_device::expected_device_denial(_row, runs)
}

#[test]
fn xi2_grabs_use_effective_modes_and_devices() {
    // Mutations: count a slave's paired mode; FORCE a keyboard; use the button paired mode.
    let grab = AccessMode::GRAB;
    let freeze = grab | AccessMode::FREEZE;
    let cursor_force = freeze | AccessMode::FORCE;
    access_device::device_rows(&[
        xir!("G2 sync cursor", 51, seed_cursor, g_master, 2, cursor_force),
        xir!("G4 slave sync", 51, g_slave, 4, grab),
        xir!("G3 keyboard", 51, seed_cursor, g_keyboard, 3, freeze),
        xir!("P4 button", 54, p_button, 4, grab),
    ]);
}

#[test]
fn xi2_grab_device_checks_even_when_already_grabbed() {
    // Mutation: put GRAB inside the successful-status branch.
    let mut row = xir!("G2 already", 51, seed_other, g_async, 2, AccessMode::GRAB);
    row.expected_denial = Some(xi_already_grabbed);
    access_device::device_rows(&[row]);
}

#[test]
fn xi2_passive_grabs_and_ungrabs_handle_wildcards_and_unsupported_types() {
    // Mutations: check wildcard 1, skip device 0, check Enter or wildcard ungrab, or check after button retain.
    let freeze = AccessMode::GRAB | AccessMode::FREEZE;
    let grab = AccessMode::GRAB;
    access_device::device_rows(&[
        xir!("P1 own", 54, seed_passive, p_wildcard, 2, freeze),
        xir!("P0 all", 54, p_all, 0, grab),
        xir!(
            "P6 Enter",
            54,
            |f, _| register_physical_pointer(f),
            p_enter,
            u16::MAX,
            grab
        ),
        xir!("U1 wildcard", 55, u_wildcard, u16::MAX, grab),
    ]);
}

#[test]
fn xi2_passive_key_checks_once_before_removing_any_modifier() {
    // Mutations: ignore a key's paired mode, check once per modifier, or check after the first retain.
    let freeze = AccessMode::GRAB | AccessMode::FREEZE;
    access_device::device_rows(&[xir!("P3 3 mods", 54, seed_passive, p_many, 3, freeze)]);
}

#[test]
fn xi2_ungrab_and_allow_are_denied_before_their_effects() {
    // Mutations: check XIUngrabDevice after release, XIAllowEvents after thaw, or passive ungrab after removal.
    let attr = AccessMode::GET_ATTR;
    access_device::device_rows(&[
        xir!("U2 denied", 52, seed_owned, xi_thaw_body, 2, attr),
        xir!("A2 denied", 53, seed_sync, xi_thaw_body, 2, attr),
        xir!("P4 denied", 55, seed_passive, p_ungrab, 4, AccessMode::GRAB),
    ]);
}

#[test]
fn xi2_grab_checks_after_cursor_resource_validation() {
    // Mutation: move GRAB ahead of the cursor USE resource check.
    let cursor_force = AccessMode::GRAB | AccessMode::FORCE;
    let mut row = xir!(
        "G2 cursor order",
        51,
        seed_cursor,
        g_cursor,
        2,
        cursor_force
    );
    row.expected_denial = Some(cursor_use_precedes_grab);
    access_device::device_rows(&[row]);
}
