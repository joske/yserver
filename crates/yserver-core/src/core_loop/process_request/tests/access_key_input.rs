//! Receive decisions in the focused key walk and XI2-over-core shadowing
//! (PR 4c part 2, plan 1, task 2).
//!
//! Each row builds its windows, selections, detectable repeat and slave grab
//! through requests, pins the pointer and focus, drives one host key through a
//! production key entry, and checks three runs: no policy, an explicit
//! allow-all policy, and a policy that denies the listed (client, check,
//! window) Receive calls.
//!
//! Every run is checked against literal per-client frames (kind, XI2 device,
//! event window, sequence, keycode) and literal per-client Receive calls. The
//! no-policy and allow-all streams must be byte-identical. A frame that both
//! the allow-all and the denied run write has the same bytes in both. A frame
//! only the denied run writes (a denial moved the walk to another window) is
//! pinned in full by the row's literal `moved` entry: child, event coordinates
//! and state. Every such frame must have a `moved` entry, and every entry must
//! be written.
//!
//! Receive calls are compared per client: `state.clients` is a HashMap, so the
//! order across clients is not part of the contract.

use super::{
    access_notify_support::{DENY, NotifyFixture, dec16, dec32, enc16, enc32, split_frames},
    extensions::{ExtensionHook, RecordedExtensionCheck},
    xi2::xi_select_body,
};
use crate::{
    access::{Decision, EventDescription, EventSubject},
    core_loop::{
        InputOrigin, client_io,
        key_fanout::{
            RawKeyEvent, key_event_fanout_after_transition, key_event_fanout_to_state,
            raw_key_event_to_state,
        },
        process_request::RequestOutcome,
    },
    host_x11::HostKeyEvent,
    nested::XI2_MAJOR_OPCODE,
    resources::ROOT_WINDOW,
    server::{QueuedInputEvent, Xi1SyncState},
    xinput::{DEVICEID_MASTER_KEYBOARD, DEVICEID_XTEST_KEYBOARD},
};
use std::{collections::BTreeMap, sync::atomic::Ordering};
use yserver_protocol::x11::{ClientByteOrder, ClientId, RequestHeader, SequenceNumber};

const SEND_CLIENT: u32 = 1;
/// The client that selects on the child window (A in the brief).
const A: u32 = 2;
/// The client that selects on the focus window (B in the brief).
const B: u32 = 3;
const FOCUS: u32 = 0x0061_0001;
const CHILD: u32 = 0x0061_0002;
const POINTER: (i16, i16) = (120, 120);
const KEYCODE: u8 = 38;
const TIME: u32 = 0x5678;
const XI_MAJOR: u8 = 137;
const XI_SELECT_EVENTS: u8 = 46;
const CORE_CHANGE_WINDOW_ATTRIBUTES: u8 = 2;
const CORE_CREATE_WINDOW: u8 = 1;
const CORE_MAP_WINDOW: u8 = 8;
const CORE_SET_INPUT_FOCUS: u8 = 42;
const CW_EVENT_MASK: u32 = 0x800;
const KEY_PRESS: u32 = 1;
const KEY_RELEASE: u32 = 2;
/// XI2 mask word for KeyPress (bit 2) and KeyRelease (bit 3).
const XI_KEY_PRESS: u32 = 1 << 2;
const XI_KEY_RELEASE: u32 = 1 << 3;
const XI_KEY_PRESS_AND_RELEASE: u32 = XI_KEY_PRESS | XI_KEY_RELEASE;
/// XI2 mask word for RawKeyPress (bit 13) and RawKeyRelease (bit 14).
const XI_RAW_KEY_PRESS: u32 = 1 << 13;
/// The grab window of the grab rows: the root is on no walk to FOCUS.
const ROOT: u32 = ROOT_WINDOW.0;

/// One frame the server writes: (client, what it is, event window).
type Frame = (u32, Kind, u32);
/// One Receive call the server makes: (client, description, subject window).
type Call = (u32, CallKind, u32);

/// What a key frame is. `Xi2` carries the form's device id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Core,
    Xi2(u16),
    /// A raw key copy: its device, always on the root. A raw frame has no
    /// event window, so the grab-leg copy and the root-fanout copy decode the
    /// same; only the Receive trace tells them apart.
    Raw(u16),
}

/// What a Receive check names. An XI2 check names the description, not the
/// form, so it carries no device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallKind {
    Core,
    Xi2,
    Raw,
}

#[derive(Clone, Copy)]
enum Drive {
    /// `key_event_fanout_to_state`: the transition-checked entry.
    Entry { origin: InputOrigin, pressed: bool },
    /// `key_event_fanout_after_transition` with explicit master and synthetic flags.
    After {
        origin: InputOrigin,
        pressed: bool,
        master: bool,
        synthetic: bool,
    },
    /// `raw_key_event_to_state`: the XI2 raw copies of one device key.
    Raw { origin: InputOrigin, pressed: bool },
}

impl Drive {
    fn pressed(self) -> bool {
        match self {
            Drive::Entry { pressed, .. }
            | Drive::After { pressed, .. }
            | Drive::Raw { pressed, .. } => pressed,
        }
    }
}

struct Expect {
    frames: &'static [Frame],
    calls: &'static [Call],
}

/// A frame the denial moves to another window: the literal bytes the row pins.
/// Core KeyPress/KeyRelease only; the event is the key's, so only its window,
/// child and coordinates vary.
#[derive(Clone, Copy)]
struct Moved {
    client: u32,
    window: u32,
    child: u32,
    event: (i16, i16),
}

struct Row {
    name: &'static str,
    setup: fn(&mut NotifyFixture),
    drive: Drive,
    /// (client, check, window) Receive calls to deny.
    deny: &'static [Call],
    /// Frames only the denied run writes, pinned in full.
    moved: &'static [Moved],
    allow: Expect,
    denied: Expect,
}

// ---- request helpers -----------------------------------------------------

/// Sends one request from `client` with the next sequence number of that
/// client, checks it was handled with no writer failure, and returns the bytes
/// the requester was sent (a reply, or nothing).
fn send_with_reply(
    f: &mut NotifyFixture,
    client: u32,
    opcode: u8,
    data: u8,
    body: &[u8],
) -> Vec<u8> {
    let sequence = {
        let state = &f.state.clients[&client];
        let next = state.last_sequence.load(Ordering::Relaxed).wrapping_add(1);
        state.last_sequence.store(next, Ordering::Relaxed);
        next
    };
    let header = RequestHeader {
        opcode,
        data,
        length_units: u32::try_from((4 + body.len()) / 4).expect("request length"),
    };
    let outcome = f
        .request(ClientId(client), SequenceNumber(sequence), header, body)
        .expect("request through process_request");
    assert!(
        matches!(outcome, RequestOutcome::Handled),
        "request handled"
    );
    assert!(
        client_io::failed_writers(&f.state.clients).is_empty(),
        "request queued a disconnect"
    );
    f.drain(ClientId(client))
}

/// `send_with_reply` for a request that has no reply and no error.
fn send(f: &mut NotifyFixture, client: u32, opcode: u8, data: u8, body: &[u8]) {
    assert!(
        send_with_reply(f, client, opcode, data, body).is_empty(),
        "requester got bytes"
    );
}

/// Two windows: FOCUS (100,100) 200x200 and CHILD inside it at (10,10), both
/// mapped. Focus is FOCUS, the pointer is inside CHILD.
fn tree(f: &mut NotifyFixture) {
    for (client, base) in [(SEND_CLIENT, 0x0100), (A, 0x0200), (B, 0x0300)] {
        f.state.clients[&client]
            .last_sequence
            .store(base, Ordering::Relaxed);
    }
    for (window, parent, x, y, size) in [
        (FOCUS, ROOT_WINDOW.0, 100, 100, 200),
        (CHILD, FOCUS, 10, 10, 50),
    ] {
        let mut body = Vec::with_capacity(32);
        body.extend_from_slice(&window.to_le_bytes());
        body.extend_from_slice(&parent.to_le_bytes());
        body.extend_from_slice(&(x as i16).to_le_bytes());
        body.extend_from_slice(&(y as i16).to_le_bytes());
        body.extend_from_slice(&(size as u16).to_le_bytes());
        body.extend_from_slice(&(size as u16).to_le_bytes());
        body.extend_from_slice(&0_u16.to_le_bytes()); // border
        body.extend_from_slice(&1_u16.to_le_bytes()); // InputOutput
        body.extend_from_slice(&crate::resources::ROOT_VISUAL.0.to_le_bytes());
        body.extend_from_slice(&0_u32.to_le_bytes()); // value mask
        send(f, SEND_CLIENT, CORE_CREATE_WINDOW, 24, &body);
        send(f, SEND_CLIENT, CORE_MAP_WINDOW, 0, &window.to_le_bytes());
    }
    send(
        f,
        SEND_CLIENT,
        CORE_SET_INPUT_FOCUS,
        0,
        &[FOCUS.to_le_bytes(), 0_u32.to_le_bytes()].concat(),
    );
    f.state.pointer_root = POINTER;
}

/// Core KeyPress/KeyRelease selection on `window` for `client`.
fn select_core(f: &mut NotifyFixture, client: u32, window: u32, mask: u32) {
    let body = [
        window.to_le_bytes(),
        CW_EVENT_MASK.to_le_bytes(),
        mask.to_le_bytes(),
    ]
    .concat();
    send(f, client, CORE_CHANGE_WINDOW_ATTRIBUTES, 0, &body);
}

/// XI2 key selection of one device on `window` for `client`.
fn select_xi2(f: &mut NotifyFixture, client: u32, window: u32, device: u16, mask: u32) {
    let body = xi_select_body(window, &[(device, &[mask])]);
    send(f, client, XI_MAJOR, XI_SELECT_EVENTS, &body);
}

/// Detectable autorepeat for `client`: XkbPerClientFlags with
/// `XkbPCF_DetectableAutoRepeatMask`, after XkbUseExtension. Both go through the
/// XKB request dispatcher (`handle_xkb_request`), as the XKB tests drive them.
fn set_detectable_repeat(f: &mut NotifyFixture, client: u32) {
    const XKB_MAJOR: u8 = 136;
    const XKB_USE_EXTENSION: u8 = 0;
    const XKB_PER_CLIENT_FLAGS: u8 = 21;
    const DETECTABLE_AUTO_REPEAT: u32 = 1;
    xkb_request(f, client, XKB_MAJOR, XKB_USE_EXTENSION, &[1, 0, 0, 0]);
    let mut body = vec![0_u8; 24];
    body[0..2].copy_from_slice(&0x0100_u16.to_le_bytes()); // XkbUseCoreKbd
    body[4..8].copy_from_slice(&DETECTABLE_AUTO_REPEAT.to_le_bytes()); // change
    body[8..12].copy_from_slice(&DETECTABLE_AUTO_REPEAT.to_le_bytes()); // value
    xkb_request(f, client, XKB_MAJOR, XKB_PER_CLIENT_FLAGS, &body);
    let flags = f
        .state
        .xkb_clients
        .get(&client)
        .copied()
        .unwrap_or_default();
    assert!(
        flags.wants_detectable_auto_repeat(),
        "XkbPerClientFlags set detectable repeat"
    );
}

/// One XKB request through `handle_xkb_request`, with its reply drained.
fn xkb_request(f: &mut NotifyFixture, client: u32, opcode: u8, minor: u8, body: &[u8]) {
    let sequence = {
        let state = &f.state.clients[&client];
        let next = state.last_sequence.load(Ordering::Relaxed).wrapping_add(1);
        state.last_sequence.store(next, Ordering::Relaxed);
        next
    };
    crate::core_loop::process_request::xkb::handle_xkb_request(
        &mut f.state,
        &mut f.backend,
        None,
        ClientId(client),
        SequenceNumber(sequence),
        RequestHeader {
            opcode,
            data: minor,
            length_units: u32::try_from(1 + body.len().div_ceil(4)).expect("request length"),
        },
        body,
    )
    .expect("XKB request through handle_xkb_request");
    f.drain(ClientId(client));
}

/// The slave keyboard's exact XI2 grab owned by `owner` on `grab_window`, made
/// with XIGrabDevice (asynchronous, not owner-events, KeyPress mask).
fn grab_slave_keyboard(f: &mut NotifyFixture, owner: u32, grab_window: u32) {
    grab_keyboard_device(
        f,
        owner,
        DEVICEID_XTEST_KEYBOARD,
        grab_window,
        false,
        XI_KEY_PRESS,
    );
}

/// XIGrabDevice of `device` by `owner` on `grab_window` with the given
/// owner_events and one mask word. A master keyboard grab is the
/// `active_keyboard_grab` the raw master leg reads; a slave grab is per device.
fn grab_keyboard_device(
    f: &mut NotifyFixture,
    owner: u32,
    device: u16,
    grab_window: u32,
    owner_events: bool,
    mask: u32,
) {
    const XI_GRAB_DEVICE: u8 = 51;
    let mut body = Vec::with_capacity(28);
    body.extend_from_slice(&grab_window.to_le_bytes());
    body.extend_from_slice(&[0; 8]); // CurrentTime, no cursor
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&[1, 1, u8::from(owner_events), 0]); // async modes
    body.extend_from_slice(&1_u16.to_le_bytes()); // one mask word
    body.extend_from_slice(&mask.to_le_bytes());
    let bytes = send_with_reply(f, owner, XI_MAJOR, XI_GRAB_DEVICE, &body);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[8]), (1, 0), "XIGrabDevice replies Success");
}

/// SetInputFocus(PointerRoot) from the requester.
fn set_focus_pointer_root(f: &mut NotifyFixture) {
    send(
        f,
        SEND_CLIENT,
        CORE_SET_INPUT_FOCUS,
        0,
        &[1_u32.to_le_bytes(), 0_u32.to_le_bytes()].concat(),
    );
}

/// The core GrabKeyboard request by `owner` on `window`, asynchronous pointer
/// mode, with `owner_events`. The reply must be Success.
fn grab_keyboard(f: &mut NotifyFixture, owner: u32, window: u32, owner_events: bool) {
    const CORE_GRAB_KEYBOARD: u8 = 31;
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&[0; 4]); // CurrentTime
    body.extend_from_slice(&[1, 1, 0, 0]); // async pointer, async keyboard
    let bytes = send_with_reply(f, owner, CORE_GRAB_KEYBOARD, u8::from(owner_events), &body);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[1]), (1, 0), "GrabKeyboard replies Success");
}

/// The core GrabKey request by `owner` on `window` for `KEYCODE` with no
/// modifiers, asynchronous pointer mode and the given keyboard mode.
fn grab_key(
    f: &mut NotifyFixture,
    owner: u32,
    window: u32,
    owner_events: bool,
    keyboard_sync: bool,
) {
    const CORE_GRAB_KEY: u8 = 33;
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0_u16.to_le_bytes()); // modifiers
    body.push(KEYCODE);
    body.push(1); // pointer async
    body.push(u8::from(!keyboard_sync)); // keyboard: 0 sync, 1 async
    body.extend_from_slice(&[0; 3]);
    send(f, owner, CORE_GRAB_KEY, u8::from(owner_events), &body);
}

// ---- run and decode ------------------------------------------------------

fn key_event(origin: InputOrigin, pressed: bool) -> HostKeyEvent {
    HostKeyEvent {
        origin,
        pressed,
        keycode: KEYCODE,
        time: TIME,
        root_x: POINTER.0,
        root_y: POINTER.1,
        event_x: 0,
        event_y: 0,
        state: 0,
    }
}

fn drive(f: &mut NotifyFixture, drive: Drive) {
    let dropped = match drive {
        Drive::Entry { origin, pressed } => {
            key_event_fanout_to_state(&mut f.state, &mut f.backend, key_event(origin, pressed))
        }
        Drive::After {
            origin,
            pressed,
            master,
            synthetic,
        } => key_event_fanout_after_transition(
            &mut f.state,
            &mut f.backend,
            key_event(origin, pressed),
            master,
            synthetic,
        ),
        Drive::Raw { origin, pressed } => raw_key_event_to_state(
            &mut f.state,
            RawKeyEvent {
                origin,
                keycode: KEYCODE,
                pressed,
                time: TIME,
            },
            false,
            false,
        ),
    };
    assert!(dropped.is_empty(), "delivery queued a disconnect");
}

/// The key-related description a Receive call names, or `None` for other events.
fn key_call(description: &EventDescription) -> Option<(CallKind, bool)> {
    match description.extension {
        None if description.type_code == 2 || description.type_code == 3 => {
            Some((CallKind::Core, description.type_code == 2))
        }
        Some(extension)
            if description.type_code == 35 && extension.major_opcode == XI2_MAJOR_OPCODE =>
        {
            match extension.event_type {
                2 | 3 => Some((CallKind::Xi2, extension.event_type == 2)),
                13 | 14 => Some((CallKind::Raw, extension.event_type == 13)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Denies exactly the listed (client, kind, window) Receive checks, matched by
/// hook, subject and description.
fn decide(denied: &[Call], pressed: bool, call: &RecordedExtensionCheck) -> Decision {
    if call.hook != ExtensionHook::Receive {
        return Decision::Allow;
    }
    let (Some(EventSubject::Window(window)), Some(events)) = (call.receive, call.events.as_deref())
    else {
        return Decision::Allow;
    };
    let [description] = events else {
        return Decision::Allow;
    };
    let Some((kind, press)) = key_call(description) else {
        return Decision::Allow;
    };
    if press != pressed {
        return Decision::Allow;
    }
    if denied.contains(&(call.client.0, kind, window.0)) {
        DENY
    } else {
        Decision::Allow
    }
}

/// Decodes a frame the key walk writes: a core KeyPress/KeyRelease (event
/// window at byte 12), an XI2 key GenericEvent (device at byte 10, event
/// window at byte 24) or a raw key GenericEvent (device at byte 10, always the
/// root). `None` for any other frame.
fn decode(frame: &[u8], order: ClientByteOrder) -> Option<(Kind, u32)> {
    match frame[0] & 0x7f {
        2 | 3 => Some((Kind::Core, dec32(&frame[12..16], order))),
        35 if frame[1] == XI2_MAJOR_OPCODE => match dec16(&frame[8..10], order) {
            2 | 3 => Some((
                Kind::Xi2(dec16(&frame[10..12], order)),
                dec32(&frame[24..28], order),
            )),
            13 | 14 => Some((Kind::Raw(dec16(&frame[10..12], order)), ROOT)),
            _ => None,
        },
        _ => None,
    }
}

struct ClientBytes {
    client: u32,
    order: ClientByteOrder,
    sequence: u16,
    bytes: Vec<u8>,
}

/// The keyboard grab and the master XI1 freeze after a run: whether an active
/// keyboard grab exists, and the master freeze state with the stored press.
#[derive(Debug, PartialEq, Eq)]
struct GrabState {
    active: bool,
    freeze: Option<(Xi1SyncState, Option<(bool, u8)>)>,
}

struct Run {
    clients: Vec<ClientBytes>,
    calls: Vec<Call>,
    state: String,
    grab: GrabState,
}

fn run(row: &Row, policy: Option<&'static [Call]>) -> Run {
    let mut f = NotifyFixture::new();
    (row.setup)(&mut f);
    f.state.clients.get_mut(&A).expect("client A").byte_order = ClientByteOrder::BigEndian;
    for client in [SEND_CLIENT, A, B] {
        f.drain(ClientId(client));
    }
    let calls = policy.map(|denied| {
        let pressed = row.drive.pressed();
        f.install_policy(move |_, call| decide(denied, pressed, call))
    });
    drive(&mut f, row.drive);
    assert!(
        client_io::failed_writers(&f.state.clients).is_empty(),
        "{}: delivery queued a disconnect",
        row.name
    );
    let clients = [SEND_CLIENT, A, B]
        .into_iter()
        .map(|client| {
            let state = &f.state.clients[&client];
            ClientBytes {
                client,
                order: state.byte_order,
                sequence: state.last_sequence.load(Ordering::Relaxed),
                bytes: f.drain(ClientId(client)),
            }
        })
        .collect();
    let calls = calls
        .map(|calls| {
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.hook == ExtensionHook::Receive)
                .filter_map(|call| {
                    let subject = match call.receive? {
                        EventSubject::Window(window) => window.0,
                        other => panic!("{}: key Receive subject {other:?}", row.name),
                    };
                    let [description] = call.events.as_deref()? else {
                        return None;
                    };
                    let (kind, pressed) = key_call(description)?;
                    assert_eq!(
                        pressed,
                        row.drive.pressed(),
                        "{}: Receive names the other key event",
                        row.name
                    );
                    Some((call.client.0, kind, subject))
                })
                .collect()
        })
        .unwrap_or_default();
    let state = format!("{:?}", (f.state.core_focus.raw, f.state.keys_down));
    let grab = GrabState {
        active: f.state.active_keyboard_grab.is_some(),
        freeze: f
            .state
            .xi1_frozen
            .get(&DEVICEID_MASTER_KEYBOARD)
            .map(|freeze| {
                let stored = match &freeze.stored {
                    Some(QueuedInputEvent::HostKeyTransition(event, _, _)) => {
                        Some((event.pressed, event.keycode))
                    }
                    _ => None,
                };
                (freeze.state, stored)
            }),
    };
    Run {
        clients,
        calls,
        state,
        grab,
    }
}

fn grouped<T: Clone>(items: impl IntoIterator<Item = (u32, T)>) -> BTreeMap<u32, Vec<T>> {
    let mut out: BTreeMap<u32, Vec<T>> = BTreeMap::new();
    for (client, item) in items {
        out.entry(client).or_default().push(item);
    }
    out
}

/// The key frames a run wrote, with the client byte order and sequence checked.
fn delivered(name: &str, run: &Run) -> Vec<Frame> {
    let mut frames = Vec::new();
    for client in &run.clients {
        for frame in split_frames(&client.bytes, client.order) {
            if let Some((kind, window)) = decode(frame, client.order) {
                let sequence = match client.order {
                    ClientByteOrder::LittleEndian => client.sequence.to_le_bytes(),
                    ClientByteOrder::BigEndian => client.sequence.to_be_bytes(),
                };
                assert_eq!(
                    &frame[2..4],
                    sequence.as_slice(),
                    "{name}: client {} frame sequence",
                    client.client
                );
                let keycode = match kind {
                    Kind::Core => u32::from(frame[1]),
                    Kind::Xi2(_) | Kind::Raw(_) => dec32(&frame[16..20], client.order),
                };
                assert_eq!(keycode, u32::from(KEYCODE), "{name}: frame keycode");
                frames.push((client.client, kind, window));
            }
        }
    }
    frames
}

fn check_run(row: &Row, run: &Run, expect: &Expect, mode: &str) {
    let name = row.name;
    assert_eq!(
        grouped(run.calls.iter().map(|&(c, kind, w)| (c, (kind, w)))),
        grouped(expect.calls.iter().map(|&(c, kind, w)| (c, (kind, w)))),
        "{name} [{mode}]: Receive calls per client"
    );
    assert_eq!(
        grouped(
            delivered(name, run)
                .into_iter()
                .map(|(c, k, w)| (c, (k, w)))
        ),
        grouped(expect.frames.iter().map(|&(c, k, w)| (c, (k, w)))),
        "{name} [{mode}]: frames per client"
    );
}

/// The full 32 bytes of a core key frame the denial moved, with the row's
/// press flag, the frame's sequence and the recipient's byte order.
fn literal_moved(pressed: bool, order: ClientByteOrder, sequence: u16, moved: &Moved) -> Vec<u8> {
    let mut bytes = vec![if pressed { 2 } else { 3 }, KEYCODE];
    bytes.extend(enc16(order, sequence));
    bytes.extend(enc32(order, TIME));
    bytes.extend(enc32(order, ROOT_WINDOW.0));
    bytes.extend(enc32(order, moved.window));
    bytes.extend(enc32(order, moved.child));
    bytes.extend(enc16(order, POINTER.0 as u16));
    bytes.extend(enc16(order, POINTER.1 as u16));
    bytes.extend(enc16(order, moved.event.0 as u16));
    bytes.extend(enc16(order, moved.event.1 as u16));
    bytes.extend(enc16(order, 0)); // state
    bytes.extend([1, 0]); // same-screen, pad
    assert_eq!(bytes.len(), 32);
    bytes
}

/// Runs one row under the three modes and checks it: literal frames and Receive
/// calls per run, byte identity of no-policy and allow-all, identical bytes for
/// a frame both allow-all and denied write, and literal bytes for each frame
/// only the denied run writes.
fn check_row(row: &Row) {
    let name = row.name;
    let plain = run(row, None);
    let allow = run(row, Some(&[]));
    assert_eq!(
        allow.clients.iter().map(|c| &c.bytes).collect::<Vec<_>>(),
        plain.clients.iter().map(|c| &c.bytes).collect::<Vec<_>>(),
        "{name}: allow-all changed the bytes"
    );
    assert_eq!(allow.state, plain.state, "{name}: allow-all changed state");
    check_run(
        row,
        &plain,
        &Expect {
            frames: row.allow.frames,
            calls: &[],
        },
        "no policy",
    );
    check_run(row, &allow, &row.allow, "allow-all");

    let denied = run(row, Some(row.deny));
    check_run(row, &denied, &row.denied, "denial");
    assert_eq!(denied.state, allow.state, "{name}: denial changed state");
    assert_eq!(
        denied.grab, allow.grab,
        "{name}: denial changed the grab and freeze state"
    );
    let mut moved_seen = 0;
    for got in &denied.clients {
        let allowed = allow
            .clients
            .iter()
            .find(|c| c.client == got.client)
            .expect("allow-all stream for the client");
        let allowed_frames: Vec<(Kind, u32, &[u8])> = split_frames(&allowed.bytes, allowed.order)
            .into_iter()
            .filter_map(|frame| {
                decode(frame, allowed.order).map(|(kind, window)| (kind, window, frame))
            })
            .collect();
        for frame in split_frames(&got.bytes, got.order) {
            let Some((kind, window)) = decode(frame, got.order) else {
                continue;
            };
            if let Some((_, _, same)) = allowed_frames
                .iter()
                .find(|(k, w, _)| *k == kind && *w == window)
            {
                assert_eq!(
                    frame, *same,
                    "{name}: client {} {kind:?} @{window:#x} bytes under denial",
                    got.client
                );
                continue;
            }
            let moved = row
                .moved
                .iter()
                .find(|m| m.client == got.client && m.window == window && kind == Kind::Core)
                .unwrap_or_else(|| {
                    panic!(
                        "{name}: client {} {kind:?} @{window:#x} is moved by the denial and has no literal",
                        got.client
                    )
                });
            assert_eq!(
                frame,
                literal_moved(row.drive.pressed(), got.order, got.sequence, moved).as_slice(),
                "{name}: client {} moved frame @{window:#x}",
                got.client
            );
            moved_seen += 1;
        }
    }
    assert_eq!(moved_seen, row.moved.len(), "{name}: moved frames written");
}

// ---- rows ----------------------------------------------------------------

fn setup_child_core_and_focus_core(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K1: Row = Row {
    name: "k1_denied_pointer_window_selector_advances_the_focus_walk",
    setup: setup_child_core_and_focus_core,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, FOCUS)],
        calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, FOCUS)],
    },
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

fn setup_k2(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
    select_core(f, SEND_CLIENT, FOCUS, KEY_PRESS);
}

const K2: Row = Row {
    name: "k2_one_allowed_selector_stops_the_walk",
    setup: setup_k2,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD), (B, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, CHILD)],
    },
    moved: &[],
};

/// A selects XI2 (master) and core on CHILD; B selects core on FOCUS.
fn setup_k3(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K3_XI2_DENIED: Row = Row {
    name: "k3_denied_xi2_copy_reopens_core_for_that_client",
    setup: setup_k3,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
    },
    moved: &[Moved {
        client: A,
        window: CHILD,
        child: 0,
        event: (10, 10),
    }],
};

const K3_BOTH_DENIED: Row = Row {
    name: "k3_both_denied_walks_on_to_the_focus",
    setup: setup_k3,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, FOCUS)],
        calls: &[
            (A, CallKind::Xi2, CHILD),
            (A, CallKind::Core, CHILD),
            (B, CallKind::Core, FOCUS),
        ],
    },
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// A selects XI2 on the master (3) and slave (5) keyboards and core on CHILD.
fn setup_k4(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(
        f,
        A,
        CHILD,
        DEVICEID_MASTER_KEYBOARD,
        XI_KEY_PRESS_AND_RELEASE,
    );
    select_xi2(
        f,
        A,
        CHILD,
        DEVICEID_XTEST_KEYBOARD,
        XI_KEY_PRESS_AND_RELEASE,
    );
}

const K4_ALLOWED: Row = Row {
    name: "k4_xi2_forms_share_one_check_allowed",
    setup: setup_k4,
    drive: Drive::Entry {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    moved: &[],
};

const K4_XI2_DENIED: Row = Row {
    name: "k4_xi2_forms_share_one_check_denied_reopens_core",
    setup: setup_k4,
    drive: Drive::Entry {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
    },
    moved: &[Moved {
        client: A,
        window: CHILD,
        child: 0,
        event: (10, 10),
    }],
};

/// Synthetic release: A selects only XI2 KeyRelease on CHILD; B core on FOCUS.
fn setup_k5_xi2_release(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
}

const K5_XI2_SUPPRESSED: Row = Row {
    name: "k5_suppressed_xi2_release_stops_without_a_check",
    setup: setup_k5_xi2_release,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    moved: &[],
};

/// Synthetic release with a detectable-repeat core selector on CHILD.
fn setup_k5_detectable(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
    set_detectable_repeat(f, A);
}

const K5_DETECTABLE_SUPPRESSED: Row = Row {
    name: "k5_suppressed_detectable_core_release_stops_without_a_check",
    setup: setup_k5_detectable,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    moved: &[],
};

/// Slave origin with the master transition rejected: the core form is excluded
/// on this path. A selects slave XI2 and core on CHILD; B slave XI2 on FOCUS.
fn setup_k5b(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(f, B, FOCUS, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

const K5B_EXCLUDED_FORM_STILL_STOPS: Row = Row {
    name: "k5b_form_excluded_by_the_include_flags_still_stops",
    setup: setup_k5b,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
        master: false,
        synthetic: false,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    moved: &[],
};

/// Slave origin with the master transition rejected: A also selects the master
/// XI2 form on CHILD, which the include flags exclude, so it stops the walk with
/// no copy and no Receive call. B selects the slave form on FOCUS.
fn setup_k5b_master(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_PRESS);
    select_xi2(f, B, FOCUS, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

const K5B_EXCLUDED_MASTER_FORM_STILL_STOPS: Row = Row {
    name: "k5b_excluded_master_form_still_stops",
    setup: setup_k5b_master,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
        master: false,
        synthetic: false,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    moved: &[],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
};

/// The slave origin through its exact XI2 grab: the grab owner gets the copy.
fn setup_k5c_grab(f: &mut NotifyFixture) {
    tree(f);
    grab_slave_keyboard(f, A, FOCUS);
}

const K5C_SLAVE_GRAB_OWNER: Row = Row {
    name: "k5c_slave_grab_write_is_checked",
    setup: setup_k5c_grab,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
        master: false,
        synthetic: false,
    },
    deny: &[(A, CallKind::Xi2, FOCUS)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), FOCUS)],
        calls: &[(A, CallKind::Xi2, FOCUS)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Xi2, FOCUS)],
    },
    moved: &[],
};

/// The slave origin through the slave focus path, with no grab.
fn setup_k5c_focus(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

const K5C_SLAVE_FOCUS_PATH: Row = Row {
    name: "k5c_slave_focus_path_is_checked",
    setup: setup_k5c_focus,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
        master: false,
        synthetic: false,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    moved: &[],
};

/// A selects core on CHILD and FOCUS; B selects core on FOCUS.
fn setup_k6a(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K6A_ALL_DENIED_LANDS_ON_FOCUS: Row = Row {
    name: "k6_all_denied_lands_on_focus_with_a_stopping_focus_selector",
    setup: setup_k6a,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, FOCUS)],
        calls: &[
            (A, CallKind::Core, CHILD),
            (A, CallKind::Core, FOCUS),
            (B, CallKind::Core, FOCUS),
        ],
    },
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// Only A selects, on CHILD and FOCUS, and A is denied everywhere.
fn setup_k6b(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

const K6B_ATTEMPT_LANDS_ON_FOCUS: Row = Row {
    name: "k6_only_selector_denied_lands_on_focus_and_writes_nothing",
    setup: setup_k6b,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
    moved: &[],
};

// ---- grabbed rows: A is the grab owner (O), B is the foreign selector (F) ----

/// A grabs the keyboard with owner_events on the root and selects core presses
/// on CHILD (the pointer window) and FOCUS.
fn setup_k7(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

const K7_OWNER_DENIED_ON_POINTER_WINDOW: Row = Row {
    name: "k7_denied_owner_copy_continues_the_natural_walk",
    setup: setup_k7,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, FOCUS)],
        calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// A grabs with owner_events on the root and selects core on CHILD; B selects
/// core on CHILD too. A is denied at CHILD, so B's allowed copy is the
/// foreign rejection and the grab window gets the key.
fn setup_k8(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
}

const K8_ALLOWED_FOREIGN_FALLS_BACK: Row = Row {
    name: "k8_denied_owner_with_allowed_foreign_falls_back",
    setup: setup_k8,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[
            (A, CallKind::Core, CHILD),
            (B, CallKind::Core, CHILD),
            (A, CallKind::Core, ROOT),
        ],
    },
    moved: &[Moved {
        client: A,
        window: ROOT,
        child: FOCUS,
        event: (120, 120),
    }],
};

/// B alone selects core on CHILD and is denied there, so it does not reject;
/// A selects core on FOCUS, which is allowed.
fn setup_k9(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, B, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

const K9_DENIED_FOREIGN_DOES_NOT_REJECT: Row = Row {
    name: "k9_denied_foreign_selector_does_not_reject",
    setup: setup_k9,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(B, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, FOCUS)],
        calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// A and B both select core on CHILD and B is denied. A qualifies first, so the
/// walk stops at CHILD and no check is made for B.
fn setup_k9_same_window(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
}

const K9_OWNER_QUALIFIES_FIRST: Row = Row {
    name: "k9_owner_on_the_same_window_qualifies_first",
    setup: setup_k9_same_window,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(B, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    moved: &[],
};

/// A selects core release on FOCUS and grabs with owner_events on the root. B
/// selects XI2 release on CHILD: the synthetic release of that form is
/// suppressed, so B stops the walk with no copy and no Receive call.
fn setup_k10(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, FOCUS, KEY_RELEASE);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_RELEASE);
}

const K10_SUPPRESSED_FOREIGN_STILL_REJECTS: Row = Row {
    name: "k10_suppressed_foreign_selector_still_rejects",
    setup: setup_k10,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    moved: &[],
};

/// A grabs with owner_events false on the root; B selects core press on FOCUS.
/// The grab-window copy is denied: no bytes, and B gets nothing.
fn setup_k11(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, false);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K11_GRAB_WINDOW_DENIAL_DELIVERS: Row = Row {
    name: "k11_denied_grab_window_copy_is_delivered",
    setup: setup_k11,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, ROOT)],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    moved: &[],
};

/// A holds a synchronous passive GrabKey on the root (owner_events false) and
/// B selects core press on FOCUS. The activating press is denied to A: the
/// grab still activates and freezes with the press stored.
fn setup_k12(f: &mut NotifyFixture) {
    tree(f);
    grab_key(f, A, ROOT, false, true);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K12_ACTIVATING_DENIAL_ACTIVATES: Row = Row {
    name: "k12_denied_activating_press_still_activates_and_freezes",
    setup: setup_k12,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, ROOT)],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    moved: &[],
};

/// A holds the slave keyboard's exact XI2 grab on FOCUS (owner_events false).
/// The synthetic XI2 release is suppressed in the grab's protocol: no bytes and
/// no Receive call.
const K13_SYNTHETIC_XI2_RELEASE_SUPPRESSED: Row = Row {
    name: "k13_synthetic_xi2_release_to_a_grab_owner_is_suppressed",
    setup: setup_k5c_grab,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: false,
        master: false,
        synthetic: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    moved: &[],
};

/// A holds a core keyboard grab on the root (owner_events false) and has
/// detectable repeat. The synthetic core release is suppressed for A: no bytes,
/// no Receive call.
fn setup_k13_detectable(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, false);
    set_detectable_repeat(f, A);
}

const K13_DETECTABLE_CORE_RELEASE_SUPPRESSED: Row = Row {
    name: "k13_synthetic_detectable_core_release_to_a_grab_owner_is_suppressed",
    setup: setup_k13_detectable,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    moved: &[],
};

/// A grabs with owner_events on the root. A, B and SEND_CLIENT select core
/// press on CHILD. A is denied there; B and SEND_CLIENT are allowed. Every
/// foreign selector is asked, and A falls back to the root grab window.
fn setup_k9b(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
    select_core(f, SEND_CLIENT, CHILD, KEY_PRESS);
}

const K9B_EVERY_FOREIGN_SELECTOR_IS_CHECKED: Row = Row {
    name: "k9b_every_foreign_selector_is_checked",
    setup: setup_k9b,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[
            (A, CallKind::Core, CHILD),
            (B, CallKind::Core, CHILD),
            (SEND_CLIENT, CallKind::Core, CHILD),
            (A, CallKind::Core, ROOT),
        ],
    },
    moved: &[Moved {
        client: A,
        window: ROOT,
        child: FOCUS,
        event: (120, 120),
    }],
};

/// A grabs with owner_events on the root and has detectable repeat. A selects
/// core release on CHILD and B selects core release on FOCUS. A's synthetic
/// release is suppressed in the grab's protocol, so A qualifies at CHILD with
/// no Receive call, the walk stops there, and nothing is written. The denial
/// of A at CHILD changes nothing, because no copy is checked.
fn setup_k13_natural(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    set_detectable_repeat(f, A);
    select_core(f, A, CHILD, KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
}

const K13_SUPPRESSED_OWNER_QUALIFIES_ON_THE_NATURAL_WALK: Row = Row {
    name: "k13_suppressed_owner_qualifies_on_the_natural_walk",
    setup: setup_k13_natural,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    moved: &[],
};

#[test]
fn k1_denied_pointer_window_selector_advances_the_focus_walk() {
    check_row(&K1);
}

#[test]
fn k2_one_allowed_selector_stops_the_walk() {
    check_row(&K2);
}

#[test]
fn k3_denied_xi2_copy_reopens_core_for_that_client() {
    check_row(&K3_XI2_DENIED);
}

#[test]
fn k3_both_denied_walks_on_to_the_focus() {
    check_row(&K3_BOTH_DENIED);
}

#[test]
fn k4_xi2_forms_share_one_check_allowed() {
    check_row(&K4_ALLOWED);
}

#[test]
fn k4_xi2_forms_share_one_check_denied_reopens_core() {
    check_row(&K4_XI2_DENIED);
}

#[test]
fn k5_suppressed_xi2_release_stops_without_a_check() {
    check_row(&K5_XI2_SUPPRESSED);
}

#[test]
fn k5_suppressed_detectable_core_release_stops_without_a_check() {
    check_row(&K5_DETECTABLE_SUPPRESSED);
}

#[test]
fn k5b_form_excluded_by_the_include_flags_still_stops() {
    check_row(&K5B_EXCLUDED_FORM_STILL_STOPS);
}

#[test]
fn k5b_excluded_master_form_still_stops() {
    check_row(&K5B_EXCLUDED_MASTER_FORM_STILL_STOPS);
}

#[test]
fn k5c_slave_grab_write_is_checked() {
    check_row(&K5C_SLAVE_GRAB_OWNER);
}

#[test]
fn k5c_slave_focus_path_is_checked() {
    check_row(&K5C_SLAVE_FOCUS_PATH);
}

#[test]
fn k6_all_denied_lands_on_focus_with_a_stopping_focus_selector() {
    check_row(&K6A_ALL_DENIED_LANDS_ON_FOCUS);
}

#[test]
fn k6_only_selector_denied_lands_on_focus_and_writes_nothing() {
    check_row(&K6B_ATTEMPT_LANDS_ON_FOCUS);
}

#[test]
fn k7_denied_owner_copy_continues_the_natural_walk() {
    check_row(&K7_OWNER_DENIED_ON_POINTER_WINDOW);
}

#[test]
fn k8_denied_owner_with_allowed_foreign_falls_back() {
    check_row(&K8_ALLOWED_FOREIGN_FALLS_BACK);
}

#[test]
fn k9_denied_foreign_selector_does_not_reject() {
    check_row(&K9_DENIED_FOREIGN_DOES_NOT_REJECT);
}

#[test]
fn k9_owner_on_the_same_window_qualifies_first() {
    check_row(&K9_OWNER_QUALIFIES_FIRST);
}

#[test]
fn k10_suppressed_foreign_selector_still_rejects() {
    check_row(&K10_SUPPRESSED_FOREIGN_STILL_REJECTS);
}

#[test]
fn k11_denied_grab_window_copy_is_delivered() {
    check_row(&K11_GRAB_WINDOW_DENIAL_DELIVERS);
    let denied = run(
        &K11_GRAB_WINDOW_DENIAL_DELIVERS,
        Some(K11_GRAB_WINDOW_DENIAL_DELIVERS.deny),
    );
    assert!(
        matches!(denied.grab, GrabState { active: true, .. }),
        "the denied grab-window copy leaves the keyboard grab active"
    );
}

#[test]
fn k12_denied_activating_press_still_activates_and_freezes() {
    check_row(&K12_ACTIVATING_DENIAL_ACTIVATES);
    let denied = run(
        &K12_ACTIVATING_DENIAL_ACTIVATES,
        Some(K12_ACTIVATING_DENIAL_ACTIVATES.deny),
    );
    assert_eq!(
        denied.grab,
        GrabState {
            active: true,
            freeze: Some((Xi1SyncState::FrozenWithEvent, Some((true, KEYCODE)))),
        },
        "the denied activating press activates the grab and freezes with the press stored"
    );
}

#[test]
fn k13_synthetic_xi2_release_to_a_grab_owner_is_suppressed() {
    check_row(&K13_SYNTHETIC_XI2_RELEASE_SUPPRESSED);
}

#[test]
fn k13_synthetic_detectable_core_release_to_a_grab_owner_is_suppressed() {
    check_row(&K13_DETECTABLE_CORE_RELEASE_SUPPRESSED);
}

#[test]
fn k9b_every_foreign_selector_is_checked() {
    check_row(&K9B_EVERY_FOREIGN_SELECTOR_IS_CHECKED);
}

#[test]
fn k13_suppressed_owner_qualifies_on_the_natural_walk() {
    check_row(&K13_SUPPRESSED_OWNER_QUALIFIES_ON_THE_NATURAL_WALK);
}

// ---- raw key copies (task 4) ---------------------------------------------

/// A and B select RawKeyPress on the root for the master keyboard. SEND_CLIENT
/// (the slave-form selector) selects it for the slave keyboard.
fn setup_k13_raw(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
    select_xi2(f, B, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
    select_xi2(
        f,
        SEND_CLIENT,
        ROOT,
        DEVICEID_XTEST_KEYBOARD,
        XI_RAW_KEY_PRESS,
    );
}

/// The slave-form copy goes first (slave pass), then the master copies of A
/// and B. Denying A's master root copy drops only A's copy.
const K13_RAW_ROOT_COPY_DENIAL: Row = Row {
    name: "k13_denied_raw_root_copy_drops_only_that_copy",
    setup: setup_k13_raw,
    drive: Drive::Raw {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, CallKind::Raw, ROOT)],
    allow: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (B, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_KEYBOARD), ROOT),
        ],
        calls: &[
            (SEND_CLIENT, CallKind::Raw, ROOT),
            (A, CallKind::Raw, ROOT),
            (B, CallKind::Raw, ROOT),
        ],
    },
    denied: Expect {
        frames: &[
            (B, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_KEYBOARD), ROOT),
        ],
        calls: &[
            (SEND_CLIENT, CallKind::Raw, ROOT),
            (A, CallKind::Raw, ROOT),
            (B, CallKind::Raw, ROOT),
        ],
    },
    moved: &[],
};

#[test]
fn k13_denied_raw_root_copy_drops_only_that_copy() {
    check_row(&K13_RAW_ROOT_COPY_DENIAL);
}

/// A holds the master keyboard's XI2 grab on CHILD with owner_events, the grab
/// mask selects RawKeyPress, and focus is PointerRoot. A selects RawKeyPress on
/// the root for the master keyboard, so the natural walk reaches it.
fn setup_k14(f: &mut NotifyFixture) {
    setup_k14_with_mask(f, XI_KEY_PRESS | XI_RAW_KEY_PRESS);
}

fn setup_k14_with_mask(f: &mut NotifyFixture, mask: u32) {
    tree(f);
    set_focus_pointer_root(f);
    grab_keyboard_device(f, A, DEVICEID_MASTER_KEYBOARD, CHILD, true, mask);
    select_xi2(f, A, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
}

fn setup_k14_without_raw_bit(f: &mut NotifyFixture) {
    setup_k14_with_mask(f, XI_KEY_PRESS);
}

/// Denying A's root copy: the natural copy falls back to the grab window (a
/// fresh check with CHILD as subject), and the root fanout is denied too.
const K14_RAW_OWNER_FALLS_BACK_TO_GRAB_WINDOW: Row = Row {
    name: "k14_denied_raw_owner_root_copy_falls_back_to_the_grab_window",
    setup: setup_k14,
    drive: Drive::Raw {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, CallKind::Raw, ROOT)],
    allow: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        ],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT)],
        calls: &[
            (A, CallKind::Raw, ROOT),
            (A, CallKind::Raw, CHILD),
            (A, CallKind::Raw, ROOT),
        ],
    },
    moved: &[],
};

#[test]
fn k14_denied_raw_owner_root_copy_falls_back_to_the_grab_window() {
    check_row(&K14_RAW_OWNER_FALLS_BACK_TO_GRAB_WINDOW);
}

/// Same as k14 without RawKeyPress in the grab mask: nothing falls back, so
/// the owner gets no copy when its root copy is denied.
const K14_NO_RAW_BIT_NO_FALLBACK: Row = Row {
    name: "k14b_denied_raw_owner_without_raw_grab_bit_gets_nothing",
    setup: setup_k14_without_raw_bit,
    drive: Drive::Raw {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, CallKind::Raw, ROOT)],
    allow: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        ],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    moved: &[],
};

#[test]
fn k14b_denied_raw_owner_without_raw_grab_bit_gets_nothing() {
    check_row(&K14_NO_RAW_BIT_NO_FALLBACK);
}

/// An allowed natural copy is the only copy from the grab leg: the grab window
/// is never asked.
const K15_ALLOWED_NATURAL_SKIPS_GRAB_WINDOW: Row = Row {
    name: "k15_allowed_natural_raw_leg_skips_the_grab_window_check",
    setup: setup_k14,
    drive: Drive::Raw {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        ],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    denied: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        ],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    moved: &[],
};

#[test]
fn k15_allowed_natural_raw_leg_skips_the_grab_window_check() {
    check_row(&K15_ALLOWED_NATURAL_SKIPS_GRAB_WINDOW);
}
