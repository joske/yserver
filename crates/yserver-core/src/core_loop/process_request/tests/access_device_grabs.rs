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
use yserver_protocol::x11::{self, ClientId, ResourceId, xfixes};

const CLIENT: ClientId = ClientId(1);
const OTHER: ClientId = ClientId(2);
const CURSOR: ResourceId = ResourceId(0x0051_0090);
const UNKNOWN_CURSOR: ResourceId = ResourceId(0x0051_0091);
const UNKNOWN_WINDOW: ResourceId = ResourceId(0x0051_0092);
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
fn button_async_cursorless(f: &mut NotifyFixture) -> Vec<u8> {
    let mut body = btn_async(f);
    body[12..16].fill(0);
    body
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
#[test]
fn core_grabs_check_device_modes_before_status_or_effects() {
    // Mutations: omit/wrong hook, device or mode, late effects, status, seed, or precedence.
    let freeze = AccessMode::GRAB | AccessMode::FREEZE;
    let grab = AccessMode::GRAB;
    let pointer_force = AccessMode::GRAB | AccessMode::FORCE;
    let pointer_sync_force = freeze | AccessMode::FORCE;
    let mut bad_cursor = core_row("BadCursor", no_action, 26, pointer_bad, 2, pointer_force);
    bad_cursor.expected_calls.clear();
    bad_cursor.expected_denial = Some(bad_cursor_precedence);
    let mut conflict = core_row("conflict", btn_conflict, 28, btn_async, 2, pointer_force);
    // Mutation: moving GrabButton's check below the conflict reports BadAccess instead.
    conflict.expected_calls = vec![(CLIENT, 2, pointer_force, Some(core_opcodes(28)))];
    conflict.expected_denial = Some(access_device::expected_device_denial);
    let pointer_status = core_row("ptr status", active_setup, 26, ptr_async, 2, grab);
    let keyboard_status = core_row("kbd status", active_setup, 31, keyboard_async, 3, grab);
    access_device::device_rows(&[
        core_row("pointer", seed_cursor, 26, ptr_sync, 2, pointer_sync_force),
        core_row("keyboard", no_action, 31, keyboard_sync, 3, freeze),
        // Mutation: dropping FORCE for a cursor-bearing core GrabButton loses this mode bit.
        core_row(
            "button",
            button_regrab_setup,
            28,
            button_sync,
            2,
            pointer_sync_force,
        ),
        // Mutation: replace `cursor.0 != 0` with `true`; this row must stay GRAB-only.
        core_row(
            "button async cursorless",
            no_action,
            28,
            button_async_cursorless,
            2,
            grab,
        ),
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
fn xi_existence_row(
    name: &'static str,
    minor: u8,
    setup: FixtureAction,
    body: BodyBuilder,
    expected: fn(&DeviceRow, [&DeviceRun; 3]) -> DeviceOutput,
) -> DeviceRow {
    let mut row = xi_row(name, minor, setup, body, u16::MAX, AccessMode::GRAB);
    row.expected_denial = Some(expected);
    row
}
fn rrow(name: &'static str, setup: FixtureAction, body: BodyBuilder, device: u16) -> DeviceRow {
    xi_row(name, 61, setup, body, device, AccessMode::READ)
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
    let mut body = xi2_passive_body(4, 0, 1, 0, 1, &[0]);
    body[8..12].copy_from_slice(&CURSOR.0.to_le_bytes());
    body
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
fn p_focusin(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_passive_body(3, 3, 1, 1, 0, &[])
}
fn g_missing_window_cursor(_f: &mut NotifyFixture) -> Vec<u8> {
    let mut body = xi2_grab_body(2, UNKNOWN_CURSOR, 1, 1);
    body[..4].copy_from_slice(&UNKNOWN_WINDOW.0.to_le_bytes());
    body
}
fn g_missing_cursor(_f: &mut NotifyFixture) -> Vec<u8> {
    xi2_grab_body(2, UNKNOWN_CURSOR, 1, 1)
}
fn p_missing_window_cursor(f: &mut NotifyFixture) -> Vec<u8> {
    let mut body = p_missing_window(f);
    body[8..12].copy_from_slice(&UNKNOWN_CURSOR.0.to_le_bytes());
    body
}
fn p_missing_window(_f: &mut NotifyFixture) -> Vec<u8> {
    let mut body = xi2_passive_body(4, 0, 1, 1, 1, &[]);
    body[4..8].copy_from_slice(&UNKNOWN_WINDOW.0.to_le_bytes());
    body[8..12].copy_from_slice(&CURSOR.0.to_le_bytes());
    body
}
fn p_enter_missing_window(_f: &mut NotifyFixture) -> Vec<u8> {
    let mut body = xi2_passive_body(4, 2, 1, 1, 0, &[]);
    body[4..8].copy_from_slice(&UNKNOWN_WINDOW.0.to_le_bytes());
    body[8..12].copy_from_slice(&CURSOR.0.to_le_bytes());
    body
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
        3 => xi2_passive_body(3, 1, 1, 1, 24, &[2]),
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
    let reply = &runs[1].output.request_streams[0].1;
    assert_eq!(reply[0], 1, "reply type");
    assert_eq!(reply[8], 1, "AlreadyGrabbed status");
    access_device::expected_device_denial(_row, runs)
}
fn xi1_window_before_grab(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let calls = &runs[1].calls;
    let window = calls
        .iter()
        .position(|call| {
            call.hook == super::extensions::ExtensionHook::Resource
                && call.target.is_some_and(|target| {
                    target.id == ROOT_WINDOW && target.kind == crate::access::ResourceKind::Window
                })
                && call.mode == Some(AccessMode::SET_ATTR)
        })
        .expect("window SET_ATTR check in raw allow-all trace");
    let grab = calls
        .iter()
        .position(|call| {
            call.hook == super::extensions::ExtensionHook::Device
                && call.device == Some(4)
                && call.mode == Some(AccessMode::GRAB | AccessMode::FREEZE)
        })
        .expect("GrabDevice GRAB check in raw allow-all trace");
    assert!(window < grab, "window SET_ATTR precedes GrabDevice GRAB");
    access_device::expected_device_denial(row, runs)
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
fn passive_ungrab_device_precedes_window(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    use super::extensions::ExtensionHook::{Device, Resource};
    let calls = &runs[1].calls;
    let device = calls
        .iter()
        .position(|call| {
            call.hook == Device && call.device == Some(4) && call.mode == Some(AccessMode::GRAB)
        })
        .expect("passive ungrab GRAB check in allow-all trace");
    let window = calls
        .iter()
        .position(|call| {
            call.hook == Resource
                && call.mode == Some(AccessMode::SET_ATTR)
                && call.target.is_some_and(|target| {
                    target.id == ROOT_WINDOW && target.kind == crate::access::ResourceKind::Window
                })
        })
        .expect("window SET_ATTR check in allow-all trace");
    assert!(
        device < window,
        "Mutation: move passive ungrab GRAB below window SET_ATTR"
    );
    access_device::expected_device_denial(row, runs)
}

fn xi2_existence_error(
    row: &DeviceRow,
    runs: [&DeviceRun; 3],
    code: u8,
    value: u32,
    minor: u16,
) -> DeviceOutput {
    super::xi2::assert_xi_error(&runs[0].output.request_streams[0].1, code, value, minor);
    let mut expected = access_device::expected_device_denial(row, runs);
    expected.request_streams = runs[0].output.request_streams.clone();
    expected
}
fn xi_grab_bad_window(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    xi2_existence_error(row, runs, x11::error::BAD_WINDOW, UNKNOWN_WINDOW.0, 51)
}
fn xi_grab_bad_cursor(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    xi2_existence_error(row, runs, x11::error::BAD_CURSOR, UNKNOWN_CURSOR.0, 51)
}
fn xi_passive_bad_window(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    xi2_existence_error(row, runs, x11::error::BAD_WINDOW, UNKNOWN_WINDOW.0, 54)
}
fn xi_passive_bad_cursor(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    xi2_existence_error(row, runs, x11::error::BAD_CURSOR, UNKNOWN_CURSOR.0, 54)
}
fn passive_noop_success(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let reply = &runs[0].output.request_streams[0].1;
    assert_eq!(reply[0], 1, "FocusIn success reply type");
    runs[0].output.clone()
}

#[test]
fn xi2_grabs_use_effective_modes_and_devices() {
    // Mutations: count a slave's paired mode; FORCE a keyboard or a passive button with a cursor; use the button paired mode.
    let grab = AccessMode::GRAB;
    let freeze = grab | AccessMode::FREEZE;
    let cursor_force = freeze | AccessMode::FORCE;
    access_device::device_rows(&[
        xir!("G2 sync cursor", 51, seed_cursor, g_master, 2, cursor_force),
        xir!("G4 slave sync", 51, g_slave, 4, grab),
        xir!("G3 keyboard", 51, seed_cursor, g_keyboard, 3, freeze),
        xir!("P4 button", 54, seed_cursor, p_button, 4, grab),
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
    // Mutations: check wildcard 1, skip device 0, check Enter or wildcard ungrab, check after button retain,
    // or report BadCursor(0) for the valid FocusIn no-op.
    let freeze = AccessMode::GRAB | AccessMode::FREEZE;
    let grab = AccessMode::GRAB;
    let mut focus_in = xir!("P3 FocusIn", 54, p_focusin, u16::MAX, grab);
    focus_in.expected_denial = Some(passive_noop_success);
    access_device::device_rows(&[
        focus_in,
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
fn xi2_grabs_report_missing_resources_in_xorg_order() {
    // Mutations: check active cursor before window, skip existence without policy,
    // move device denial first, use a wrong minor, or store either grab before error.
    let both_missing = xi_existence_row(
        "G2 missing window and cursor",
        51,
        no_action,
        g_missing_window_cursor,
        xi_grab_bad_window,
    );
    let cursor_missing = xi_existence_row(
        "G2 missing cursor",
        51,
        no_action,
        g_missing_cursor,
        xi_grab_bad_cursor,
    );

    // Mutations: window before cursor, type-gated existence, or device-first; Enter must still BadWindow.
    let both_missing_passive = xi_existence_row(
        "P4 missing window and cursor",
        54,
        no_action,
        p_missing_window_cursor,
        xi_passive_bad_cursor,
    );
    let window_missing_passive = xi_existence_row(
        "P4 missing window",
        54,
        seed_cursor,
        p_missing_window,
        xi_passive_bad_window,
    );
    let enter_window_missing = xi_existence_row(
        "P4 Enter missing window",
        54,
        seed_cursor,
        p_enter_missing_window,
        xi_passive_bad_window,
    );
    access_device::device_rows(&[
        both_missing,
        cursor_missing,
        both_missing_passive,
        window_missing_passive,
        enter_window_missing,
    ]);
}

#[test]
fn xi2_passive_key_checks_once_before_removing_any_modifier() {
    // Mutations: ignore paired mode, check per modifier, or move GRAB after the first retain, replacing the async seed.
    let freeze = AccessMode::GRAB | AccessMode::FREEZE;
    access_device::device_rows(&[xir!("P3 3 mods", 54, seed_passive, p_many, 3, freeze)]);
}

#[test]
fn xi2_ungrab_and_allow_are_denied_before_their_effects() {
    // Mutations: check XIUngrabDevice after release, XIAllowEvents after thaw, or passive ungrab after removal.
    let attr = AccessMode::GET_ATTR;
    let mut passive_ungrab = xir!("P4 denied", 55, seed_passive, p_ungrab, 4, AccessMode::GRAB);
    passive_ungrab.expected_denial = Some(passive_ungrab_device_precedes_window);
    access_device::device_rows(&[
        xir!("U2 denied", 52, seed_owned, xi_thaw_body, 2, attr),
        xir!("A2 denied", 53, seed_sync, xi_thaw_body, 2, attr),
        passive_ungrab,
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

const XI1_GRAB_DEVICE: u8 = 13;
const XI1_UNGRAB_DEVICE: u8 = 14;
const XI1_GRAB_DEVICE_KEY: u8 = 15;
const XI1_UNGRAB_DEVICE_KEY: u8 = 16;
const XI1_GRAB_DEVICE_BUTTON: u8 = 17;
const XI1_UNGRAB_DEVICE_BUTTON: u8 = 18;
const XI1_ALLOW_DEVICE_EVENTS: u8 = 19;

fn xi1_class(device: u8, event: u8) -> u32 {
    (u32::from(device) << 8) | u32::from(event)
}
fn xi1_key_press_class(device: u8) -> u32 {
    xi1_class(
        device,
        crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET,
    )
}
fn xi1_button_press_class(device: u8) -> u32 {
    xi1_class(
        device,
        crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET,
    )
}
fn xi1_device_grab_body(device: u8, this_mode: u8, other_mode: u8, classes: &[u32]) -> Vec<u8> {
    let mut body = Vec::with_capacity(16 + classes.len() * 4);
    body.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes());
    body.extend_from_slice(&u16::try_from(classes.len()).unwrap().to_le_bytes());
    body.extend_from_slice(&[this_mode, other_mode, 0, device, 0, 0]);
    for class in classes {
        body.extend_from_slice(&class.to_le_bytes());
    }
    body
}
fn xi1_key_grab_body(
    device: u8,
    modifier_device: u8,
    key: u8,
    this_mode: u8,
    other_mode: u8,
    classes: &[u32],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(16 + classes.len() * 4);
    body.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
    body.extend_from_slice(&u16::try_from(classes.len()).unwrap().to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    body.extend_from_slice(&[modifier_device, device, key, this_mode, other_mode, 0, 0, 0]);
    for class in classes {
        body.extend_from_slice(&class.to_le_bytes());
    }
    body
}
fn xi1_button_grab_body(
    device: u8,
    modifier_device: u8,
    button: u8,
    this_mode: u8,
    other_mode: u8,
    classes: &[u32],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(16 + classes.len() * 4);
    body.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
    body.extend_from_slice(&[device, modifier_device]);
    body.extend_from_slice(&u16::try_from(classes.len()).unwrap().to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes());
    body.extend_from_slice(&[this_mode, other_mode, button, 0, 0, 0]);
    for class in classes {
        body.extend_from_slice(&class.to_le_bytes());
    }
    body
}
fn xi1_ungrab_device_body(device: u8) -> Vec<u8> {
    [0_u32.to_le_bytes().as_slice(), &[device, 0, 0, 0]].concat()
}
fn xi1_ungrab_key_body(device: u8, modifier_device: u8) -> Vec<u8> {
    [
        ROOT_WINDOW.0.to_le_bytes().as_slice(),
        0_u16.to_le_bytes().as_slice(),
        &[modifier_device, 24, device, 0, 0, 0],
    ]
    .concat()
}
fn xi1_ungrab_button_body(device: u8, modifier_device: u8) -> Vec<u8> {
    [
        ROOT_WINDOW.0.to_le_bytes().as_slice(),
        0_u16.to_le_bytes().as_slice(),
        &[modifier_device, 1, device, 0, 0, 0],
    ]
    .concat()
}
fn xi1_allow_body(mode: u8, device: u8) -> Vec<u8> {
    [0_u32.to_le_bytes().as_slice(), &[mode, device, 0, 0]].concat()
}
fn xi1_call(device: u16, mode: AccessMode, minor: u8) -> access_device::DeviceCall {
    (CLIENT, device, mode, Some(xi_opcodes(minor)))
}
fn g_xi1_device(_f: &mut NotifyFixture) -> Vec<u8> {
    xi1_device_grab_body(4, 1, 0, &[xi1_button_press_class(4)])
}
fn g_xi1_device_this_sync(_f: &mut NotifyFixture) -> Vec<u8> {
    xi1_device_grab_body(4, 0, 1, &[xi1_button_press_class(4)])
}
fn g_xi1_device_async_empty(_f: &mut NotifyFixture) -> Vec<u8> {
    xi1_device_grab_body(4, 1, 1, &[])
}
fn g_xi1_key(_f: &mut NotifyFixture) -> Vec<u8> {
    xi1_key_grab_body(
        5,
        3,
        24,
        1,
        0,
        &[
            xi1_key_press_class(4),
            xi1_key_press_class(5),
            xi1_key_press_class(5),
        ],
    )
}
fn g_xi1_key_this_sync(_f: &mut NotifyFixture) -> Vec<u8> {
    xi1_key_grab_body(5, 3, 24, 0, 1, &[xi1_key_press_class(5)])
}
fn g_xi1_button(_f: &mut NotifyFixture) -> Vec<u8> {
    xi1_button_grab_body(
        4,
        3,
        1,
        0,
        1,
        &[
            xi1_key_press_class(5),
            xi1_button_press_class(4),
            xi1_button_press_class(4),
        ],
    )
}
fn g_xi1_button_other_sync(_f: &mut NotifyFixture) -> Vec<u8> {
    xi1_button_grab_body(4, 3, 1, 1, 0, &[xi1_button_press_class(4)])
}
fn seed_xi1_active_other(f: &mut NotifyFixture, _device: u16) {
    super::access_input_support::grab_xi1_device(f, OTHER.0, ROOT_WINDOW.0, 4, false);
}
fn seed_xi1_active_owned(f: &mut NotifyFixture, _device: u16) {
    super::access_input_support::grab_xi1_device(f, CLIENT.0, ROOT_WINDOW.0, 4, false);
}
fn seed_xi1_active_sync(f: &mut NotifyFixture, _device: u16) {
    super::access_input_support::grab_xi1_device(f, CLIENT.0, ROOT_WINDOW.0, 4, true);
}
fn seed_xi1_key(f: &mut NotifyFixture, client: ClientId) {
    let body = xi1_key_grab_body(5, 3, 24, 1, 1, &[xi1_key_press_class(5)]);
    super::access_input_support::send(f, client.0, XI_MAJOR, XI1_GRAB_DEVICE_KEY, &body);
}
fn seed_xi1_button(f: &mut NotifyFixture, client: ClientId) {
    let body = xi1_button_grab_body(4, 3, 1, 1, 1, &[xi1_button_press_class(4)]);
    super::access_input_support::send(f, client.0, XI_MAJOR, XI1_GRAB_DEVICE_BUTTON, &body);
}
fn seed_xi1_key_owned(f: &mut NotifyFixture, _device: u16) {
    seed_xi1_key(f, CLIENT);
}
fn seed_xi1_button_owned(f: &mut NotifyFixture, _device: u16) {
    seed_xi1_button(f, CLIENT);
}
fn seed_xi1_key_other(f: &mut NotifyFixture, _device: u16) {
    seed_xi1_key(f, OTHER);
}
fn xi1_bad_class_precedence(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert_eq!(
        runs[0].output.request_streams[0].1[1],
        crate::nested::XI2_FIRST_ERROR + 4,
        "invalid XI1 class returns BadClass"
    );
    runs[0].output.clone()
}
fn xi1_bad_device_precedence(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert_eq!(
        runs[0].output.request_streams[0].1[1],
        crate::nested::XI2_FIRST_ERROR,
        "invalid modifier device returns XI BadDevice"
    );
    access_device::expected_device_denial(row, runs)
}
fn xi1_bad_value_precedence(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert_eq!(
        runs[0].output.request_streams[0].1[1],
        x11::error::BAD_VALUE,
        "invalid allow mode returns BadValue"
    );
    access_device::expected_device_denial(row, runs)
}

#[test]
fn xi1_grabs_check_modes_before_status_and_keep_owned_passive_grabs() {
    // Mutations: ignore either synchronous mode, move GRAB before window SET_ATTR, use the modifier device, check only successful status, report Success instead of AlreadyGrabbed, or corrupt the reply type.
    let freeze = AccessMode::GRAB | AccessMode::FREEZE;
    let use4 = xi1_call(4, AccessMode::USE, XI1_GRAB_DEVICE);
    let use5_key = xi1_call(5, AccessMode::USE, XI1_GRAB_DEVICE_KEY);
    let use4_button = xi1_call(4, AccessMode::USE, XI1_GRAB_DEVICE_BUTTON);
    let mut active = xir!("XI1 device sync", XI1_GRAB_DEVICE, g_xi1_device, 4, freeze);
    active.expected_calls = vec![use4, xi1_call(4, freeze, XI1_GRAB_DEVICE)];
    active.expected_denial = Some(xi1_window_before_grab);
    let mut active_this_sync = xir!(
        "XI1 device this-mode sync",
        XI1_GRAB_DEVICE,
        g_xi1_device_this_sync,
        4,
        freeze
    );
    active_this_sync.expected_calls = vec![use4, xi1_call(4, freeze, XI1_GRAB_DEVICE)];
    let mut key = xi_row(
        "XI1 key re-grab",
        XI1_GRAB_DEVICE_KEY,
        seed_xi1_key_owned,
        g_xi1_key,
        5,
        freeze,
    );
    key.expected_calls = vec![use5_key, xi1_call(5, freeze, XI1_GRAB_DEVICE_KEY)];
    let mut key_this_sync = xir!(
        "XI1 key this-mode sync",
        XI1_GRAB_DEVICE_KEY,
        g_xi1_key_this_sync,
        5,
        freeze
    );
    key_this_sync.expected_calls = vec![use5_key, xi1_call(5, freeze, XI1_GRAB_DEVICE_KEY)];
    let mut button = xi_row(
        "XI1 button re-grab",
        XI1_GRAB_DEVICE_BUTTON,
        seed_xi1_button_owned,
        g_xi1_button,
        4,
        freeze,
    );
    button.expected_calls = vec![use4_button, xi1_call(4, freeze, XI1_GRAB_DEVICE_BUTTON)];
    let mut button_other_sync = xir!(
        "XI1 button other-mode sync",
        XI1_GRAB_DEVICE_BUTTON,
        g_xi1_button_other_sync,
        4,
        freeze
    );
    button_other_sync.expected_calls =
        vec![use4_button, xi1_call(4, freeze, XI1_GRAB_DEVICE_BUTTON)];
    let mut status = xir!(
        "XI1 device already grabbed",
        XI1_GRAB_DEVICE,
        seed_xi1_active_other,
        g_xi1_device_async_empty,
        4,
        AccessMode::GRAB
    );
    status.expected_denial = Some(xi_already_grabbed);
    access_device::device_rows(&[
        active,
        active_this_sync,
        key,
        key_this_sync,
        button,
        button_other_sync,
        status,
    ]);
}

#[test]
fn xi1_class_use_is_interleaved_deduplicated_and_limited_to_contributing_classes() {
    // Mutations: return BadDevice instead of BadClass for invalid-first, move USE after/before validation, remove dedup from either passive loop, or check zero-mask/foreign classes.
    let use5 = xi1_call(5, AccessMode::USE, XI1_GRAB_DEVICE);
    let mut denied_first = xir!(
        "XI1 class USE before invalid class",
        XI1_GRAB_DEVICE,
        |_f| xi1_device_grab_body(
            5,
            1,
            1,
            &[
                xi1_key_press_class(5),
                xi1_key_press_class(5),
                xi1_key_press_class(7),
            ],
        ),
        5,
        AccessMode::USE
    );
    denied_first.expected_calls = vec![use5];
    let mut invalid_first = xir!(
        "XI1 invalid class before denied USE",
        XI1_GRAB_DEVICE,
        |_f| xi1_device_grab_body(5, 1, 1, &[xi1_key_press_class(7), xi1_key_press_class(5)],),
        5,
        AccessMode::USE
    );
    invalid_first.expected_calls.clear();
    invalid_first.expected_denial = Some(xi1_bad_class_precedence);
    let mut zero_mask = xir!(
        "XI1 zero-mask class",
        XI1_GRAB_DEVICE,
        |_f| xi1_device_grab_body(5, 1, 1, &[xi1_class(5, 0xff)]),
        5,
        AccessMode::GRAB
    );
    zero_mask.expected_calls = vec![xi1_call(5, AccessMode::GRAB, XI1_GRAB_DEVICE)];

    let use5_key = xi1_call(5, AccessMode::USE, XI1_GRAB_DEVICE_KEY);
    let mut key_order = xir!(
        "XI1 passive key USE before invalid class",
        XI1_GRAB_DEVICE_KEY,
        |_f| xi1_key_grab_body(
            5,
            3,
            24,
            0,
            1,
            &[xi1_key_press_class(5), xi1_key_press_class(7)],
        ),
        5,
        AccessMode::USE
    );
    key_order.expected_calls = vec![use5_key];
    let use4_button = xi1_call(4, AccessMode::USE, XI1_GRAB_DEVICE_BUTTON);
    let mut button_order = xir!(
        "XI1 passive button USE before invalid class",
        XI1_GRAB_DEVICE_BUTTON,
        |_f| xi1_button_grab_body(
            4,
            3,
            1,
            0,
            1,
            &[xi1_button_press_class(4), xi1_button_press_class(7)],
        ),
        4,
        AccessMode::USE
    );
    button_order.expected_calls = vec![use4_button];
    access_device::device_rows(&[
        denied_first,
        invalid_first,
        zero_mask,
        key_order,
        button_order,
    ]);
}

#[test]
fn xi1_ungrabs_and_allow_check_before_changing_grab_state() {
    // Mutations: check after release/thaw, check a modifier device, or validate modifiers/mode before the device check.
    let mut invalid_key_modifier = xir!(
        "XI1 ungrab key check before invalid modifier",
        XI1_UNGRAB_DEVICE_KEY,
        seed_xi1_key_owned,
        |_f| xi1_ungrab_key_body(5, 7),
        5,
        AccessMode::GRAB
    );
    invalid_key_modifier.expected_denial = Some(xi1_bad_device_precedence);
    let mut invalid_button_modifier = xir!(
        "XI1 ungrab button check before invalid modifier",
        XI1_UNGRAB_DEVICE_BUTTON,
        seed_xi1_button_owned,
        |_f| xi1_ungrab_button_body(4, 7),
        4,
        AccessMode::GRAB
    );
    invalid_button_modifier.expected_denial = Some(xi1_bad_device_precedence);
    let mut invalid_allow_mode = xir!(
        "XI1 allow check before invalid mode",
        XI1_ALLOW_DEVICE_EVENTS,
        seed_xi1_active_sync,
        |_f| xi1_allow_body(0xff, 4),
        4,
        AccessMode::GET_ATTR
    );
    invalid_allow_mode.expected_denial = Some(xi1_bad_value_precedence);
    access_device::device_rows(&[
        xir!(
            "XI1 ungrab device denied",
            XI1_UNGRAB_DEVICE,
            seed_xi1_active_owned,
            |_f| xi1_ungrab_device_body(4),
            4,
            AccessMode::GET_ATTR
        ),
        xir!(
            "XI1 ungrab key denied",
            XI1_UNGRAB_DEVICE_KEY,
            seed_xi1_key_owned,
            |_f| xi1_ungrab_key_body(5, 3),
            5,
            AccessMode::GRAB
        ),
        xir!(
            "XI1 ungrab button denied",
            XI1_UNGRAB_DEVICE_BUTTON,
            seed_xi1_button_owned,
            |_f| xi1_ungrab_button_body(4, 3),
            4,
            AccessMode::GRAB
        ),
        xir!(
            "XI1 allow denied before thaw",
            XI1_ALLOW_DEVICE_EVENTS,
            seed_xi1_active_sync,
            |_f| xi1_allow_body(0, 4),
            4,
            AccessMode::GET_ATTR
        ),
        invalid_key_modifier,
        invalid_button_modifier,
        invalid_allow_mode,
    ]);
}

#[test]
fn xi1_passive_device_denial_precedes_foreign_grab_conflict() {
    // Mutation: moving either XI1 passive check below conflict returns BadAccess first.
    let use5 = xi1_call(5, AccessMode::USE, XI1_GRAB_DEVICE_KEY);
    // Mutation: putting GrabDeviceKey's check after conflict drops this GRAB call.
    let mut key = xir!(
        "XI1 key foreign conflict",
        XI1_GRAB_DEVICE_KEY,
        seed_xi1_key_other,
        |_f| xi1_key_grab_body(5, 3, 24, 1, 1, &[xi1_key_press_class(5)]),
        5,
        AccessMode::GRAB
    );
    key.expected_calls = vec![use5, xi1_call(5, AccessMode::GRAB, XI1_GRAB_DEVICE_KEY)];
    key.expected_denial = Some(access_device::expected_device_denial);

    let use4 = xi1_call(4, AccessMode::USE, XI1_GRAB_DEVICE_BUTTON);
    // Mutation: putting GrabDeviceButton's check after conflict drops this GRAB call.
    let mut button = xir!(
        "XI1 button foreign conflict",
        XI1_GRAB_DEVICE_BUTTON,
        |f, _device| seed_xi1_button(f, OTHER),
        |_f| xi1_button_grab_body(4, 3, 1, 1, 1, &[xi1_button_press_class(4)]),
        4,
        AccessMode::GRAB
    );
    button.expected_calls = vec![use4, xi1_call(4, AccessMode::GRAB, XI1_GRAB_DEVICE_BUTTON)];
    button.expected_denial = Some(access_device::expected_device_denial);
    access_device::device_rows(&[key, button]);
}

const XFIXES_MAJOR: u8 = crate::nested::XFIXES_MAJOR_OPCODE;
const XFIXES_CREATE: RequestOpcodes = RequestOpcodes {
    major: XFIXES_MAJOR,
    minor: xfixes::CREATE_POINTER_BARRIER,
};
fn xrow(name: &'static str, body: BodyBuilder, device: u16) -> DeviceRow {
    row(
        name,
        negotiate_xfixes5,
        XFIXES_CREATE,
        body,
        device,
        AccessMode::READ,
        no_action,
    )
}
fn xi_barrier_body(_f: &mut NotifyFixture, devices: &[u16]) -> Vec<u8> {
    let mut body = vec![
        0, 1, 0x51, 0, 0, 1, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    body.extend_from_slice(&(devices.len() as u16).to_le_bytes());
    body.extend(devices.iter().flat_map(|device| device.to_le_bytes()));
    body.resize(body.len().div_ceil(4) * 4, 0);
    body
}
fn negotiate_xfixes5(f: &mut NotifyFixture, _device: u16) {
    f.dispatch(
        CLIENT,
        1,
        XFIXES_MAJOR,
        xfixes::QUERY_VERSION,
        &[5, 0, 0, 0, 0, 0, 0, 0],
    );
}

#[test]
fn pointer_barrier_create_checks_once_after_each_device_validates() {
    // Mutations: check an empty list, repeat, skip aliases, defer, check before validation, or report a wrong BadDevice value.
    let mut invalid_first = xrow("invalid first", |f| xi_barrier_body(f, &[5, 2]), 5);
    invalid_first.expected_calls.clear();
    invalid_first.denial.device_mode = None;
    invalid_first.expected_wire_error = Some((crate::nested::XI2_FIRST_ERROR, 5));
    access_device::device_rows(&[
        xrow("device 2", |f| xi_barrier_body(f, &[2]), 2),
        xrow("empty", |f| xi_barrier_body(f, &[]), u16::MAX),
        xrow("aliases", |f| xi_barrier_body(f, &[1, 1]), 2),
        invalid_first,
        xrow("alias invalid", |f| xi_barrier_body(f, &[0, 5]), 2),
    ]);
}

const BARRIER_ONE: u32 = 0x0051_00b1;
const BARRIER_TWO: u32 = 0x0051_00b2;
const EVENT_ONE: u32 = 0x1101;
const EVENT_TWO: u32 = 0x2202;

fn barrier_release_setup(f: &mut NotifyFixture, _device: u16) {
    let mut barrier = crate::server::PointerBarrier {
        owner: CLIENT,
        window: ROOT_WINDOW,
        x1: 0,
        y1: 0,
        x2: 100,
        y2: 0,
        directions: 0,
        devices: Vec::new(),
        hit: false,
        seen: false,
        event_id: EVENT_ONE,
        release_event_id: 0,
        last_timestamp: 0,
    };
    f.state
        .pointer_barriers
        .insert(BARRIER_ONE, barrier.clone());
    barrier.event_id = EVENT_TWO;
    f.state.pointer_barriers.insert(BARRIER_TWO, barrier);
}
fn release_entries(_f: &mut NotifyFixture) -> Vec<u8> {
    [
        3, 0, 0, 0, 0, 0, 0, 0, 0xb1, 0, 0x51, 0, 1, 0x11, 0, 0, 1, 0, 0, 0, 0xb2, 0, 0x51, 0, 2,
        0x22, 0, 0, 2, 0, 0, 0, 0xb1, 0, 0x51, 0, 1, 0x11, 0, 0,
    ]
    .to_vec()
}
fn release_invalid_device(f: &mut NotifyFixture) -> Vec<u8> {
    let mut body = release_entries(f);
    body[..6].copy_from_slice(&[1, 0, 0, 0, 5, 0]);
    body[..16].to_vec()
}
fn second_barrier_release_denied(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let mut expected = access_device::expected_device_denial(row, runs);
    expected.barriers[0].1 = EVENT_ONE;
    use super::extensions::ExtensionHook::{Device, Dispatch, Resource};
    let calls: Vec<_> = runs[2]
        .calls
        .iter()
        .filter(|call| call.hook != Dispatch)
        .collect();
    // Mutation: check B2's resource after denying the second device check.
    assert_eq!(
        calls.iter().map(|call| call.hook).collect::<Vec<_>>(),
        [Device, Resource, Device],
        "denied release must stop after the second device check"
    );
    assert_eq!(
        calls[1].target.as_ref().map(|target| target.id.0),
        Some(BARRIER_ONE),
        "middle resource hook targets BARRIER_ONE"
    );
    expected
}

#[test]
fn barrier_release_checks_each_entry_before_its_resource_and_write() {
    // Mutations: preflight entries, check after write/resource lookup, deduplicate aliases, skip aliases, check before id validation, or after a missing barrier lookup.
    let mut row = rrow("release", barrier_release_setup, release_entries, 2);
    let device_call = (CLIENT, 2, AccessMode::READ, Some(xi_opcodes(61)));
    row.expected_calls = vec![device_call; 3];
    row.expected_denied_calls = Some(vec![device_call; 2]);
    row.denial.deny_matching_device_call = Some(1);
    row.expected_denial = Some(second_barrier_release_denied);
    access_device::device_rows(&[
        row,
        rrow("invalid id", no_action, release_invalid_device, u16::MAX),
        rrow("missing barrier", no_action, release_entries, 2),
    ]);
}

fn hrow(name: &'static str, body: BodyBuilder, device: u16, mode: AccessMode) -> DeviceRow {
    xi_row(name, 43, no_action, body, device, mode)
}
macro_rules! hierarchy_body_fn {
    ($name:ident, $record:expr) => {
        fn $name(_f: &mut NotifyFixture) -> Vec<u8> {
            super::xi2::xi_hierarchy_body(1, &[&$record])
        }
    };
}
hierarchy_body_fn!(add_master_body, [1, 0, 2, 0, 0, 0, 0, 0]);
hierarchy_body_fn!(remove_master4, super::xi2::remove_master_change(4, 1));
hierarchy_body_fn!(attach_slave4, super::xi2::le_u16s(&[3, 2, 4, 2]));
hierarchy_body_fn!(detach_slave4, super::xi2::le_u16s(&[4, 2, 4, 0]));
hierarchy_body_fn!(attach_unknown, super::xi2::le_u16s(&[3, 2, 99, 2]));
hierarchy_body_fn!(remove_unknown, super::xi2::remove_master_change(99, 1));
hierarchy_body_fn!(remove_bad_mode, super::xi2::remove_master_change(4, 0));

#[test]
fn hierarchy_checks_only_valid_operands_after_return_mode_validation() {
    // Mutations: truncate a record, check after BadDevice, check invalid ids/AddMaster, omit an arm, use wrong mode/order, clear value 4, or return BadLength.
    const DESTROY: AccessMode = AccessMode::DESTROY;
    const MANAGE: AccessMode = AccessMode::MANAGE;
    let mut remove = hrow("Remove slave", remove_master4, 4, DESTROY);
    remove.expected_wire_error = Some((crate::nested::XI2_FIRST_ERROR, 4));
    let mut bad_mode = hrow("bad mode", remove_bad_mode, u16::MAX, DESTROY);
    bad_mode.expected_wire_error = Some((x11::error::BAD_VALUE, 0));
    access_device::device_rows(&[
        remove,
        hrow("Attach", attach_slave4, 4, MANAGE),
        hrow("Detach", detach_slave4, 4, MANAGE),
        hrow("unknown attach", attach_unknown, u16::MAX, MANAGE),
        hrow("unknown", remove_unknown, u16::MAX, DESTROY),
        hrow("Add", add_master_body, u16::MAX, MANAGE),
        bad_mode,
    ]);
}
