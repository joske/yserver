//! Who receives a pointer grab's NotifyGrab/NotifyUngrab Enter/Leave chain:
//! slave-pointer XI2 grabs, and re-grabs that replace an active grab.
use super::*;

/// A window the test clients select on, under the pointer
/// (RecordingBackend's `query_pointer` and `pointer_root` are both (0,0)).
const UNDER: u32 = 0x0010_0080;
/// Grab windows: root children away from the pointer, siblings of `UNDER`.
const G1: u32 = 0x0020_0080;
const G2: u32 = 0x0030_0080;
const XI_ENTER: u16 = 7;
const XI_LEAVE: u16 = 8;
const XI_ENTER_LEAVE: u64 = (1 << XI_ENTER) | (1 << XI_LEAVE);
const CORE_ENTER_LEAVE: u32 = 0x10 | 0x20; // EnterWindowMask | LeaveWindowMask
const NOTIFY_GRAB: u8 = 1;
const NOTIFY_UNGRAB: u8 = 2;
const NONLINEAR: u8 = 3;

fn crossing_windows(state: &mut ServerState) {
    for (window, x) in [(UNDER, 0), (G1, 300), (G2, 600)] {
        state.resources.create_window(
            ClientId(1),
            CreateWindowRequest {
                depth: 24,
                window: ResourceId(window),
                parent: ROOT_WINDOW,
                x,
                y: 0,
                width: 200,
                height: 200,
                class: 1,
                visual: crate::resources::ROOT_VISUAL,
                ..Default::default()
            },
        );
        let _ = state.resources.map_window(ResourceId(window));
    }
    assert_eq!(
        state.root_pointer_target_at(0, 0).map(|h| h.0),
        Some(ResourceId(UNDER)),
        "UNDER is under the pointer"
    );
}

fn select_xi2(state: &mut ServerState, client: u32, window: u32, device: u16, mask: u64) {
    state
        .clients
        .get_mut(&client)
        .expect("client")
        .xi2_masks
        .insert((ResourceId(window), device), mask);
}

fn select_core(state: &mut ServerState, client: u32, window: u32, mask: u32) {
    state
        .clients
        .get_mut(&client)
        .expect("client")
        .event_masks
        .insert(ResourceId(window), mask);
}

fn request(
    state: &mut ServerState,
    backend: &mut RecordingBackend,
    client: u32,
    opcode: u8,
    data: u8,
    body: &[u8],
) {
    process_request(
        state,
        backend,
        ClientId(client),
        SequenceNumber(1),
        RequestHeader {
            opcode,
            data,
            length_units: u32::try_from(1 + body.len() / 4).unwrap(),
        },
        body,
        None,
    )
    .expect("request");
}

fn xi_grab(
    state: &mut ServerState,
    backend: &mut RecordingBackend,
    client: u32,
    window: u32,
    device: u16,
    mask: u32,
) {
    let mut body = Vec::with_capacity(24);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes()); // time
    body.extend_from_slice(&0u32.to_le_bytes()); // cursor
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&[1, 1, 0, 0]); // async, async, owner_events false
    body.extend_from_slice(&1u16.to_le_bytes()); // mask_len, in 4-byte units
    body.extend_from_slice(&mask.to_le_bytes());
    request(state, backend, client, XI2_MAJOR_OPCODE, 51, &body);
}

fn xi_ungrab(state: &mut ServerState, backend: &mut RecordingBackend, client: u32, device: u16) {
    let mut body = vec![0u8; 4]; // time
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&[0, 0]);
    request(state, backend, client, XI2_MAJOR_OPCODE, 52, &body);
}

fn core_grab(
    state: &mut ServerState,
    backend: &mut RecordingBackend,
    client: u32,
    window: u32,
    event_mask: u16,
) {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&event_mask.to_le_bytes());
    body.extend_from_slice(&[1, 1]); // async pointer, async keyboard
    body.extend_from_slice(&0u32.to_le_bytes()); // confine_to
    body.extend_from_slice(&0u32.to_le_bytes()); // cursor
    body.extend_from_slice(&0u32.to_le_bytes()); // time
    request(state, backend, client, 26, 0, &body); // owner_events false
}

/// One crossing frame: XI2 as (evtype, deviceid, sourceid, mode, detail,
/// event), core Enter/Leave as (type, 0, 0, mode, detail, event).
type Crossing = (u16, u16, u16, u8, u8, u32);

fn crossings(wire: &[u8]) -> Vec<Crossing> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 32 <= wire.len() {
        let p = &wire[i..];
        let u16_at = |at: usize| u16::from_le_bytes([p[at], p[at + 1]]);
        let u32_at = |at: usize| u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]]);
        let len = if p[0] == 35 || p[0] == 1 {
            32 + 4 * u32_at(4) as usize
        } else {
            32
        };
        if p[0] == 35 && p[1] == XI2_MAJOR_OPCODE && matches!(u16_at(8), XI_ENTER | XI_LEAVE) {
            out.push((u16_at(8), u16_at(10), u16_at(16), p[18], p[19], u32_at(24)));
        } else if matches!(p[0] & 0x7f, 7 | 8) {
            // EnterNotify/LeaveNotify: detail 1, event 12, mode 30.
            out.push((u16::from(p[0] & 0x7f), 0, 0, p[30], p[1], u32_at(12)));
        }
        i += len;
    }
    out
}

fn drain(state: &mut ServerState, client: u32, peer: &mut UnixStream) -> Vec<Crossing> {
    crossings(&read_all_or_buffered(state, client, peer))
}

/// An XI2 grab of a slave pointer floats it first (`ActivatePointerGrab`,
/// `dix/events.c:1621-1624`), then runs `DoEnterLeaveEvents(slave, …,
/// NotifyGrab)` (`:1634-1635`) with no grab installed; ungrab runs it after
/// clearing the grab and before reattaching (`:1712-1720`). A slave gets no
/// core events (`CoreEnterLeaveEvents` returns for non-masters,
/// `dix/enterleave.c:540-541`). Its XI2 events carry deviceid = sourceid =
/// the slave (`DeviceEnterLeaveEvents(dev, dev->id, …)`) and go to the
/// window's selectors for the slave or `XIAllDevices`: `xi2mask_isset`
/// matches `XIAllMasterDevices` only for masters (`dix/inpututils.c:1153-1165`).
#[test]
fn xi_slave_pointer_grab_crossings_go_to_slave_selectors() {
    const SLAVE_SEL: u32 = 1;
    const GRABBER: u32 = 2;
    const ALL_DEVICES: u32 = 3;
    const MASTER_SEL: u32 = 4;

    let mut state = ServerState::new();
    let mut slave_sel = install_client(&mut state, SLAVE_SEL);
    let mut grabber = install_client(&mut state, GRABBER);
    let mut all_devices = install_client(&mut state, ALL_DEVICES);
    let mut master_sel = install_client(&mut state, MASTER_SEL);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    let (_, slave) = xi_dynamic_grab_source(&mut state, 93, false, true, "crossing-mouse");

    select_xi2(&mut state, SLAVE_SEL, UNDER, slave, XI_ENTER_LEAVE);
    select_core(&mut state, SLAVE_SEL, UNDER, CORE_ENTER_LEAVE);
    select_xi2(&mut state, ALL_DEVICES, UNDER, 0, XI_ENTER_LEAVE);
    select_xi2(&mut state, MASTER_SEL, UNDER, 1, XI_ENTER_LEAVE);
    select_xi2(&mut state, MASTER_SEL, UNDER, 2, XI_ENTER_LEAVE);

    xi_grab(&mut state, &mut backend, GRABBER, G1, slave, 0);
    assert_eq!(
        state.xi2_pointer_grabs.get(&slave).map(|g| g.owner),
        Some(ClientId(GRABBER))
    );
    let leave = vec![(XI_LEAVE, slave, slave, NOTIFY_GRAB, NONLINEAR, UNDER)];
    assert_eq!(
        drain(&mut state, SLAVE_SEL, &mut slave_sel),
        leave,
        "the slave's selector gets XI_Leave(NotifyGrab) and no core Leave"
    );
    assert_eq!(drain(&mut state, ALL_DEVICES, &mut all_devices), leave);
    assert_eq!(
        drain(&mut state, MASTER_SEL, &mut master_sel),
        vec![],
        "master selections do not match a slave's events"
    );
    assert_eq!(
        drain(&mut state, GRABBER, &mut grabber),
        vec![],
        "the grab owner selected nothing"
    );

    xi_ungrab(&mut state, &mut backend, GRABBER, slave);
    assert!(!state.xi2_pointer_grabs.contains_key(&slave));
    let enter = vec![(XI_ENTER, slave, slave, NOTIFY_UNGRAB, NONLINEAR, UNDER)];
    assert_eq!(drain(&mut state, SLAVE_SEL, &mut slave_sel), enter);
    assert_eq!(drain(&mut state, ALL_DEVICES, &mut all_devices), enter);
    assert_eq!(drain(&mut state, MASTER_SEL, &mut master_sel), vec![]);
    assert_eq!(drain(&mut state, GRABBER, &mut grabber), vec![]);
}

/// A re-grab runs `DoEnterLeaveEvents(old grab window, new grab window,
/// NotifyGrab)` while the old grab is still installed (`dix/events.c:
/// 1615-1640`). Under an XI2 grab `DeviceEnterLeaveEvent` sends only to the
/// grab's client, through the grab's XI2 mask (`dix/events.c:4866-4871`);
/// `CoreEnterLeaveEvent` uses the grab's core mask (0 for an XI2 grab,
/// `GrabDevice`, `dix/events.c:5316-5321`) on the grab window
/// (`:4748-4753,4783-4786`). Window selections play no part.
#[test]
fn xi_master_pointer_regrab_chain_goes_through_the_old_grab() {
    const SELECTOR: u32 = 1;
    const GRABBER: u32 = 2;

    let mut state = ServerState::new();
    let mut selector = install_client(&mut state, SELECTOR);
    let mut grabber = install_client(&mut state, GRABBER);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    for window in [G1, G2] {
        select_xi2(&mut state, SELECTOR, window, 2, XI_ENTER_LEAVE);
        select_core(&mut state, SELECTOR, window, CORE_ENTER_LEAVE);
        select_core(&mut state, GRABBER, window, CORE_ENTER_LEAVE);
    }
    // The grabber selects XI_Enter on G2 itself; its old grab's mask holds
    // XI_Leave only.
    select_xi2(&mut state, GRABBER, G2, 2, 1 << XI_ENTER);

    xi_grab(&mut state, &mut backend, GRABBER, G1, 2, 1 << XI_LEAVE);
    let _ = drain(&mut state, SELECTOR, &mut selector);
    let _ = drain(&mut state, GRABBER, &mut grabber);

    xi_grab(&mut state, &mut backend, GRABBER, G2, 2, 1 << XI_LEAVE);
    assert_eq!(
        state.active_pointer_grab.map(|g| g.grab_window),
        Some(ResourceId(G2))
    );
    assert_eq!(
        drain(&mut state, SELECTOR, &mut selector),
        vec![],
        "window selectors get nothing while the old grab is installed"
    );
    assert_eq!(
        drain(&mut state, GRABBER, &mut grabber),
        vec![(XI_LEAVE, 2, 2, NOTIFY_GRAB, NONLINEAR, G1)],
        "the grab client gets only what the old grab's XI2 mask selects"
    );
}

/// The core form of the re-grab rule: under the old core grab,
/// `CoreEnterLeaveEvent` sends only to the grab's client, through the grab's
/// event mask on the grab window and nothing elsewhere (owner_events false)
/// (`dix/events.c:4748-4753,4783-4786`). The XI2 form still goes to window
/// selectors: `DeviceEnterLeaveEvent` diverts only under an XI2 grab
/// (`:4866-4877`), and `IsInterferingGrab` ignores generic events
/// (`:6313-6323`).
#[test]
fn core_pointer_regrab_chain_goes_through_the_old_grab() {
    const SELECTOR: u32 = 1;
    const GRABBER: u32 = 2;

    let mut state = ServerState::new();
    let mut selector = install_client(&mut state, SELECTOR);
    let mut grabber = install_client(&mut state, GRABBER);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    for window in [G1, G2] {
        select_xi2(&mut state, SELECTOR, window, 2, XI_ENTER_LEAVE);
        select_core(&mut state, SELECTOR, window, CORE_ENTER_LEAVE);
        select_core(&mut state, GRABBER, window, CORE_ENTER_LEAVE);
    }

    core_grab(&mut state, &mut backend, GRABBER, G1, 0x20); // LeaveWindowMask
    let _ = drain(&mut state, SELECTOR, &mut selector);
    let _ = drain(&mut state, GRABBER, &mut grabber);

    core_grab(&mut state, &mut backend, GRABBER, G2, 0x30);
    assert_eq!(
        state.active_pointer_grab.map(|g| g.grab_window),
        Some(ResourceId(G2))
    );
    assert_eq!(
        drain(&mut state, SELECTOR, &mut selector),
        vec![
            (XI_LEAVE, 2, 2, NOTIFY_GRAB, NONLINEAR, G1),
            (XI_ENTER, 2, 2, NOTIFY_GRAB, NONLINEAR, G2),
        ],
        "core selections get nothing; XI2 selections still get the chain"
    );
    assert_eq!(
        drain(&mut state, GRABBER, &mut grabber),
        vec![(8, 0, 0, NOTIFY_GRAB, NONLINEAR, G1)],
        "the grab client gets the core Leave its old grab mask selects on G1, \
         not the Enter on G2 its own selection asks for"
    );
}

/// A floating slave has its own sprite: `ActivatePointerGrab` starts the
/// chain at `mouse->spriteInfo->sprite->win` (`dix/events.c:1617-1618`) and
/// `DeactivatePointerGrab` ends it there (`:1712-1713`), not at the master
/// pointer's window.
#[test]
fn xi_floating_slave_grab_crossings_use_its_own_sprite() {
    const SELECTOR: u32 = 1;
    const GRABBER: u32 = 2;

    let mut state = ServerState::new();
    let mut selector = install_client(&mut state, SELECTOR);
    let _grabber = install_client(&mut state, GRABBER);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    let (_, slave) = xi_dynamic_grab_source(&mut state, 94, false, true, "floating-mouse");
    state
        .xi_devices
        .device_mut(slave)
        .expect("slave")
        .attached_master = None;
    // The master pointer is over UNDER; the floating slave over G2.
    state
        .floating_pointer_positions
        .insert(slave, (650.0, 50.0));
    for window in [UNDER, G2] {
        select_xi2(&mut state, SELECTOR, window, slave, XI_ENTER_LEAVE);
    }

    xi_grab(&mut state, &mut backend, GRABBER, G1, slave, 0);
    assert_eq!(
        drain(&mut state, SELECTOR, &mut selector),
        vec![(XI_LEAVE, slave, slave, NOTIFY_GRAB, NONLINEAR, G2)],
        "Leave(Grab) on the slave's own window, not the master's"
    );

    xi_ungrab(&mut state, &mut backend, GRABBER, slave);
    assert_eq!(
        drain(&mut state, SELECTOR, &mut selector),
        vec![(XI_ENTER, slave, slave, NOTIFY_UNGRAB, NONLINEAR, G2)],
        "Enter(Ungrab) on the slave's own window"
    );
}

/// `(focus, locked_mods)` of each XI2 Enter/Leave frame (xXIEnterEvent
/// offsets 49 and 60).
fn xi_crossing_focus_and_locked_mods(wire: &[u8]) -> Vec<(u8, u32)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 32 <= wire.len() {
        let p = &wire[i..];
        let len = 32 + 4 * u32::from_le_bytes([p[4], p[5], p[6], p[7]]) as usize;
        if p[0] == 35
            && p[1] == XI2_MAJOR_OPCODE
            && matches!(u16::from_le_bytes([p[8], p[9]]), XI_ENTER | XI_LEAVE)
        {
            out.push((p[49], u32::from_le_bytes([p[60], p[61], p[62], p[63]])));
        }
        i += if p[0] == 35 || p[0] == 1 { len } else { 32 };
    }
    out
}

/// A grabbed slave floats for the whole chain: `DetachFromMaster` runs
/// before the grab's `DoEnterLeaveEvents` and `ReattachToOldMaster` after
/// the ungrab's (`dix/events.c:1621-1635`, `:1712-1720`), and a floating
/// device has no paired keyboard, so `DeviceEnterLeaveEvent` leaves its mods
/// at zero and focus false (`GetMaster(mouse, MASTER_KEYBOARD)`,
/// `:4846-4859`). A master grab's chain carries the master keyboard's locked
/// NumLock, and focus (PointerRoot) is true.
#[test]
fn xi_grab_chain_mods_and_focus_follow_the_paired_keyboard() {
    const SEL: u32 = 1;
    const GRABBER: u32 = 2;

    let mut state = ServerState::new();
    let mut sel = install_client(&mut state, SEL);
    let _grabber = install_client(&mut state, GRABBER);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    let (_, slave) = xi_dynamic_grab_source(&mut state, 93, false, true, "crossing-mouse");
    backend.xkb_mods = (0x10, 0, 0, 0x10); // NumLock locked
    crate::core_loop::xkb_layout::resync_xkb_announced(&mut state, &mut backend);
    select_xi2(&mut state, SEL, UNDER, 0, XI_ENTER_LEAVE);

    xi_grab(&mut state, &mut backend, GRABBER, G1, slave, 0);
    xi_ungrab(&mut state, &mut backend, GRABBER, slave);
    assert_eq!(
        xi_crossing_focus_and_locked_mods(&read_all_or_buffered(&mut state, SEL, &mut sel)),
        vec![(0, 0), (0, 0)],
        "slave Leave(Grab) and Enter(Ungrab) carry no keyboard mods or focus"
    );

    xi_grab(&mut state, &mut backend, GRABBER, G1, 2, 0);
    xi_ungrab(&mut state, &mut backend, GRABBER, 2);
    assert_eq!(
        xi_crossing_focus_and_locked_mods(&read_all_or_buffered(&mut state, SEL, &mut sel)),
        vec![(1, 0x10), (1, 0x10)],
        "master Leave(Grab) and Enter(Ungrab) carry the locked NumLock and focus"
    );
}

/// Xorg `GrabDevice` answers AlreadyGrabbed when the device is grabbed with
/// another grab type, even by the same client (`grab->grabtype !=
/// grabtype`, `dix/events.c:5289`): a core grab can't be replaced by the
/// client's own XI2 grab, nor the reverse, for the pointer and the
/// keyboard. xorg-integration-tests checks this on Xorg
/// (`PointerGrabTypeTest.DifferentGrabTypesProhibited`, `grab.cpp:731`).
#[test]
fn a_grab_of_another_type_is_already_grabbed_even_for_its_own_client() {
    const C: u32 = 1;
    const ALREADY_GRABBED: u8 = 1;
    let mut state = ServerState::new();
    let mut peer = install_client(&mut state, C);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    // GrabPointer/GrabKeyboard replies carry the status in byte 1,
    // XIGrabDevice's at byte 8.
    let mut status_at = |state: &mut ServerState, at: usize| {
        let wire = read_all_or_buffered(state, C, &mut peer);
        let mut i = 0;
        while i + 32 <= wire.len() {
            let len = u32::from_le_bytes([wire[i + 4], wire[i + 5], wire[i + 6], wire[i + 7]]);
            if wire[i] == 1 {
                return wire[i + at];
            }
            i += if wire[i] == 35 {
                32 + 4 * len as usize
            } else {
                32
            };
        }
        panic!("no reply");
    };
    let core_keyboard_grab = |state: &mut ServerState, backend: &mut RecordingBackend| {
        let mut body = Vec::with_capacity(12);
        body.extend_from_slice(&G1.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes()); // time
        body.extend_from_slice(&[1, 1, 0, 0]); // async, async
        request(state, backend, C, 31, 0, &body);
    };

    core_grab(&mut state, &mut backend, C, G1, 0);
    assert_eq!(status_at(&mut state, 1), 0);
    xi_grab(&mut state, &mut backend, C, G2, 2, 0);
    assert_eq!(
        status_at(&mut state, 8),
        ALREADY_GRABBED,
        "XI2 over own core pointer grab"
    );
    assert!(
        state
            .active_pointer_grab
            .is_some_and(|g| !g.via_xi2 && g.grab_window == ResourceId(G1))
    );
    core_grab(&mut state, &mut backend, C, G2, 0);
    assert_eq!(status_at(&mut state, 1), 0, "same type replaces");
    request(&mut state, &mut backend, C, 27, 0, &0u32.to_le_bytes()); // UngrabPointer

    xi_grab(&mut state, &mut backend, C, G1, 2, 0);
    assert_eq!(status_at(&mut state, 8), 0);
    core_grab(&mut state, &mut backend, C, G2, 0);
    assert_eq!(
        status_at(&mut state, 1),
        ALREADY_GRABBED,
        "core over own XI2 pointer grab"
    );
    assert!(
        state
            .active_pointer_grab
            .is_some_and(|g| g.via_xi2 && g.grab_window == ResourceId(G1))
    );
    xi_ungrab(&mut state, &mut backend, C, 2);

    core_keyboard_grab(&mut state, &mut backend);
    assert_eq!(status_at(&mut state, 1), 0);
    xi_grab(&mut state, &mut backend, C, G2, 3, 0);
    assert_eq!(
        status_at(&mut state, 8),
        ALREADY_GRABBED,
        "XI2 over own core keyboard grab"
    );
    request(&mut state, &mut backend, C, 32, 0, &0u32.to_le_bytes()); // UngrabKeyboard

    xi_grab(&mut state, &mut backend, C, G1, 3, 0);
    assert_eq!(status_at(&mut state, 8), 0);
    core_keyboard_grab(&mut state, &mut backend);
    assert_eq!(
        status_at(&mut state, 1),
        ALREADY_GRABBED,
        "core over own XI2 keyboard grab"
    );
    assert!(state.active_keyboard_grab.is_some_and(|g| g.via_xi2));
}

/// One focus frame: (xi2, FocusIn 9 / FocusOut 10, mode, detail, event).
type Focus = (bool, u16, u8, u8, u32);

fn focus_frames(wire: &[u8]) -> Vec<Focus> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 32 <= wire.len() {
        let p = &wire[i..];
        let u16_at = |at: usize| u16::from_le_bytes([p[at], p[at + 1]]);
        let u32_at = |at: usize| u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]]);
        let len = if p[0] == 35 || p[0] == 1 {
            32 + 4 * u32_at(4) as usize
        } else {
            32
        };
        if p[0] == 35 && p[1] == XI2_MAJOR_OPCODE && matches!(u16_at(8), 9 | 10) {
            out.push((true, u16_at(8), p[18], p[19], u32_at(24)));
        } else if matches!(p[0] & 0x7f, 9 | 10) {
            // FocusIn/FocusOut: detail 1, event 4, mode 8.
            out.push((false, u16::from(p[0] & 0x7f), p[8], p[1], u32_at(4)));
        }
        i += len;
    }
    out
}

/// Xorg sends a keyboard grab's focus events through window selections only
/// (`DoFocusEvents`, `dix/enterleave.c:817`), never to the grab owner for
/// its grab: a client selecting only key and button events on the root gets
/// no FocusIn when it grabs the master keyboard there.
/// xorg-integration-tests `GrabModeTest.PointerSyncKeyboardAsync/1`.
#[test]
fn xi_keyboard_grab_sends_no_focus_to_an_owner_that_did_not_select_it() {
    const C: u32 = 1;
    const XI_ALL_MASTER_DEVICES: u16 = 1;
    let mut state = ServerState::new();
    let mut peer = install_client(&mut state, C);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    let keys_and_buttons = (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5);
    select_xi2(
        &mut state,
        C,
        ROOT_WINDOW.0,
        XI_ALL_MASTER_DEVICES,
        keys_and_buttons,
    );

    xi_grab(&mut state, &mut backend, C, ROOT_WINDOW.0, 3, 0x3c);
    assert!(focus_frames(&read_all_or_buffered(&mut state, C, &mut peer)).is_empty());
}

/// A master keyboard grab runs Xorg's `DoFocusEvents(focus, grab window,
/// NotifyGrab)` and its ungrab `DoFocusEvents(grab window, focus,
/// NotifyUngrab)` (`dix/events.c:1760-1763,1814`): core then XI2, to window
/// selectors. Focus on UNDER and the grab window G1 are siblings, so G1 gets
/// a Nonlinear FocusIn and later FocusOut. Replacing a grab on the same
/// window sends nothing, for core and XI2 grabs alike.
#[test]
fn keyboard_grab_focus_events_go_to_window_selectors() {
    const C: u32 = 1;
    const FOCUS_CHANGE_MASK: u32 = 1 << 21;
    const XI_FOCUS: u64 = (1 << 9) | (1 << 10);
    let mut state = ServerState::new();
    let mut peer = install_client(&mut state, C);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    let mut focus = UNDER.to_le_bytes().to_vec();
    focus.extend_from_slice(&0u32.to_le_bytes()); // CurrentTime
    request(&mut state, &mut backend, C, 42, 0, &focus); // SetInputFocus(UNDER, None)
    select_core(&mut state, C, G1, FOCUS_CHANGE_MASK);
    select_xi2(&mut state, C, G1, 3, XI_FOCUS);
    let _ = read_all_or_buffered(&mut state, C, &mut peer);
    let mut frames =
        |state: &mut ServerState| focus_frames(&read_all_or_buffered(state, C, &mut peer));

    xi_grab(&mut state, &mut backend, C, G1, 3, 0);
    assert_eq!(
        frames(&mut state),
        vec![
            (false, 9, NOTIFY_GRAB, NONLINEAR, G1),
            (true, 9, NOTIFY_GRAB, NONLINEAR, G1)
        ]
    );
    xi_grab(&mut state, &mut backend, C, G1, 3, 0);
    assert_eq!(frames(&mut state), vec![], "XI2 re-grab on the same window");
    xi_ungrab(&mut state, &mut backend, C, 3);
    assert_eq!(
        frames(&mut state),
        vec![
            (false, 10, NOTIFY_UNGRAB, NONLINEAR, G1),
            (true, 10, NOTIFY_UNGRAB, NONLINEAR, G1)
        ]
    );

    let mut grab_keyboard = G1.to_le_bytes().to_vec();
    grab_keyboard.extend_from_slice(&0u32.to_le_bytes()); // CurrentTime
    grab_keyboard.extend_from_slice(&[1, 1, 0, 0]); // async, async
    request(&mut state, &mut backend, C, 31, 0, &grab_keyboard);
    assert_eq!(
        frames(&mut state).len(),
        2,
        "core grab: core and XI2 FocusIn"
    );
    request(&mut state, &mut backend, C, 31, 0, &grab_keyboard);
    assert_eq!(
        frames(&mut state),
        vec![],
        "core re-grab on the same window"
    );
}

/// With focus None, Xorg's `ActivateKeyboardGrab` has a null oldWin and sends
/// no focus events (`dix/events.c:1749-1763`), for core and XI2 grabs; the
/// ungrab still runs `DoFocusEvents(grab window, None, NotifyUngrab)`. XI2
/// focus events carry the server time (`dix/enterleave.c:791`).
#[test]
fn keyboard_grab_from_focus_none_sends_no_focus_events() {
    const C: u32 = 1;
    const FOCUS_CHANGE_MASK: u32 = 1 << 21;
    const XI_FOCUS: u64 = (1 << 9) | (1 << 10);
    let mut state = ServerState::new();
    let mut peer = install_client(&mut state, C);
    let mut backend = RecordingBackend::new();
    crossing_windows(&mut state);
    const SERVER_TIME: u32 = 0x0012_3456;
    state.start_instant =
        std::time::Instant::now() - std::time::Duration::from_millis(u64::from(SERVER_TIME));
    let mut focus = 0u32.to_le_bytes().to_vec(); // None
    focus.extend_from_slice(&0u32.to_le_bytes()); // CurrentTime
    request(&mut state, &mut backend, C, 42, 0, &focus); // SetInputFocus(None, None)
    select_core(&mut state, C, G1, FOCUS_CHANGE_MASK);
    select_xi2(&mut state, C, G1, 3, XI_FOCUS);
    let _ = read_all_or_buffered(&mut state, C, &mut peer);

    xi_grab(&mut state, &mut backend, C, G1, 3, 0);
    assert_eq!(
        focus_frames(&read_all_or_buffered(&mut state, C, &mut peer)),
        vec![]
    );
    xi_ungrab(&mut state, &mut backend, C, 3);
    let wire = read_all_or_buffered(&mut state, C, &mut peer);
    assert_eq!(
        focus_frames(&wire)
            .iter()
            .map(|&(xi2, kind, mode, _, window)| (xi2, kind, mode, window))
            .collect::<Vec<_>>(),
        vec![
            (false, 10, NOTIFY_UNGRAB, G1),
            (true, 10, NOTIFY_UNGRAB, G1)
        ]
    );
    let xi2_at = wire
        .chunks_exact(32)
        .position(|p| p[0] == 35)
        .map(|i| i * 32)
        .expect("the XI2 FocusOut");
    let time = u32::from_le_bytes(wire[xi2_at + 12..xi2_at + 16].try_into().unwrap());
    assert!(
        time >= SERVER_TIME,
        "XI2 FocusOut carries the server time: {time:#x}"
    );

    let mut grab_keyboard = G1.to_le_bytes().to_vec();
    grab_keyboard.extend_from_slice(&0u32.to_le_bytes()); // CurrentTime
    grab_keyboard.extend_from_slice(&[1, 1, 0, 0]); // async, async
    request(&mut state, &mut backend, C, 31, 0, &grab_keyboard);
    assert_eq!(
        focus_frames(&read_all_or_buffered(&mut state, C, &mut peer)),
        vec![]
    );
}
