//! Receive checks on XKB notifications (sites K1–K12 of the PR 4c XKB plan).
//!
//! Each row drives one site through its production entry three times: with no
//! policy, under a recording allow-all policy, and with every Receive for
//! `NOTIFY_RECEIVER_DENIED` denied. The runner checks the recorded Receive
//! calls against the row, that every XKB frame a client got matches one of
//! its checks (type, sequence, byte order), that policy presence does not
//! change the bytes, and that the denial only removes the denied client's XKB
//! frames and leaves server state alone. Encoder layouts are pinned in
//! yserver-protocol; rows only pin the fields the site itself chooses.

use super::{
    access_notify_support::{
        ExpectedReceive, NOTIFY_RECEIVER_ALLOWED as ALLOWED, NOTIFY_RECEIVER_DENIED as DENIED,
        NOTIFY_SENDER as SENDER, NotifyFixture, property_change_body, receive_trace,
        request_opcodes,
    },
    extensions::ExtensionHook,
};
use crate::{
    access::{Decision, DenyError, EventBatch, EventDescription, EventSubject},
    backend::{KeyboardMappingChange, XkbNewKeyboardInfo, XkbSetEvent, XkbSetOutcome},
    core_loop::{InputOrigin, fanout::fanout_event_to_clients_with_receive, xkb_select},
    host_x11::HostKeyEvent,
};
use std::{collections::BTreeMap, sync::atomic::Ordering, time::Duration};
use yserver_protocol::x11::{
    ClientByteOrder, ClientId, RequestHeader, SequenceNumber, XkbCompatMapNotify, XkbMapNotify,
    XkbNamesNotify,
};

const XKB_EVENT_BASE: u8 = 85;
const XKB_MAJOR: u8 = 136;
const NON_XKB: ClientId = ClientId(4);
const DENY: Decision = Decision::Deny(DenyError {
    code: yserver_protocol::x11::error::BAD_ACCESS,
    value: 0,
});

// XkbSelectEvents `which` bits (XKB.h).
const SEL_NEW_KEYBOARD: u16 = 1 << 0;
const SEL_MAP: u16 = 1 << 1;
const SEL_STATE: u16 = 1 << 2;
const SEL_CONTROLS: u16 = 1 << 3;
const SEL_INDICATOR_STATE: u16 = 1 << 4;
const SEL_INDICATOR_MAP: u16 = 1 << 5;
const SEL_NAMES: u16 = 1 << 6;
const SEL_COMPAT: u16 = 1 << 7;
const SEL_EXT_DEVICE: u16 = 1 << 11;

// xkbType values.
const NEW_KEYBOARD: u8 = 0;
const MAP: u8 = 1;
const STATE: u8 = 2;
const CONTROLS: u8 = 3;
const INDICATOR_STATE: u8 = 4;
const INDICATOR_MAP: u8 = 5;
const NAMES: u8 = 6;
const COMPAT: u8 = 7;
const EXT_DEVICE: u8 = 11;

fn desc(xkb_type: u8) -> EventDescription {
    EventDescription::extension(XKB_EVENT_BASE, XKB_MAJOR, u16::from(xkb_type))
}

fn rx(client: ClientId, request: Option<(u8, u8)>, device: u16, xkb_type: u8) -> ExpectedReceive {
    ExpectedReceive {
        client,
        request: request.and_then(|(major, minor)| request_opcodes(major, minor)),
        subject: EventSubject::Device(device),
        events: vec![desc(xkb_type)],
    }
}

/// One check per client, device 1, in `clients` order.
fn each(clients: &[ClientId], request: Option<(u8, u8)>, xkb_type: u8) -> Vec<ExpectedReceive> {
    clients
        .iter()
        .map(|client| rx(*client, request, 1, xkb_type))
        .collect()
}

// ---- fixture -------------------------------------------------------------

fn base_fixture() -> NotifyFixture {
    let mut f = NotifyFixture::new();
    f.backend.xkb_info_result = Some((XKB_MAJOR, XKB_EVENT_BASE, 0));
    for (client, sequence) in [(DENIED, 0x1234), (ALLOWED, 0x5678)] {
        f.state.clients[&client.0]
            .last_sequence
            .store(sequence, Ordering::Relaxed);
    }
    // Timestamps read zero, so separate runs produce identical bytes.
    f.state.start_instant = std::time::Instant::now() + Duration::from_secs(30);
    f
}

/// XkbUseExtension + XkbSelectEvents(selectAll = `which`) on the core keyboard.
fn select(f: &mut NotifyFixture, selections: &[(ClientId, u16)]) {
    for (client, which) in selections {
        xkb_select::xkb_select_events(&mut f.state, client.0, 0x0100, *which);
    }
}

fn select_receivers(f: &mut NotifyFixture, which: u16) {
    select(f, &[(SENDER, 0), (DENIED, which), (ALLOWED, which)]);
}

fn add_non_xkb_client(f: &mut NotifyFixture) {
    let peer = super::install_client(&mut f.state, NON_XKB.0);
    f.peers.insert(NON_XKB.0, peer);
    f.state.clients[&NON_XKB.0]
        .last_sequence
        .store(0x6a2f, Ordering::Relaxed);
}

fn script(f: &mut NotifyFixture, events: Vec<XkbSetEvent>) {
    let backend = std::mem::take(&mut f.backend);
    f.backend = backend.with_xkb_set_outcome(XkbSetOutcome {
        error: None,
        events,
    });
}

fn xkb_request(f: &mut NotifyFixture, sequence: u16, minor: u8, body: &[u8]) {
    let header = RequestHeader {
        opcode: XKB_MAJOR,
        data: minor,
        length_units: u32::try_from(1 + body.len().div_ceil(4)).unwrap(),
    };
    f.request(SENDER, SequenceNumber(sequence), header, body)
        .expect("XKB request through process_request");
}

fn set_map_body(min_keycode: u8) -> [u8; 32] {
    let mut body = [0; 32];
    body[..2].copy_from_slice(&0x0100u16.to_le_bytes()); // XkbUseCoreKbd
    body[6] = min_keycode;
    body[7] = u8::MAX;
    body
}

fn mapping_change(map_notify: XkbMapNotify, repeats: Vec<(u8, bool)>) -> XkbSetEvent {
    XkbSetEvent::Notification(KeyboardMappingChange {
        map_notify,
        num_groups: 2,
        enabled_controls: 0,
        repeats,
        indicator_map_changed: 0,
        indicator_state: 0,
        compat_changed_groups: 0,
        compat_total_si: 0,
    })
}

fn new_keyboard_info() -> XkbNewKeyboardInfo {
    XkbNewKeyboardInfo {
        min_keycode: 8,
        max_keycode: 255,
        old_min_keycode: 8,
        old_max_keycode: 255,
        changed: 1,
    }
}

fn press_key(f: &mut NotifyFixture, keycode: u8) {
    let event = HostKeyEvent {
        origin: InputOrigin::NestedHost,
        pressed: true,
        keycode,
        time: 0x5678,
        root_x: 0,
        root_y: 0,
        event_x: 0,
        event_y: 0,
        state: 0,
    };
    let dropped = crate::core_loop::key_fanout::key_event_fanout_to_state(
        &mut f.state,
        &mut f.backend,
        event,
    );
    assert!(dropped.is_empty());
}

fn setup_key_indicators(f: &mut NotifyFixture) {
    select_receivers(f, SEL_STATE | SEL_INDICATOR_STATE | SEL_EXT_DEVICE);
    f.backend.xkb_mods = (0x40, 0x40, 0, 0);
    f.backend.xkb_indicators_result = (0x20, 0x3f);
}

// ---- runner --------------------------------------------------------------

type Streams = Vec<(ClientId, Vec<u8>)>;

struct Row {
    name: &'static str,
    setup: fn(&mut NotifyFixture),
    drive: fn(&mut NotifyFixture),
    expect: fn(&NotifyFixture) -> Vec<ExpectedReceive>,
    /// `(xkbType, byte offset, bytes)` the site chooses, checked on every such frame.
    fields: &'static [(u8, usize, &'static [u8])],
}

fn is_xkb(frame: &[u8]) -> bool {
    frame[0] == XKB_EVENT_BASE
}

fn without_xkb_frames(bytes: &[u8]) -> Vec<u8> {
    bytes
        .chunks(32)
        .filter(|e| !is_xkb(e))
        .flatten()
        .copied()
        .collect()
}

/// State a Receive denial must leave as allow-all left it.
fn effects(f: &NotifyFixture) -> String {
    let k = &f.state.keyboard_control;
    let overrides: BTreeMap<_, _> = f.state.keymap_overrides.iter().collect();
    format!(
        "{:?}",
        (
            f.state.xkb_announced,
            f.state.xkb_announced_indicators,
            k.auto_repeats,
            (k.global_auto_repeat, k.repeat_delay, k.repeat_interval),
            overrides,
            f.backend.xkb_mods,
        )
    )
}

/// Build, drive under `decide` (None = no policy), return streams, Receive trace, effects.
fn run(
    row: &Row,
    decide: Option<fn(&super::extensions::RecordedExtensionCheck) -> Decision>,
) -> (NotifyFixture, Streams, Vec<ExpectedReceive>, String) {
    let mut f = base_fixture();
    (row.setup)(&mut f);
    let mut clients: Vec<_> = f.peers.keys().copied().map(ClientId).collect();
    clients.sort_by_key(|c| c.0);
    for client in &clients {
        f.drain(*client);
    }
    let calls = decide.map(|decide| f.install_policy(move |_, call| decide(call)));
    (row.drive)(&mut f);
    assert!(
        crate::core_loop::client_io::failed_writers(&f.state.clients).is_empty(),
        "{}: delivery queued a disconnect",
        row.name
    );
    let streams = clients.iter().map(|c| (*c, f.drain(*c))).collect();
    let trace = calls.map_or_else(Vec::new, |calls| {
        receive_trace(row.name, "policy", &calls.lock().unwrap())
    });
    let effects = effects(&f);
    (f, streams, trace, effects)
}

fn check_row(row: &Row) {
    let name = row.name;
    let (_, plain, _, plain_effects) = run(row, None);
    let (allow, streams, trace, allow_effects) = run(row, Some(|_| Decision::Allow));
    assert_eq!(trace, (row.expect)(&allow), "{name}: Receive calls");
    assert_eq!(streams, plain, "{name}: allow-all changed the bytes");
    assert_eq!(
        allow_effects, plain_effects,
        "{name}: allow-all changed state"
    );

    for (client, bytes) in &streams {
        let state = &allow.state.clients[&client.0];
        let sequence = state.last_sequence.load(Ordering::Relaxed);
        let sequence = match state.byte_order {
            ClientByteOrder::LittleEndian => sequence.to_le_bytes(),
            ClientByteOrder::BigEndian => sequence.to_be_bytes(),
        };
        let frames: Vec<&[u8]> = bytes.chunks(32).filter(|e| is_xkb(e)).collect();
        let delivered: Vec<_> = frames.iter().map(|e| vec![desc(e[1])]).collect();
        let checked: Vec<_> = trace
            .iter()
            .filter(|call| call.client == *client)
            .map(|call| call.events.clone())
            .collect();
        assert_eq!(
            delivered, checked,
            "{name}: client {client:?} frames vs checks"
        );
        for frame in frames {
            assert_eq!(frame[2..4], sequence, "{name}: client {client:?} sequence");
        }
    }
    for (xkb_type, offset, bytes) in row.fields {
        let frames: Vec<_> = streams
            .iter()
            .flat_map(|(_, s)| s.chunks(32))
            .filter(|e| is_xkb(e) && e[1] == *xkb_type)
            .collect();
        assert!(!frames.is_empty(), "{name}: no xkbType {xkb_type} frame");
        for frame in frames {
            let field = &frame[*offset..*offset + bytes.len()];
            assert_eq!(field, *bytes, "{name}: xkbType {xkb_type} @{offset}");
        }
    }

    assert!(
        trace.iter().any(|call| call.client == DENIED),
        "{name}: denies nothing"
    );
    let deny = |call: &super::extensions::RecordedExtensionCheck| {
        if call.hook == ExtensionHook::Receive && call.client == DENIED {
            DENY
        } else {
            Decision::Allow
        }
    };
    let (denied_fixture, denied, denied_trace, denied_effects) = run(row, Some(deny));
    assert_eq!(
        denied_trace,
        (row.expect)(&denied_fixture),
        "{name}: denial changed the Receive calls"
    );
    assert_eq!(
        denied_effects, allow_effects,
        "{name}: denial changed state"
    );
    for ((client, allowed), (_, got)) in streams.iter().zip(&denied) {
        let want = if *client == DENIED {
            without_xkb_frames(allowed)
        } else {
            allowed.clone()
        };
        assert_eq!(*got, want, "{name}: client {client:?} bytes under denial");
    }
}

// ---- rows ----------------------------------------------------------------

const RULES_NAMES_SEQUENCE: u16 = 0x2a6b;

fn drive_rules_names(f: &mut NotifyFixture) {
    let property = f.state.atoms.intern("_XKB_RULES_NAMES", false);
    let body = property_change_body(
        crate::resources::ROOT_WINDOW,
        property,
        b"evdev\0pc105\0de\0\0\0",
    );
    let header = RequestHeader {
        opcode: 18,
        data: 0,
        length_units: u32::try_from(1 + body.len().div_ceil(4)).unwrap(),
    };
    f.request(SENDER, SequenceNumber(RULES_NAMES_SEQUENCE), header, &body)
        .expect("ChangeProperty through process_request");
}

const ROWS: &[Row] = &[
    Row {
        name: "K11 StateNotify from XkbLatchLockState",
        setup: |f| select_receivers(f, SEL_STATE),
        drive: |f| {
            xkb_request(
                f,
                0x2a6b,
                5,
                &[0x00, 0x01, 0x10, 0x10, 0, 0, 0, 0, 0, 0, 0, 0],
            )
        },
        expect: |_| each(&[DENIED, ALLOWED], Some((XKB_MAJOR, 5)), STATE),
        fields: &[(STATE, 30, &[XKB_MAJOR, 5])],
    },
    Row {
        name: "K11+K10 physical key StateNotify and indicator follow-ups",
        setup: setup_key_indicators,
        drive: |f| press_key(f, 38),
        expect: |_| {
            [STATE, INDICATOR_STATE, EXT_DEVICE]
                .into_iter()
                .flat_map(|t| each(&[DENIED, ALLOWED], None, t))
                .collect()
        },
        // keycode, eventType=KeyPress, no request; LED reason IndicatorState.
        fields: &[(STATE, 28, &[38, 2, 0, 0]), (EXT_DEVICE, 10, &[0x10, 0])],
    },
    Row {
        name: "K12 ControlsNotify from XkbSetControls",
        setup: |f| select_receivers(f, SEL_CONTROLS),
        drive: |f| {
            let mut body = [0; 96];
            body[28..32].copy_from_slice(&1u32.to_le_bytes()); // RepeatKeys
            body[32..34].copy_from_slice(&200u16.to_le_bytes());
            body[34..36].copy_from_slice(&20u16.to_le_bytes());
            xkb_request(f, 0x2a6b, 7, &body);
        },
        expect: |_| each(&[DENIED, ALLOWED], Some((XKB_MAJOR, 7)), CONTROLS),
        fields: &[
            (CONTROLS, 12, &[1, 0, 0, 0]),
            (CONTROLS, 26, &[XKB_MAJOR, 7]),
        ],
    },
    Row {
        name: "K9 per-key repeat ControlsNotify from XkbSetMap",
        setup: |f| select_receivers(f, SEL_CONTROLS),
        drive: |f| {
            script(
                f,
                vec![mapping_change(XkbMapNotify::default(), vec![(200, true)])],
            );
            xkb_request(f, 0x2a6b, 9, &set_map_body(8));
        },
        expect: |_| each(&[DENIED, ALLOWED], Some((XKB_MAJOR, 9)), CONTROLS),
        fields: &[
            (CONTROLS, 12, &[0, 0, 0, 0x40]),
            (CONTROLS, 26, &[XKB_MAJOR, 9]),
        ],
    },
    Row {
        name: "K1+K4 NewKeyboard and MapNotify from a _XKB_RULES_NAMES change",
        setup: |f| {
            let all = SEL_NEW_KEYBOARD | SEL_MAP;
            select(f, &[(SENDER, all), (DENIED, all), (ALLOWED, all)]);
            let backend = std::mem::take(&mut f.backend);
            f.backend = backend.with_keymap_rmlvo_result((8, 255));
            f.state.keymap_overrides.insert(38, vec![0x0071]);
        },
        drive: drive_rules_names,
        expect: |_| {
            let clients = [SENDER, DENIED, ALLOWED];
            [
                each(&clients, Some((18, 0)), NEW_KEYBOARD),
                each(&clients, Some((18, 0)), MAP),
            ]
            .concat()
        },
        // The wire cause stays (0, 0); changed = Keycodes. The site chooses
        // nTypes = 4 for its whole-keymap MapNotify (xkb_layout.rs apply_rules_names_change).
        fields: &[(NEW_KEYBOARD, 14, &[0, 0, 1, 0]), (MAP, 15, &[4])],
    },
    Row {
        name: "K2 NewKeyboardNotify from XkbGetKbdByName reaches every client",
        setup: |f| {
            select(f, &[(SENDER, 0)]);
            add_non_xkb_client(f);
            f.state.clients.get_mut(&ALLOWED.0).unwrap().byte_order = ClientByteOrder::BigEndian;
            let mut reply = vec![0; 32];
            reply[0] = 1;
            let backend = std::mem::take(&mut f.backend);
            f.backend = backend.with_kbd_by_name_result(reply, Some(new_keyboard_info()));
        },
        drive: |f| xkb_request(f, 0x3b7c, 23, &[]),
        // Client-map order, XKB-initialised or not.
        expect: |f| {
            let clients: Vec<_> = f.state.clients.keys().copied().map(ClientId).collect();
            each(&clients, Some((XKB_MAJOR, 23)), NEW_KEYBOARD)
        },
        fields: &[(NEW_KEYBOARD, 14, &[XKB_MAJOR, 23])],
    },
    Row {
        name: "K3 NewKeyboardNotify from an XkbSetMap keycode-range change",
        setup: |f| {
            let nkn = SEL_NEW_KEYBOARD;
            select(f, &[(SENDER, nkn), (DENIED, nkn), (ALLOWED, nkn)]);
            add_non_xkb_client(f);
        },
        drive: |f| {
            let info = new_keyboard_info();
            script(
                f,
                vec![
                    XkbSetEvent::NewKeyboard(info),
                    XkbSetEvent::Repeats(vec![(200, true)]),
                ],
            );
            xkb_request(f, 0x4c8d, 9, &set_map_body(9));
        },
        expect: |_| {
            each(
                &[SENDER, DENIED, ALLOWED],
                Some((XKB_MAJOR, 9)),
                NEW_KEYBOARD,
            )
        },
        fields: &[(NEW_KEYBOARD, 14, &[XKB_MAJOR, 9])],
    },
    Row {
        name: "K4 MapNotify from XkbSetMap: subject is the payload device",
        setup: |f| {
            select(f, &[(SENDER, 0), (DENIED, SEL_MAP), (ALLOWED, 0)]);
            add_non_xkb_client(f);
        },
        drive: |f| {
            let notify = XkbMapNotify {
                device_id: 3,
                changed: 0x0002, // KeySyms: also a legacy core MappingNotify
                min_keycode: 8,
                max_keycode: 255,
                first_key_sym: 8,
                n_key_syms: 1,
                ..Default::default()
            };
            script(f, vec![mapping_change(notify, Vec::new())]);
            xkb_request(f, 0x4c8d, 9, &set_map_body(8));
        },
        expect: |_| vec![rx(DENIED, Some((XKB_MAJOR, 9)), 3, MAP)],
        fields: &[],
    },
    Row {
        name: "K5 CompatMapNotify from XkbSetCompatMap",
        setup: |f| select_receivers(f, SEL_COMPAT),
        drive: |f| {
            let notify = XkbCompatMapNotify {
                device_id: 1,
                changed_groups: 5,
                first_si: 0x0102,
                n_si: 0x0304,
                n_total_si: 0x0506,
            };
            script(f, vec![XkbSetEvent::CompatMap(notify)]);
            xkb_request(f, 0x5d9e, 11, &[0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        },
        expect: |_| each(&[DENIED, ALLOWED], Some((XKB_MAJOR, 11)), COMPAT),
        fields: &[],
    },
    Row {
        name: "K6+K7 NamesNotify and IndicatorNames ExtensionDeviceNotify from XkbSetNames",
        setup: |f| {
            let both = SEL_NAMES | SEL_EXT_DEVICE;
            select(f, &[(SENDER, 0), (DENIED, both), (ALLOWED, SEL_EXT_DEVICE)]);
        },
        drive: |f| {
            let names = XkbNamesNotify {
                device_id: 1,
                changed: 0x0123,
                ..Default::default()
            };
            let leds = XkbSetEvent::IndicatorNames {
                leds_defined: 0x30,
                state: 0x20,
            };
            script(f, vec![XkbSetEvent::Names(names), leds]);
            xkb_request(
                f,
                0x6eaf,
                18,
                &[
                    0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
            );
        },
        expect: |_| {
            let request = Some((XKB_MAJOR, 18));
            [
                each(&[DENIED], request, NAMES),
                each(&[DENIED, ALLOWED], request, EXT_DEVICE),
            ]
            .concat()
        },
        fields: &[(EXT_DEVICE, 10, &[0x04, 0])], // reason IndicatorNames
    },
    Row {
        name: "K8+K10 indicator Map/State and ExtensionDeviceNotify from XkbSetIndicatorMap",
        setup: |f| {
            let all = SEL_INDICATOR_MAP | SEL_INDICATOR_STATE | SEL_EXT_DEVICE;
            select(f, &[(SENDER, 0), (DENIED, all), (ALLOWED, SEL_EXT_DEVICE)]);
        },
        drive: |f| {
            let change = crate::backend::XkbIndicatorMapsChange {
                maps_changed: 0x02,
                state_changed: 0x04,
                state: 0x20,
                leds_defined: 0x23,
            };
            script(f, vec![XkbSetEvent::IndicatorMaps(change)]);
            xkb_request(f, 0x7fb0, 14, &[0x00, 0x01, 0, 0, 0, 0, 0, 0]);
        },
        expect: |_| {
            let request = Some((XKB_MAJOR, 14));
            [
                each(&[DENIED], request, INDICATOR_MAP),
                each(&[DENIED], request, INDICATOR_STATE),
                each(&[DENIED, ALLOWED], request, EXT_DEVICE),
            ]
            .concat()
        },
        fields: &[(EXT_DEVICE, 10, &[0x18, 0])], // reason IndicatorMaps|IndicatorState
    },
];

#[test]
fn receive_xkb_sites() {
    for row in ROWS {
        check_row(row);
    }
}

// ---- focused -------------------------------------------------------------

/// announce_xkb_state advances its snapshot and still sends the indicator
/// follow-ups when every StateNotify copy is denied, so the next key does not
/// re-announce a state nobody was told about.
#[test]
fn receive_xkb_state_snapshot_advances_when_every_copy_is_denied() {
    let mut f = base_fixture();
    setup_key_indicators(&mut f);
    f.install_policy(|_, call| {
        if call.events == Some(vec![desc(STATE)]) {
            DENY
        } else {
            Decision::Allow
        }
    });
    press_key(&mut f, 38);
    assert_eq!(f.state.xkb_announced, (0, (0x40, 0x40, 0, 0)));
    assert_eq!(f.state.xkb_announced_indicators, 0x20);
    for client in [DENIED, ALLOWED] {
        let types: Vec<u8> = f.drain(client).chunks(32).map(|e| e[1]).collect();
        assert_eq!(types, [INDICATOR_STATE, EXT_DEVICE], "client {client:?}");
    }
}

// ---- shared fanout -------------------------------------------------------

/// `fanout_event_to_clients_with_receive`: one check per distinct recipient
/// with the whole batch, in recipient order; a denied copy is dropped without
/// touching that client's sequence, and the other copies are unchanged.
#[test]
fn receive_fanout_drops_only_the_denied_copy() {
    let mut f = base_fixture();
    let calls = f.install_policy(|_, call| {
        if call.hook == ExtensionHook::Receive && call.client == DENIED {
            DENY
        } else {
            Decision::Allow
        }
    });
    let batch = [desc(STATE), desc(INDICATOR_STATE)];
    let dropped = fanout_event_to_clients_with_receive(
        &mut f.state,
        &[ALLOWED, DENIED, SENDER, ALLOWED],
        EventSubject::Device(7),
        &EventBatch::new(&batch),
        |buf, sequence, order| {
            buf.extend([XKB_EVENT_BASE, STATE]);
            buf.extend(match order {
                ClientByteOrder::LittleEndian => sequence.0.to_le_bytes(),
                ClientByteOrder::BigEndian => sequence.0.to_be_bytes(),
            });
            buf.resize(32, 0);
        },
    );
    assert!(dropped.is_empty());
    let trace = receive_trace("fanout", "deny", &calls.lock().unwrap());
    let expected: Vec<_> = [ALLOWED, DENIED, SENDER]
        .map(|client| ExpectedReceive {
            client,
            request: None,
            subject: EventSubject::Device(7),
            events: batch.to_vec(),
        })
        .into();
    assert_eq!(trace, expected);
    assert!(f.drain(DENIED).is_empty());
    assert_eq!(
        f.state.clients[&DENIED.0]
            .last_sequence
            .load(Ordering::Relaxed),
        0x1234
    );
    assert_eq!(f.drain(ALLOWED)[..4], [XKB_EVENT_BASE, STATE, 0x78, 0x56]);
    assert_eq!(f.drain(SENDER).len(), 32);
}

/// Without a policy nothing is checked and every recipient gets its copy.
#[test]
fn receive_fanout_without_policy_delivers_to_all() {
    let mut f = base_fixture();
    let batch = [desc(STATE)];
    let dropped = fanout_event_to_clients_with_receive(
        &mut f.state,
        &[DENIED, ALLOWED],
        EventSubject::Global,
        &EventBatch::new(&batch),
        |buf, _, _| buf.resize(32, 0),
    );
    assert!(dropped.is_empty());
    assert_eq!((f.drain(DENIED).len(), f.drain(ALLOWED).len()), (32, 32));
}
