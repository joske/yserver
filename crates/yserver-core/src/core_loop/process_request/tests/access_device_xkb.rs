use super::{
    access_device::{self, DeviceOutput, DeviceRow, DeviceRun, no_action, row},
    access_notify_support::NotifyFixture,
};
use crate::{
    access::{AccessMode, RequestOpcodes},
    backend::{XkbSetEvent, XkbSetOutcome},
    resources::ROOT_WINDOW,
};
use yserver_protocol::x11::{self, ClientId};

const CLIENT: ClientId = ClientId(1);
const XKB: u8 = 136;
const XKB_ERROR: u8 = 93;
const NONE: u16 = u16::MAX;

fn body_len(device: u16, len: usize) -> Vec<u8> {
    let mut b = vec![0; len];
    b[..2].copy_from_slice(&device.to_le_bytes());
    b
}
#[rustfmt::skip]
macro_rules! body_fn {
    ($name:ident, $device:expr, $len:expr;) => { fn $name(_: &mut NotifyFixture) -> Vec<u8> { body_len($device, $len) } };
    ($name:ident, $device:expr, $len:expr, $b:ident; $($edit:expr),* $(,)?) => { fn $name(_: &mut NotifyFixture) -> Vec<u8> { let mut $b = body_len($device, $len); $($edit;)* $b } };
}
#[rustfmt::skip]
body_fn!(body, 0x0100, 4;);
body_fn!(body8, 0x0100, 8;);
body_fn!(body24, 0x0100, 24;);
body_fn!(body96, 0x0100, 96;);
body_fn!(state_id1, 1, 4;);
body_fn!(state_slave, crate::xinput::DEVICEID_XTEST_KEYBOARD, 4;);
body_fn!(state_pointer, 0x0200, 4;);
body_fn!(state_default_xi, 0x0400, 4;);
body_fn!(named_indicator, 0x0400, 12;);
body_fn!(set_named_indicator, 0x0400, 28;);
body_fn!(device_info_pointer, 0x0200, 12;);
body_fn!(device_info_default_xi, 0x0400, 12;);
body_fn!(set_device_info_pointer, 0x0200, 8;);
body_fn!(flags_xtest_pointer, crate::xinput::DEVICEID_XTEST_POINTER, 24, b; b[4] = 1, b[8] = 1);
body_fn!(flags_missing, 200, 24, b; b[4] = 1, b[8] = 1);
body_fn!(bad_use_extension, 0x0100, 8;);
body_fn!(bad_bell, 0x0100, 28;);
body_fn!(bad_state, 0x0100, 8;);
body_fn!(bad_latch, 0x0100, 16;);
body_fn!(bad_controls, 0x0100, 8;);
body_fn!(bad_set_controls, 0x0100, 100;);
body_fn!(bad_map, 0x0100, 28;);
body_fn!(bad_compat_map, 0x0100, 12;);
body_fn!(bad_indicator_state, 0x0100, 8;);
body_fn!(bad_indicator_map, 0x0100, 12;);
body_fn!(bad_named_indicator, 0x0100, 16;);
body_fn!(bad_set_named_indicator, 0x0100, 32;);
body_fn!(bad_names, 0x0100, 12;);
body_fn!(bad_geometry, 0x0100, 12;);
body_fn!(bad_device_info, 0x0100, 16;);
body_fn!(bad_forwarded_flags, 0x0100, 28;);
fn empty_body(_: &mut NotifyFixture) -> Vec<u8> {
    Vec::new()
}
body_fn!(short_latch, 0, 8;);
body_fn!(use_extension, 1, 4;);
#[rustfmt::skip]
body_fn!(select, 0x0100, 12, b; b[2] = 4, b[6] = 4);
body_fn!(select_pointer, 0x0200, 12, b; b[2] = 4, b[6] = 4);
body_fn!(bell, 0x0200, 24, b; b[20..24].copy_from_slice(&ROOT_WINDOW.0.to_le_bytes()));
body_fn!(latch, 0x0100, 12, b; b[2..6].copy_from_slice(&[0x10, 0x10, 1, 2]));
body_fn!(latch_pointer, 0x0200, 12, b; b[2..6].copy_from_slice(&[0x10, 0x10, 1, 2]));
#[rustfmt::skip]
body_fn!(controls, 0x0100, 96, b; b[20] = 1, b[28] = 1, b[32..34].copy_from_slice(&500_u16.to_le_bytes()), b[34..36].copy_from_slice(&30_u16.to_le_bytes()));
body_fn!(kbd_load, 0x0100, 96, b; b[6] = 1);
body_fn!(flags, 0x0100, 24, b; b[4] = 1, b[8] = 1);
body_fn!(flags_slave, crate::xinput::DEVICEID_XTEST_KEYBOARD, 24, b; b[4] = 1, b[8] = 1);
body_fn!(flags_pointer, 0x0200, 24, b; b[4] = 1, b[8] = 1);
body_fn!(flags_bad_mask, 0x0100, 24, b; b[4] = 0x20);

fn init(f: &mut NotifyFixture, _: u16) {
    f.backend.xkb_info_result = Some((XKB, 85, XKB_ERROR));
    super::access_input_support::xkb_request(f, CLIENT.0, XKB, 0, &[1, 0, 0, 0]);
}
fn init_setmap(f: &mut NotifyFixture, d: u16) {
    init(f, d);
    f.backend.xkb_set_outcome = Some(XkbSetOutcome {
        error: None,
        events: vec![XkbSetEvent::Repeats(vec![(8, false)])],
    });
}
fn init_kbd(f: &mut NotifyFixture, d: u16) {
    init(f, d);
    let mut reply = vec![0; 32];
    reply[0] = 1;
    f.backend.kbd_by_name_result =
        Some((reply, Some(super::access_xkb_notify::new_keyboard_info())));
}
fn init_local_flags(f: &mut NotifyFixture, d: u16) {
    init(f, d);
    f.backend = std::mem::take(&mut f.backend).with_per_client_flags_in_core();
}

#[rustfmt::skip]
macro_rules! pcf_mode { () => { AccessMode::GET_ATTR | AccessMode::SET_ATTR }; }
#[rustfmt::skip]
macro_rules! xrow { ($n:expr,$m:expr,$b:expr,$d:expr,$a:expr,$s:expr) => { row($n,$s,RequestOpcodes{major:XKB,minor:$m},$b,$d,$a,no_action) }; }
#[rustfmt::skip]
macro_rules! nrow { ($n:expr,$m:expr,$a:expr,$b:expr,$s:expr) => { xrow!($n,$m,$b,NONE,$a,$s) }; }
#[rustfmt::skip]
macro_rules! bad_length_row { ($n:expr,$m:expr,$b:expr) => {{ let mut r = nrow!($n,$m,AccessMode::USE,$b,init); r.expected_wire_error = Some((x11::error::BAD_LENGTH, 0)); r }}; }

fn bad_length_frame(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let mut expected = [0; 32];
    expected[1] = x11::error::BAD_LENGTH;
    expected[2..4].copy_from_slice(&11_u16.to_le_bytes());
    expected[8..10].copy_from_slice(&3_u16.to_le_bytes());
    expected[10] = XKB;
    assert_eq!(runs[0].output.request_streams[0].1, expected);
    runs[0].output.clone()
}

fn set_map_success(r: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    // Mutation: reject SetMap bodies whose length is not exactly its 32-byte minimum.
    assert!(
        runs[0]
            .output
            .request_streams
            .iter()
            .all(|(_, bytes)| bytes.is_empty()),
        "Mutation: exact-32 SetMap check rejects a valid longer body"
    );
    access_device::expected_device_denial(r, runs)
}

fn bell_order(r: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let c = &runs[1].calls;
    assert!(
        !c.iter().any(|x| {
            x.hook == super::extensions::ExtensionHook::Resource
                && x.target.is_some_and(|t| t.id == ROOT_WINDOW)
                && x.mode == Some(AccessMode::GET_ATTR)
        }),
        "Mutation: perform Bell window lookup before core-pointer BadClass"
    );
    access_device::expected_device_denial(r, runs)
}

fn core_pointer_any_device_succeeds(r: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    match r.name {
        "SelectEvents core pointer" => {
            for run in &runs[..2] {
                assert!(
                    run.output.effects.contains("state: 65535"),
                    "Mutation: return BadAccess after the correct hook instead of applying SelectEvents"
                );
            }
        }
        "GetDeviceInfo core pointer" => {
            for run in &runs[..2] {
                assert!(
                    run.output.effects.contains("XkbProxy { minor: 24 }"),
                    "Mutation: return BadAccess after the correct hook instead of reaching GetDeviceInfo backend"
                );
            }
        }
        _ => unreachable!("only the two any-device core-pointer rows use this callback"),
    }
    access_device::expected_device_denial(r, runs)
}

fn core_pointer_write_never_reaches_keyboard(r: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert!(
        runs[0].output.effects == runs[0].before_effects,
        "Mutation: move the BadKeyboard class error below LatchLockState group and modifier writes"
    );
    access_device::expected_device_denial(r, runs)
}

fn core_pointer_bad_keyboard_frame(r: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let mut expected = [0; 32];
    expected[1] = XKB_ERROR;
    expected[2..4].copy_from_slice(&11_u16.to_le_bytes());
    expected[4..8].copy_from_slice(&0xfe00_0200_u32.to_le_bytes());
    expected[8..10].copy_from_slice(&4_u16.to_le_bytes());
    expected[10] = XKB;
    assert_eq!(
        runs[0].output.request_streams[0].1, expected,
        "Mutation: hard-code minor 0 in the shared BadKeyboard error frame"
    );
    access_device::expected_device_denial(r, runs)
}

#[test]
#[rustfmt::skip]
fn xkb_device_access_modes_and_precedence() {
    // Mutations: assign GetIndicatorState GET_ATTR instead of READ; keep 0x0200 on 3; map 0x0400 to 2 outside 15/16 or only on 15; read past an empty GetKbdByName selector.
    use AccessMode as M;
    access_device::device_rows(&[
        xrow!("SelectEvents", 1, select, 3, M::USE, init), // Mutation: move the device check after successful select_events.
        { let mut b = xrow!("Bell", 3, bell, 2, M::BELL, init); b.expected_wire_error = Some((XKB_ERROR, 0xfe00_0200)); b.expected_denial = Some(bell_order); b }, // Mutation: emit BadClass before the device check or after Bell's window lookup.
        xrow!("GetState", 4, body, 3, M::GET_ATTR, init),
        xrow!("LatchLockState", 5, latch, 3, M::SET_ATTR, init), // Mutation: move the device check after both lock writes.
        xrow!("GetControls", 6, body, 3, M::GET_ATTR, init),
        xrow!("SetControls", 7, controls, 3, M::MANAGE, init),
        xrow!("GetMap", 8, body24, 3, M::GET_ATTR, init),
        { let mut r = xrow!("SetMap", 9, body96, 3, M::MANAGE, init_setmap); r.expected_denial = Some(set_map_success); r },
        xrow!("GetCompatMap", 10, body8, 3, M::GET_ATTR, init),
        xrow!("SetCompatMap", 11, body96, 3, M::MANAGE, init),
        xrow!("GetIndicatorState", 12, body, 3, M::READ, init),
        xrow!("GetIndicatorMap", 13, body8, 3, M::GET_ATTR, init),
        xrow!("SetIndicatorMap", 14, body96, 3, M::SET_ATTR, init),
        { let mut r = xrow!("SetNamedIndicator", 16, set_named_indicator, 2, M::SET_ATTR, init); r.expected_wire_error = Some((XKB_ERROR, 0xfe00_0400)); r }, // Mutation: reject the valid 28-byte request as 32 bytes.
        xrow!("GetNames", 17, body8, 3, M::GET_ATTR, init),
        xrow!("SetNames", 18, body96, 3, M::MANAGE, init),
        xrow!("GetGeometry", 19, body8, 3, M::GET_ATTR, init),
        xrow!("SetGeometry", 20, body96, 3, M::MANAGE, init),
        xrow!("PerClientFlags", 21, flags, 3, pcf_mode!(), init_local_flags),
        xrow!("ListComponents", 22, body, 3, M::GET_ATTR, init),
        xrow!("GetKbdByName query", 23, empty_body, 3, M::GET_ATTR | M::MANAGE, init_kbd),
        xrow!("GetKbdByName load", 23, kbd_load, 3, M::GET_ATTR | M::MANAGE, init_kbd),
        xrow!("GetDeviceInfo", 24, device_info_default_xi, 3, M::GET_ATTR, init),
        xrow!("SetDeviceInfo", 25, set_device_info_pointer, 2, M::MANAGE, init),
        { let mut r = xrow!("SelectEvents core pointer", 1, select_pointer, 2, M::USE, init); r.expected_denial = Some(core_pointer_any_device_succeeds); r },
        { let mut r = xrow!("GetState core pointer", 4, state_pointer, 2, M::GET_ATTR, init); r.expected_wire_error = Some((XKB_ERROR, 0xfe00_0200)); r.expected_denial = Some(core_pointer_bad_keyboard_frame); r }, // Mutation: only emit BadClass when a policy is installed.
        { let mut r = xrow!("LatchLockState core pointer", 5, latch_pointer, 2, M::SET_ATTR, init); r.expected_wire_error = Some((XKB_ERROR, 0xfe00_0200)); r.expected_denial = Some(core_pointer_write_never_reaches_keyboard); r }, // Mutation: move BadKeyboard below both group and modifier writes.
        xrow!("GetState default XI id", 4, state_default_xi, 3, M::GET_ATTR, init),
        { let mut r = xrow!("GetDeviceInfo core pointer", 24, device_info_pointer, 2, M::GET_ATTR, init); r.expected_denial = Some(core_pointer_any_device_succeeds); r },
        // Mutation: use GetState's wire selector instead of keyboard 3.
        xrow!("GetState XKB id", 4, state_id1, 3, M::GET_ATTR, init),
        xrow!("GetState slave keyboard", 4, state_slave, 3, M::GET_ATTR, init),
        { let mut r = xrow!("NamedIndicator default XI id", 15, named_indicator, 2, M::READ, init); r.expected_wire_error = Some((XKB_ERROR, 0xfe00_0400)); r }, // Mutation: route LED XkbDfltXIId to keyboard 3 instead of pointer 2.
        // Mutation: add device modes for UseExtension 0 and undefined minor 2.
        nrow!("UseExtension", 0, AccessMode::USE, use_extension, no_action),
        nrow!("undefined minor 2", 2, AccessMode::USE, body, init),
    ]);
}

#[test]
#[rustfmt::skip]
fn xkb_exact_lengths_precede_initialization_and_device_access() {
    // Mutations: omit an exact minor (especially 5/7), use `>` instead of `!=`, exact-check SetMap, check only with a policy, or check after BadAccess/device access.
    use AccessMode as M;
    let mut frame = bad_length_row!("exact Bell plus four", 3, bad_bell); frame.expected_denial = Some(bad_length_frame);
    let mut short_state = nrow!("short GetState", 4, M::GET_ATTR, empty_body, init); short_state.expected_wire_error = Some((x11::error::BAD_LENGTH, 0));
    let mut long_uninitialized_state = nrow!("long uninitialized GetState", 4, M::GET_ATTR, body8, no_action); long_uninitialized_state.expected_wire_error = Some((x11::error::BAD_LENGTH, 0));
    let mut short_latch_row = nrow!("short latch", 5, M::SET_ATTR, short_latch, init); short_latch_row.expected_wire_error = Some((x11::error::BAD_LENGTH, 0));
    let mut uninitialized = nrow!("uninitialized", 4, M::GET_ATTR, body, no_action); uninitialized.expected_wire_error = Some((x11::error::BAD_ACCESS, 0));
    access_device::device_rows(&[
        bad_length_row!("exact UseExtension plus four", 0, bad_use_extension),
        bad_length_row!("exact GetState plus four", 4, bad_state),
        bad_length_row!("exact LatchLockState plus four", 5, bad_latch),
        bad_length_row!("exact GetControls plus four", 6, bad_controls),
        bad_length_row!("exact SetControls plus four", 7, bad_set_controls),
        bad_length_row!("exact GetMap plus four", 8, bad_map),
        bad_length_row!("exact GetCompatMap plus four", 10, bad_compat_map),
        bad_length_row!("exact GetIndicatorState plus four", 12, bad_indicator_state),
        bad_length_row!("exact GetIndicatorMap plus four", 13, bad_indicator_map),
        bad_length_row!("exact GetNamedIndicator plus four", 15, bad_named_indicator),
        bad_length_row!("exact SetNamedIndicator plus four", 16, bad_set_named_indicator),
        bad_length_row!("exact GetNames plus four", 17, bad_names),
        bad_length_row!("exact GetGeometry plus four", 19, bad_geometry),
        bad_length_row!("exact GetDeviceInfo plus four", 24, bad_device_info),
        bad_length_row!("exact forwarded PerClientFlags plus four", 21, bad_forwarded_flags),
        short_state,
        long_uninitialized_state,
        short_latch_row,
        uninitialized,
        frame,
    ]);
}

#[test]
#[rustfmt::skip]
fn xkb_per_client_flags_checks_existing_selector_before_class_validation() {
    // Mutations: move the device check after BadClass, check a nonexistent id, or use device 3 for every non-keyboard selector.
    let mut bad_pointer = xrow!("PCF core pointer", 21, flags_pointer, 2, pcf_mode!(), init_local_flags); bad_pointer.expected_wire_error = Some((XKB_ERROR, 0xfe00_0200)); // Mutation: use XkbErr_BadClass reason 0x02 instead of 0xfe.
    let mut bad_xtest_pointer = xrow!("PCF XTEST pointer", 21, flags_xtest_pointer, crate::xinput::DEVICEID_XTEST_POINTER, pcf_mode!(), init_local_flags); bad_xtest_pointer.expected_wire_error = Some((XKB_ERROR, 0xfe00_0004));
    let mut missing_device = nrow!("PCF missing device", 21, pcf_mode!(), flags_missing, init_local_flags); missing_device.expected_wire_error = Some((XKB_ERROR, 0xff00_00c8)); // Mutation: use XkbErr_BadDevice reason 0x01 instead of 0xff.
    access_device::device_rows(&[
        bad_pointer,
        bad_xtest_pointer,
        missing_device,
        xrow!("PCF slave write", 21, flags_slave, 3, pcf_mode!(), init_local_flags),
        xrow!("PCF forwarded write", 21, flags, 3, pcf_mode!(), init), // Mutation: skip the device check only on forwarded PerClientFlags.
        xrow!("PCF illegal mask", 21, flags_bad_mask, 3, pcf_mode!(), init_local_flags),
    ]);
}
