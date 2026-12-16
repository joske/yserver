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
const NONE: u16 = u16::MAX;

fn body_len(device: u16, len: usize) -> Vec<u8> {
    let mut b = vec![0; len];
    b[..2].copy_from_slice(&device.to_le_bytes());
    b
}
#[rustfmt::skip]
macro_rules! body_fn {
    ($name:ident, $device:expr, $len:expr;) => {
        fn $name(_f: &mut NotifyFixture) -> Vec<u8> { body_len($device, $len) }
    };
    ($name:ident, $device:expr, $len:expr, $b:ident; $($edit:expr),* $(,)?) => {
        fn $name(_f: &mut NotifyFixture) -> Vec<u8> {
            let mut $b = body_len($device, $len);
            $($edit;)*
            $b
        }
    };
}
body_fn!(body, 0x0100, 96;);
body_fn!(state_id1, 1, 96;);
body_fn!(state_slave, crate::xinput::DEVICEID_XTEST_KEYBOARD, 96;);
body_fn!(named_indicator, 0x0400, 96;);
body_fn!(kbd_query, 0x0100, 96;);
body_fn!(short_latch, 0, 8;);
body_fn!(use_extension, 1, 4;);
body_fn!(select, 0x0100, 12, b; b[2] = 4, b[6] = 4);
body_fn!(bell, 0x0200, 96, b; b[20..24].copy_from_slice(&ROOT_WINDOW.0.to_le_bytes()));
body_fn!(latch, 0x0100, 12, b; b[2..6].copy_from_slice(&[0x10, 0x10, 1, 2]));
body_fn!(controls, 0x0100, 96, b; b[20] = 1, b[28] = 1, b[32..34].copy_from_slice(&500_u16.to_le_bytes()), b[34..36].copy_from_slice(&30_u16.to_le_bytes()));
body_fn!(kbd_load, 0x0100, 96, b; b[6] = 1);
body_fn!(flags, 0x0100, 24, b; b[4] = 1, b[8] = 1);
body_fn!(flags_slave, crate::xinput::DEVICEID_XTEST_KEYBOARD, 24, b; b[4] = 1, b[8] = 1);
body_fn!(flags_pointer, 0x0200, 24, b; b[4] = 1, b[8] = 1);
body_fn!(flags_bad_mask, 0x0100, 24, b; b[4] = 0x20);
fn init(f: &mut NotifyFixture, _d: u16) {
    f.backend.xkb_info_result = Some((XKB, 85, 0));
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
macro_rules! nrow { ($n:expr,$m:expr,$a:expr,$b:expr,$s:expr) => {xrow!($n,$m,$b,NONE,$a,$s)}; }

fn bell_order(r: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let c = &runs[1].calls;
    let d = c
        .iter()
        .position(|x| x.hook == super::extensions::ExtensionHook::Device)
        .unwrap();
    let w = c
        .iter()
        .position(|x| {
            x.hook == super::extensions::ExtensionHook::Resource
                && x.target.is_some_and(|t| t.id == ROOT_WINDOW)
                && x.mode == Some(AccessMode::GET_ATTR)
        })
        .unwrap();
    assert!(d < w, "Bell device hook precedes the window GET_ATTR check");
    access_device::expected_device_denial(r, runs)
}

#[test]
fn xkb_device_access_modes_and_precedence() {
    // Mutation: assign GetIndicatorState GET_ATTR instead of its Xorg READ mode.
    use AccessMode as M;
    access_device::device_rows(&[
        xrow!("SelectEvents", 1, select, 3, M::USE, init), // Mutation: move the device check after successful select_events.
        {
            let mut bell = xrow!("Bell", 3, bell, 3, M::BELL, init);
            bell.expected_denial = Some(bell_order); // Mutation: move the device check after Bell's window GET_ATTR.
            bell
        },
        xrow!("GetState", 4, body, 3, M::GET_ATTR, init),
        xrow!("LatchLockState", 5, latch, 3, M::SET_ATTR, init), // Mutation: move the device check after both lock writes.
        xrow!("GetControls", 6, body, 3, M::GET_ATTR, init),
        xrow!("SetControls", 7, controls, 3, M::MANAGE, init),
        xrow!("GetMap", 8, body, 3, M::GET_ATTR, init),
        xrow!("SetMap", 9, body, 3, M::MANAGE, init_setmap),
        xrow!("GetCompatMap", 10, body, 3, M::GET_ATTR, init),
        xrow!("SetCompatMap", 11, body, 3, M::MANAGE, init),
        xrow!("GetIndicatorState", 12, body, 3, M::READ, init),
        xrow!("GetIndicatorMap", 13, body, 3, M::GET_ATTR, init),
        xrow!("SetIndicatorMap", 14, body, 3, M::SET_ATTR, init),
        xrow!("GetNamedIndicator", 15, body, 3, M::READ, init),
        xrow!("SetNamedIndicator", 16, body, 3, M::SET_ATTR, init),
        xrow!("GetNames", 17, body, 3, M::GET_ATTR, init),
        xrow!("SetNames", 18, body, 3, M::MANAGE, init),
        xrow!("GetGeometry", 19, body, 3, M::GET_ATTR, init),
        xrow!("SetGeometry", 20, body, 3, M::MANAGE, init),
        xrow!(
            "PerClientFlags",
            21,
            flags,
            3,
            pcf_mode!(),
            init_local_flags
        ),
        xrow!("ListComponents", 22, body, 3, M::GET_ATTR, init),
        xrow!(
            "GetKbdByName query",
            23,
            kbd_query,
            3,
            M::GET_ATTR | M::MANAGE,
            init_kbd
        ),
        xrow!(
            "GetKbdByName load",
            23,
            kbd_load,
            3,
            M::GET_ATTR | M::MANAGE,
            init_kbd
        ),
        xrow!("GetDeviceInfo", 24, body, 3, M::GET_ATTR, init),
        xrow!("SetDeviceInfo", 25, body, 3, M::MANAGE, init),
        // Mutation: use GetState's wire selector instead of keyboard 3.
        xrow!("GetState XKB id", 4, state_id1, 3, M::GET_ATTR, init),
        xrow!(
            "GetState slave keyboard",
            4,
            state_slave,
            3,
            M::GET_ATTR,
            init
        ),
        xrow!(
            "NamedIndicator default XI id",
            15,
            named_indicator,
            3,
            M::READ,
            init
        ),
    ]);

    // Mutation: move check before length/BadAccess, PCF selector, or after validation/write.
    let mut a = nrow!("uninitialized", 4, M::GET_ATTR, body, no_action);
    a.expected_wire_error = Some((x11::error::BAD_ACCESS, 0));
    let mut b = nrow!("short latch", 5, M::SET_ATTR, short_latch, init);
    b.expected_wire_error = Some((x11::error::BAD_LENGTH, 0));
    let mut c = nrow!(
        "PCF selector",
        21,
        pcf_mode!(),
        flags_pointer,
        init_local_flags
    );
    c.expected_wire_error = Some((0, 0x0200_0200));
    access_device::device_rows(&[
        a,
        b,
        c,
        xrow!(
            "PCF slave write",
            21,
            flags_slave,
            3,
            pcf_mode!(),
            init_local_flags
        ),
        xrow!("PCF forwarded write", 21, flags, 3, pcf_mode!(), init), // Mutation: skip the device check only on forwarded PerClientFlags.
        xrow!(
            "PCF illegal mask",
            21,
            flags_bad_mask,
            3,
            pcf_mode!(),
            init_local_flags
        ),
        // Mutation: add device modes for UseExtension 0 and undefined minor 2.
        nrow!("UseExtension", 0, AccessMode::USE, use_extension, no_action),
        nrow!("undefined minor 2", 2, AccessMode::USE, body, init),
    ]);
}
