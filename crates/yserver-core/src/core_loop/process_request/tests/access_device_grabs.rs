use super::{
    access_device::{
        self, BodyBuilder, DeviceOutput, DeviceRow, DeviceRun, FixtureAction, core_opcodes,
        no_action,
    },
    access_notify_support::NotifyFixture,
};
use crate::{access::AccessMode, backend::CursorHandle, resources::ROOT_WINDOW};
use yserver_protocol::x11::{self, ClientId, ResourceId};

const CLIENT: ClientId = ClientId(1);
const OTHER: ClientId = ClientId(2);
const CURSOR: ResourceId = ResourceId(0x0051_0090);
const UNKNOWN_CURSOR: ResourceId = ResourceId(0x0051_0091);

fn pointer_body(cursor: ResourceId, pointer_mode: u8, keyboard_mode: u8) -> Vec<u8> {
    let mut body = ROOT_WINDOW.0.to_le_bytes().to_vec();
    body.extend_from_slice(&[0, 0, pointer_mode, keyboard_mode]);
    body.extend_from_slice(&0_u32.to_le_bytes());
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
    body.extend_from_slice(&[0, 0, pointer_mode, keyboard_mode]);
    body.extend_from_slice(&0_u32.to_le_bytes());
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
    let (opcode, body) = if device == 2 {
        (26, pointer_body(ResourceId(0), 1, 1))
    } else {
        (31, keyboard_body(1, 1))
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
    let mut row = access_device::row(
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
    assert_eq!(
        runs[0].output.request_streams[0].1[1],
        x11::error::BAD_CURSOR
    );
    runs[0].output.clone()
}
fn bad_access_precedence(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert_eq!(
        runs[0].output.request_streams[0].1[1],
        x11::error::BAD_ACCESS
    );
    runs[0].output.clone()
}

#[test]
fn core_grabs_check_device_modes_before_status_or_effects() {
    // Mutations: omit check, wrong master/mode, passive FORCE, late activation/cursor, wrong reply type/status,
    // success-only, ignored seed error, late passive retain, or check before cursor/conflict validation.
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
