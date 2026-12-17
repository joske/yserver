//! XI2 RawMotion values from device motion: Xorg `GetPointerEvents` fills
//! `data_raw` from the unaccelerated mask before any transform
//! (`dix/getevents.c:1393`, `set_raw_valuators` `:211-231`) and `data`
//! after the CTM and acceleration (`:1406-1411` relative, `:1395-1403`
//! absolute); `eventToRawEvent` writes both with `double_to_fp3232`
//! (`dix/inpututils.c:1050-1066`).

use super::*;
use yserver_core::{
    backend::Backend,
    core_loop::{DeviceInfo, HostInputEvent, InputOrigin, message::LibinputConfigSnapshot},
    resources::ROOT_WINDOW,
    server::ServerState,
    xinput::{DeviceTransform, InputCapabilities, InputSourceId, XiFacetKind},
};

const HALF: DeviceTransform = DeviceTransform {
    m: [0.5, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 1.0],
};

/// Words 10..18 (axisvalues x, y; axisvalues_raw x, y as FP3232 pairs) of
/// every RawMotion in `bytes`.
fn raw_motion_values(bytes: &[u8]) -> Vec<[u32; 8]> {
    let word = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    let mut out = Vec::new();
    let mut i = 0;
    while i + 32 <= bytes.len() {
        let len = if bytes[i] & 0x7f == 35 {
            32 + 4 * word(i + 4) as usize
        } else {
            32
        };
        if bytes[i] & 0x7f == 35 && u16::from_le_bytes([bytes[i + 8], bytes[i + 9]]) == 17 {
            out.push(std::array::from_fn(|w| word(i + 40 + w * 4)));
        }
        i += len;
    }
    out
}

fn mouse(state: &mut ServerState, source: InputSourceId) -> u16 {
    state.xi_register_source(&DeviceInfo {
        source_id: source,
        enabled: true,
        resume_key: None,
        capabilities: InputCapabilities {
            keyboard: false,
            pointer: true,
            touch: false,
        },
        name: "raw mouse".into(),
        device_node: "/dev/input/event311".into(),
        sysname: "event311".into(),
        vendor_id: 1,
        product_id: 2,
        is_touchpad: false,
        config: LibinputConfigSnapshot::default(),
    });
    state
        .xi_devices
        .facet(source, XiFacetKind::PointerTouch)
        .expect("pointer facet")
}

/// A libinput motion with accelerated (1.5, -0.25) and unaccelerated
/// (0.625, -0.125) deltas: `axisvalues` = CTM(accelerated),
/// `axisvalues_raw` = unaccelerated, both with the fraction.
#[test]
fn raw_motion_carries_unaccelerated_raw_and_transformed_accelerated_values() {
    let mut backend = KmsBackend::for_tests();
    let mut state = ServerState::new();
    let source = InputSourceId(311);
    let facet = mouse(&mut state, source);
    let mut peer = kbd_map_client_id(&mut state, 9);
    state
        .clients
        .get_mut(&9)
        .unwrap()
        .xi2_masks
        .insert((ROOT_WINDOW, 1), 1 << 17);
    Backend::warp_pointer_root(&mut backend, &mut state, 400, 300);
    let _ = kbd_map_drain(&mut peer);
    let motion = || HostInputEvent::PointerMotion {
        origin: InputOrigin::Physical(source),
        x: 400,
        y: 300,
        time: 1,
        relative: true,
        dx: 0.625,
        dy: -0.125,
        motion_delta: Some([1.5, -0.25]),
        device_axes: None,
    };
    // FP3232 = floor integral, (in - floor) * 2^32: 1.5 → (1, 0x8000_0000),
    // -0.25 → (-1, 0xc000_0000), 0.625 → (0, 0xa000_0000),
    // -0.125 → (-1, 0xe000_0000).
    let raw = [0, 0xa000_0000, u32::MAX, 0xe000_0000];

    backend.on_host_input(&mut state, motion());
    let events = raw_motion_values(&kbd_map_drain(&mut peer));
    assert_eq!(
        events,
        [[
            1,
            0x8000_0000,
            u32::MAX,
            0xc000_0000,
            raw[0],
            raw[1],
            raw[2],
            raw[3]
        ]],
        "identity CTM: axisvalues 1.5, -0.25; raw 0.625, -0.125"
    );

    state.xi_devices.device_mut(facet).expect("facet").transform = HALF;
    backend.on_host_input(&mut state, motion());
    let events = raw_motion_values(&kbd_map_drain(&mut peer));
    assert_eq!(
        events,
        [[
            0,
            0xc000_0000,
            u32::MAX,
            0xe000_0000,
            raw[0],
            raw[1],
            raw[2],
            raw[3]
        ]],
        "0.5 CTM: axisvalues 0.75, -0.125; raw untouched"
    );
}

/// XTEST absolute motion to (200, 150) under a 0.5 CTM: Xorg reports the
/// given position as raw (`data_raw` before `scale_from_screen` and
/// `transformAbsolute`) and the transformed position as `axisvalues`.
/// Measured on Xvfb: valuators 99.5, 74.5; raw 200, 150.
#[test]
fn xtest_absolute_raw_motion_reports_the_given_and_transformed_position() {
    const XTEST: u8 = 146;
    const FAKE_INPUT: u8 = 2;
    let mut backend = KmsBackend::for_tests();
    let mut state = ServerState::new();
    let mut peer = kbd_map_client(&mut state);
    state
        .clients
        .get_mut(&5)
        .unwrap()
        .xi2_masks
        .insert((ROOT_WINDOW, 1), 1 << 17);
    state
        .xi_devices
        .device_mut(yserver_core::xinput::DEVICEID_XTEST_POINTER)
        .expect("XTEST pointer")
        .transform = HALF;
    let mut body = vec![0u8; 32];
    body[0] = 6; // MotionNotify
    body[20..22].copy_from_slice(&200i16.to_le_bytes());
    body[22..24].copy_from_slice(&150i16.to_le_bytes());
    kbd_map_request(&mut state, &mut backend, XTEST, FAKE_INPUT, &body);
    let events = raw_motion_values(&kbd_map_drain(&mut peer));
    assert_eq!(
        events,
        [[99, 0x8000_0000, 74, 0x8000_0000, 200, 0, 150, 0]],
        "axisvalues 99.5, 74.5; raw 200, 150"
    );
}

/// A non-XTEST absolute producer (a tablet; host-window motion likewise)
/// supplies the change in mapped position: it keeps that as raw and the
/// CTM'd delta as `axisvalues`, as before, not a position.
#[test]
fn physical_absolute_raw_motion_keeps_the_delta_payload() {
    let mut backend = KmsBackend::for_tests();
    let mut state = ServerState::new();
    let source = InputSourceId(312);
    let facet = mouse(&mut state, source);
    state.xi_devices.device_mut(facet).expect("facet").transform = HALF;
    let mut peer = kbd_map_client_id(&mut state, 9);
    state
        .clients
        .get_mut(&9)
        .unwrap()
        .xi2_masks
        .insert((ROOT_WINDOW, 1), 1 << 17);
    backend.on_host_input(
        &mut state,
        HostInputEvent::PointerMotion {
            origin: InputOrigin::Physical(source),
            x: 100,
            y: 100,
            time: 1,
            relative: false,
            dx: 10.0,
            dy: -4.0,
            motion_delta: None,
            device_axes: None,
        },
    );
    assert_eq!(
        raw_motion_values(&kbd_map_drain(&mut peer)),
        [[5, 0, (-2i32) as u32, 0, 10, 0, (-4i32) as u32, 0]],
        "axisvalues 5, -2 (0.5 CTM of the delta); raw 10, -4"
    );
}
