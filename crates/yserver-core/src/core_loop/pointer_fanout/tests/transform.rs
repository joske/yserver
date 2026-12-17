//! Coordinate Transformation Matrix on XI2 raw motion.

use super::*;

/// Xorg writes the transformed raw valuators with `double_to_fp3232`
/// (`dix/eventconvert.c:808`): a 0.5 CTM on a 1-unit motion is 0.5, raw 1.
#[test]
fn xi2_raw_motion_carries_fractional_transformed_value() {
    let mut state = ServerState::new();
    let mut backend = crate::backend::recording::RecordingBackend::new();
    let mut peer = install_client(&mut state, 1);
    let facet = pointer_source(&mut state, 101, true);
    state.xi_devices.device_mut(facet).expect("facet").transform = crate::xinput::DeviceTransform {
        m: [0.5, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 1.0],
    };
    state
        .clients
        .get_mut(&1)
        .expect("client")
        .xi2_masks
        .insert((ROOT_WINDOW, XI2_MASTER_POINTER_DEVICE_ID), 1 << 17);
    let mut event = motion_event();
    event.origin = crate::core_loop::InputOrigin::Physical(crate::xinput::InputSourceId(101));
    event.raw_motion = crate::host_x11::RawMotion::relative([1.0, 1.0], [1.0, 1.0]);
    let _ = pointer_event_fanout_to_state(
        &mut state,
        &mut backend,
        &HostXidMap::new(),
        event,
        true,
        false,
    );
    let bytes = read_all_available(&mut peer);
    let raw = bytes
        .chunks(4)
        .collect::<Vec<_>>()
        .chunks(18)
        .find(|ev| ev[0][0] == 35 && u16::from_le_bytes([ev[2][0], ev[2][1]]) == 17)
        .map(|ev| {
            ev.iter()
                .map(|w| u32::from_le_bytes((*w).try_into().unwrap()))
                .collect::<Vec<_>>()
        })
        .expect("one RawMotion");
    // Words 10..14: axisvalues x, y; 14..18: axisvalues_raw x, y.
    assert_eq!(
        &raw[10..14],
        &[0, 0x8000_0000, 0, 0x8000_0000],
        "axisvalues 0.5"
    );
    assert_eq!(&raw[14..18], &[1, 0, 1, 0], "axisvalues_raw 1");
}

/// The nested-host fanout writes the same FP3232 raw value to every
/// selector, from one CTM lookup.
#[test]
fn nested_xi2_raw_motion_carries_fractional_transformed_value() {
    let mut state = ServerState::new();
    let mut peers = [install_client(&mut state, 1), install_client(&mut state, 2)];
    state
        .xi_devices
        .device_mut(XI2_MASTER_POINTER_DEVICE_ID)
        .expect("master")
        .transform = crate::xinput::DeviceTransform {
        m: [0.5, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 1.0],
    };
    for id in [1, 2] {
        let client = state.clients.get_mut(&id).expect("client");
        client
            .xi2_masks
            .insert((ROOT_WINDOW, XI2_MASTER_POINTER_DEVICE_ID), 1 << 17);
    }
    let mut event = motion_event();
    event.origin = crate::core_loop::InputOrigin::NestedHost;
    event.host_xid = 0xCAFE;
    event.raw_motion = crate::host_x11::RawMotion::relative([1.0, 3.0], [1.0, 3.0]);
    crate::server::pointer_event_fanout(
        &std::sync::Mutex::new(state),
        &HostXidMap::from([(0xCAFE, ROOT_WINDOW)]),
        event,
    );
    for peer in &mut peers {
        let bytes = read_all_available(peer);
        assert_eq!(bytes.len(), 72, "one RawMotion");
        let word = |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(
            (10..18).map(word).collect::<Vec<_>>(),
            [0, 0x8000_0000, 1, 0x8000_0000, 1, 0, 3, 0],
            "axisvalues 0.5, 1.5; raw 1, 3"
        );
    }
}
