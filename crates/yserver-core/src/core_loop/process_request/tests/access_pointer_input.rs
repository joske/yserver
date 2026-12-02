//! Natural pointer walks under a Receive denial (PR 4c part 2, pointer and XI1).
//!
//! The tree is root > P (FOCUS) > C (CHILD), with the pointer over C. Rows use
//! the master pointer origin `XTest(2)` and ButtonPress unless they state
//! otherwise. Each row names a scenario (setup, steps, allow-all outcome) and a
//! denial; `check_rows` runs it with no policy, allow-all and the denial and
//! compares frames, Receive trace, moved frames and grab and freeze facts with
//! the stated outcomes. A multi-step scenario (p14, p15, p28) has one row per
//! intermediate assertion, named `<test>@<step>`, whose steps are the prefix.
//! A row's comment names the mutation it kills where probes.md records a probe
//! for it; a row without one is caught through its siblings.

use super::{
    access_input_support::*, access_notify_support::NotifyFixture, access_xi_notify::xi1_class,
};
use crate::{
    core_loop::{DeviceInfo, InputOrigin},
    host_x11::PointerEventKind,
    server::Xi1SyncState,
    xinput::{DEVICEID_MASTER_POINTER, DEVICEID_XTEST_POINTER, InputCapabilities, InputSourceId},
};
use yserver_protocol::x11::{ClientId, ResourceId};

/// Core ButtonPressMask, ButtonReleaseMask and MotionNotify mask bits.
const CORE_BUTTON_PRESS: u32 = 1 << 2;
const CORE_BUTTON_RELEASE: u32 = 1 << 3;
const CORE_MOTION: u32 = 1 << 6;
/// XI2 mask bits, one per event type: ButtonPress (4), Motion (6), raw
/// ButtonPress (15).
const XI_BUTTON_PRESS: u32 = 1 << 4;
const XI_MOTION: u32 = 1 << 6;
const XI_RAW_BUTTON_PRESS: u32 = 1 << 15;
/// XIAllDevices, the device id that selects every device.
const XI_ALL_DEVICES: u16 = 0;
/// The source id of the physical pointer, and the device id the registry gives it.
const PHYSICAL_SOURCE: u64 = 0xA75_400;
const PHYSICAL_DEVICE: u16 = 6;

const XTEST_MASTER: InputOrigin = InputOrigin::XTest(DEVICEID_MASTER_POINTER);
const XTEST_SLAVE: InputOrigin = InputOrigin::XTest(DEVICEID_XTEST_POINTER);
const PHYSICAL: InputOrigin = InputOrigin::Physical(InputSourceId(PHYSICAL_SOURCE));

const fn button(origin: InputOrigin, kind: PointerEventKind, to: (i16, i16)) -> Step {
    Step::Event(Drive::Pointer {
        origin,
        kind,
        button: 1,
        to,
        delta: (0, 0),
    })
}

const fn press(origin: InputOrigin) -> Step {
    button(origin, PointerEventKind::ButtonPress, POINTER)
}

const fn release(origin: InputOrigin) -> Step {
    button(origin, PointerEventKind::ButtonRelease, POINTER)
}

/// The root position of the motion rows: still over C.
const MOTION_TO: (i16, i16) = (125, 125);

/// A move from the pointer's place to `MOTION_TO`.
const fn motion(origin: InputOrigin) -> Step {
    Step::Event(Drive::Pointer {
        origin,
        kind: PointerEventKind::MotionNotify,
        button: 0,
        to: MOTION_TO,
        delta: (5, 5),
    })
}

/// A physical wheel press (button 4) at C.
const WHEEL_PRESS: Step = Step::Event(Drive::Pointer {
    origin: PHYSICAL,
    kind: PointerEventKind::ButtonPress,
    button: 4,
    to: POINTER,
    delta: (0, 0),
});

/// The two-Motion smooth-scroll stop of the physical pointer.
const SCROLL_STOP: Step = Step::Event(Drive::ScrollStop {
    origin: PHYSICAL,
    at: POINTER,
});

/// The root origins of P (FOCUS) and C (CHILD) in the tree.
const P_ORIGIN: (i16, i16) = (100, 100);
const C_ORIGIN: (i16, i16) = (110, 110);

/// The event P gives a copy of the pointer at the press position (`POINTER`).
const P_EVENT: (i16, i16) = (POINTER.0 - P_ORIGIN.0, POINTER.1 - P_ORIGIN.1);
/// The event C gives a copy of the pointer at the press position (`POINTER`).
const C_EVENT: (i16, i16) = (POINTER.0 - C_ORIGIN.0, POINTER.1 - C_ORIGIN.1);
/// The event P gives a copy of the pointer at the motion target (`MOTION_TO`).
const MOTION_EVENT_AT_P: (i16, i16) = (MOTION_TO.0 - P_ORIGIN.0, MOTION_TO.1 - P_ORIGIN.1);

// ---- setup helpers -------------------------------------------------------

/// Registers a physical pointer source with the XI registry.
fn register_physical_pointer(f: &mut NotifyFixture) {
    let info = DeviceInfo {
        source_id: InputSourceId(PHYSICAL_SOURCE),
        enabled: true,
        resume_key: None,
        capabilities: InputCapabilities {
            keyboard: false,
            pointer: true,
            touch: false,
        },
        name: format!("pointer source {PHYSICAL_SOURCE}"),
        device_node: format!("/dev/input/event{PHYSICAL_SOURCE}"),
        sysname: format!("event{PHYSICAL_SOURCE}"),
        vendor_id: 1,
        product_id: PHYSICAL_SOURCE as u32,
        is_touchpad: false,
        config: crate::core_loop::message::LibinputConfigSnapshot::default(),
    };
    let _ = f.state.xi_register_source(&info);
}

/// Moves the sprite to the root position `at` before the row's event, so the
/// slave pass starts from the window under it as it does in a session (Xorg
/// delivers slave motion to the window the sprite left). Nothing is selected
/// yet, so nothing is sent.
fn park_pointer_at(f: &mut NotifyFixture, at: (i16, i16)) {
    drive(
        f,
        Drive::Pointer {
            origin: XTEST_MASTER,
            kind: PointerEventKind::MotionNotify,
            button: 0,
            to: at,
            delta: (0, 0),
        },
    );
}

fn park_pointer(f: &mut NotifyFixture) {
    park_pointer_at(f, POINTER);
}

const CORE_GRAB_POINTER: u8 = 26;
const CORE_GRAB_BUTTON: u8 = 28;
const XI_PASSIVE_GRAB_DEVICE: u8 = 54;
const XI_ALLOW_EVENTS: u8 = 53;
const XI_ALLOW_DEVICE_EVENTS_XI1: u8 = 19;
const XI_GRAB_DEVICE_XI1: u8 = 13;

/// `GrabPointer` by `owner` on `window`, asynchronous, with the core event mask.
fn grab_pointer(f: &mut NotifyFixture, owner: u32, window: u32, owner_events: bool, mask: u32) {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&(mask as u16).to_le_bytes());
    body.extend_from_slice(&[1, 1]); // async pointer, async keyboard
    body.extend_from_slice(&[0; 12]); // no confinement, no cursor, CurrentTime
    let bytes = send_with_reply(f, owner, CORE_GRAB_POINTER, u8::from(owner_events), &body);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[1]), (1, 0), "GrabPointer replies Success");
}

/// `GrabButton` of button 1 by `owner` on `window` for ButtonPress|Release,
/// with any modifier and the given pointer mode (0 = sync).
fn grab_button(f: &mut NotifyFixture, owner: u32, window: u32, owner_events: bool, sync: bool) {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0x000c_u16.to_le_bytes());
    body.extend_from_slice(&[u8::from(!sync), 1]); // pointer mode (0 sync), async keyboard
    body.extend_from_slice(&[0; 8]); // no confinement, no cursor
    body.extend_from_slice(&[1, 0]); // button 1, pad
    body.extend_from_slice(&0x8000_u16.to_le_bytes()); // AnyModifier
    send(f, owner, CORE_GRAB_BUTTON, u8::from(owner_events), &body);
}

/// `XIPassiveGrabDevice` of button 1 on the master pointer by A on `ROOT`, any
/// modifier, with the XI2 event mask, synchronous.
fn xi_passive_grab_master(f: &mut NotifyFixture, owner_events: bool, mask: u32) {
    xi_passive_grab_device(f, A, DEVICEID_MASTER_POINTER, owner_events, mask);
}

/// `XIPassiveGrabDevice` on `device` by `owner`, any modifier, synchronous.
fn xi_passive_grab_device(
    f: &mut NotifyFixture,
    owner: u32,
    device: u16,
    owner_events: bool,
    mask: u32,
) {
    let mut body = Vec::with_capacity(36);
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&ROOT.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes()); // no cursor
    body.extend_from_slice(&1_u32.to_le_bytes()); // button 1
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&1_u16.to_le_bytes()); // one modifier
    body.extend_from_slice(&1_u16.to_le_bytes()); // one mask word
    body.extend_from_slice(&[0, 0, 1, u8::from(owner_events)]); // Button, sync, async paired, owner_events
    body.extend_from_slice(&0_u16.to_le_bytes()); // pad
    body.extend_from_slice(&mask.to_le_bytes());
    body.extend_from_slice(&0x8000_0000_u32.to_le_bytes()); // XIAnyModifier
    send_with_reply(f, owner, XI_MAJOR, XI_PASSIVE_GRAB_DEVICE, &body);
}

/// The XI1 `GrabDevice` of the slave pointer by `owner` on `window`.
fn xi1_grab_device(f: &mut NotifyFixture, owner: u32, window: u32, owner_events: bool) {
    let mut body = Vec::with_capacity(16);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&0_u16.to_le_bytes()); // no event classes
    body.extend_from_slice(&[1, 1, u8::from(owner_events)]); // async modes
    body.push(DEVICEID_XTEST_POINTER as u8);
    body.extend_from_slice(&[0, 0]);
    let bytes = send_with_reply(f, owner, XI_MAJOR, XI_GRAB_DEVICE_XI1, &body);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[8]), (1, 0), "GrabDevice replies Success");
}

/// A `GrabDeviceButton` of the slave by `owner` on `window`, any button and
/// modifier, installed directly.
fn xi1_passive_grab(f: &mut NotifyFixture, owner: u32, window: u32, sync: bool) {
    f.state
        .xi1_passive_grabs
        .push(crate::server::Xi1PassiveGrab {
            owner: ClientId(owner),
            deviceid: DEVICEID_XTEST_POINTER,
            grab_window: ResourceId(window),
            detail: 0,
            modifiers: 0x8000,
            owner_events: false,
            this_mode: u8::from(!sync),
            other_mode: 1,
            is_key: false,
        });
}

/// The requests of the p14 and p28 step lists: `XIAllowEvents` of the master
/// pointer by A with mode `MODE`, and the XI1 `AllowDeviceEvents(ReplayThisDevice)`
/// of the slave by the requester. Both use `request`, not `send`: a thaw may
/// write events to its own requester, and the runner, which drains after every
/// step, must see them rather than have the request helper swallow or reject them.
const XI_ASYNC_DEVICE: u8 = 0;
const XI_REPLAY_DEVICE: u8 = 2;

fn allow_master<const MODE: u8>(f: &mut NotifyFixture) {
    let mut body = Vec::with_capacity(8);
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&DEVICEID_MASTER_POINTER.to_le_bytes());
    body.extend_from_slice(&[MODE, 0]);
    request(f, A, XI_MAJOR, XI_ALLOW_EVENTS, &body);
}

fn allow_slave<const MODE: u8>(f: &mut NotifyFixture) {
    let mut body = Vec::with_capacity(8);
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&DEVICEID_XTEST_POINTER.to_le_bytes());
    body.extend_from_slice(&[MODE, 0]);
    request(f, A, XI_MAJOR, XI_ALLOW_EVENTS, &body);
}

fn replay_slave(f: &mut NotifyFixture) {
    let mut body = Vec::new();
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&[2, DEVICEID_XTEST_POINTER as u8, 0, 0]); // ReplayThisDevice
    request(f, SEND_CLIENT, XI_MAJOR, XI_ALLOW_DEVICE_EVENTS_XI1, &body);
}

// ---- setups --------------------------------------------------------------
//
// A is the grab owner and B the foreign selector in the grab rows; the grab
// window G is the root unless a row says otherwise: it is on no selection.

/// A selects core on FOCUS, B on CHILD.
fn setup_p1(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
}

fn setup_p2(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
}

fn setup_p3(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
}

fn setup_p4(f: &mut NotifyFixture) {
    tree(f);
    park_pointer(f);
    select_xi2(f, B, CHILD, XI_ALL_DEVICES, XI_MOTION);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_MOTION);
}

/// The pointer sits on P outside C, so the slave pass starts from P while the
/// live target is C.
const OUTSIDE_C: (i16, i16) = (105, 105);

fn setup_p4b(f: &mut NotifyFixture) {
    tree(f);
    park_pointer_at(f, OUTSIDE_C);
    select_xi2(f, B, CHILD, DEVICEID_XTEST_POINTER, XI_MOTION);
}

fn setup_p4c(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, XI_ALL_DEVICES, XI_BUTTON_PRESS);
}

fn setup_p5(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
}

fn setup_p5b(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, B, FOCUS, CORE_BUTTON_PRESS);
}

fn setup_p5c(f: &mut NotifyFixture) {
    tree(f);
    park_pointer(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_MOTION);
    select_core(f, A, CHILD, CORE_MOTION);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_MOTION);
    select_xi2(f, A, FOCUS, DEVICEID_XTEST_POINTER, XI_MOTION);
}

/// A and B select the master copy on P; A also selects core on C. Denying
/// A's master copy must leave A eligible for the core copy on the walk.
fn setup_p5d(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_MOTION);
    select_xi2(f, B, FOCUS, DEVICEID_MASTER_POINTER, XI_MOTION);
    select_core(f, A, CHILD, CORE_MOTION);
}

fn setup_p6(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
}

/// A physical pointer holds button 1; the XTest slave then presses button 1,
/// so the master form is not written and B's master XI2 copy is never checked.
/// The physical press runs first, before B selects, so no grab exists when the
/// second press routes: the master form's `master_accepted` is the only thing
/// that keeps the natural call from happening.
fn setup_p7(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(f);
    drive(
        f,
        Drive::Pointer {
            origin: PHYSICAL,
            kind: PointerEventKind::ButtonPress,
            button: 1,
            to: POINTER,
            delta: (0, 0),
        },
    );
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
}

fn setup_p8(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

/// A selects the master XI2 press on C, B the core press on C (a core
/// ButtonPress selection is exclusive per window, so the two cannot both be core).
fn setup_p9(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    // A also selects on P: a walk the denial did not reject would end there.
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

/// The core grab window is C itself: A core on C (denied), B master XI2 on C
/// (allowed). The core fallback is a distinct attempt, so A is asked at C again.
fn setup_p9_core_same_window(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    grab_pointer(f, A, CHILD, true, CORE_BUTTON_PRESS);
}

fn setup_p10(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

fn setup_p11(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

/// A selects the master XI2 press (denied) and the core press (allowed) on C:
/// it qualifies through the later protocol.
fn setup_p11_own_protocols(f: &mut NotifyFixture) {
    setup_p5(f);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

/// B selects the core press on C; A grabs the pointer on G with `mask`
/// (without owner_events). With a mask lacking ButtonPress there is no frame in
/// any mode, but the check still comes first, so the trace has the call at G.
fn setup_p12<const MASK: u32>(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, false, MASK);
}

/// An XI2 master grab with owner_events false: the grab-window copy is the
/// only call; B's master XI2 selector on C is never asked.
fn setup_p12_xi2(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    xi_grab_device(f, A, DEVICEID_MASTER_POINTER, ROOT, false, XI_BUTTON_PRESS);
}

/// A and B select the master XI2 press on C; A grabs the master pointer with
/// owner_events on `GRAB`. With `GRAB` = C the fallback is a distinct attempt,
/// so A is asked a second time at C (and denied again), not served from the memo.
fn setup_p13<const GRAB: u32>(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    xi_grab_device(f, A, DEVICEID_MASTER_POINTER, GRAB, true, XI_BUTTON_PRESS);
}

/// A sync `GrabButton` on G.
fn setup_p14_core(f: &mut NotifyFixture) {
    tree(f);
    grab_button(f, A, ROOT, false, true);
}

/// A sync `XIPassiveGrabDevice` on the master, to be activated from an attached
/// slave origin.
fn setup_p14_xi2_master_from_slave(f: &mut NotifyFixture) {
    tree(f);
    xi_passive_grab_master(f, false, XI_BUTTON_PRESS);
}

/// The same grab, activated from a master origin (`xi2_grab_delivery`): A also
/// selects the master XI2 press on C, which is the window its copy is routed to.
fn setup_p14_xi2_master_origin(f: &mut NotifyFixture) {
    setup_p14_xi2_master_from_slave(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
}

/// The same sync master grab with owner_events, and A selecting the master XI2
/// motion on C.
fn setup_p14_owner_events_from_slave(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_MOTION);
    xi_passive_grab_master(f, true, XI_BUTTON_PRESS | XI_MOTION);
}

/// An async `GrabButton` with owner_events on G: the activation dispatch writes
/// only the activating press, on G. A selects core on C and XI2 on P. The core
/// grab block did not route this dispatch, so the XI2 route asks nothing about
/// A's core copy at C, and a denial there changes nothing.
fn setup_activation_owner_events(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    grab_button(f, A, ROOT, true, false);
}

/// The class value of an XI1 `DeviceButtonGrab` selection, which the router
/// reads as "this input client selected the button grab" (the low byte is the
/// class code, not an event code).
const fn xi1_grab_class(device: u16) -> u32 {
    ((device as u32) << 8) | crate::xinput::XI1_DEVICE_BUTTON_GRAB_CLASS as u32
}

/// The XI1 class of the slave's `DeviceButtonPress`.
fn xi1_slave_press() -> u32 {
    xi1_class(
        DEVICEID_XTEST_POINTER,
        crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET,
    )
}

/// The XI1 class of the slave's `DeviceMotionNotify`.
fn xi1_slave_motion() -> u32 {
    xi1_class(
        DEVICEID_XTEST_POINTER,
        crate::xinput::XI_DEVICE_MOTION_NOTIFY_OFFSET,
    )
}

/// A and B select press and release on different windows: A on C, B on P.
fn setup_p15(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS | CORE_BUTTON_RELEASE);
    select_core(f, B, FOCUS, CORE_BUTTON_PRESS | CORE_BUTTON_RELEASE);
}

fn setup_p16(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
}

fn setup_p17(f: &mut NotifyFixture) {
    tree(f);
    // A owns C, so it is the implicit-grab owner among equal candidates there.
    f.state
        .resources
        .window_mut(ResourceId(CHILD))
        .expect("C")
        .owner = ClientId(A);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
}

fn setup_p18(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_POINTER, XI_BUTTON_PRESS);
    select_xi1(f, B, CHILD, &[xi1_slave_press()]);
}

fn setup_p19(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(f, B, FOCUS, &[xi1_slave_press()]);
}

/// Two XI1 press selectors on C; B also selected the button grab class.
fn setup_p20(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(
        f,
        B,
        CHILD,
        &[xi1_slave_press(), xi1_grab_class(DEVICEID_XTEST_POINTER)],
    );
}

/// B holds an async XI1 passive grab on P.
fn setup_p20b(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    xi1_passive_grab(f, B, FOCUS, false);
}

/// The press over a root that nothing can hit (unmapped, as `unhit_root`
/// makes it): there is no top level, so the XI2 fanout does not run while the
/// XI1 router still does. A real server always has a mapped root, so this
/// state cannot occur there; the rows pin the ask/write rule (XI2 not asked
/// without a top level, XI1 selectors checked) for the code path that would see it.
const BARE_ROOT: (i16, i16) = (10, 10);

fn unhit_root(f: &mut NotifyFixture) {
    f.state
        .resources
        .window_mut(ResourceId(ROOT))
        .expect("root")
        .map_state = crate::resources::MapState::Unmapped;
}

fn bare_root_tree(f: &mut NotifyFixture) {
    tree(f);
    park_pointer_at(f, BARE_ROOT);
    unhit_root(f);
}

fn setup_i1a(f: &mut NotifyFixture) {
    bare_root_tree(f);
    select_xi2(f, A, ROOT, DEVICEID_XTEST_POINTER, XI_BUTTON_PRESS);
    select_xi1(f, B, ROOT, &[xi1_slave_press()]);
}

fn setup_i1b(f: &mut NotifyFixture) {
    bare_root_tree(f);
    select_xi1(f, A, ROOT, &[xi1_slave_press()]);
    select_xi1(f, B, ROOT, &[xi1_slave_press()]);
}

fn setup_p21(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, ROOT, DEVICEID_MASTER_POINTER, XI_RAW_BUTTON_PRESS);
    select_xi2(f, B, ROOT, DEVICEID_MASTER_POINTER, XI_RAW_BUTTON_PRESS);
    select_xi2(
        f,
        SEND_CLIENT,
        ROOT,
        DEVICEID_XTEST_POINTER,
        XI_RAW_BUTTON_PRESS,
    );
}

/// The master XI2 Motion selectors are A on C and B on P.
fn setup_scroll_walk(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_MOTION);
    select_xi2(f, B, FOCUS, DEVICEID_MASTER_POINTER, XI_MOTION);
}

fn setup_scroll_stop_two_forms(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(f);
    select_xi2(f, A, CHILD, XI_ALL_DEVICES, XI_MOTION);
}

/// A's XIGrabDevice on the master pointer at the root, owner_events false,
/// selecting Motion only: a wheel press writes A the scroll Motion at the grab
/// window and no button event.
fn setup_p22_grab(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(f);
    xi_grab_device(f, A, DEVICEID_MASTER_POINTER, ROOT, false, XI_MOTION);
}

fn setup_p25(f: &mut NotifyFixture) {
    tree(f);
    park_pointer(f);
    select_xi1(f, A, CHILD, &[xi1_slave_motion()]);
}

fn setup_p24(f: &mut NotifyFixture) {
    setup_p25(f);
    select_xi1(f, B, FOCUS, &[xi1_slave_motion()]);
}

/// A and B select the XI1 press on C; A holds an XI1 `GrabDevice` on G.
fn setup_p26<const OWNER_EVENTS: bool>(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(f, B, CHILD, &[xi1_slave_press()]);
    xi1_grab_device(f, A, ROOT, OWNER_EVENTS);
}

/// A also selects the press on P.
fn setup_p26_foreign_rejects(f: &mut NotifyFixture) {
    setup_p26::<true>(f);
    select_xi1(f, A, FOCUS, &[xi1_slave_press()]);
}

/// A selects only XI1 DeviceButtonPress on C. Its press creates an implicit
/// XI1 grab whose device mask excludes the following motion.
fn setup_p26_implicit_device_mask(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
}

fn setup_p27(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    xi_grab_device(f, A, DEVICEID_XTEST_POINTER, ROOT, true, XI_BUTTON_PRESS);
}

fn setup_p27_later_window(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, B, CHILD, &[xi1_slave_press()]);
    select_xi1(f, A, FOCUS, &[xi1_slave_press()]);
    xi_grab_device(f, A, DEVICEID_XTEST_POINTER, ROOT, true, XI_BUTTON_PRESS);
}

/// A selects the slave XI2 and XI1 press on C; a sync slave XI2 passive grab
/// with owner_events queues the XI1 press until AsyncDevice.
fn setup_p27_thawed_xi1_filter(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_POINTER, XI_BUTTON_PRESS);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    xi_passive_grab_device(f, A, DEVICEID_XTEST_POINTER, true, XI_BUTTON_PRESS);
}

/// The thaw fixture without A's XI2 selection on C: the queued XI1 press is
/// observable at thaw, while the same slave passive grab still freezes it.
fn setup_p27_thawed_xi1_delivery(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    xi_passive_grab_device(f, A, DEVICEID_XTEST_POINTER, true, XI_BUTTON_PRESS);
}

/// The same selections as the thaw case, under an already active asynchronous
/// slave XI2 grab, so the XI1 filter shares the live dispatch's ReceiveMemo.
fn setup_p27_live_filter(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_POINTER, XI_BUTTON_PRESS);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    xi_grab_device(f, A, DEVICEID_XTEST_POINTER, ROOT, true, XI_BUTTON_PRESS);
}

/// A sync `GrabDeviceButton` by the requester on P, plus two XI1 press
/// selectors on C, of which B also selected the grab class.
fn setup_p28(f: &mut NotifyFixture) {
    setup_p20(f);
    xi1_passive_grab(f, SEND_CLIENT, FOCUS, true);
}

// ---- calls and grab facts ------------------------------------------------

/// The Receive batch of an XI1 `DeviceButtonPress` copy.
const XI1_PRESS_CALL: CallKind = CallKind::Batch(&[Named::Xi1(
    crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET as u16,
)]);

/// The Receive batch of an XI1 `DeviceMotionNotify` copy: the motion event and
/// its `DeviceValuator` continuation are one batch (`dix/eventconvert.c:369`).
const XI1_MOTION_CALL: CallKind = CallKind::Batch(&[
    Named::Xi1(crate::xinput::XI_DEVICE_MOTION_NOTIFY_OFFSET as u16),
    Named::Xi1(crate::xinput::XI_DEVICE_VALUATOR_OFFSET as u16),
]);

/// The XI2 press description, stated explicitly beside the Motion in a replay
/// request so the two calls remain distinguishable.
const XI2_PRESS_CALL: CallKind = CallKind::Batch(&[Named::Xi2(4)]);
/// The XI2 Motion description, for the motion queued behind a replayed press.
const MOTION_CALL: CallKind = CallKind::Batch(&[Named::Xi2(6)]);
const RAW_BUTTON_PRESS_CALL: CallKind = CallKind::Batch(&[Named::Raw(15)]);
/// The scroll Motion of a wheel press: not the press's own event, so a batch.
const SCROLL_MOTION_CALL: CallKind = CallKind::Batch(&[Named::Xi2(6)]);
const STOP_BATCH: CallKind = CallKind::Batch(&[Named::Xi2(6), Named::Xi2(6)]);

/// The grab fact of an implicit master pointer grab.
const fn implicit(owner: u32, window: u32, via_xi2: bool) -> Grab {
    Grab::Pointer(PointerGrab {
        owner,
        window,
        implicit: true,
        passive: false,
        via_xi2,
    })
}

/// The grab fact of a passive master pointer grab by A.
const fn passive(window: u32, via_xi2: bool) -> Grab {
    Grab::Pointer(PointerGrab {
        owner: A,
        window,
        implicit: false,
        passive: true,
        via_xi2,
    })
}

const fn xi1_implicit(owner: u32, window: u32) -> Grab {
    Grab::Xi1 {
        device: DEVICEID_XTEST_POINTER,
        owner,
        window,
    }
}

/// The master pointer's freeze while a sync grab holds the activating press.
const FROZEN_BY_PRESS: Grab = Grab::Freeze {
    device: DEVICEID_MASTER_POINTER,
    state: Xi1SyncState::FrozenWithEvent,
    other: None,
    stored: Some(Held::HostPointer {
        kind: PointerEventKind::ButtonPress,
        detail: 1,
    }),
};

/// A motion withheld behind the freeze, whole, or as its deferred master part.
const MOTION_QUEUED: Grab = Grab::Queued {
    device: DEVICEID_MASTER_POINTER,
    held: Held::HostPointer {
        kind: PointerEventKind::MotionNotify,
        detail: 0,
    },
};
const MASTER_PART_QUEUED: Grab = Grab::Queued {
    device: DEVICEID_MASTER_POINTER,
    held: Held::HostPointerMaster {
        kind: PointerEventKind::MotionNotify,
        detail: 0,
        scroll: None,
    },
};

/// A's slave XI2 implicit grab on C.
const SLAVE_GRAB: Grab = Grab::SlavePointer {
    device: DEVICEID_XTEST_POINTER,
    grab: PointerGrab {
        owner: A,
        window: CHILD,
        implicit: true,
        passive: false,
        via_xi2: true,
    },
};

const SLAVE_PASSIVE_GRAB: Grab = Grab::SlavePointer {
    device: DEVICEID_XTEST_POINTER,
    grab: PointerGrab {
        owner: A,
        window: ROOT,
        implicit: false,
        passive: true,
        via_xi2: true,
    },
};

/// A selects core on C, XI2 (master) on P; B selects core on P.
const P5B_ALLOW: Outcome = Outcome {
    frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
    calls: &[(A, CallKind::Xi2, FOCUS)],
    ..NOTHING
};
const P5B: Scenario = Scenario {
    setup: setup_p5b,
    steps: &[press(XTEST_MASTER)],
    allow: P5B_ALLOW,
    order: CallOrder::Total,
};

const P15_PRESS: Scenario = Scenario {
    setup: setup_p15,
    steps: &[press(XTEST_MASTER)],
    allow: Outcome {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
        grab: Some(&[implicit(A, CHILD, false)]),
        ..NOTHING
    },
    order: CallOrder::Total,
};

const P20B_ALLOW: Outcome = Outcome {
    frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
    calls: &[(B, XI1_PRESS_CALL, FOCUS)],
    grab: Some(&[xi1_implicit(B, FOCUS)]),
    ..NOTHING
};
const P20B: Scenario = Scenario {
    setup: setup_p20b,
    steps: &[press(XTEST_SLAVE)],
    allow: P20B_ALLOW,
    order: CallOrder::Total,
};

const P22_GRAB: Scenario = Scenario {
    setup: setup_p22_grab,
    steps: &[WHEEL_PRESS],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
        calls: &[(A, CallKind::Xi2, ROOT), (A, SCROLL_MOTION_CALL, ROOT)],
        ..NOTHING
    },
    order: CallOrder::Total,
};

const P26_OWNER_EVENTS: Scenario = Scenario {
    setup: setup_p26::<true>,
    steps: &[press(XTEST_SLAVE)],
    allow: Outcome {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, XI1_PRESS_CALL, CHILD)],
        grab: Some(&[xi1_implicit(A, ROOT)]),
        ..NOTHING
    },
    order: CallOrder::Total,
};
/// A denied on C and B allowed there: A gets the press at G, after one fresh
/// check, and keeps the explicit grab.
const P26_FALLS_TO_ROOT: Outcome = Outcome {
    frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT)],
    moved: &[moved(
        A,
        Kind::Xi1(DEVICEID_XTEST_POINTER),
        ROOT,
        FOCUS,
        POINTER,
    )],
    calls: &[
        (A, XI1_PRESS_CALL, CHILD),
        (B, XI1_PRESS_CALL, CHILD),
        (A, XI1_PRESS_CALL, ROOT),
    ],
    grab: None,

    ..NOTHING
};

/// The requester's sync grab on P holds the slave frozen with the routed press.
const P28_ACTIVATED: &[Grab] = &[
    xi1_implicit(SEND_CLIENT, FOCUS),
    Grab::Freeze {
        device: DEVICEID_XTEST_POINTER,
        state: Xi1SyncState::FrozenWithEvent,
        other: None,
        stored: Some(Held::Xi1Routed {
            evcode: crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET,
            detail: 1,
        }),
    },
];

const P28_PRESS: Scenario = Scenario {
    setup: setup_p28,
    steps: &[press(XTEST_SLAVE)],
    allow: Outcome {
        frames: &[(SEND_CLIENT, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
        calls: &[(SEND_CLIENT, XI1_PRESS_CALL, FOCUS)],
        grab: Some(P28_ACTIVATED),
        ..NOTHING
    },
    order: CallOrder::PerClient,
};

/// The allow-all outcomes several scenarios share, and the denied outcome that
/// only asks (nothing written).
const A_XI2_AT_CHILD: Outcome = Outcome {
    frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
    calls: &[(A, CallKind::Xi2, CHILD)],
    ..NOTHING
};
const A_CORE_AT_CHILD: Outcome = Outcome {
    frames: &[(A, Kind::Core, CHILD)],
    calls: &[(A, CallKind::Core, CHILD)],
    ..NOTHING
};
const B_XI2_AT_CHILD: Outcome = Outcome {
    frames: &[(B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
    calls: &[(B, CallKind::Xi2, CHILD)],
    ..NOTHING
};
/// B gets the slave and the master form at C from one check.
const B_BOTH_FORMS_AT_CHILD: Outcome = Outcome {
    frames: &[
        (B, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
        (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
    ],
    calls: &[(B, CallKind::Xi2, CHILD)],
    ..NOTHING
};
/// A gets the slave motion and its valuator continuation at C from one check.
const A_XI1_MOTION_AT_CHILD: Outcome = Outcome {
    frames: &[
        (A, Kind::Xi1Motion(DEVICEID_XTEST_POINTER), CHILD),
        (A, Kind::Xi1Valuator(DEVICEID_XTEST_POINTER), 0),
    ],
    calls: &[(A, XI1_MOTION_CALL, CHILD)],
    ..NOTHING
};
const ASKED_A_CORE_ROOT: Outcome = Outcome {
    calls: &[(A, CallKind::Core, ROOT)],
    ..NOTHING
};
const ASKED_A_XI2_ROOT: Outcome = Outcome {
    calls: &[(A, CallKind::Xi2, ROOT)],
    ..NOTHING
};
const ASKED_A_XI2_CHILD: Outcome = Outcome {
    calls: &[(A, CallKind::Xi2, CHILD)],
    ..NOTHING
};

/// The p14 scenarios up to the activating press; the rows with more steps build
/// on them with `..PREFIX`.
const P14_CORE: Scenario = Scenario {
    setup: setup_p14_core,
    steps: &[press(XTEST_MASTER)],
    allow: Outcome {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
        grab: Some(&[passive(ROOT, false), FROZEN_BY_PRESS]),
        ..NOTHING
    },
    order: CallOrder::Total,
};
const P14_FROM_SLAVE: Scenario = Scenario {
    setup: setup_p14_xi2_master_from_slave,
    steps: &[press(XTEST_SLAVE)],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
        calls: &[(A, CallKind::Xi2, ROOT)],
        grab: Some(&[passive(ROOT, true), FROZEN_BY_PRESS]),
        ..NOTHING
    },
    order: CallOrder::Total,
};
const P14_FROM_MASTER: Scenario = Scenario {
    setup: setup_p14_xi2_master_origin,
    steps: &[press(XTEST_MASTER)],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
        grab: Some(&[passive(ROOT, true), FROZEN_BY_PRESS]),
        ..NOTHING
    },
    order: CallOrder::Total,
};
const P14_OWNER_EVENTS: Scenario = Scenario {
    setup: setup_p14_owner_events_from_slave,
    steps: &[press(XTEST_SLAVE)],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
        calls: &[(A, CallKind::Xi2, ROOT)],
        grab: Some(&[passive(ROOT, true), FROZEN_BY_PRESS]),
        ..NOTHING
    },
    order: CallOrder::Total,
};

const P27_THAWED_XI1_FILTER: Scenario = Scenario {
    setup: setup_p27_thawed_xi1_filter,
    steps: &[
        press(XTEST_SLAVE),
        Step::Request(allow_slave::<XI_ASYNC_DEVICE>, &[]),
    ],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT)],
        calls: &[(A, CallKind::Xi2, ROOT)],
        grab: Some(&[
            Grab::Detached {
                device: DEVICEID_XTEST_POINTER,
                master: DEVICEID_MASTER_POINTER,
            },
            SLAVE_PASSIVE_GRAB,
        ]),
        ..NOTHING
    },
    order: CallOrder::Total,
};

const P27_THAWED_XI1_FILTER_PRESS: Scenario = Scenario {
    setup: setup_p27_thawed_xi1_filter,
    steps: &[press(XTEST_SLAVE)],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT)],
        calls: &[(A, CallKind::Xi2, ROOT)],
        grab: Some(&[
            Grab::Detached {
                device: DEVICEID_XTEST_POINTER,
                master: DEVICEID_MASTER_POINTER,
            },
            SLAVE_PASSIVE_GRAB,
            Grab::Freeze {
                device: DEVICEID_XTEST_POINTER,
                state: Xi1SyncState::FrozenWithEvent,
                other: None,
                stored: Some(Held::HostPointer {
                    kind: PointerEventKind::ButtonPress,
                    detail: 1,
                }),
            },
            Grab::Queued {
                device: DEVICEID_XTEST_POINTER,
                held: Held::Xi1Routed {
                    evcode: crate::server::XI_FIRST_EVENT
                        + crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET,
                    detail: 1,
                },
            },
        ]),
        ..NOTHING
    },
    order: CallOrder::Total,
};

const P27_THAWED_XI1_DELIVERY: Scenario = Scenario {
    setup: setup_p27_thawed_xi1_delivery,
    steps: &[
        press(XTEST_SLAVE),
        Step::Request(allow_slave::<XI_ASYNC_DEVICE>, &[]),
    ],
    allow: Outcome {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT),
            (A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, ROOT), (A, XI1_PRESS_CALL, CHILD)],
        grab: Some(&[
            Grab::Detached {
                device: DEVICEID_XTEST_POINTER,
                master: DEVICEID_MASTER_POINTER,
            },
            SLAVE_PASSIVE_GRAB,
        ]),
        ..NOTHING
    },
    order: CallOrder::Total,
};

// ---- rows ----------------------------------------------------------------

const ROWS: &[InputRow] = &[
    // A selects P, B selects C: B's denied copy does not stop the core walk.
    // Mutation: the core walk stops at any window with a core selector, without
    // asking Receive (selection-only stop). A then never sees the press.
    InputRow {
        name: "p1_denied_core_selector_does_not_stop_the_core_walk",
        scenario: &Scenario {
            setup: setup_p1,
            steps: &[press(XTEST_MASTER)],
            allow: Outcome {
                frames: &[(B, Kind::Core, CHILD)],
                calls: &[(B, CallKind::Core, CHILD)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, FOCUS)],
            moved: &[moved(A, Kind::Core, FOCUS, CHILD, P_EVENT)],
            calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
            grab: Some(&[implicit(A, FOCUS, false)]),

            ..NOTHING
        },
    },
    // Mutation: an XI2 selection absorbs the walk whether or not its copy is
    // allowed (selection-only absorption), or the denied XI2 copy is checked twice.
    InputRow {
        name: "p2_denied_xi2_selector_does_not_absorb_core",
        scenario: &Scenario {
            setup: setup_p2,
            steps: &[press(XTEST_MASTER)],
            allow: B_XI2_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, FOCUS)],
            moved: &[moved(A, Kind::Core, FOCUS, CHILD, P_EVENT)],
            calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Core, FOCUS)],
            grab: Some(&[implicit(A, FOCUS, false)]),

            ..NOTHING
        },
    },
    // Mutation: the XI2 route window is the first window with a selection rather
    // than the first with an allowed one, so the denied copy at C ends the walk.
    InputRow {
        name: "p3_xi2_walk_skips_a_denied_window",
        scenario: &Scenario {
            setup: setup_p3,
            steps: &[press(XTEST_MASTER)],
            allow: B_XI2_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
            moved: &[moved(
                A,
                Kind::Xi2(DEVICEID_MASTER_POINTER),
                FOCUS,
                CHILD,
                P_EVENT,
            )],
            calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Xi2, FOCUS)],
            grab: Some(&[implicit(A, FOCUS, true)]),

            ..NOTHING
        },
    },
    // B's slave and master forms at C come from one check. Denied: B gets
    // neither, and A's master form at P is the only copy.
    // Mutation: the slave and master forms each ask Receive (two calls for B),
    // or the master form is checked at the slave pass's window.
    InputRow {
        name: "p4_slave_and_master_forms_share_one_check",
        scenario: &Scenario {
            setup: setup_p4,
            steps: &[motion(XTEST_SLAVE)],
            allow: B_BOTH_FORMS_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
            moved: &[moved(
                A,
                Kind::Xi2(DEVICEID_MASTER_POINTER),
                FOCUS,
                CHILD,
                MOTION_EVENT_AT_P,
            )],
            calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Xi2, FOCUS)],
            grab: None,

            ..NOTHING
        },
    },
    // A slave motion moves the sprite from P into C. B selects the slave form on C
    // only, so the slave form (routed from P) has no recipient and B gets nothing,
    // in every mode. The route from the live target C writes no slave copy, so it
    // asks nothing.
    // Mutation: the slave form's route from the live target (not the earlier
    // window) goes through the memo (`slave_form_checked` there), so B's selection
    // on C is asked although no copy of it is ever written.
    InputRow {
        name: "p4b_no_check_for_the_slave_route_from_the_live_target",
        scenario: &Scenario {
            setup: setup_p4b,
            steps: &[motion(XTEST_SLAVE)],
            allow: NOTHING,
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Xi2, CHILD)],
        denied: NOTHING,
    },
    // B's slave press copy (routed by the slave press route) and its master copy
    // at C share the one check the master route made. Denied: neither form is
    // written, and the one call is not repeated.
    // Mutation: the slave press copy (not a grab attempt) takes a fresh
    // `receive_allows` instead of the dispatch memo, so B is asked twice.
    InputRow {
        name: "p4c_slave_press_and_master_forms_share_one_check",
        scenario: &Scenario {
            setup: setup_p4c,
            steps: &[press(XTEST_SLAVE)],
            allow: B_BOTH_FORMS_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Xi2, CHILD)],
        denied: Outcome {
            calls: &[(B, CallKind::Xi2, CHILD)],
            grab: Some(&[]),
            ..NOTHING
        },
    },
    // A's master XI2 copy shadows its core copy at C. Denied: A's XI2 copy is
    // refused, so its core copy at C is delivered.
    // Mutation: A's core copy is shadowed by its XI2 selection, not by the copy
    // that is allowed, so the denied XI2 still hides the core copy at C.
    InputRow {
        name: "p5_denied_xi2_reopens_that_clients_core",
        scenario: &Scenario {
            setup: setup_p5,
            steps: &[press(XTEST_MASTER)],
            allow: A_XI2_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, CHILD)],
            moved: &[moved(A, Kind::Core, CHILD, 0, C_EVENT)],
            calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
            grab: Some(&[implicit(A, CHILD, false)]),

            ..NOTHING
        },
    },
    // Denying A's core copy at C changes nothing: a shadowed core copy is not
    // checked, and the walk stops at C as it does with allow-all.
    // Mutation: a shadowed core copy is still checked before the walk stops.
    InputRow {
        name: "p5b_shadow_follows_the_master_copy_anywhere_core_denied",
        scenario: &P5B,
        deny: &[(A, CallKind::Core, CHILD)],
        denied: P5B.allow,
    },
    // Denying A's master XI2 copy at P reopens A's core copy at C, and the walk
    // stops there, so B at P gets nothing.
    // Mutation: a shadow that only applies at the same window (the core copy at C
    // is checked and then deduplicated).
    InputRow {
        name: "p5b_shadow_follows_the_master_copy_anywhere",
        scenario: &P5B,
        deny: &[(A, CallKind::Xi2, FOCUS)],
        denied: Outcome {
            frames: &[(A, Kind::Core, CHILD)],
            moved: &[moved(A, Kind::Core, CHILD, 0, C_EVENT)],
            calls: &[(A, CallKind::Xi2, FOCUS), (A, CallKind::Core, CHILD)],
            grab: Some(&[implicit(A, CHILD, false)]),

            ..NOTHING
        },
    },
    // Denied: the master route is P (A's master copy), so A's core copy at C is
    // shadowed and A gets its slave and master forms at P, with no core copy.
    // Mutation: the shadow uses the selection-only master route, which ends at C
    // (B's selection); A then keeps its core copy at C and gets no XI2 at P.
    // Open gap: this selection-only mutation (P-5c) is not caught by any row; the
    // row does catch P-5 (both routes selection-only).
    InputRow {
        name: "p5c_shadow_uses_the_allowed_master_route",
        scenario: &Scenario {
            setup: setup_p5c,
            steps: &[motion(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi2(DEVICEID_XTEST_POINTER), FOCUS),
                    (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                ],
                calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Xi2, FOCUS)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[
                (A, Kind::Xi2(DEVICEID_XTEST_POINTER), FOCUS),
                (A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS),
            ],
            moved: &[moved(
                A,
                Kind::Xi2(DEVICEID_MASTER_POINTER),
                FOCUS,
                CHILD,
                MOTION_EVENT_AT_P,
            )],
            calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Xi2, FOCUS)],
            grab: None,

            ..NOTHING
        },
    },
    // A slave press: A's core copy is deferred behind the slave pass. Denying it
    // drops that copy at admission, after the slave XI2 copy was written.
    // Mutation: the deferred core copy is checked again at the flush (two calls),
    // or never checked (the copy is written with no call).
    InputRow {
        name: "p6_deferred_core_copy_is_checked_at_admission",
        scenario: &Scenario {
            setup: setup_p6,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
                    (A, Kind::Core, CHILD),
                ],
                calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Xi2, CHILD)],
                grab: Some(&[implicit(A, CHILD, false), SLAVE_GRAB]),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD)],
            calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Xi2, CHILD)],
            grab: Some(&[SLAVE_GRAB]),
            ..NOTHING
        },
    },
    // A and B select master XI2 on P; denied A also selects core on C.
    // Mutation: build the shadow list from selection-only recipients at P, so
    // A's denied master copy still shadows its core copy on the walk. Xorg
    // 21.1.24 checks Receive before delivery to each client (`dix/events.c:2291`).
    InputRow {
        name: "p5d_denied_master_copy_does_not_shadow_that_clients_core",
        scenario: &Scenario {
            setup: setup_p5d,
            steps: &[motion(XTEST_MASTER)],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS),
                    (B, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS),
                ],
                calls: &[(A, CallKind::Xi2, FOCUS), (B, CallKind::Xi2, FOCUS)],
                ..NOTHING
            },
            order: CallOrder::PerClient,
        },
        deny: &[(A, CallKind::Xi2, FOCUS)],
        denied: Outcome {
            frames: &[
                (A, Kind::Core, CHILD),
                (B, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS),
            ],
            moved: &[moved(A, Kind::Core, CHILD, 0, (15, 15))],
            calls: &[
                (A, CallKind::Xi2, FOCUS),
                (B, CallKind::Xi2, FOCUS),
                (A, CallKind::Core, CHILD),
            ],
            grab: None,
            ..NOTHING
        },
    },
    // Guard: a master form that is not written asks nothing, so denying B's copy
    // changes nothing. Passes today.
    InputRow {
        name: "p7_no_check_for_a_form_not_emitted",
        scenario: &Scenario {
            setup: setup_p7,
            steps: &[press(XTEST_SLAVE)],
            allow: NOTHING,
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Xi2, CHILD)],
        denied: Outcome {
            grab: Some(&[]),
            ..NOTHING
        },
    },
    // Mutation: the owner qualifies by selection (the route returns C although the
    // copy there is denied, so nothing is written), or the natural core write asks
    // again (a second call for A at C when allowed).
    InputRow {
        name: "p8_denied_owner_copy_continues_the_natural_walk",
        scenario: &Scenario {
            setup: setup_p8,
            steps: &[press(XTEST_MASTER)],
            allow: A_CORE_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, FOCUS)],
            moved: &[moved(A, Kind::Core, FOCUS, CHILD, P_EVENT)],
            calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
            grab: None,

            ..NOTHING
        },
    },
    // Mutation: the denied owner keeps walking (or is dropped) although an allowed
    // foreign selector rejects the walk, so the grab window gets no copy.
    InputRow {
        name: "p9_denied_owner_with_allowed_foreign_falls_back",
        scenario: &Scenario {
            setup: setup_p9,
            steps: &[press(XTEST_MASTER)],
            allow: A_XI2_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, ROOT)],
            moved: &[moved(A, Kind::Core, ROOT, FOCUS, POINTER)],
            calls: &[
                (A, CallKind::Xi2, CHILD),
                (B, CallKind::Core, CHILD),
                (A, CallKind::Core, ROOT),
            ],
            grab: None,

            ..NOTHING
        },
    },
    // Mutation: the core fallback takes the memo's result for (A, G, core)
    // instead of a fresh check (this row then has one call for A, not two).
    InputRow {
        name: "p9_denied_owner_with_allowed_foreign_falls_back_core_same_window",
        scenario: &Scenario {
            setup: setup_p9_core_same_window,
            steps: &[press(XTEST_MASTER)],
            allow: A_CORE_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            calls: &[
                (A, CallKind::Core, CHILD),
                (B, CallKind::Xi2, CHILD),
                (A, CallKind::Core, CHILD),
            ],
            ..NOTHING
        },
    },
    // Mutation: a foreign selector rejects the walk by selection (the denied
    // selector at C sends A to the grab window instead of on to P).
    InputRow {
        name: "p10_denied_foreign_selector_does_not_reject",
        scenario: &Scenario {
            setup: setup_p10,
            steps: &[press(XTEST_MASTER)],
            allow: Outcome {
                frames: &[(A, Kind::Core, ROOT)],
                calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, ROOT)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, FOCUS)],
            moved: &[moved(A, Kind::Core, FOCUS, CHILD, P_EVENT)],
            calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
            grab: None,

            ..NOTHING
        },
    },
    // Mutation: the foreign selectors are evaluated before the owner (an extra
    // call for B when A qualifies), B's master XI2 copy is asked under the
    // grab-owned master form (a call for B in the allowed run).
    InputRow {
        name: "p11_owner_qualifies_in_a_later_protocol",
        scenario: &Scenario {
            setup: setup_p11,
            steps: &[press(XTEST_MASTER)],
            allow: A_CORE_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, ROOT)],
            moved: &[moved(A, Kind::Core, ROOT, FOCUS, POINTER)],
            calls: &[
                (A, CallKind::Core, CHILD),
                (B, CallKind::Xi2, CHILD),
                (A, CallKind::Core, ROOT),
            ],
            grab: None,

            ..NOTHING
        },
    },
    // Mutation: the owner qualifies only through the first protocol it selected
    // (this row then falls back to the grab window).
    InputRow {
        name: "p11_owner_qualifies_in_a_later_protocol_own_protocols",
        scenario: &Scenario {
            setup: setup_p11_own_protocols,
            steps: &[press(XTEST_MASTER)],
            allow: A_XI2_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, CHILD)],
            moved: &[moved(A, Kind::Core, CHILD, 0, C_EVENT)],
            calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
            grab: None,

            ..NOTHING
        },
    },
    // A denial at the grab window is a delivery: C's selectors get nothing.
    // Mutation: the denial is not a delivery (C's selectors get the press).
    InputRow {
        name: "p12_grab_window_denial_counts_as_delivered",
        scenario: &Scenario {
            setup: setup_p12::<CORE_BUTTON_PRESS>,
            steps: &[press(XTEST_MASTER)],
            allow: Outcome {
                frames: &[(A, Kind::Core, ROOT)],
                calls: &[(A, CallKind::Core, ROOT)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, ROOT)],
        denied: ASKED_A_CORE_ROOT,
    },
    // Mutation: the check moves behind the grab mask (no call here).
    InputRow {
        name: "p12_grab_window_denial_counts_as_delivered_mask",
        scenario: &Scenario {
            setup: setup_p12::<CORE_MOTION>,
            steps: &[press(XTEST_MASTER)],
            allow: Outcome {
                calls: &[(A, CallKind::Core, ROOT)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, ROOT)],
        denied: ASKED_A_CORE_ROOT,
    },
    // Mutation: the XI2 grab asks B's selector (a call for B).
    InputRow {
        name: "p12_grab_window_denial_counts_as_delivered_xi2",
        scenario: &Scenario {
            setup: setup_p12_xi2,
            steps: &[press(XTEST_MASTER)],
            allow: Outcome {
                frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
                calls: &[(A, CallKind::Xi2, ROOT)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Xi2, ROOT)],
        denied: ASKED_A_XI2_ROOT,
    },
    // Mutation: the XI2 owner qualifies by selection (nothing is written at C),
    // or the natural XI2 write asks again (two calls for A at C when allowed).
    InputRow {
        name: "p13_xi2_owner_events_fallback_is_fresh",
        scenario: &Scenario {
            setup: setup_p13::<ROOT>,
            steps: &[press(XTEST_MASTER)],
            allow: A_XI2_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
            moved: &[moved(
                A,
                Kind::Xi2(DEVICEID_MASTER_POINTER),
                ROOT,
                FOCUS,
                POINTER,
            )],
            calls: &[
                (A, CallKind::Xi2, CHILD),
                (B, CallKind::Xi2, CHILD),
                (A, CallKind::Xi2, ROOT),
            ],
            grab: None,

            ..NOTHING
        },
    },
    // The fallback reuses the memo for G (one call for A at C here): no probe
    // replays this edit.
    InputRow {
        name: "p13_xi2_owner_events_fallback_is_fresh_same_window",
        scenario: &Scenario {
            setup: setup_p13::<CHILD>,
            steps: &[press(XTEST_MASTER)],
            allow: A_XI2_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            calls: &[
                (A, CallKind::Xi2, CHILD),
                (B, CallKind::Xi2, CHILD),
                (A, CallKind::Xi2, CHILD),
            ],
            ..NOTHING
        },
    },
    // A sync `GrabButton` on G: the activating press is denied to its owner, and
    // the grab still activates, freezes and stores the press; the next motion is
    // queued behind the freeze.
    // Mutation: the passive core activating write is unchecked (p14 core rows and
    // the activation row).
    InputRow {
        name: "p14_denied_activating_press_still_activates_and_freezes@press",
        scenario: &P14_CORE,
        deny: &[(A, CallKind::Core, ROOT)],
        denied: ASKED_A_CORE_ROOT,
    },
    InputRow {
        name: "p14_denied_activating_press_still_activates_and_freezes",
        scenario: &Scenario {
            steps: &[press(XTEST_MASTER), motion(XTEST_MASTER)],
            allow: Outcome {
                grab: Some(&[passive(ROOT, false), FROZEN_BY_PRESS, MOTION_QUEUED]),
                ..P14_CORE.allow
            },
            ..P14_CORE
        },
        deny: &[(A, CallKind::Core, ROOT)],
        denied: ASKED_A_CORE_ROOT,
    },
    // A sync `XIPassiveGrabDevice` on the master from an attached slave origin:
    // A's copy on G is denied, nobody else gets the press, and the grab still
    // freezes with the press stored. The next motion delivers its slave part and
    // defers the master part behind the freeze; thawing runs the master part,
    // which is the one attempt, asked once.
    // Mutation: the grab-window result is ignored, or the XI2 master block asks
    // for the grab window without the emitted-form gate (a phantom call after the
    // motion, and a second one at the thaw); the slave rows catch both.
    InputRow {
        name: "p14_denied_xi2_activating_press_still_freezes_from_a_slave_origin@press",
        scenario: &P14_FROM_SLAVE,
        deny: &[(A, CallKind::Xi2, ROOT)],
        denied: ASKED_A_XI2_ROOT,
    },
    InputRow {
        name: "p14_denied_xi2_activating_press_still_freezes_from_a_slave_origin@motion",
        scenario: &Scenario {
            steps: &[press(XTEST_SLAVE), motion(XTEST_SLAVE)],
            allow: Outcome {
                grab: Some(&[passive(ROOT, true), FROZEN_BY_PRESS, MASTER_PART_QUEUED]),
                ..P14_FROM_SLAVE.allow
            },
            ..P14_FROM_SLAVE
        },
        deny: &[(A, CallKind::Xi2, ROOT)],
        denied: ASKED_A_XI2_ROOT,
    },
    InputRow {
        name: "p14_denied_xi2_activating_press_still_freezes_from_a_slave_origin",
        scenario: &Scenario {
            steps: &[
                press(XTEST_SLAVE),
                motion(XTEST_SLAVE),
                Step::Request(allow_master::<XI_ASYNC_DEVICE>, &[]),
            ],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT),
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT),
                ],
                calls: &[(A, CallKind::Xi2, ROOT), (A, CallKind::Xi2, ROOT)],
                grab: Some(&[passive(ROOT, true)]),
                ..NOTHING
            },
            ..P14_FROM_SLAVE
        },
        deny: &[(A, CallKind::Xi2, ROOT)],
        denied: Outcome {
            calls: &[(A, CallKind::Xi2, ROOT), (A, CallKind::Xi2, ROOT)],
            ..NOTHING
        },
    },
    // The same grab from a master origin (`xi2_grab_delivery`): A also selects the
    // master XI2 press on C, which is the window its copy is routed to. Denying
    // that copy writes nothing, asks once, and still freezes with the press stored.
    // Mutation: the unchecked owner write under `xi2_grab_delivery` delivers the
    // denied copy.
    InputRow {
        name: "p14_denied_xi2_activating_press_from_a_master_origin_still_freezes@press",
        scenario: &P14_FROM_MASTER,
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: ASKED_A_XI2_CHILD,
    },
    // XIAllowEvents(ReplayDevice) replays the stored press and then releases the
    // motion queued behind it. Both checks happen in this one request step.
    // Mutation: shortening every event named by this two-event step erases the
    // press/motion distinction; encoding the replayed press with detail zero
    // must fail even though the motion in this step correctly has detail zero.
    InputRow {
        name: "p14_denied_xi2_activating_press_from_a_master_origin_still_freezes@replay",
        scenario: &Scenario {
            steps: &[
                press(XTEST_MASTER),
                motion(XTEST_MASTER),
                Step::Request(
                    allow_master::<XI_REPLAY_DEVICE>,
                    &[press(XTEST_MASTER), motion(XTEST_MASTER)],
                ),
            ],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                ],
                calls: &[
                    (A, CallKind::Xi2, CHILD),
                    (A, XI2_PRESS_CALL, CHILD),
                    (A, MOTION_CALL, CHILD),
                ],
                grab: Some(&[implicit(A, CHILD, true)]),
                ..P14_FROM_MASTER.allow
            },
            ..P14_FROM_MASTER
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            calls: &[(A, CallKind::Xi2, CHILD), (A, XI2_PRESS_CALL, CHILD)],
            grab: Some(&[]),
            ..NOTHING
        },
    },
    InputRow {
        name: "p14_denied_xi2_activating_press_from_a_master_origin_still_freezes",
        scenario: &Scenario {
            steps: &[press(XTEST_MASTER), motion(XTEST_MASTER)],
            allow: Outcome {
                grab: Some(&[passive(ROOT, true), FROZEN_BY_PRESS, MOTION_QUEUED]),
                ..P14_FROM_MASTER.allow
            },
            ..P14_FROM_MASTER
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: ASKED_A_XI2_CHILD,
    },
    // The same sync master grab with owner_events, and A selecting the master XI2
    // motion on C: the follow-up slave motion defers its master part, so the
    // route that would ask A@C for that copy must not ask yet.
    InputRow {
        name: "p14_deferred_master_part_asks_nothing_in_the_route@press",
        scenario: &P14_OWNER_EVENTS,
        deny: &[(A, CallKind::Xi2, ROOT)],
        denied: ASKED_A_XI2_ROOT,
    },
    // Mutation: the master block's route takes the memo although the master form
    // is not emitted in this dispatch (a phantom A@C call, after the motion).
    InputRow {
        name: "p14_deferred_master_part_asks_nothing_in_the_route",
        scenario: &Scenario {
            steps: &[press(XTEST_SLAVE), motion(XTEST_SLAVE)],
            allow: Outcome {
                grab: Some(&[passive(ROOT, true), FROZEN_BY_PRESS, MASTER_PART_QUEUED]),
                ..P14_OWNER_EVENTS.allow
            },
            ..P14_OWNER_EVENTS
        },
        deny: &[(A, CallKind::Xi2, ROOT)],
        denied: ASKED_A_XI2_ROOT,
    },
    // The activation dispatch writes only the press, on G, so the XI2 route asks
    // nothing about A's core copy at C and a denial there changes nothing.
    // Mutation: the XI2 block's route asks the core leg in an activation dispatch
    // (`core_checked` true): the denied run then has an A@C core call and walks
    // on to an XI2 press at P.
    InputRow {
        name: "activation_route_asks_no_core_copy",
        scenario: &Scenario {
            setup: setup_activation_owner_events,
            steps: &[press(XTEST_MASTER)],
            allow: Outcome {
                frames: &[(A, Kind::Core, ROOT)],
                calls: &[(A, CallKind::Core, ROOT)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, ROOT)],
            calls: &[(A, CallKind::Core, ROOT)],
            ..NOTHING
        },
    },
    // A denied on C: B on P gets the press and owns the implicit grab.
    // Mutation (the core candidate): the candidate is any walk recipient, denied
    // or not, so A owns the grab and the release goes to A at C.
    InputRow {
        name: "p15_denied_candidate_is_not_the_implicit_owner@press",
        scenario: &P15_PRESS,
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Core, FOCUS)],
            moved: &[moved(B, Kind::Core, FOCUS, CHILD, P_EVENT)],
            calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, FOCUS)],
            grab: Some(&[implicit(B, FOCUS, false)]),

            ..NOTHING
        },
    },
    // The release, with the pointer still over C, goes to B at P.
    InputRow {
        name: "p15_denied_candidate_is_not_the_implicit_owner",
        scenario: &Scenario {
            steps: &[press(XTEST_MASTER), release(XTEST_MASTER)],
            allow: Outcome {
                frames: &[(A, Kind::Core, CHILD), (A, Kind::Core, CHILD)],
                calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, CHILD)],
                grab: Some(&[]),
                ..NOTHING
            },
            ..P15_PRESS
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Core, FOCUS), (B, Kind::Core, FOCUS)],
            moved: &[
                moved(B, Kind::Core, FOCUS, CHILD, P_EVENT),
                moved(B, Kind::Core, FOCUS, CHILD, P_EVENT),
            ],
            calls: &[
                (A, CallKind::Core, CHILD),
                (B, CallKind::Core, FOCUS),
                (B, CallKind::Core, FOCUS),
            ],
            grab: None,

            ..NOTHING
        },
    },
    // A alone on C, denied: nobody receives the press and no pointer grab is
    // active afterwards.
    // Mutation (the core candidate): the denied recipient still qualifies, so A
    // owns an implicit grab it never received a press for.
    InputRow {
        name: "p16_all_denied_no_implicit_grab",
        scenario: &Scenario {
            setup: setup_p16,
            steps: &[press(XTEST_MASTER)],
            allow: Outcome {
                frames: &[(A, Kind::Core, CHILD)],
                calls: &[(A, CallKind::Core, CHILD)],
                grab: Some(&[implicit(A, CHILD, false)]),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            calls: &[(A, CallKind::Core, CHILD)],
            grab: Some(&[]),
            ..NOTHING
        },
    },
    // Both select the master pointer's XI2 press on C; A is the window's owner and
    // wins with allow-all, and with A denied B owns the grab. (The mutation that a
    // denied copy still enters the owner preference is not caught by any probe.)
    InputRow {
        name: "p17_xi2_owner_preference_among_allowed",
        scenario: &Scenario {
            setup: setup_p17,
            steps: &[press(XTEST_MASTER)],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                    (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                ],
                calls: &[(A, CallKind::Xi2, CHILD), (B, CallKind::Xi2, CHILD)],
                grab: Some(&[implicit(A, CHILD, true)]),
                ..NOTHING
            },
            order: CallOrder::PerClient,
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
            calls: &[(A, CallKind::Xi2, CHILD), (B, CallKind::Xi2, CHILD)],
            grab: Some(&[implicit(B, CHILD, true)]),
            ..NOTHING
        },
    },
    // Slave origin; A selects the slave's XI2 press on C, B its XI1 press on C. A
    // denied: B gets the XI1 form at C and owns the XI1 implicit grab, with one
    // call.
    // Mutation: the protocol is chosen by selection (the XI2 selector wins
    // though denied: B gets nothing); or the XI1 copy is checked a second time.
    InputRow {
        name: "p18_denied_slave_xi2_falls_to_xi1",
        scenario: &Scenario {
            setup: setup_p18,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD)],
                calls: &[(A, CallKind::Xi2, CHILD)],
                grab: Some(&[SLAVE_GRAB]),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
            moved: &[moved(
                B,
                Kind::Xi1(DEVICEID_XTEST_POINTER),
                CHILD,
                0,
                C_EVENT,
            )],
            calls: &[(A, CallKind::Xi2, CHILD), (B, XI1_PRESS_CALL, CHILD)],
            grab: Some(&[xi1_implicit(B, CHILD)]),

            ..NOTHING
        },
    },
    // A's XI1 press selector on C is denied, B's on P is not: the walk continues
    // and B gets the press at P.
    // Mutation: a denied XI1 selector stops the walk (selection decides the
    // window), so B gets nothing.
    InputRow {
        name: "p19_denied_xi1_press_continues",
        scenario: &Scenario {
            setup: setup_p19,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
                calls: &[(A, XI1_PRESS_CALL, CHILD)],
                grab: Some(&[xi1_implicit(A, CHILD)]),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, XI1_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
            moved: &[moved(
                B,
                Kind::Xi1(DEVICEID_XTEST_POINTER),
                FOCUS,
                CHILD,
                P_EVENT,
            )],
            calls: &[(A, XI1_PRESS_CALL, CHILD), (B, XI1_PRESS_CALL, FOCUS)],
            grab: Some(&[xi1_implicit(B, FOCUS)]),

            ..NOTHING
        },
    },
    // Two XI1 press selectors on C, the one that also selected the button grab
    // class is denied: the other owns the XI1 implicit grab (allow-all: the grab
    // class holder).
    // Mutation: the owner is chosen among the selectors, not among the allowed
    // recipients, so the denied B owns the grab.
    InputRow {
        name: "p20_xi1_implicit_owner_from_allowed",
        scenario: &Scenario {
            setup: setup_p20,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
                    (B, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
                ],
                calls: &[(A, XI1_PRESS_CALL, CHILD), (B, XI1_PRESS_CALL, CHILD)],
                grab: Some(&[xi1_implicit(B, CHILD)]),
                ..NOTHING
            },
            order: CallOrder::PerClient,
        },
        deny: &[(B, XI1_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
            calls: &[(A, XI1_PRESS_CALL, CHILD), (B, XI1_PRESS_CALL, CHILD)],
            grab: Some(&[xi1_implicit(A, CHILD)]),
            ..NOTHING
        },
    },
    // An XI1 passive grab takes the slave press, so the router never reaches the
    // selection walk: A's selector copy is not written and Receive is not asked
    // (the activating write is the grab owner's one fresh check).
    // Mutation: the route asks the XI1 selectors although a passive grab matches
    // (`xi1_routed` ignores it).
    InputRow {
        name: "p20b_xi1_passive_activation_asks_no_selector",
        scenario: &P20B,
        deny: &[(A, XI1_PRESS_CALL, CHILD)],
        denied: P20B.allow,
    },
    // With the owner denied the grab still activates and nobody gets the press.
    // Mutation: the activating write is unchecked.
    InputRow {
        name: "p20b_xi1_passive_activation_owner_denied",
        scenario: &P20B,
        deny: &[(B, XI1_PRESS_CALL, FOCUS)],
        denied: Outcome {
            calls: &[(B, XI1_PRESS_CALL, FOCUS)],
            ..NOTHING
        },
    },
    // A selects the slave's XI2 press on the root, B its XI1 press, and the press
    // is over the bare root: no XI2 copy is written, so Receive is not asked for
    // A's, and a denial must not hand the press to B (nor give B an XI1 grab).
    // Mutation: the XI2 leg is asked without the top-level condition.
    InputRow {
        name: "i1a_bare_root_slave_xi2_is_not_asked",
        scenario: &Scenario {
            setup: setup_i1a,
            steps: &[button(
                XTEST_SLAVE,
                PointerEventKind::ButtonPress,
                BARE_ROOT,
            )],
            allow: NOTHING,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Xi2, ROOT)],
        denied: NOTHING,
    },
    // Only XI1 selectors on the root, the press over the bare root: the router
    // writes the XI1 form, so each selector is asked once and the denied one gets
    // nothing.
    // Mutation: the XI1 check is gated on the XI2 flag (here false).
    InputRow {
        name: "i1b_bare_root_xi1_selectors_are_checked",
        scenario: &Scenario {
            setup: setup_i1b,
            steps: &[button(
                XTEST_SLAVE,
                PointerEventKind::ButtonPress,
                BARE_ROOT,
            )],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT),
                    (B, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT),
                ],
                calls: &[(A, XI1_PRESS_CALL, ROOT), (B, XI1_PRESS_CALL, ROOT)],
                ..NOTHING
            },
            order: CallOrder::PerClient,
        },
        deny: &[(A, XI1_PRESS_CALL, ROOT)],
        denied: Outcome {
            frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT)],
            calls: &[(A, XI1_PRESS_CALL, ROOT), (B, XI1_PRESS_CALL, ROOT)],
            grab: Some(&[xi1_implicit(B, ROOT)]),
            ..NOTHING
        },
    },
    // A and B select the master raw press on the root, the requester the slave's;
    // A is denied: only A's copy goes, B and the requester keep theirs.
    // Mutation: the raw copies are written unchecked (every denied-run assertion
    // fails), or a denial stops the raw fanout (B or the requester lose theirs).
    InputRow {
        name: "p21_denied_raw_root_copy_drops_only_that_copy",
        scenario: &Scenario {
            setup: setup_p21,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[
                    (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_POINTER), ROOT),
                    (A, Kind::Raw(DEVICEID_MASTER_POINTER), ROOT),
                    (B, Kind::Raw(DEVICEID_MASTER_POINTER), ROOT),
                ],
                calls: &[
                    (SEND_CLIENT, RAW_BUTTON_PRESS_CALL, ROOT),
                    (A, RAW_BUTTON_PRESS_CALL, ROOT),
                    (B, RAW_BUTTON_PRESS_CALL, ROOT),
                ],
                ..NOTHING
            },
            order: CallOrder::PerClient,
        },
        deny: &[(A, RAW_BUTTON_PRESS_CALL, ROOT)],
        denied: Outcome {
            frames: &[
                (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_POINTER), ROOT),
                (B, Kind::Raw(DEVICEID_MASTER_POINTER), ROOT),
            ],
            calls: &[
                (SEND_CLIENT, RAW_BUTTON_PRESS_CALL, ROOT),
                (A, RAW_BUTTON_PRESS_CALL, ROOT),
                (B, RAW_BUTTON_PRESS_CALL, ROOT),
            ],
            ..NOTHING
        },
    },
    // The scroll Motion of a wheel press follows the ordinary walk: A's denied
    // copy on C does not stop it, and B at P gets the Motion.
    // Mutation: the scroll Motion routes by selection only (the denied row then
    // writes nothing for B and asks nothing of B), or is written unchecked.
    InputRow {
        name: "p22_scroll_motion_follows_the_walk",
        scenario: &Scenario {
            setup: setup_scroll_walk,
            steps: &[WHEEL_PRESS],
            allow: Outcome {
                frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
                calls: &[(A, SCROLL_MOTION_CALL, CHILD)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, SCROLL_MOTION_CALL, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
            moved: &[moved(
                B,
                Kind::Xi2(DEVICEID_MASTER_POINTER),
                FOCUS,
                CHILD,
                P_EVENT,
            )],
            calls: &[
                (A, SCROLL_MOTION_CALL, CHILD),
                (B, SCROLL_MOTION_CALL, FOCUS),
            ],
            grab: None,

            ..NOTHING
        },
    },
    // The stop routes from its own probe hit. A's denied batch on C drops A's two
    // Motions and the walk does not resume (B at P gets nothing and is not
    // asked); allowed, A gets both.
    // Mutations: the stop routes through the memo (B gets it at P and is asked);
    // one check per event (two calls for A).
    InputRow {
        name: "p23_scroll_stop_is_not_rerouted",
        scenario: &Scenario {
            setup: setup_scroll_walk,
            steps: &[SCROLL_STOP],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                ],
                calls: &[(A, STOP_BATCH, CHILD)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, STOP_BATCH, CHILD)],
        denied: Outcome {
            calls: &[(A, STOP_BATCH, CHILD)],
            ..NOTHING
        },
    },
    // A client with both device forms on one window is asked once for both forms'
    // four events.
    // Mutation: one check per form (two calls here).
    InputRow {
        name: "p23_scroll_stop_is_not_rerouted_two_forms_denied",
        scenario: &Scenario {
            setup: setup_scroll_stop_two_forms,
            steps: &[SCROLL_STOP],
            allow: Outcome {
                frames: &[
                    (A, Kind::Xi2(PHYSICAL_DEVICE), CHILD),
                    (A, Kind::Xi2(PHYSICAL_DEVICE), CHILD),
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                    (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
                ],
                calls: &[(A, STOP_BATCH, CHILD)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, STOP_BATCH, CHILD)],
        denied: Outcome {
            calls: &[(A, STOP_BATCH, CHILD)],
            ..NOTHING
        },
    },
    // The scroll Motion of an XI2 grab with owner_events false is a grab-window
    // copy of its own: one fresh check, whatever the press's check at that
    // window said. Denying the press check leaves the Motion written.
    // Mutation: the Motion reuses the press's grab-window result (this row then
    // drops the Motion).
    InputRow {
        name: "p22_scroll_motion_grab_window_has_its_own_check_press_denied",
        scenario: &P22_GRAB,
        deny: &[(A, CallKind::Xi2, ROOT)],
        denied: P22_GRAB.allow,
    },
    // Denying the Motion check drops it.
    // Mutation: the Motion is written unchecked (this row writes it).
    InputRow {
        name: "p22_scroll_motion_grab_window_has_its_own_check_motion_denied",
        scenario: &P22_GRAB,
        deny: &[(A, SCROLL_MOTION_CALL, ROOT)],
        denied: Outcome {
            calls: P22_GRAB.allow.calls,
            ..NOTHING
        },
    },
    // Slave motion over C: A selects XI1 `DeviceMotionNotify` on C, B on P. A's
    // copy denied: the walk goes on and B gets it at P.
    // Mutation: a denied XI1 selector stops the walk (selection decides the
    // window), so B gets nothing.
    InputRow {
        name: "p24_denied_xi1_selector_advances_the_walk",
        scenario: &Scenario {
            setup: setup_p24,
            steps: &[motion(XTEST_SLAVE)],
            allow: A_XI1_MOTION_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, XI1_MOTION_CALL, CHILD)],
        denied: Outcome {
            frames: &[
                (B, Kind::Xi1Motion(DEVICEID_XTEST_POINTER), FOCUS),
                (B, Kind::Xi1Valuator(DEVICEID_XTEST_POINTER), 0),
            ],
            moved: &[moved(
                B,
                Kind::Xi1Motion(DEVICEID_XTEST_POINTER),
                FOCUS,
                CHILD,
                MOTION_EVENT_AT_P,
            )],
            calls: &[(A, XI1_MOTION_CALL, CHILD), (B, XI1_MOTION_CALL, FOCUS)],
            grab: None,

            ..NOTHING
        },
    },
    // The motion event and its valuator continuation are decided by one call with
    // the two-description batch: denied writes neither frame.
    // Mutation: the route or the write checks per event (two calls; the denied
    // batch never matches either single-description call, so both frames are
    // written).
    InputRow {
        name: "p25_device_motion_and_valuator_are_one_batch",
        scenario: &Scenario {
            setup: setup_p25,
            steps: &[motion(XTEST_SLAVE)],
            allow: A_XI1_MOTION_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, XI1_MOTION_CALL, CHILD)],
        denied: Outcome {
            calls: &[(A, XI1_MOTION_CALL, CHILD)],
            ..NOTHING
        },
    },
    // Slave origin, XI1 `GrabDevice` by A on G with `owner_events`: with A's own
    // copy on C allowed A gets it at C and the foreign selector B is not asked
    // (the allow-all run). With A denied, B (allowed) sends the event to G: A
    // gets one fresh check there.
    // Mutations: the owner copy is not checked in the route (selection decides);
    // the grab-window copy is written unchecked (the three p26 rows).
    InputRow {
        name: "p26_xi1_grab_owner_denied_falls_to_the_grab_window",
        scenario: &P26_OWNER_EVENTS,
        deny: &[(A, XI1_PRESS_CALL, CHILD)],
        denied: P26_FALLS_TO_ROOT,
    },
    // Without `owner_events` the natural walk is not checked at all: only A's
    // copy at G, and a denial there is a delivery (the grab stays).
    // Mutation: the natural walk is asked without `owner_events`.
    InputRow {
        name: "p26_xi1_grab_without_owner_events_asks_only_the_grab_window",
        scenario: &Scenario {
            setup: setup_p26::<false>,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT)],
                calls: &[(A, XI1_PRESS_CALL, ROOT)],
                grab: Some(&[xi1_implicit(A, ROOT)]),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, XI1_PRESS_CALL, ROOT)],
        denied: Outcome {
            calls: &[(A, XI1_PRESS_CALL, ROOT)],
            ..NOTHING
        },
    },
    // A denied on C, B allowed on C: B's copy rejects the walk, so A does not
    // reach its own selector on P: it gets the event at G.
    InputRow {
        name: "p26_xi1_grab_foreign_copy_rejects_the_walk",
        scenario: &Scenario {
            setup: setup_p26_foreign_rejects,
            ..P26_OWNER_EVENTS
        },
        deny: &[(A, XI1_PRESS_CALL, CHILD)],
        denied: P26_FALLS_TO_ROOT,
    },
    // The press creates an implicit XI1 grab on C with a press-only device
    // mask. The later motion is not written, but its grab-window Receive check
    // still occurs before the mask, as in Xorg 21.1.24 `dix/events.c:4390`.
    // Mutation: move that check below the device-mask test; the denied motion
    // attempt then disappears from the trace.
    InputRow {
        name: "p26_xi1_implicit_grab_window_is_checked_before_the_device_mask",
        scenario: &Scenario {
            setup: setup_p26_implicit_device_mask,
            steps: &[press(XTEST_SLAVE), motion(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
                calls: &[(A, XI1_PRESS_CALL, CHILD), (A, XI1_MOTION_CALL, CHILD)],
                grab: Some(&[xi1_implicit(A, CHILD)]),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, XI1_MOTION_CALL, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
            calls: &[(A, XI1_PRESS_CALL, CHILD), (A, XI1_MOTION_CALL, CHILD)],
            grab: Some(&[xi1_implicit(A, CHILD)]),
            ..NOTHING
        },
    },
    // An XIGrabDevice on the slave with `owner_events` and ButtonPress in its
    // mask; A selects the XI1 press on C. A's XI1 copy denied: the XI2 route
    // falls back to the grab window and the XI1 selection path delivers nothing
    // to A (one XI1 call, one XI2 grab-window call).
    // Mutation: the filter is selection-only (A also gets the XI1 copy at C:
    // double delivery), or the router asks again.
    InputRow {
        name: "p27_xi1_slave_grab_filter_agrees_with_the_xi2_route",
        scenario: &Scenario {
            setup: setup_p27,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
                calls: &[(A, XI1_PRESS_CALL, CHILD)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, XI1_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT)],
            moved: &[moved(
                A,
                Kind::Xi2(DEVICEID_XTEST_POINTER),
                ROOT,
                FOCUS,
                POINTER,
            )],
            calls: &[(A, XI1_PRESS_CALL, CHILD), (A, CallKind::Xi2, ROOT)],
            grab: None,

            ..NOTHING
        },
    },
    // B's foreign XI1 copy on C is denied, A's own is on P. Allow-all: B's copy
    // rejects the walk, A gets the XI2 grab-window copy. Denied: the route reaches
    // A's selector on P and the router writes it there, though a selection-only
    // walk would stop at B's selector on C and give A nothing.
    // Mutation: the router walks the selectors again without the memo.
    InputRow {
        name: "p27_xi1_slave_grab_filter_writes_at_the_route_window",
        scenario: &Scenario {
            setup: setup_p27_later_window,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT)],
                calls: &[(B, XI1_PRESS_CALL, CHILD), (A, CallKind::Xi2, ROOT)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(B, XI1_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
            moved: &[moved(
                A,
                Kind::Xi1(DEVICEID_XTEST_POINTER),
                FOCUS,
                CHILD,
                P_EVENT,
            )],
            calls: &[(B, XI1_PRESS_CALL, CHILD), (A, XI1_PRESS_CALL, FOCUS)],
            grab: None,

            ..NOTHING
        },
    },
    // The activating press queues its XI1 route behind the sync slave grab;
    // AsyncDevice re-enters the XI1 filter with a fresh memo. The filter must
    // not ask Receive for the slave XI2 copy that this thaw does not write.
    // Mutation: pass xi2_known_only=false from the thaw filter, adding its
    // phantom XI2 call to the thaw trace.
    InputRow {
        name: "p27_thawed_xi1_press_filter_asks_no_xi2_copy@press",
        scenario: &P27_THAWED_XI1_FILTER_PRESS,
        deny: &[(A, XI2_PRESS_CALL, CHILD)],
        denied: P27_THAWED_XI1_FILTER_PRESS.allow,
    },
    InputRow {
        name: "p27_thawed_xi1_press_filter_asks_no_xi2_copy",
        scenario: &P27_THAWED_XI1_FILTER,
        deny: &[(A, XI2_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT)],
            calls: &[(A, CallKind::Xi2, ROOT)],
            grab: Some(&[
                Grab::Detached {
                    device: DEVICEID_XTEST_POINTER,
                    master: DEVICEID_MASTER_POINTER,
                },
                SLAVE_PASSIVE_GRAB,
            ]),
            ..NOTHING
        },
    },
    // This sibling leaves XI2 unselected on C while retaining the sync slave
    // passive grab and XI1 selection. The queued Xi1Routed press then produces
    // an observable XI1 copy at thaw. Mutation: drop the dequeued Xi1Routed
    // entry in xi1_compute_freezes without routing it.
    InputRow {
        name: "p27_thawed_xi1_routed_entry_delivers_xi1_copy",
        scenario: &P27_THAWED_XI1_DELIVERY,
        deny: &[(A, XI1_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT)],
            calls: &[(A, CallKind::Xi2, ROOT), (A, XI1_PRESS_CALL, CHILD)],
            grab: Some(&[
                Grab::Detached {
                    device: DEVICEID_XTEST_POINTER,
                    master: DEVICEID_MASTER_POINTER,
                },
                SLAVE_PASSIVE_GRAB,
            ]),
            ..NOTHING
        },
    },
    // The live filter follows the slave XI2 route's decision in their shared
    // memo: when that XI2 copy is denied, A's selected XI1 copy is written.
    // Mutation: make a known-only XI2 selector count as allowed in the filter,
    // so it suppresses the XI1 copy after the slave route denied XI2.
    InputRow {
        name: "p27_live_filter_agrees_with_a_denied_slave_xi2_route",
        scenario: &Scenario {
            setup: setup_p27_live_filter,
            steps: &[press(XTEST_SLAVE)],
            allow: Outcome {
                frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD)],
                calls: &[(A, CallKind::Xi2, CHILD)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, XI2_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
            moved: &[moved(
                A,
                Kind::Xi1(DEVICEID_XTEST_POINTER),
                CHILD,
                0,
                C_EVENT,
            )],
            calls: &[(A, CallKind::Xi2, CHILD), (A, XI1_PRESS_CALL, CHILD)],
            ..NOTHING
        },
    },
    // A sync `GrabDeviceButton` by the requester on P activates on the press and
    // stores it (the activating write is one fresh check).
    InputRow {
        name: "p28_thawed_xi1_press_picks_the_owner_from_allowed@press",
        scenario: &P28_PRESS,
        deny: &[(B, XI1_PRESS_CALL, CHILD)],
        denied: P28_PRESS.allow,
    },
    // Its `AllowDeviceEvents(ReplayThisDevice)` re-routes the press through the
    // thaw with no decided delivery. Two XI1 press selectors on C; the one that
    // also selected the grab class (B) is denied: the other (A) owns the XI1
    // implicit grab. Allow-all: B, the grab class holder.
    // Mutation: the implicit owner is chosen among the selectors (the denied B
    // owns the grab), or the replay walk is unchecked (B gets the copy).
    InputRow {
        name: "p28_thawed_xi1_press_picks_the_owner_from_allowed",
        scenario: &Scenario {
            steps: &[press(XTEST_SLAVE), Step::Request(replay_slave, &[])],
            allow: Outcome {
                frames: &[
                    (SEND_CLIENT, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS),
                    (A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
                    (B, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
                ],
                calls: &[
                    (SEND_CLIENT, XI1_PRESS_CALL, FOCUS),
                    (A, XI1_PRESS_CALL, CHILD),
                    (B, XI1_PRESS_CALL, CHILD),
                ],
                grab: Some(&[xi1_implicit(B, CHILD)]),
                ..NOTHING
            },
            ..P28_PRESS
        },
        deny: &[(B, XI1_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[
                (SEND_CLIENT, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS),
                (A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
            ],
            calls: &[
                (SEND_CLIENT, XI1_PRESS_CALL, FOCUS),
                (A, XI1_PRESS_CALL, CHILD),
                (B, XI1_PRESS_CALL, CHILD),
            ],
            grab: Some(&[xi1_implicit(A, CHILD)]),
            ..NOTHING
        },
    },
];

#[test]
fn pointer_rows() {
    check_rows(ROWS);
}

#[test]
fn multi_event_request_runner_rejects_swapped_press_and_motion_calls() {
    let row = ROWS
        .iter()
        .find(|row| {
            row.name == "p14_denied_xi2_activating_press_from_a_master_origin_still_freezes@replay"
        })
        .expect("the p14 master replay row");
    assert_swapped_request_calls_fail(row.name, row.scenario, A, CHILD, &[4, 6], 4, 6);
}
