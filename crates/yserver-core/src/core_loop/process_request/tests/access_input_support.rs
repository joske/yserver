//! Shared scenario harness for the key and pointer Receive tests (PR 4c
//! part 2): request helpers, the run/decode/check machinery and the
//! `Row` shape. Scenario rows and tests live in the test modules that
//! import this file.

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
        pointer_fanout::{emit_scroll_stop_to_state, pointer_event_fanout_to_state},
        process_request::RequestOutcome,
    },
    host_x11::{HostKeyEvent, HostPointerEvent, HostXidMap, PointerEventKind},
    nested::XI2_MAJOR_OPCODE,
    resources::ROOT_WINDOW,
    server::{QueuedInputEvent, ServerState, Xi1SyncState},
    xinput::{DEVICEID_MASTER_KEYBOARD, DEVICEID_MASTER_POINTER, DEVICEID_XTEST_KEYBOARD},
};
use std::{collections::BTreeMap, sync::atomic::Ordering};
use yserver_protocol::x11::{ClientByteOrder, ClientId, RequestHeader, SequenceNumber};

pub(super) const SEND_CLIENT: u32 = 1;
/// The client that selects on the child window (A in the brief).
pub(super) const A: u32 = 2;
/// The client that selects on the focus window (B in the brief).
pub(super) const B: u32 = 3;
pub(super) const FOCUS: u32 = 0x0061_0001;
pub(super) const CHILD: u32 = 0x0061_0002;
pub(super) const POINTER: (i16, i16) = (120, 120);
pub(super) const KEYCODE: u8 = 38;
pub(super) const TIME: u32 = 0x5678;
pub(super) const XI_MAJOR: u8 = 137;
pub(super) const XI_SELECT_EVENTS: u8 = 46;
pub(super) const CORE_CHANGE_WINDOW_ATTRIBUTES: u8 = 2;
pub(super) const CORE_CREATE_WINDOW: u8 = 1;
pub(super) const CORE_MAP_WINDOW: u8 = 8;
pub(super) const CORE_SET_INPUT_FOCUS: u8 = 42;
pub(super) const CW_EVENT_MASK: u32 = 0x800;
pub(super) const KEY_PRESS: u32 = 1;
pub(super) const KEY_RELEASE: u32 = 2;
/// XI2 mask word for KeyPress (bit 2) and KeyRelease (bit 3).
pub(super) const XI_KEY_PRESS: u32 = 1 << 2;
pub(super) const XI_KEY_RELEASE: u32 = 1 << 3;
pub(super) const XI_KEY_PRESS_AND_RELEASE: u32 = XI_KEY_PRESS | XI_KEY_RELEASE;
/// XI2 mask word for RawKeyPress (bit 13) and RawKeyRelease (bit 14).
pub(super) const XI_RAW_KEY_PRESS: u32 = 1 << 13;
/// The grab window of the grab rows: the root is on no walk to FOCUS.
pub(super) const ROOT: u32 = ROOT_WINDOW.0;

/// One frame the server writes: (client, what it is, event window).
type Frame = (u32, Kind, u32);
/// One Receive call the server makes: (client, description, subject window).
type Call = (u32, CallKind, u32);

/// What a key frame is. `Xi2` carries the form's device id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Core,
    Xi2(u16),
    /// An XI1 `DeviceButtonPress`: its device. The frame carries the button in
    /// its detail byte and the event window at byte 12, as a core frame does.
    Xi1(u16),
    /// An XI1 `DeviceKeyPress` or `DeviceKeyRelease`: its device.
    Xi1Key(u16),
    /// An XI1 `DeviceMotionNotify` (the leading frame of a motion batch): its
    /// device.
    Xi1Motion(u16),
    /// The `DeviceValuator` continuation of a motion batch: its device. It has
    /// no event window; it decodes with window 0.
    Xi1Valuator(u16),
    /// A raw key copy: its device, always on the root. A raw frame has no
    /// event window, so the grab-leg copy and the root-fanout copy decode the
    /// same; only the Receive trace tells them apart.
    Raw(u16),
}

/// What a Receive check names. An XI2 check names the description, not the
/// form, so it carries no device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CallKind {
    /// One core description; its number is the row's event type.
    Core,
    /// One XI2 description; its number is the row's event type.
    Xi2,
    /// One raw key description; its number is the row's event type.
    Raw,
    /// An ordered list of descriptions, each with its own numbering. A batch
    /// is denied or traced as one call.
    Batch(&'static [Named]),
}

/// One event description in its own numbering: core type, XI2 or raw event
/// type, or the XI1 offset from the XI base (XI1 numbering is not XI2's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Named {
    Core(u16),
    Xi2(u16),
    Raw(u16),
    Xi1(u16),
}

/// A Receive call as traced: (client, ordered descriptions, subject window).
pub(super) type Seen = (u32, Vec<Named>, u32);

/// The traced form of an expected call. The shorthand kinds name one
/// description with the row's event type.
fn expected_call(call: &Call, ev: u16) -> Seen {
    let (client, kind, window) = *call;
    let names = match kind {
        CallKind::Core => vec![Named::Core(ev)],
        CallKind::Xi2 => vec![Named::Xi2(ev)],
        CallKind::Raw => vec![Named::Raw(ev)],
        CallKind::Batch(list) => list.to_vec(),
    };
    (client, names, window)
}

/// The number a named description carries, for the shorthand check.
fn number(named: Named) -> u16 {
    match named {
        Named::Core(n) | Named::Xi2(n) | Named::Raw(n) | Named::Xi1(n) => n,
    }
}

#[derive(Clone, Copy)]
pub(super) enum Drive {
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
    /// `pointer_event_fanout_to_state` with `handle_grabs` and `!is_replay`.
    /// `button` is the detail of a button event and is ignored for motion.
    Pointer {
        origin: InputOrigin,
        kind: PointerEventKind,
        button: u8,
        /// Root position of the event; the pointer sits at `POINTER` before it.
        to: (i16, i16),
        /// Relative motion the device reports (zero for a button event).
        delta: (i32, i32),
    },
    /// `emit_scroll_stop_to_state`: the two-Motion smooth-scroll stop, probed
    /// from root position `at`.
    ScrollStop { origin: InputOrigin, at: (i16, i16) },
}

impl Drive {
    /// The event type the drive produces, in the numbering core and XI2 share:
    /// 2/3 key press/release, 4/5/6 button press/release and motion, 13/14 raw key.
    pub(super) fn ev(self) -> u16 {
        match self {
            Drive::Entry { pressed, .. } | Drive::After { pressed, .. } => {
                if pressed {
                    2
                } else {
                    3
                }
            }
            Drive::Raw { pressed, .. } => {
                if pressed {
                    13
                } else {
                    14
                }
            }
            Drive::ScrollStop { .. } => 6,
            Drive::Pointer { kind, .. } => match kind {
                PointerEventKind::ButtonPress => 4,
                PointerEventKind::ButtonRelease => 5,
                PointerEventKind::MotionNotify => 6,
                other => panic!("pointer drive of {other:?} is not a natural walk"),
            },
        }
    }

    /// The detail byte every frame of this drive carries: the keycode for key
    /// events, the button for button events, zero for motion.
    pub(super) fn detail(self) -> u32 {
        match self {
            Drive::Entry { .. } | Drive::After { .. } | Drive::Raw { .. } => u32::from(KEYCODE),
            Drive::Pointer { kind, button, .. } => match kind {
                PointerEventKind::ButtonPress | PointerEventKind::ButtonRelease => {
                    u32::from(button)
                }
                _ => 0,
            },
            Drive::ScrollStop { .. } => 0,
        }
    }

    /// A wheel press (buttons 4..=7): besides its own press events it writes a
    /// smooth-scroll Motion, so the calls and frames of a row may name Motion.
    pub(super) fn is_wheel_press(self) -> bool {
        matches!(
            self,
            Drive::Pointer {
                kind: PointerEventKind::ButtonPress,
                button: 4..=7,
                ..
            }
        )
    }
}

pub(super) struct Expect {
    pub(super) frames: &'static [Frame],
    pub(super) calls: &'static [Call],
}

/// A frame the denial moves to another window: the literal bytes the row pins.
/// Core KeyPress/KeyRelease only; the event is the key's, so only its window,
/// child and coordinates vary.
#[derive(Clone, Copy)]
pub(super) struct Moved {
    pub(super) client: u32,
    pub(super) window: u32,
    pub(super) child: u32,
    pub(super) event: (i16, i16),
}

pub(super) struct Row {
    pub(super) name: &'static str,
    pub(super) setup: fn(&mut NotifyFixture),
    pub(super) drive: Drive,
    /// (client, check, window) Receive calls to deny.
    pub(super) deny: &'static [Call],
    /// Frames only the denied run writes, pinned in full.
    /// The denied run's grab facts when they differ from allow-all; `None` means
    /// the same as allow-all.
    pub(super) denied_grab: Option<&'static [Grab]>,
    pub(super) moved: &'static [Moved],
    pub(super) allow: Expect,
    pub(super) denied: Expect,
}

// ---- request helpers -----------------------------------------------------

/// Sends one request from `client` with the next sequence number of that
/// client, checks it was handled with no writer failure, and returns the bytes
/// the requester was sent (a reply, or nothing).
pub(super) fn send_with_reply(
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
pub(super) fn send(f: &mut NotifyFixture, client: u32, opcode: u8, data: u8, body: &[u8]) {
    assert!(
        send_with_reply(f, client, opcode, data, body).is_empty(),
        "requester got bytes"
    );
}

/// Two windows: FOCUS (100,100) 200x200 and CHILD inside it at (10,10), both
/// mapped. Focus is FOCUS, the pointer is inside CHILD.
pub(super) fn tree(f: &mut NotifyFixture) {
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
pub(super) fn select_core(f: &mut NotifyFixture, client: u32, window: u32, mask: u32) {
    let body = [
        window.to_le_bytes(),
        CW_EVENT_MASK.to_le_bytes(),
        mask.to_le_bytes(),
    ]
    .concat();
    send(f, client, CORE_CHANGE_WINDOW_ATTRIBUTES, 0, &body);
}

/// XI1 `SelectExtensionEvent` of `classes` (each `device << 8 | event code or
/// class`) on `window` for `client`.
pub(super) fn select_xi1(f: &mut NotifyFixture, client: u32, window: u32, classes: &[u32]) {
    let body = super::xi1_select_extension_event_body(window, classes);
    send(f, client, XI_MAJOR, 6, &body);
}

/// XI2 key selection of one device on `window` for `client`.
pub(super) fn select_xi2(f: &mut NotifyFixture, client: u32, window: u32, device: u16, mask: u32) {
    let body = xi_select_body(window, &[(device, &[mask])]);
    send(f, client, XI_MAJOR, XI_SELECT_EVENTS, &body);
}

/// Detectable autorepeat for `client`: XkbPerClientFlags with
/// `XkbPCF_DetectableAutoRepeatMask`, after XkbUseExtension. Both go through the
/// XKB request dispatcher (`handle_xkb_request`), as the XKB tests drive them.
pub(super) fn set_detectable_repeat(f: &mut NotifyFixture, client: u32) {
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
pub(super) fn xkb_request(f: &mut NotifyFixture, client: u32, opcode: u8, minor: u8, body: &[u8]) {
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
pub(super) fn grab_slave_keyboard(f: &mut NotifyFixture, owner: u32, grab_window: u32) {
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
pub(super) fn grab_keyboard_device(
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
pub(super) fn set_focus_pointer_root(f: &mut NotifyFixture) {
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
pub(super) fn grab_keyboard(f: &mut NotifyFixture, owner: u32, window: u32, owner_events: bool) {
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
pub(super) fn grab_key(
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

pub(super) fn key_event(origin: InputOrigin, pressed: bool) -> HostKeyEvent {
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

pub(super) fn drive(f: &mut NotifyFixture, drive: Drive) {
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
        Drive::Pointer {
            origin,
            kind,
            button,
            to,
            delta,
        } => pointer_event_fanout_to_state(
            &mut f.state,
            &mut f.backend,
            &HostXidMap::new(),
            HostPointerEvent {
                origin,
                kind,
                host_xid: 0,
                detail: button,
                time: TIME,
                root_x: to.0,
                root_y: to.1,
                event_x: to.0,
                event_y: to.1,
                state: 0,
                crossing_mode: 0,
                child: 0,
                raw_dx: delta.0,
                raw_dy: delta.1,
                device_axes: None,
                tree_change: false,
            },
            true,
            false,
        ),
        Drive::ScrollStop { origin, at } => {
            emit_scroll_stop_to_state(
                &mut f.state,
                &HostXidMap::new(),
                origin,
                0,
                at.0,
                at.1,
                0,
                TIME,
            );
            Vec::new()
        }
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

/// The traced name of one description: core 2..=6, XI2 2..=6, raw 13/14, and
/// XI1 device events by offset. `None` for anything else.
fn name_of(description: &EventDescription) -> Option<Named> {
    match description.extension {
        None if (2..=6).contains(&description.type_code) => {
            Some(Named::Core(u16::from(description.type_code)))
        }
        Some(extension)
            if description.type_code == 35 && extension.major_opcode == XI2_MAJOR_OPCODE =>
        {
            match extension.event_type {
                2..=6 => Some(Named::Xi2(extension.event_type)),
                13..=17 => Some(Named::Raw(extension.event_type)),
                _ => None,
            }
        }
        Some(extension) if extension.major_opcode == XI2_MAJOR_OPCODE => {
            Some(Named::Xi1(extension.event_type))
        }
        _ => None,
    }
}

/// The ordered names of a batch, or `None` when any description is unnamed.
fn names_of(events: &[EventDescription]) -> Option<Vec<Named>> {
    events.iter().map(name_of).collect()
}

/// Denies the listed (client, batch, window) Receive checks: a call is denied
/// when some entry names its whole ordered list and subject. `ev` is the event
/// type the row drives, used by the shorthand entries.
pub(super) fn decide(denied: &[Call], ev: u16, call: &RecordedExtensionCheck) -> Decision {
    if call.hook != ExtensionHook::Receive {
        return Decision::Allow;
    }
    let (Some(EventSubject::Window(window)), Some(events)) = (call.receive, call.events.as_deref())
    else {
        return Decision::Allow;
    };
    let Some(names) = names_of(events) else {
        return Decision::Allow;
    };
    let hit = denied.iter().any(|entry| {
        let (client, expected, subject) = expected_call(entry, ev);
        client == call.client.0 && subject == window.0 && expected == names
    });
    if hit { DENY } else { Decision::Allow }
}

/// Decodes a frame the walks write: a core key, button or motion event (event
/// window at byte 12), an XI2 key, button or motion GenericEvent (device at
/// byte 10, event window at byte 24) or a raw key GenericEvent (device at byte
/// 10, always the root). `None` for any other frame.
pub(super) fn decode(frame: &[u8], order: ClientByteOrder) -> Option<(Kind, u32)> {
    match frame[0] & 0x7f {
        2..=6 => Some((Kind::Core, dec32(&frame[12..16], order))),
        code if code
            == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET =>
        {
            Some((
                Kind::Xi1(u16::from(frame[31] & 0x7f)),
                dec32(&frame[12..16], order),
            ))
        }
        code if code
            == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET
            || code
                == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET =>
        {
            Some((
                Kind::Xi1Key(u16::from(frame[31] & 0x7f)),
                dec32(&frame[12..16], order),
            ))
        }
        code if code
            == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_MOTION_NOTIFY_OFFSET =>
        {
            Some((
                Kind::Xi1Motion(u16::from(frame[31] & 0x7f)),
                dec32(&frame[12..16], order),
            ))
        }
        code if code
            == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_VALUATOR_OFFSET =>
        {
            Some((Kind::Xi1Valuator(u16::from(frame[1])), 0))
        }
        35 if frame[1] == XI2_MAJOR_OPCODE => match dec16(&frame[8..10], order) {
            2..=6 => Some((
                Kind::Xi2(dec16(&frame[10..12], order)),
                dec32(&frame[24..28], order),
            )),
            13..=17 => Some((Kind::Raw(dec16(&frame[10..12], order)), ROOT)),
            _ => None,
        },
        _ => None,
    }
}

pub(super) struct ClientBytes {
    pub(super) client: u32,
    pub(super) order: ClientByteOrder,
    pub(super) sequence: u16,
    pub(super) bytes: Vec<u8>,
}

/// One fact of the grab state after a run. A row states the facts its denied
/// run must have; the no-policy and allow-all runs must have the same list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Grab {
    /// The active keyboard grab: owner and grab window.
    Keyboard { owner: u32, window: u32 },
    /// The active master pointer grab.
    Pointer(PointerGrab),
    /// A slave pointer's XI2 grab, keyed by the slave's device id.
    SlavePointer { device: u16, grab: PointerGrab },
    /// An XI1 device grab (implicit or explicit), keyed by device id.
    Xi1 {
        device: u16,
        owner: u32,
        window: u32,
    },
    /// The master keyboard's XI1 freeze and whether it holds a stored press.
    KeyboardFreeze {
        state: Xi1SyncState,
        stored: Option<(bool, u8)>,
    },
    /// The master pointer's XI1 freeze and whether it holds a stored event.
    PointerFreeze { state: Xi1SyncState, stored: bool },
}

/// The active pointer grab: its owner, grab window, the implicit and passive
/// flags, and whether it was established through XI2 (`via_xi2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PointerGrab {
    pub(super) owner: u32,
    pub(super) window: u32,
    pub(super) implicit: bool,
    pub(super) passive: bool,
    pub(super) via_xi2: bool,
}

pub(super) struct Run {
    pub(super) clients: Vec<ClientBytes>,
    pub(super) calls: Vec<Seen>,
    pub(super) state: String,
    pub(super) grab: Vec<Grab>,
}

pub(super) fn run(row: &Row, policy: Option<&'static [Call]>) -> Run {
    let mut f = NotifyFixture::new();
    (row.setup)(&mut f);
    f.state.clients.get_mut(&A).expect("client A").byte_order = ClientByteOrder::BigEndian;
    for client in [SEND_CLIENT, A, B] {
        f.drain(ClientId(client));
    }
    let calls = policy.map(|denied| {
        let ev = row.drive.ev();
        f.install_policy(move |_, call| decide(denied, ev, call))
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
                    let names = names_of(call.events.as_deref()?)?;
                    if let [single] = names.as_slice()
                        && !matches!(single, Named::Xi1(_) | Named::Raw(15..=17))
                        && !row.drive.is_wheel_press()
                    {
                        assert_eq!(
                            number(*single),
                            row.drive.ev(),
                            "{}: Receive names another event",
                            row.name
                        );
                    }
                    Some((call.client.0, names, subject))
                })
                .collect()
        })
        .unwrap_or_default();
    let state = format!("{:?}", (f.state.core_focus.raw, f.state.keys_down));
    let grab = grab_facts(&f.state);
    Run {
        clients,
        calls,
        state,
        grab,
    }
}

/// The grab facts of a server state, in a fixed order: keyboard grab, master
/// pointer grab, slave pointer grabs by device, XI1 grabs by device, then the
/// master keyboard and pointer freezes.
pub(super) fn grab_facts(state: &ServerState) -> Vec<Grab> {
    let pointer = |grab: &crate::server::ActivePointerGrab| PointerGrab {
        owner: grab.owner.0,
        window: grab.grab_window.0,
        implicit: grab.implicit,
        passive: grab.passive,
        via_xi2: grab.via_xi2,
    };
    let mut facts = Vec::new();
    if let Some(grab) = state.active_keyboard_grab.as_ref() {
        facts.push(Grab::Keyboard {
            owner: grab.owner.0,
            window: grab.grab_window.0,
        });
    }
    if let Some(grab) = state.active_pointer_grab.as_ref() {
        facts.push(Grab::Pointer(pointer(grab)));
    }
    let mut slaves: Vec<_> = state.xi2_pointer_grabs.iter().collect();
    slaves.sort_by_key(|(device, _)| **device);
    for (device, grab) in slaves {
        facts.push(Grab::SlavePointer {
            device: *device,
            grab: pointer(grab),
        });
    }
    let mut xi1: Vec<_> = state.xi1_active_grabs.iter().collect();
    xi1.sort_by_key(|(device, _)| **device);
    for (device, grab) in xi1 {
        facts.push(Grab::Xi1 {
            device: *device,
            owner: grab.owner.0,
            window: grab.grab_window.0,
        });
    }
    if let Some(freeze) = state.xi1_frozen.get(&DEVICEID_MASTER_KEYBOARD) {
        let stored = match &freeze.stored {
            Some(QueuedInputEvent::HostKeyTransition(event, _, _)) => {
                Some((event.pressed, event.keycode))
            }
            _ => None,
        };
        facts.push(Grab::KeyboardFreeze {
            state: freeze.state,
            stored,
        });
    }
    if let Some(freeze) = state.xi1_frozen.get(&DEVICEID_MASTER_POINTER) {
        facts.push(Grab::PointerFreeze {
            state: freeze.state,
            stored: freeze.stored.is_some(),
        });
    }
    facts
}

pub(super) fn grouped<T: Clone>(
    items: impl IntoIterator<Item = (u32, T)>,
) -> BTreeMap<u32, Vec<T>> {
    let mut out: BTreeMap<u32, Vec<T>> = BTreeMap::new();
    for (client, item) in items {
        out.entry(client).or_default().push(item);
    }
    out
}

/// The key frames a run wrote, with the client byte order and sequence checked.
pub(super) fn delivered(name: &str, run: &Run, detail: u32, wheel_press: bool) -> Vec<Frame> {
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
                    Kind::Core | Kind::Xi1(_) | Kind::Xi1Key(_) | Kind::Xi1Motion(_) => {
                        u32::from(frame[1])
                    }
                    // The valuator continuation has no detail byte (byte 1 is
                    // the device).
                    Kind::Xi1Valuator(_) => detail,
                    Kind::Xi2(_) | Kind::Raw(_) => dec32(&frame[16..20], client.order),
                };
                // The smooth-scroll Motion of a wheel press carries no button.
                let is_scroll_motion = wheel_press
                    && matches!(kind, Kind::Xi2(_))
                    && dec16(&frame[8..10], client.order) == 6;
                let expected = if is_scroll_motion { 0 } else { detail };
                assert_eq!(keycode, expected, "{name}: frame detail");
                frames.push((client.client, kind, window));
            }
        }
    }
    frames
}

pub(super) fn check_run(row: &Row, run: &Run, expect: &Expect, mode: &str) {
    let name = row.name;
    assert_eq!(
        grouped(
            run.calls
                .iter()
                .map(|(c, names, w)| (*c, (names.clone(), *w)))
        ),
        grouped(expect.calls.iter().map(|call| {
            let (c, names, w) = expected_call(call, row.drive.ev());
            (c, (names, w))
        })),
        "{name} [{mode}]: Receive calls per client"
    );
    assert_eq!(
        grouped(
            delivered(name, run, row.drive.detail(), row.drive.is_wheel_press())
                .into_iter()
                .map(|(c, k, w)| (c, (k, w)))
        ),
        grouped(expect.frames.iter().map(|&(c, k, w)| (c, (k, w)))),
        "{name} [{mode}]: frames per client"
    );
}

/// The full 32 bytes of a core key frame the denial moved, with the row's
/// press flag, the frame's sequence and the recipient's byte order.
pub(super) fn literal_moved(
    ev: u16,
    detail: u32,
    order: ClientByteOrder,
    sequence: u16,
    moved: &Moved,
) -> Vec<u8> {
    let mut bytes = vec![ev as u8, detail as u8];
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
pub(super) fn check_row(row: &Row) {
    let name = row.name;
    let plain = run(row, None);
    let allow = run(row, Some(&[]));
    assert_eq!(
        allow.clients.iter().map(|c| &c.bytes).collect::<Vec<_>>(),
        plain.clients.iter().map(|c| &c.bytes).collect::<Vec<_>>(),
        "{name}: allow-all changed the bytes"
    );
    assert_eq!(allow.state, plain.state, "{name}: allow-all changed state");
    assert_eq!(
        allow.grab, plain.grab,
        "{name}: allow-all changed the grab and freeze state"
    );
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
    let expected_grab: Vec<Grab> = match row.denied_grab {
        Some(facts) => facts.to_vec(),
        None => allow.grab.clone(),
    };
    assert_eq!(
        denied.grab, expected_grab,
        "{name}: denied grab and freeze state"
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
        // A frame is paired with the allow-all frame of the same kind and window
        // at the same position among those (a stop writes two such frames).
        let mut seen_before: Vec<(Kind, u32)> = Vec::new();
        for frame in split_frames(&got.bytes, got.order) {
            let Some((kind, window)) = decode(frame, got.order) else {
                continue;
            };
            let nth = seen_before
                .iter()
                .filter(|(k, w)| *k == kind && *w == window)
                .count();
            seen_before.push((kind, window));
            if let Some((_, _, same)) = allowed_frames
                .iter()
                .filter(|(k, w, _)| *k == kind && *w == window)
                .nth(nth)
            {
                assert_eq!(
                    frame, *same,
                    "{name}: client {} {kind:?} @{window:#x} bytes under denial",
                    got.client
                );
                continue;
            }
            // A core frame is pinned in full; an XI2 or raw frame is matched
            // by client and window only (its literal is not encoded here).
            // The valuator continuation rides on its motion frame, which is the
            // one the row pins.
            if let Kind::Xi1Valuator(device) = kind {
                assert_eq!(u16::from(frame[1]), device, "{name}: valuator device");
                continue;
            }
            let moved = row
                .moved
                .iter()
                .find(|m| m.client == got.client && m.window == window)
                .unwrap_or_else(|| {
                    panic!(
                        "{name}: client {} {kind:?} @{window:#x} is moved by the denial and has no literal",
                        got.client
                    )
                });
            if let Kind::Xi2(_) = kind {
                // The XI2 device event: child (byte 28), event_x and event_y
                // as FP16.16 at bytes 40 and 44 (the event window is byte 24).
                let child = dec32(&frame[28..32], got.order);
                let event_x = dec32(&frame[40..44], got.order) as i32 >> 16;
                let event_y = dec32(&frame[44..48], got.order) as i32 >> 16;
                assert_eq!(
                    (child, event_x, event_y),
                    (
                        moved.child,
                        i32::from(moved.event.0),
                        i32::from(moved.event.1)
                    ),
                    "{name}: client {} moved XI2 frame @{window:#x}",
                    got.client
                );
            }
            if let Kind::Xi1(device) = kind {
                // A DeviceButtonPress has the core ButtonPress layout, except the
                // event code and the device id in the last byte.
                let mut expected = literal_moved(
                    row.drive.ev(),
                    row.drive.detail(),
                    got.order,
                    got.sequence,
                    moved,
                );
                expected[0] =
                    crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET;
                expected[31] = device as u8;
                assert_eq!(
                    frame,
                    expected.as_slice(),
                    "{name}: client {} moved XI1 frame @{window:#x}",
                    got.client
                );
            }
            if let Kind::Xi1Key(device) | Kind::Xi1Motion(device) = kind {
                // The core key or motion layout, with the XI1 event code and
                // the device id (motion also carries MORE_EVENTS) at byte 31.
                let (offset, last) = match kind {
                    Kind::Xi1Motion(_) => (
                        crate::xinput::XI_DEVICE_MOTION_NOTIFY_OFFSET,
                        device as u8 | crate::xinput::XI1_MORE_EVENTS,
                    ),
                    _ if row.drive.ev() == 3 => {
                        (crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET, device as u8)
                    }
                    _ => (crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET, device as u8),
                };
                let mut expected = literal_moved(
                    row.drive.ev(),
                    row.drive.detail(),
                    got.order,
                    got.sequence,
                    moved,
                );
                expected[0] = crate::server::XI_FIRST_EVENT + offset;
                expected[31] = last;
                if let Drive::Pointer { to, .. } = row.drive {
                    // The root position of the event (bytes 20..24).
                    expected[20..22].copy_from_slice(&enc16(got.order, to.0 as u16));
                    expected[22..24].copy_from_slice(&enc16(got.order, to.1 as u16));
                }
                assert_eq!(
                    frame,
                    expected.as_slice(),
                    "{name}: client {} moved XI1 frame @{window:#x}",
                    got.client
                );
            }
            if kind == Kind::Core {
                assert_eq!(
                    frame,
                    literal_moved(
                        row.drive.ev(),
                        row.drive.detail(),
                        got.order,
                        got.sequence,
                        moved
                    )
                    .as_slice(),
                    "{name}: client {} moved frame @{window:#x}",
                    got.client
                );
            }
            moved_seen += 1;
        }
    }
    assert_eq!(moved_seen, row.moved.len(), "{name}: moved frames written");
}

#[cfg(test)]
mod batch_naming {
    use super::*;

    /// Mutation: a batch is traced by its first description, or the shorthand
    /// names a description with another event type than the row drives. The
    /// list order and each description's own numbering are what decide and the
    /// trace compare.
    #[test]
    fn a_batch_call_is_traced_as_its_ordered_list() {
        const SMOOTH_STOP: &[Named] = &[Named::Xi2(6), Named::Xi2(6)];
        let batch: Call = (A, CallKind::Batch(SMOOTH_STOP), CHILD);
        assert_eq!(
            expected_call(&batch, 4),
            (A, vec![Named::Xi2(6), Named::Xi2(6)], CHILD)
        );
        let shorthand: Call = (A, CallKind::Xi2, CHILD);
        assert_eq!(
            expected_call(&shorthand, 6),
            (A, vec![Named::Xi2(6)], CHILD)
        );
        let xi1: Call = (B, CallKind::Batch(&[Named::Xi1(6)]), FOCUS);
        assert_eq!(expected_call(&xi1, 4), (B, vec![Named::Xi1(6)], FOCUS));
    }
}
