//! Shared scenario harness for the key and pointer Receive tests (PR 4c
//! part 2): request helpers, the run/decode machinery and the `InputRow`
//! runner. A test module holds its scenario setups, one `ROWS` table and one
//! `#[test]` that calls `check_rows`.

use super::{
    access_notify_support::{DENY, NotifyFixture, dec16, dec32, split_frames},
    extensions::{ExtensionHook, RecordedExtensionCheck},
    xi2::xi_select_body,
};
use crate::{
    access::{Decision, EventDescription, EventSubject, RequestOpcodes},
    core_loop::{
        DeviceInfo, InputOrigin, client_io,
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
    xinput::{
        DEVICEID_MASTER_POINTER, DEVICEID_XTEST_KEYBOARD, DEVICEID_XTEST_POINTER,
        InputCapabilities, InputSourceId,
    },
};
use std::{cell::RefCell, collections::BTreeMap, sync::atomic::Ordering};
use yserver_protocol::x11::{ClientByteOrder, ClientId, RequestHeader, ResourceId, SequenceNumber};

pub(super) const SEND_CLIENT: u32 = 1;
/// The client that selects on the child window (A).
pub(super) const A: u32 = 2;
/// The client that selects on the focus window (B).
pub(super) const B: u32 = 3;
pub(super) const FOCUS: u32 = 0x0061_0001;
pub(super) const CHILD: u32 = 0x0061_0002;
pub(super) const POINTER: (i16, i16) = (120, 120);
pub(super) const KEYCODE: u8 = 38;
const TIME: u32 = 0x5678;
pub(super) const XI_MAJOR: u8 = 137;
pub(super) const XI_SELECT_EVENTS: u8 = 46;
const CORE_CHANGE_WINDOW_ATTRIBUTES: u8 = 2;
const CORE_GRAB_BUTTON: u8 = 28;
const CORE_ALLOW_EVENTS: u8 = 35;
const CORE_CREATE_WINDOW: u8 = 1;
const CORE_MAP_WINDOW: u8 = 8;
const CORE_SET_INPUT_FOCUS: u8 = 42;
const CW_EVENT_MASK: u32 = 0x800;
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
pub(super) const PHYSICAL_SOURCE: u64 = 0xA75_400;
pub(super) const PHYSICAL_DEVICE: u16 = 6;
pub(super) const PHYSICAL_POINTER: InputOrigin =
    InputOrigin::Physical(InputSourceId(PHYSICAL_SOURCE));

pub(super) fn register_physical_pointer(f: &mut NotifyFixture) {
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
    let ids = f.state.xi_register_source(&info);
    assert_eq!(ids.first(), Some(&PHYSICAL_DEVICE), "physical pointer id");
}

pub(super) fn xi1_pointer_class_for(device: u16, offset: u8) -> u32 {
    (u32::from(device) << 8) | u32::from(crate::server::XI_FIRST_EVENT + offset)
}

thread_local! {
    /// Requests sent by the test helper since the runner's previous step.
    static SENT_REQUESTS: RefCell<Vec<(u32, u8, u8)>> = const { RefCell::new(Vec::new()) };
}

fn take_sent_requests() -> Vec<(u32, u8, u8)> {
    SENT_REQUESTS.with(|requests| std::mem::take(&mut *requests.borrow_mut()))
}

/// One frame the server writes: (client, what it is, event window).
type Frame = (u32, Kind, u32);
/// One Receive call the server makes: (client, description, subject window).
type Call = (u32, CallKind, u32);

/// What a key frame is. `Xi2` carries the form's device id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Core,
    Xi2(u16),
    /// An XI1 `DeviceButtonPress` or `DeviceButtonRelease`: its device. The
    /// frame carries the button in its detail byte and the event window at byte
    /// 12, as a core frame does; a press and a release differ only in the event
    /// code, so only their order tells them apart.
    Xi1(u16),
    /// An XI1 `DeviceKeyPress` or `DeviceKeyRelease`: its device.
    Xi1Key(u16),
    /// An XI1 `DeviceMotionNotify` (the leading frame of a motion batch): its
    /// device.
    Xi1Motion(u16),
    /// The `DeviceValuator` continuation of a motion batch: its device. It has
    /// no event window; it decodes with window 0.
    Xi1Valuator(u16),
    /// A raw XI2 input copy: its device, always on the root. A raw frame has
    /// no event window, so the grab-leg copy and the root-fanout copy decode
    /// the same; only the Receive trace tells them apart.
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
    /// is denied or traced as one call. A one-name batch that names the event
    /// of the step that made the call is never matched: use the shorthand.
    Batch(&'static [Named]),
}

/// One event description in its own numbering: core type, XI2 or raw event
/// type, or the XI1 offset from the XI base (XI1 numbering is not XI2's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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

    /// The input type used to match a frame's detail. Raw key events have
    /// their own XI2 numbers, but correspond to the same key transition as the
    /// core and XI2 device forms.
    fn detail_event_type(self) -> u16 {
        match self {
            Drive::Raw { pressed, .. } => {
                if pressed {
                    2
                } else {
                    3
                }
            }
            _ => self.ev(),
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
    fn is_wheel_press(self) -> bool {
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

// ---- request helpers -----------------------------------------------------

/// Advances and returns the sequence number of `client`'s next request.
fn next_sequence(f: &NotifyFixture, client: u32) -> u16 {
    let state = &f.state.clients[&client];
    let next = state.last_sequence.load(Ordering::Relaxed).wrapping_add(1);
    state.last_sequence.store(next, Ordering::Relaxed);
    next
}

/// Sends one request from `client` with the next sequence number of that
/// client and checks it was handled with no writer failure. Nothing is drained:
/// the bytes the request makes any client write stay queued.
pub(super) fn request(f: &mut NotifyFixture, client: u32, opcode: u8, data: u8, body: &[u8]) {
    let sequence = next_sequence(f, client);
    let header = RequestHeader {
        opcode,
        data,
        length_units: u32::try_from((4 + body.len()) / 4).expect("request length"),
    };
    SENT_REQUESTS.with(|requests| requests.borrow_mut().push((client, opcode, data)));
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
}

/// `request`, then the bytes the requester was sent (a reply, or nothing).
pub(super) fn send_with_reply(
    f: &mut NotifyFixture,
    client: u32,
    opcode: u8,
    data: u8,
    body: &[u8],
) -> Vec<u8> {
    request(f, client, opcode, data, body);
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
    let sequence = next_sequence(f, client);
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
    xi_grab_device(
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
pub(super) fn xi_grab_device(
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

/// A core `GrabKeyboard` with independently chosen pointer and keyboard modes.
pub(super) fn grab_keyboard_modes(
    f: &mut NotifyFixture,
    owner: u32,
    window: u32,
    owner_events: bool,
    pointer_mode: u8,
    keyboard_mode: u8,
) {
    const CORE_GRAB_KEYBOARD: u8 = 31;
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&[0; 4]); // CurrentTime
    body.extend_from_slice(&[pointer_mode, keyboard_mode, 0, 0]);
    let bytes = send_with_reply(f, owner, CORE_GRAB_KEYBOARD, u8::from(owner_events), &body);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[1]), (1, 0), "GrabKeyboard replies Success");
}

/// A core `GrabButton` of button 1 by `owner` on `window`, with the core
/// press/release mask and the requested pointer mode.
pub(super) fn grab_core_button(
    f: &mut NotifyFixture,
    owner: u32,
    window: u32,
    owner_events: bool,
    pointer_mode: u8,
) {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0x004c_u16.to_le_bytes()); // ButtonPress|ButtonRelease|PointerMotion
    body.extend_from_slice(&[pointer_mode, 1]); // pointer mode, async keyboard
    body.extend_from_slice(&[0; 8]); // no confinement, no cursor
    body.extend_from_slice(&[1, 0]); // button 1, pad
    body.extend_from_slice(&0x8000_u16.to_le_bytes()); // AnyModifier
    send(f, owner, CORE_GRAB_BUTTON, u8::from(owner_events), &body);
}

/// A synchronous XI1 `GrabDevice` on `device` by `owner` on `window`.
pub(super) fn grab_xi1_device(
    f: &mut NotifyFixture,
    owner: u32,
    window: u32,
    device: u16,
    synchronous: bool,
) {
    const XI1_GRAB_DEVICE: u8 = 13;
    let mut body = Vec::with_capacity(16);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&0_u16.to_le_bytes()); // no event classes
    body.extend_from_slice(&[u8::from(!synchronous), 1, 0, device as u8]);
    body.extend_from_slice(&[0, 0]); // pad
    let bytes = send_with_reply(f, owner, XI_MAJOR, XI1_GRAB_DEVICE, &body);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!(
        (reply[0], reply[8]),
        (1, 0),
        "XI1 GrabDevice replies Success"
    );
}

/// A synchronous XI1 `GrabDeviceButton` for button 1 by `owner` on `window`.
pub(super) fn grab_xi1_device_button(f: &mut NotifyFixture, owner: u32, window: u32) {
    const XI1_GRAB_DEVICE_BUTTON: u8 = 17;
    let mut body = Vec::with_capacity(16);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&[crate::xinput::DEVICEID_XTEST_POINTER as u8, 255]); // device, X keyboard modifiers
    body.extend_from_slice(&0_u16.to_le_bytes()); // no event classes
    body.extend_from_slice(&0x8000_u16.to_le_bytes()); // AnyModifier
    body.extend_from_slice(&[0, 1, 1, 0]); // sync, async other device, button 1, owner_events false
    body.extend_from_slice(&[0, 0]); // pad
    send(f, owner, XI_MAJOR, XI1_GRAB_DEVICE_BUTTON, &body);
}

/// Core `AllowEvents` with `mode` from its header data byte and CurrentTime.
pub(super) fn allow_core_events<const MODE: u8>(f: &mut NotifyFixture) {
    request(f, A, CORE_ALLOW_EVENTS, MODE, &[0; 4]);
}

/// XI1 `AllowDeviceEvents` for the XTEST pointer, sent by A.
pub(super) fn allow_xi1_pointer_events<const MODE: u8>(f: &mut NotifyFixture) {
    const XI1_ALLOW_DEVICE_EVENTS: u8 = 19;
    let mut body = vec![0; 4]; // CurrentTime
    body.extend_from_slice(&[MODE, crate::xinput::DEVICEID_XTEST_POINTER as u8]);
    body.extend_from_slice(&[0; 2]);
    request(f, A, XI_MAJOR, XI1_ALLOW_DEVICE_EVENTS, &body);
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
/// when some entry names its whole ordered list and subject. `evs` are the event
/// types the scenario drives; a shorthand entry denies the description of every
/// one of them.
pub(super) fn decide(denied: &[Call], evs: &[u16], call: &RecordedExtensionCheck) -> Decision {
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
        evs.iter().any(|ev| {
            let (client, expected, subject) = expected_call(entry, *ev);
            client == call.client.0 && subject == window.0 && expected == names
        })
    });
    if hit { DENY } else { Decision::Allow }
}

/// Decodes a frame the walks write: a core key, button or motion event (event
/// window at byte 12), an XI2 key, button or motion GenericEvent (device at
/// byte 10, event window at byte 24) or a raw XI2 input GenericEvent (device at
/// byte 10, always the root), or an XI1 device event. `None` for a frame that is no
/// input event (a reply, a crossing, a mapping notify...); an XI1 event frame or
/// an XI2 touch frame with no `Kind` panics, so it is never skipped.
pub(super) fn decode(frame: &[u8], order: ClientByteOrder) -> Option<(Kind, u32)> {
    match frame[0] & 0x7f {
        2..=6 => Some((Kind::Core, dec32(&frame[12..16], order))),
        code if code
            == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET
            || code
                == crate::server::XI_FIRST_EVENT
                    + crate::xinput::XI_DEVICE_BUTTON_RELEASE_OFFSET =>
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
            touch @ 18..=24 => panic!("undecoded XI2 touch frame {touch}: add a Kind"),
            _ => None,
        },
        code if (crate::server::XI_FIRST_EVENT
            ..=crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_PROPERTY_NOTIFY_OFFSET)
            .contains(&code) =>
        {
            panic!("undecoded XI1 frame {code}: add a Kind")
        }
        _ => None,
    }
}

/// The event number a frame carries, normalized to the corresponding core/XI2
/// input type. XI1's event code carries the same distinction in its code.
fn decoded_event_type(frame: &[u8], kind: Kind, order: ClientByteOrder) -> Option<u16> {
    match kind {
        Kind::Core => Some(u16::from(frame[0] & 0x7f)),
        Kind::Xi1(_) => match frame[0] & 0x7f {
            code if code
                == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET =>
            {
                Some(4)
            }
            code if code
                == crate::server::XI_FIRST_EVENT
                    + crate::xinput::XI_DEVICE_BUTTON_RELEASE_OFFSET =>
            {
                Some(5)
            }
            _ => unreachable!("decoded XI1 button frame has an unexpected event code"),
        },
        Kind::Xi1Key(_) => match frame[0] & 0x7f {
            code if code
                == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET =>
            {
                Some(2)
            }
            code if code
                == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET =>
            {
                Some(3)
            }
            _ => unreachable!("decoded XI1 key frame has an unexpected event code"),
        },
        Kind::Xi1Motion(_) => Some(6),
        Kind::Xi1Valuator(_) => None,
        Kind::Xi2(_) => Some(dec16(&frame[8..10], order)),
        Kind::Raw(_) => match dec16(&frame[8..10], order) {
            13 => Some(2),
            14 => Some(3),
            15 => Some(4),
            16 => Some(5),
            17 => Some(6),
            _ => unreachable!("decoded XI2 raw frame has an unexpected event type"),
        },
    }
}

struct StepBytes {
    bytes: Vec<u8>,
    sequence: u16,
}

struct ClientBytes {
    client: u32,
    order: ClientByteOrder,
    /// Bytes written and the sequence after each scenario step.
    steps: Vec<StepBytes>,
}

fn client_frames<'a>(client: &'a ClientBytes) -> impl Iterator<Item = (usize, &'a [u8])> + 'a {
    client.steps.iter().enumerate().flat_map(|(step, capture)| {
        split_frames(&capture.bytes, client.order)
            .into_iter()
            .map(move |frame| (step, frame))
    })
}

/// One fact of the grab state after a run. A row states the facts its denied
/// run must have; the no-policy and allow-all runs must have the same list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Grab {
    /// The active keyboard grab: owner and grab window.
    Keyboard { owner: u32, window: u32 },
    /// The active master pointer grab.
    Pointer(PointerGrab),
    /// A slave keyboard's exact XI2 grab, keyed by the slave's device id.
    SlaveKeyboard {
        device: u16,
        owner: u32,
        window: u32,
    },
    /// A slave detached from its master by an explicit XI2 grab.
    Detached { device: u16, master: u16 },
    /// A slave pointer's XI2 grab, keyed by the slave's device id.
    SlavePointer { device: u16, grab: PointerGrab },
    /// An XI1 device grab (implicit or explicit), keyed by device id.
    Xi1 {
        device: u16,
        owner: u32,
        window: u32,
    },
    /// One device's XI1 freeze entry: its sync state, the client whose grab
    /// holds it frozen (`other`) and the event it stores for replay.
    Freeze {
        device: u16,
        state: Xi1SyncState,
        other: Option<u32>,
        stored: Option<Held>,
    },
    /// One withheld event in the global `sync_pending` queue, in order.
    Queued { device: u16, held: Held },
}

pub(super) const A_ROOT_KEYBOARD_GRAB: Grab = Grab::Keyboard {
    owner: A,
    window: ROOT,
};
pub(super) const A_ROOT_XI1_POINTER_GRAB: Grab = Grab::Xi1 {
    device: DEVICEID_XTEST_POINTER,
    owner: A,
    window: ROOT,
};
pub(super) const B_CHILD_XI1_POINTER_GRAB: Grab = Grab::Xi1 {
    device: DEVICEID_XTEST_POINTER,
    owner: B,
    window: CHILD,
};
pub(super) const XTEST_POINTER_DETACHED: Grab = Grab::Detached {
    device: DEVICEID_XTEST_POINTER,
    master: DEVICEID_MASTER_POINTER,
};
pub(super) const PHYSICAL_POINTER_DETACHED: Grab = Grab::Detached {
    device: PHYSICAL_DEVICE,
    master: DEVICEID_MASTER_POINTER,
};

/// A withheld input event: the `QueuedInputEvent` variant and the fields that
/// tell the variants apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Held {
    HostKey {
        pressed: bool,
        keycode: u8,
    },
    /// A key already through the guards: the accepted master edge and the
    /// synthetic-repeat marker ride along.
    HostKeyTransition {
        pressed: bool,
        keycode: u8,
        master: bool,
        synthetic: bool,
    },
    HostPointer {
        kind: PointerEventKind,
        detail: u8,
    },
    /// The deferred master part of a pointer event, with its scroll payload.
    HostPointerMaster {
        kind: PointerEventKind,
        detail: u8,
        scroll: Option<(u8, i32)>,
    },
    Xi1Routed {
        evcode: u8,
        detail: u8,
    },
    RawKey {
        pressed: bool,
        keycode: u8,
    },
}

fn held(event: &QueuedInputEvent) -> Held {
    match event {
        QueuedInputEvent::HostPointer(e) => Held::HostPointer {
            kind: e.kind,
            detail: e.detail,
        },
        QueuedInputEvent::HostPointerMaster(e, scroll) => Held::HostPointerMaster {
            kind: e.kind,
            detail: e.detail,
            scroll: *scroll,
        },
        QueuedInputEvent::HostKey(e) => Held::HostKey {
            pressed: e.pressed,
            keycode: e.keycode,
        },
        QueuedInputEvent::HostKeyTransition(e, master, synthetic) => Held::HostKeyTransition {
            pressed: e.pressed,
            keycode: e.keycode,
            master: *master,
            synthetic: *synthetic,
        },
        QueuedInputEvent::Xi1Routed(q) => Held::Xi1Routed {
            evcode: q.evcode,
            detail: q.detail,
        },
        QueuedInputEvent::RawKey(e) => Held::RawKey {
            pressed: e.pressed,
            keycode: e.keycode,
        },
    }
}

/// The active pointer grab: its owner, grab window, the implicit and passive
/// flags, and whether it was established through XI2 (`via_xi2`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PointerGrab {
    pub(super) owner: u32,
    pub(super) window: u32,
    pub(super) implicit: bool,
    pub(super) passive: bool,
    pub(super) via_xi2: bool,
}

struct Hook {
    step: usize,
    call: RecordedExtensionCheck,
}

struct Run {
    clients: Vec<ClientBytes>,
    /// Each recorded extension hook, with the scenario step that caused it.
    hooks: Vec<Hook>,
    /// Requests the runner's `request()` helper sent, by step: client, major
    /// opcode and data byte (the extension minor opcode).
    requests: Vec<(usize, u32, u8, u8)>,
    /// Reply and X error frames from every fixture client at every step.
    replies: Vec<(usize, u32, u8)>,
    state: String,
    grab: Vec<Grab>,
}

/// The grab facts of a server state, in a fixed order: keyboard grab, slave
/// keyboard grabs and detached slaves by device, master pointer grab, slave pointer grabs by device, XI1 grabs by device, the freeze
/// of every device by device id, then the withheld events in queue order.
fn grab_facts(state: &ServerState) -> Vec<Grab> {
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
    let mut keyboards: Vec<_> = state.xi2_keyboard_grabs.iter().collect();
    keyboards.sort_by_key(|(device, _)| **device);
    for (device, grab) in keyboards {
        facts.push(Grab::SlaveKeyboard {
            device: *device,
            owner: grab.owner.0,
            window: grab.grab_window.0,
        });
    }
    let mut detached: Vec<_> = state.xi2_detached_masters.iter().collect();
    detached.sort_by_key(|(device, _)| **device);
    for (device, master) in detached {
        facts.push(Grab::Detached {
            device: *device,
            master: *master,
        });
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
    let mut frozen: Vec<_> = state.xi1_frozen.iter().collect();
    frozen.sort_by_key(|(device, _)| **device);
    for (device, freeze) in frozen {
        // A default entry (thawed, nothing stored) is the same as none.
        if freeze.state == Xi1SyncState::Thawed && freeze.other.is_none() && freeze.stored.is_none()
        {
            continue;
        }
        facts.push(Grab::Freeze {
            device: *device,
            state: freeze.state,
            other: freeze.other.map(|client| client.0),
            stored: freeze.stored.as_ref().map(held),
        });
    }
    for pending in &state.sync_pending {
        facts.push(Grab::Queued {
            device: pending.device,
            held: held(&pending.event),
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

/// The frames a run wrote, with the client byte order checked, the sequence
/// checked against the client's sequence after the step that wrote the frame
/// and the detail against the `(detail, wheel press)` of one of the events the
/// step runs under.
fn delivered(name: &str, run: &Run, steps: &[Vec<(u16, u32)>]) -> Vec<Frame> {
    let mut frames = Vec::new();
    for client in &run.clients {
        for (step, frame) in client_frames(client) {
            if let Some((kind, window)) = decode(frame, client.order) {
                let sequence = match client.order {
                    ClientByteOrder::LittleEndian => client.steps[step].sequence.to_le_bytes(),
                    ClientByteOrder::BigEndian => client.steps[step].sequence.to_be_bytes(),
                };
                assert_eq!(
                    &frame[2..4],
                    sequence.as_slice(),
                    "{name}: client {} step {step} frame sequence",
                    client.client
                );
                // The valuator continuation has no detail byte (byte 1 is the
                // device).
                let detail = match kind {
                    Kind::Core | Kind::Xi1(_) | Kind::Xi1Key(_) | Kind::Xi1Motion(_) => {
                        Some(u32::from(frame[1]))
                    }
                    Kind::Xi1Valuator(_) => None,
                    Kind::Xi2(_) | Kind::Raw(_) => Some(dec32(&frame[16..20], client.order)),
                };
                let event_type = decoded_event_type(frame, kind, client.order);
                assert!(
                    detail.is_none_or(|detail| {
                        event_type
                            .is_some_and(|event_type| steps[step].contains(&(event_type, detail)))
                    }),
                    "{name}: client {} step {step} frame event {event_type:?} detail {detail:?} is none of {:?}",
                    client.client,
                    steps[step]
                );
                frames.push((client.client, kind, window));
            }
        }
    }
    frames
}

// ---- the InputRow runner -------------------------------------------------

/// One step of a scenario: an input event the server fans out, or a request
/// (a grab, an `AllowDeviceEvents`, ...) a client sends in between.
#[derive(Clone, Copy)]
pub(super) enum Step {
    Event(Drive),
    /// A request, and the event steps whose events it writes (a thaw or replay
    /// writes the stored ones, not necessarily the previous step's); none means
    /// the previous step's event.
    Request(fn(&mut NotifyFixture), &'static [Step]),
}

/// How a scenario's Receive trace is compared: in total order, or in order per
/// client (`state.clients` is a HashMap, so the order across clients is not a
/// contract).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CallOrder {
    Total,
    PerClient,
}

/// A frame the denial moves: the denied run writes it where the allow-all run
/// has none like it. The decoded event window, child and event coordinates (and
/// the kind, which carries the device) are what the row states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Move {
    pub(super) client: u32,
    pub(super) kind: Kind,
    pub(super) window: u32,
    pub(super) child: u32,
    pub(super) event: (i16, i16),
}

pub(super) const fn moved(
    client: u32,
    kind: Kind,
    window: u32,
    child: u32,
    event: (i16, i16),
) -> Move {
    Move {
        client,
        kind,
        window,
        child,
        event,
    }
}

/// What one run of a scenario produces. In a denied outcome `grab: None` means
/// the scenario's stated allow grab, or, if it states none, the facts of the
/// actual allow-all run.
#[derive(Clone, Copy)]
pub(super) struct Outcome {
    pub(super) frames: &'static [Frame],
    pub(super) moved: &'static [Move],
    pub(super) calls: &'static [Call],
    /// Requester replies and X errors: (step, client, first byte).
    pub(super) replies: &'static [(usize, u32, u8)],
    pub(super) grab: Option<&'static [Grab]>,
}

/// The empty outcome: the base of `..NOTHING` updates.
pub(super) const NOTHING: Outcome = Outcome {
    frames: &[],
    moved: &[],
    calls: &[],
    replies: &[],
    grab: None,
};

pub(super) const fn frames_and_calls(frames: &'static [Frame], calls: &'static [Call]) -> Outcome {
    Outcome {
        frames,
        calls,
        ..NOTHING
    }
}

pub(super) const A_CORE_CHILD: Outcome =
    frames_and_calls(&[(A, Kind::Core, CHILD)], &[(A, CallKind::Core, CHILD)]);

pub(super) const fn calls_only(calls: &'static [Call]) -> Outcome {
    Outcome { calls, ..NOTHING }
}

pub(super) const fn with_moved(mut outcome: Outcome, moved: &'static [Move]) -> Outcome {
    outcome.moved = moved;
    outcome
}

pub(super) const fn with_grab(mut outcome: Outcome, grab: &'static [Grab]) -> Outcome {
    outcome.grab = Some(grab);
    outcome
}

/// A setup, the steps run after it, and the allow-all outcome. Rows that share
/// a scenario differ in what they deny.
pub(super) struct Scenario {
    pub(super) setup: fn(&mut NotifyFixture),
    pub(super) steps: &'static [Step],
    pub(super) allow: Outcome,
    pub(super) order: CallOrder,
}

pub(super) struct InputRow {
    pub(super) name: &'static str,
    pub(super) scenario: &'static Scenario,
    /// The (client, check, window) Receive calls to deny.
    pub(super) deny: &'static [Call],
    pub(super) denied: Outcome,
}

/// The events each step runs under: an event step's own; a request step's
/// named ones, or the event before it, or the first one.
fn step_events(scenario: &Scenario) -> Vec<Vec<Drive>> {
    let event = |step: &Step| match step {
        Step::Event(drive) => Some(*drive),
        Step::Request(..) => None,
    };
    let mut current = scenario.steps.iter().find_map(event);
    scenario
        .steps
        .iter()
        .map(|step| match step {
            Step::Event(drive) => {
                current = Some(*drive);
                vec![*drive]
            }
            Step::Request(_, []) => {
                vec![current.expect("a scenario drives at least one event")]
            }
            Step::Request(_, replays) => replays.iter().filter_map(event).collect(),
        })
        .collect()
}

/// Runs a scenario from a fresh fixture. `policy` is `None` for no policy, or
/// the calls to deny under a recording policy. Frames and Receive calls are
/// attributed to the step that made them.
fn play(name: &str, scenario: &Scenario, policy: Option<&'static [Call]>) -> Run {
    let mut f = NotifyFixture::new();
    (scenario.setup)(&mut f);
    f.state.clients.get_mut(&A).expect("client A").byte_order = ClientByteOrder::BigEndian;
    for client in [SEND_CLIENT, A, B] {
        f.drain(ClientId(client));
    }
    take_sent_requests();
    let step_evs: Vec<Vec<u16>> = step_events(scenario)
        .iter()
        .map(|drives| drives.iter().map(|drive| drive.ev()).collect())
        .collect();
    let recorder = policy.map(|denied| {
        let evs: Vec<u16> = step_evs.concat();
        f.install_policy(move |_, call| decide(denied, &evs, call))
    });
    let mut clients: Vec<ClientBytes> = [SEND_CLIENT, A, B]
        .into_iter()
        .map(|client| ClientBytes {
            client,
            order: f.state.clients[&client].byte_order,
            steps: Vec::new(),
        })
        .collect();
    let mut seen_calls = 0;
    let mut call_steps = Vec::new();
    let mut requests = Vec::new();
    for (index, step) in scenario.steps.iter().enumerate() {
        take_sent_requests();
        match step {
            Step::Event(event) => drive(&mut f, *event),
            Step::Request(request, _) => request(&mut f),
        }
        let sent = take_sent_requests();
        assert_eq!(
            sent.len(),
            usize::from(matches!(step, Step::Request(..))),
            "{name}: step {index} sent the expected number of requests"
        );
        requests.extend(
            sent.into_iter()
                .map(|(client, major, data)| (index, client, major, data)),
        );
        for client in &mut clients {
            let bytes = f.drain(ClientId(client.client));
            let sequence = f.state.clients[&client.client]
                .last_sequence
                .load(Ordering::Relaxed);
            client.steps.push(StepBytes { bytes, sequence });
        }
        if let Some(recorder) = &recorder {
            let total = recorder.lock().unwrap().len();
            call_steps.extend((seen_calls..total).map(|_| index));
            seen_calls = total;
        }
    }
    assert!(
        client_io::failed_writers(&f.state.clients).is_empty(),
        "{name}: delivery queued a disconnect"
    );
    let hooks = recorder
        .as_ref()
        .map(|recorder| {
            recorder
                .lock()
                .unwrap()
                .iter()
                .cloned()
                .zip(call_steps)
                .map(|(call, step)| Hook { step, call })
                .collect()
        })
        .unwrap_or_default();
    let replies = clients
        .iter()
        .flat_map(|client| {
            client_frames(client)
                .filter(|(_, frame)| matches!(frame[0], 0 | 1))
                .map(move |(step, frame)| (step, client.client, frame[0]))
        })
        .collect();
    Run {
        clients,
        hooks,
        requests,
        replies,
        state: format!("{:?}", (f.state.core_focus.raw, f.state.keys_down)),
        grab: grab_facts(&f.state),
    }
}

/// The child window and event coordinates a frame of `kind` carries, decoded.
fn placement(frame: &[u8], kind: Kind, order: ClientByteOrder) -> (u32, (i16, i16)) {
    match kind {
        Kind::Core | Kind::Xi1(_) | Kind::Xi1Key(_) | Kind::Xi1Motion(_) => (
            dec32(&frame[16..20], order),
            (
                dec16(&frame[24..26], order) as i16,
                dec16(&frame[26..28], order) as i16,
            ),
        ),
        // XI2: child at 28, event x and y as FP16.16 at 40 and 44.
        Kind::Xi2(_) => (
            dec32(&frame[28..32], order),
            (
                (dec32(&frame[40..44], order) as i32 >> 16) as i16,
                (dec32(&frame[44..48], order) as i32 >> 16) as i16,
            ),
        ),
        Kind::Raw(_) | Kind::Xi1Valuator(_) => (0, (0, 0)),
    }
}

/// The frames the denied run writes that the allow-all run does not: a denied
/// frame is paired with the allow-all frame of the same kind and window at the
/// same position among those, and must equal it byte for byte. An unpaired
/// frame is moved. The valuator continuation rides on its motion frame.
fn moved_frames(name: &str, allow: &Run, denied: &Run) -> Vec<(u32, Move)> {
    let mut moved = Vec::new();
    for got in &denied.clients {
        let allowed = allow
            .clients
            .iter()
            .find(|c| c.client == got.client)
            .expect("allow-all stream for the client");
        let allowed_frames: Vec<_> = client_frames(allowed)
            .filter_map(|(_, frame)| {
                decode(frame, allowed.order).map(|(kind, window)| (kind, window, frame))
            })
            .collect();
        let mut seen: Vec<(Kind, u32)> = Vec::new();
        for (_, frame) in client_frames(got) {
            let Some((kind, window)) = decode(frame, got.order) else {
                continue;
            };
            let nth = seen.iter().filter(|s| **s == (kind, window)).count();
            seen.push((kind, window));
            let same = allowed_frames
                .iter()
                .filter(|(k, w, _)| (*k, *w) == (kind, window))
                .nth(nth);
            if let Some((.., same)) = same {
                assert_eq!(
                    frame, *same,
                    "{name}: client {} {kind:?} @{window:#x} bytes under denial",
                    got.client
                );
            } else if !matches!(kind, Kind::Xi1Valuator(_)) {
                let (child, event) = placement(frame, kind, got.order);
                let client = got.client;
                moved.push((
                    client,
                    Move {
                        client,
                        kind,
                        window,
                        child,
                        event,
                    },
                ));
            }
        }
    }
    moved
}

/// A recorded call with a shorthand's number zeroed when it names one of the
/// events of the step that made it, so it compares with a shorthand entry of a
/// row.
pub(super) fn canonical_seen(call: &Seen, evs: &[u16]) -> Seen {
    let (client, names, window) = call;
    let is_current_event = |event| evs.len() == 1 && evs[0] == event;
    let own = match names.as_slice() {
        [Named::Core(n)] if is_current_event(*n) => vec![Named::Core(0)],
        [Named::Xi2(n)] if is_current_event(*n) => vec![Named::Xi2(0)],
        [Named::Raw(n)] if is_current_event(*n) => vec![Named::Raw(0)],
        _ => names.clone(),
    };
    (*client, own, *window)
}

/// A row's expected call in the same form: a shorthand is the zeroed name.
fn canonical_call(call: &Call) -> Seen {
    expected_call(call, 0)
}

fn receive_calls(name: &str, scenario: &Scenario, run: &Run) -> Vec<(usize, Seen, Vec<u16>)> {
    let events = step_events(scenario);
    run.hooks
        .iter()
        .enumerate()
        .filter_map(|(index, hook)| {
            let call = &hook.call;
            if call.hook != ExtensionHook::Receive {
                return None;
            }
            let EventSubject::Window(window) = call.receive? else {
                panic!("{name}: Receive subject {:?}", call.receive);
            };
            let names = names_of(call.events.as_deref()?)?;
            let event_types = events[hook.step].iter().map(|event| event.ev()).collect();
            Some((index, (call.client.0, names, window.0), event_types))
        })
        .collect()
}

fn check_hooks(name: &str, mode: &str, scenario: &Scenario, run: &Run) {
    for (step_index, step) in scenario.steps.iter().enumerate() {
        let actual: Vec<_> = run
            .hooks
            .iter()
            .filter(|hook| hook.step == step_index && hook.call.hook != ExtensionHook::Receive)
            .map(|hook| &hook.call)
            .collect();
        let request = run
            .requests
            .iter()
            .find(|(index, _, _, _)| *index == step_index);
        let expected_dispatch = match step {
            Step::Event(_) => None,
            Step::Request(..) => {
                let (_, client, major, data) = request.unwrap_or_else(|| {
                    panic!("{name} [{mode}]: request step {step_index} did not record its request")
                });
                (*major >= 128).then_some((
                    *client,
                    RequestOpcodes {
                        major: *major,
                        minor: if *major < 128 { 0 } else { *data },
                    },
                ))
            }
        };
        assert_eq!(
            actual.len(),
            usize::from(expected_dispatch.is_some()),
            "{name} [{mode}]: step {step_index} non-Receive hooks"
        );
        if let Some((client, opcode)) = expected_dispatch {
            let hook = actual[0];
            assert_eq!(
                hook.hook,
                ExtensionHook::Dispatch,
                "{name} [{mode}]: step {step_index} hook"
            );
            assert_eq!(
                hook.client.0, client,
                "{name} [{mode}]: step {step_index} requester"
            );
            assert_eq!(
                hook.request,
                Some(opcode),
                "{name} [{mode}]: step {step_index} dispatch opcode pair"
            );
        }
    }
}

/// Compares a run's frames and Receive trace with a stated outcome. A shorthand
/// call names the event of the step that made it (`Core(0)` below).
fn check_outcome(name: &str, mode: &str, scenario: &Scenario, run: &Run, want: &Outcome) {
    check_hooks(name, mode, scenario, run);
    let got: Vec<Seen> = receive_calls(name, scenario, run)
        .iter()
        .map(|(_, call, evs)| canonical_seen(call, evs))
        .collect();
    let calls: Vec<Seen> = want.calls.iter().map(canonical_call).collect();
    let calls_match = match scenario.order {
        CallOrder::Total => got == calls,
        CallOrder::PerClient => {
            grouped(got.iter().map(|(c, n, w)| (*c, (n.clone(), *w))))
                == grouped(calls.iter().map(|(c, n, w)| (*c, (n.clone(), *w))))
        }
    };
    assert!(
        calls_match,
        "{name} [{mode}]: Receive calls ({:?}) differ\n  got:  {got:?}\n  want: {calls:?}",
        scenario.order
    );
    for &(step, client, first_byte) in want.replies {
        assert!(
            matches!(first_byte, 0 | 1),
            "{name} [{mode}]: stated reply frame type is 0 or 1"
        );
        assert!(
            matches!(scenario.steps.get(step), Some(Step::Request(..))),
            "{name} [{mode}]: stated reply is on request step {step}"
        );
        let requester = run
            .requests
            .iter()
            .find(|(request_step, _, _, _)| *request_step == step)
            .map(|(_, requester, _, _)| *requester);
        assert_eq!(
            requester,
            Some(client),
            "{name} [{mode}]: stated reply belongs to that step's requester"
        );
    }
    let grouped_replies = |replies: &[(usize, u32, u8)]| {
        let mut grouped = BTreeMap::<(usize, u32), Vec<u8>>::new();
        for &(step, client, first_byte) in replies {
            grouped.entry((step, client)).or_default().push(first_byte);
        }
        grouped
    };
    assert_eq!(
        grouped_replies(&run.replies),
        grouped_replies(want.replies),
        "{name} [{mode}]: reply and error frames by step and client"
    );
    let steps: Vec<Vec<(u16, u32)>> = step_events(scenario)
        .iter()
        .map(|drives| {
            drives
                .iter()
                .flat_map(|drive| {
                    let mut events = vec![(drive.detail_event_type(), drive.detail())];
                    if drive.is_wheel_press() {
                        // A wheel button press also emits an XI2 Motion with
                        // detail zero for its smooth-scroll valuator update.
                        events.push((6, 0));
                    }
                    events
                })
                .collect()
        })
        .collect();
    assert_eq!(
        grouped(
            delivered(name, run, &steps)
                .into_iter()
                .map(|(c, k, w)| (c, (k, w)))
        ),
        grouped(want.frames.iter().map(|&(c, k, w)| (c, (k, w)))),
        "{name} [{mode}]: frames per client"
    );
}

/// Exercises the real runner and verifies its stated outcome rejects a swap
/// between two named events produced by one multi-event request step.
pub(super) fn assert_swapped_request_calls_fail(
    name: &str,
    scenario: &Scenario,
    client: u32,
    window: u32,
    request_events: &[u16],
    first_event: u16,
    second_event: u16,
) {
    let run = play(name, scenario, Some(&[]));
    check_outcome(name, "allow-all", scenario, &run, &scenario.allow);
    let calls = receive_calls(name, scenario, &run);
    let call_index = |event| {
        calls
            .iter()
            .find(|(_, call, evs)| {
                call.0 == client
                    && call.1.as_slice() == [Named::Xi2(event)]
                    && call.2 == window
                    && evs.as_slice() == request_events
            })
            .map(|(index, _, _)| *index)
            .unwrap_or_else(|| panic!("{name}: request recorded the XI2 event {event}"))
    };
    let first = call_index(first_event);
    let second = call_index(second_event);
    assert!(
        first < second,
        "{name}: request checks events in stated order"
    );

    let mut swapped = run;
    let (before_second, second_and_after) = swapped.hooks.split_at_mut(second);
    std::mem::swap(
        &mut before_second[first].call,
        &mut second_and_after[0].call,
    );
    let rejected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_outcome(name, "allow-all", scenario, &swapped, &scenario.allow);
    }));
    let panic = rejected.expect_err("{name}: runner rejects swapped request calls");
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or_default();
    assert!(
        message.contains("Receive calls"),
        "{name}: swapped calls fail at the Receive trace comparison, got {message:?}"
    );
}

/// Runs one row under no policy, an allow-all policy and the row's denial.
/// Allow-all must equal no policy in bytes, state and grab facts; each run is
/// compared with its stated outcome; the denied run's moved frames, grab and
/// freeze facts are compared exactly.
fn check_input_row(row: &InputRow) {
    let (name, scenario) = (row.name, row.scenario);
    let plain = play(name, scenario, None);
    let allow = play(name, scenario, Some(&[]));
    let bytes = |run: &Run| {
        run.clients
            .iter()
            .map(|c| {
                (
                    c.client,
                    c.order,
                    c.steps
                        .iter()
                        .flat_map(|step| step.bytes.iter().copied())
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        bytes(&allow),
        bytes(&plain),
        "{name}: allow-all changed the bytes"
    );
    assert_eq!(allow.state, plain.state, "{name}: allow-all changed state");
    assert_eq!(
        allow.grab, plain.grab,
        "{name}: allow-all changed the grab and freeze state"
    );
    assert!(
        scenario.allow.moved.is_empty(),
        "{name}: an allow outcome has no moved frames"
    );
    check_outcome(name, "allow-all", scenario, &allow, &scenario.allow);
    if let Some(facts) = scenario.allow.grab {
        assert_eq!(allow.grab, facts, "{name}: allow-all grab and freeze state");
    }

    let denied = play(name, scenario, Some(row.deny));
    check_outcome(name, "denial", scenario, &denied, &row.denied);
    assert_eq!(denied.state, allow.state, "{name}: denial changed state");
    let expected_grab = row
        .denied
        .grab
        .or(scenario.allow.grab)
        .map_or_else(|| allow.grab.clone(), <[Grab]>::to_vec);
    assert_eq!(
        denied.grab, expected_grab,
        "{name}: denied grab and freeze state"
    );
    assert_eq!(
        grouped(moved_frames(name, &allow, &denied)),
        grouped(row.denied.moved.iter().map(|m| (m.client, *m))),
        "{name}: frames the denial moves"
    );
}

/// Checks every row and panics once, listing each failing row by name.
pub(super) fn check_rows(rows: &[InputRow]) {
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let result = std::panic::catch_unwind(|| check_input_row(row));
            let panic = result.err()?;
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_default();
            Some(format!("  - {}: {message}", row.name))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} rows failed:\n{}",
        failures.len(),
        rows.len(),
        failures.join("\n")
    );
}

mod batch_naming {
    use super::*;

    fn no_setup(_: &mut NotifyFixture) {}

    fn no_request(_: &mut NotifyFixture) {}

    fn receive_check(event: u16) -> RecordedExtensionCheck {
        RecordedExtensionCheck {
            hook: ExtensionHook::Receive,
            client: ClientId(A),
            extension: "XInputExtension".to_owned(),
            request: None,
            peer: None,
            admission: None,
            target: None,
            property: None,
            mode: None,
            send: None,
            receive: Some(EventSubject::Window(ResourceId(CHILD))),
            events: Some(vec![EventDescription::extension(
                35,
                XI2_MAJOR_OPCODE,
                event,
            )]),
            owner: None,
            target_owner: None,
        }
    }

    fn run_with_xi2_frame(evtype: u16, detail: u32) -> Run {
        let order = ClientByteOrder::BigEndian;
        let mut frame = [0_u8; 32];
        frame[0] = 35;
        frame[1] = XI2_MAJOR_OPCODE;
        frame[8..10].copy_from_slice(&evtype.to_be_bytes());
        frame[10..12].copy_from_slice(&crate::xinput::DEVICEID_MASTER_POINTER.to_be_bytes());
        frame[16..20].copy_from_slice(&detail.to_be_bytes());
        frame[24..28].copy_from_slice(&CHILD.to_be_bytes());
        Run {
            clients: vec![ClientBytes {
                client: A,
                order,
                steps: vec![StepBytes {
                    bytes: frame.to_vec(),
                    sequence: 0,
                }],
            }],
            hooks: Vec::new(),
            requests: Vec::new(),
            replies: Vec::new(),
            state: String::new(),
            grab: Vec::new(),
        }
    }

    /// Mutation: a replayed XI2 ButtonPress is encoded with detail zero. It
    /// must not borrow zero from the Motion in the same request step.
    #[test]
    fn multi_event_frame_detail_is_checked_against_its_own_event_type() {
        let bad_press = run_with_xi2_frame(4, 0);
        let panic = std::panic::catch_unwind(|| {
            delivered("multi-event detail", &bad_press, &[vec![(4, 1), (6, 0)]])
        })
        .expect_err("ButtonPress detail 0 must not borrow Motion detail 0");
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        assert!(
            message.contains("frame event Some(4) detail Some(0)"),
            "ButtonPress detail mismatch must be the rejected condition, got {message:?}"
        );
    }

    #[test]
    fn multi_event_motion_keeps_its_zero_detail() {
        let motion = run_with_xi2_frame(6, 0);
        assert_eq!(
            delivered("multi-event detail", &motion, &[vec![(4, 1), (6, 0)]]),
            vec![(A, Kind::Xi2(crate::xinput::DEVICEID_MASTER_POINTER), CHILD)]
        );
    }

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

    /// A shorthand names the event of the step that made the call: the same
    /// recorded call is the shorthand under its own step's event and an
    /// explicit name under another step's.
    #[test]
    fn a_shorthand_call_resolves_per_step() {
        let recorded: Seen = (A, vec![Named::Core(6)], CHILD);
        let shorthand: Call = (A, CallKind::Core, CHILD);
        assert_eq!(canonical_seen(&recorded, &[6]), canonical_call(&shorthand));
        assert_ne!(canonical_seen(&recorded, &[4]), canonical_call(&shorthand));
        let explicit: Call = (A, CallKind::Batch(&[Named::Core(6)]), CHILD);
        assert_eq!(canonical_seen(&recorded, &[4]), canonical_call(&explicit));
    }

    /// A two-press request step cannot make two explicit XI2 checks match two
    /// shorthand expectations just because both presses have the same type.
    #[test]
    fn two_press_request_rejects_shorthand_expectations() {
        const PRESS: Step = Step::Event(Drive::Pointer {
            origin: InputOrigin::XTest(crate::xinput::DEVICEID_MASTER_POINTER),
            kind: PointerEventKind::ButtonPress,
            button: 1,
            to: POINTER,
            delta: (0, 0),
        });
        const REQUEST_EVENTS: &[Step] = &[PRESS, PRESS];
        const REQUEST_STEP: &[Step] = &[Step::Request(no_request, REQUEST_EVENTS)];
        const SHORTHAND: &[Call] = &[(A, CallKind::Xi2, CHILD), (A, CallKind::Xi2, CHILD)];

        let scenario = Scenario {
            setup: no_setup,
            steps: REQUEST_STEP,
            allow: Outcome {
                calls: SHORTHAND,
                ..NOTHING
            },
            order: CallOrder::Total,
        };
        let run = Run {
            clients: Vec::new(),
            hooks: vec![
                Hook {
                    step: 0,
                    call: receive_check(4),
                },
                Hook {
                    step: 0,
                    call: receive_check(4),
                },
            ],
            requests: vec![(0, A, 35, 0)],
            replies: Vec::new(),
            state: String::new(),
            grab: Vec::new(),
        };
        let rejected = std::panic::catch_unwind(|| {
            check_outcome(
                "two-press request shorthand",
                "allow-all",
                &scenario,
                &run,
                &scenario.allow,
            );
        });
        let panic = rejected.expect_err("a two-press step must reject shorthand expectations");
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        assert!(
            message.contains("Receive calls"),
            "shorthand rejection must come from the call trace comparison, got {message:?}"
        );
    }

    /// An XI1 `DeviceButtonRelease` decodes like the press, and an XI1 event frame
    /// the runner has no `Kind` for fails instead of being skipped.
    #[test]
    fn xi1_releases_decode_and_unknown_xi1_frames_fail() {
        let frame = |offset: u8| {
            let mut frame = [0_u8; 32];
            frame[0] = crate::server::XI_FIRST_EVENT + offset;
            frame[1] = 1;
            frame[12..16].copy_from_slice(&CHILD.to_le_bytes());
            frame[31] = 4;
            frame
        };
        let order = ClientByteOrder::LittleEndian;
        let release = frame(crate::xinput::XI_DEVICE_BUTTON_RELEASE_OFFSET);
        assert_eq!(decode(&release, order), Some((Kind::Xi1(4), CHILD)));
        let focus = frame(crate::xinput::XI_DEVICE_FOCUS_IN_OFFSET);
        assert!(std::panic::catch_unwind(|| decode(&focus, order)).is_err());
    }
}
