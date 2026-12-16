//! `XIPassiveGrabDevice` / `XIPassiveUngrabDevice` grab-type, detail and
//! modifier validation, against Xorg 26.1 `Xi/xipassivegrab.c`.

use super::*;
use crate::resources::ROOT_WINDOW;

const CLIENT: u32 = 1;
const GRAB_HEADER: RequestHeader = RequestHeader {
    opcode: 131,
    data: 54,
    length_units: 8,
};
const UNGRAB_HEADER: RequestHeader = RequestHeader {
    opcode: 131,
    data: 55,
    length_units: 5,
};

fn grab_body(detail: u32, device_id: u16, grab_type: u8, modifiers: &[u32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(28 + modifiers.len() * 4);
    b.extend_from_slice(&0u32.to_le_bytes()); // time
    b.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes()); // cursor
    b.extend_from_slice(&detail.to_le_bytes());
    b.extend_from_slice(&device_id.to_le_bytes());
    b.extend_from_slice(&u16::try_from(modifiers.len()).unwrap().to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes()); // mask_len
    b.extend_from_slice(&[grab_type, 1, 1, 0, 0, 0]); // async, async, owner_events, pad
    for m in modifiers {
        b.extend_from_slice(&m.to_le_bytes());
    }
    b
}

fn ungrab_body(detail: u32, device_id: u16, grab_type: u8, modifiers: &[u32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(16 + modifiers.len() * 4);
    b.extend_from_slice(&ROOT_WINDOW.0.to_le_bytes());
    b.extend_from_slice(&detail.to_le_bytes());
    b.extend_from_slice(&device_id.to_le_bytes());
    b.extend_from_slice(&u16::try_from(modifiers.len()).unwrap().to_le_bytes());
    b.extend_from_slice(&[grab_type, 0, 0, 0]);
    for m in modifiers {
        b.extend_from_slice(&m.to_le_bytes());
    }
    b
}

fn send(
    state: &mut ServerState,
    peer: &mut UnixStream,
    header: RequestHeader,
    sequence: u16,
    body: &[u8],
) -> Vec<u8> {
    let mut backend = RecordingBackend::new();
    handle_xi2_request(
        state,
        &mut backend,
        None,
        ClientId(CLIENT),
        SequenceNumber(sequence),
        header,
        body,
    )
    .expect("XI2 request");
    read_all_available(peer)
}

type GrabLists = (Vec<(u8, u16)>, Vec<(u8, u16)>);

fn grab_lists(state: &ServerState) -> GrabLists {
    (
        state
            .button_grabs
            .iter()
            .map(|g| (g.button, g.modifiers))
            .collect(),
        state
            .key_grabs
            .iter()
            .map(|g| (g.keycode, g.modifiers))
            .collect(),
    )
}

/// One button grab (3, no modifiers) and one key grab (38, Control).
fn seeded() -> (ServerState, UnixStream) {
    let mut state = ServerState::new();
    let mut peer = install_client(&mut state, CLIENT);
    let pointer = crate::xinput::DEVICEID_MASTER_POINTER;
    let keyboard = crate::xinput::DEVICEID_MASTER_KEYBOARD;
    send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        1,
        &grab_body(3, pointer, 0, &[0]),
    );
    send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        2,
        &grab_body(38, keyboard, 1, &[4]),
    );
    assert_eq!(grab_lists(&state), (vec![(3, 0)], vec![(38, 4)]));
    (state, peer)
}

fn assert_bad_value(reply: &[u8], value: u32, minor: u8) {
    assert_eq!(reply.len(), 32, "one error, no reply");
    assert_eq!(reply[0], 0, "error");
    assert_eq!(reply[1], x11::error::BAD_VALUE);
    assert_eq!(u32::from_le_bytes(reply[4..8].try_into().unwrap()), value);
    assert_eq!(u16::from_le_bytes([reply[8], reply[9]]), u16::from(minor));
    assert_eq!(reply[10], XI2_MAJOR_OPCODE);
}

/// Xorg 26.1 Xi/xipassivegrab.c:203-208 + :243-254: detail > 255 gives
/// one XIAlreadyGrabbed (1) entry per modifier, wire value echoed, and
/// skips GrabButton/GrabKey, so no grab is removed or added.
#[test]
fn passive_grab_detail_above_255_reports_already_grabbed_and_changes_nothing() {
    let (mut state, mut peer) = seeded();
    let before = grab_lists(&state);
    let cases = [
        (crate::xinput::DEVICEID_MASTER_POINTER, 0u8, [0u32, 4]),
        (crate::xinput::DEVICEID_MASTER_KEYBOARD, 1, [4, 0x8000_0000]),
    ];
    for (seq, (device, grab_type, mods)) in (3u16..).zip(cases) {
        let reply = send(
            &mut state,
            &mut peer,
            GRAB_HEADER,
            seq,
            &grab_body(256, device, grab_type, &mods),
        );
        assert_eq!(
            reply.len(),
            32 + 16,
            "grab_type {grab_type}: header + 2 entries"
        );
        assert_eq!(reply[0], 1, "reply");
        assert_eq!(u16::from_le_bytes([reply[2], reply[3]]), seq);
        assert_eq!(u32::from_le_bytes(reply[4..8].try_into().unwrap()), 4);
        assert_eq!(u16::from_le_bytes([reply[8], reply[9]]), 2);
        for (i, m) in mods.iter().enumerate() {
            let e = &reply[32 + i * 8..40 + i * 8];
            assert_eq!(u32::from_le_bytes(e[0..4].try_into().unwrap()), *m);
            assert_eq!(e[4], 1, "XIAlreadyGrabbed");
        }
        assert_eq!(grab_lists(&state), before, "grab_type {grab_type}");
    }
}

/// Xorg 26.1 Xi/xipassivegrab.c:200 loops over no modifiers: a reply
/// with zero entries and no grab.
#[test]
fn passive_grab_detail_above_255_without_modifiers_replies_empty() {
    let (mut state, mut peer) = seeded();
    let before = grab_lists(&state);
    let body = grab_body(0x1_0000, crate::xinput::DEVICEID_MASTER_KEYBOARD, 1, &[]);
    let reply = send(&mut state, &mut peer, GRAB_HEADER, 3, &body);
    assert_eq!(reply.len(), 32);
    assert_eq!(reply[0], 1, "reply");
    assert_eq!(u32::from_le_bytes(reply[4..8].try_into().unwrap()), 0);
    assert_eq!(u16::from_le_bytes([reply[8], reply[9]]), 0);
    assert_eq!(grab_lists(&state), before);
}

/// Xorg 26.1 Xi/xipassivegrab.c:347-351: BadValue, errorValue = detail.
#[test]
fn passive_ungrab_detail_above_255_is_bad_value() {
    let (mut state, mut peer) = seeded();
    let before = grab_lists(&state);
    let body = ungrab_body(256, crate::xinput::DEVICEID_MASTER_POINTER, 0, &[0]);
    let reply = send(&mut state, &mut peer, UNGRAB_HEADER, 3, &body);
    assert_bad_value(&reply, 256, 55);
    assert_eq!(grab_lists(&state), before);
}

/// Xorg 26.1 Xi/xipassivegrab.c:357-363 (6f60940ec): a modifier outside
/// AllModifiersMask (0xff, :49-51) that is not XIAnyModifier is BadValue,
/// errorValue = that modifier, before any removal.
#[test]
fn passive_ungrab_invalid_modifier_is_bad_value_before_removal() {
    let (mut state, mut peer) = seeded();
    let before = grab_lists(&state);
    let body = ungrab_body(
        38,
        crate::xinput::DEVICEID_MASTER_KEYBOARD,
        1,
        &[4, 0x8000_0000, 0x100],
    );
    let reply = send(&mut state, &mut peer, UNGRAB_HEADER, 3, &body);
    assert_bad_value(&reply, 0x100, 55);
    assert_eq!(grab_lists(&state), before, "the valid Control entry stays");
}

/// Xorg 26.1 Xi/xipassivegrab.c:128-135 and :338-345: Enter, FocusIn,
/// TouchBegin and the gesture types take detail 0; errorValue = detail.
#[test]
fn passive_enter_with_detail_is_bad_value() {
    let (mut state, mut peer) = seeded();
    let device = crate::xinput::DEVICEID_MASTER_POINTER;
    let reply = send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        3,
        &grab_body(1, device, 2, &[0]),
    );
    assert_bad_value(&reply, 1, 54);
    let reply = send(
        &mut state,
        &mut peer,
        UNGRAB_HEADER,
        4,
        &ungrab_body(7, device, 3, &[0]),
    );
    assert_bad_value(&reply, 7, 55);
}

/// Xorg 26.1 Xi/xipassivegrab.c:200 and :405 loop over the modifiers:
/// none grabs nothing (reply with zero entries) and ungrabs nothing.
#[test]
fn passive_grab_and_ungrab_without_modifiers_change_nothing() {
    let (mut state, mut peer) = seeded();
    let before = grab_lists(&state);
    let pointer = crate::xinput::DEVICEID_MASTER_POINTER;
    let keyboard = crate::xinput::DEVICEID_MASTER_KEYBOARD;
    for (seq, (device, grab_type, detail)) in
        (3u16..).zip([(pointer, 0u8, 5u32), (keyboard, 1, 40)])
    {
        let reply = send(
            &mut state,
            &mut peer,
            GRAB_HEADER,
            seq,
            &grab_body(detail, device, grab_type, &[]),
        );
        assert_eq!(reply.len(), 32, "grab_type {grab_type}");
        assert_eq!(reply[0], 1, "reply");
        assert_eq!(u32::from_le_bytes(reply[4..8].try_into().unwrap()), 0);
        assert_eq!(u16::from_le_bytes([reply[8], reply[9]]), 0);
        assert_eq!(grab_lists(&state), before, "grab_type {grab_type}");
    }
    for (seq, (device, grab_type, detail)) in
        (5u16..).zip([(pointer, 0u8, 3u32), (keyboard, 1, 38)])
    {
        let reply = send(
            &mut state,
            &mut peer,
            UNGRAB_HEADER,
            seq,
            &ungrab_body(detail, device, grab_type, &[]),
        );
        assert!(reply.is_empty(), "ungrab sends nothing");
        assert_eq!(grab_lists(&state), before, "grab_type {grab_type}");
    }
}

/// Xorg 26.1 Xi/xipassivegrab.c:117-125 (grab) and :326-335 (ungrab): an
/// unknown grab type is BadValue, errorValue = grab_type, ahead of the
/// detail check (:128-135, :338-345).
#[test]
fn passive_unknown_grab_type_is_bad_value() {
    let (mut state, mut peer) = seeded();
    let before = grab_lists(&state);
    let device = crate::xinput::DEVICEID_MASTER_POINTER;
    let reply = send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        3,
        &grab_body(5, device, 7, &[0]),
    );
    assert_bad_value(&reply, 7, 54);
    let reply = send(
        &mut state,
        &mut peer,
        UNGRAB_HEADER,
        4,
        &ungrab_body(3, device, 7, &[0]),
    );
    assert_bad_value(&reply, 7, 55);
    assert_eq!(grab_lists(&state), before);
}

/// Xorg 26.1 Xi/xipassivegrab.c:137-142: TouchBegin needs grab_mode
/// XIGrabModeTouch (2) and paired GrabModeAsync (1); errorValue =
/// grab_mode. The detail check (:128-135) comes first.
#[test]
fn passive_touch_grab_needs_touch_mode() {
    let (mut state, mut peer) = seeded();
    let device = crate::xinput::DEVICEID_MASTER_POINTER;
    // grab_body sends grab_mode 1 and paired mode 1.
    let reply = send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        3,
        &grab_body(0, device, 4, &[0]),
    );
    assert_bad_value(&reply, 1, 54);
    let mut body = grab_body(0, device, 4, &[0]);
    body[23] = 2; // grab_mode XIGrabModeTouch
    body[24] = 0; // paired GrabModeSync
    let reply = send(&mut state, &mut peer, GRAB_HEADER, 4, &body);
    assert_bad_value(&reply, 2, 54);
    let reply = send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        5,
        &grab_body(3, device, 4, &[0]),
    );
    assert_bad_value(&reply, 3, 54);
    body[24] = 1;
    let reply = send(&mut state, &mut peer, GRAB_HEADER, 6, &body);
    assert_eq!(reply[0], 1, "valid touch grab replies");
}

/// Xorg 26.1 Xi/xipassivegrab.c:85: the reply's byte 1 is the
/// XIPassiveGrabDevice minor opcode.
#[test]
fn passive_grab_reply_carries_the_minor_opcode() {
    let (mut state, mut peer) = seeded();
    let reply = send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        3,
        &grab_body(256, crate::xinput::DEVICEID_MASTER_POINTER, 0, &[0]),
    );
    assert_eq!(reply[0], 1, "reply");
    assert_eq!(reply[1], 54);
}

/// Xorg validates each modifier inside its grab loop (CheckGrabValues,
/// Xi/exevents.c:2471, called from Xi/xipassivegrab.c:213). AnyModifier
/// (0x8000) and XIAnyModifier are allowed; any other value with bits
/// outside AllModifiersMask is BadValue with that value. Grabs for the
/// modifiers before the invalid one stay installed.
#[test]
fn passive_grab_invalid_modifier_is_bad_value_after_earlier_grabs() {
    let (mut state, mut peer) = seeded();
    let pointer = crate::xinput::DEVICEID_MASTER_POINTER;
    let reply = send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        3,
        &grab_body(5, pointer, 0, &[1, 0x100, 2]),
    );
    assert_bad_value(&reply, 0x100, 54);
    assert_eq!(
        grab_lists(&state),
        (vec![(3, 0), (5, 1)], vec![(38, 4)]),
        "modifier 1 grabbed, nothing from 0x100 on"
    );

    let reply = send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        4,
        &grab_body(6, pointer, 0, &[0x8000_0001]),
    );
    assert_bad_value(&reply, 0x8000_0001, 54);

    let reply = send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        5,
        &grab_body(7, pointer, 0, &[0x8000, 0x8000_0000]),
    );
    assert_eq!(reply[0], 1, "AnyModifier and XIAnyModifier are accepted");
    assert_eq!(reply[1], 54, "success reply carries the minor opcode");
    // XIAnyModifier is the wildcard; a literal 0x8000 stays exact
    // (dix/grabs.c:406), so the two are separate grabs.
    let exact = crate::server::XI2_EXACT_ANY_MODIFIER;
    assert_eq!(
        grab_lists(&state).0,
        vec![(3, 0), (5, 1), (7, exact), (7, 0x8000)],
    );
}

/// An XI2 grab on the literal 0x8000 never activates: no modifier state
/// equals it (Xorg dix/grabs.c:406). One on XIAnyModifier matches any state.
#[test]
fn passive_grab_literal_any_modifier_never_activates() {
    let mut state = ServerState::new();
    let mut peer = install_client(&mut state, CLIENT);
    let pointer = crate::xinput::DEVICEID_MASTER_POINTER;
    let keyboard = crate::xinput::DEVICEID_MASTER_KEYBOARD;
    send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        1,
        &grab_body(5, pointer, 0, &[0x8000]),
    );
    send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        2,
        &grab_body(38, keyboard, 1, &[0x8000]),
    );
    for mods in [0, 4, 0xff] {
        assert!(
            state
                .find_passive_grab(ROOT_WINDOW, 5, mods, pointer, None, None, None)
                .is_none(),
            "button, state {mods:#x}"
        );
        assert!(
            state
                .find_key_grab(ROOT_WINDOW, 38, mods, keyboard, None)
                .is_none(),
            "key, state {mods:#x}"
        );
    }
    send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        3,
        &grab_body(5, pointer, 0, &[0x8000_0000]),
    );
    send(
        &mut state,
        &mut peer,
        GRAB_HEADER,
        4,
        &grab_body(38, keyboard, 1, &[0x8000_0000]),
    );
    for mods in [0, 4, 0xff] {
        assert!(
            state
                .find_passive_grab(ROOT_WINDOW, 5, mods, pointer, None, None, None)
                .is_some()
        );
        assert!(
            state
                .find_key_grab(ROOT_WINDOW, 38, mods, keyboard, None)
                .is_some()
        );
    }
}
