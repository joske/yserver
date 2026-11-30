//! Receive checks on XI and XI2 notifications (sites X1–X10 of the PR 4c XI plan).
//!
//! Each row drives one site through its production entry under the shared
//! runner (`access_notify_support::check_row`). Focused tests cover the four
//! places a caller has its own logic: the per-window loops of X1–X3 (one
//! client, two windows), the X4 bootstrap, the no-policy mapping orders, and
//! the XTEST DeviceChanged emitter, which has no production caller.
//!
//! Frames are pinned at the offsets the site chooses (device, subject-facing
//! fields, request, keycode, property atom), in the recipient's byte order.
//! Atoms and the slave id are read from the fixture after the drive.

use super::{
    access_notify_support::{
        DENY, ExpectedReceive, FieldPins, NOTIFY_RECEIVER_ALLOWED as ALLOWED,
        NOTIFY_RECEIVER_DENIED as DENIED, NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row,
        append_event_u16, append_event_u32, check_row, receive_trace, request_opcodes,
        split_frames,
    },
    extensions::ExtensionHook,
    xi_hotplug::{
        xi_hotplug_create_child, xi_hotplug_select_hierarchy, xi_hotplug_select_presence,
        xi_hotplug_set_enabled,
    },
    *,
};
use crate::{
    access::{Decision, EventDescription, EventSubject, RequestOpcodes},
    core_loop::process_request::RequestOutcome,
    resources::ROOT_WINDOW,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use yserver_protocol::x11::{ClientByteOrder, ClientId, ResourceId};

pub(super) const CHILD_WINDOW: ResourceId = ResourceId(0x0071_0001);

const XI_MAJOR: u8 = 137;
/// Physical touchpad that `seed_pointer_for_t3` registers.
const POINTER_ID: u16 = 6;
const MASTER_POINTER: u16 = crate::xinput::DEVICEID_MASTER_POINTER;
const MASTER_KEYBOARD: u16 = crate::xinput::DEVICEID_MASTER_KEYBOARD;
const XTEST_POINTER: u16 = crate::xinput::DEVICEID_XTEST_POINTER;
/// Sequence of the request that causes each site's event.
const ORIGINATOR: u16 = 0x31;
/// Sequences of the two receivers' selections; the sequence of their next events.
const DENIED_SEQ: u16 = 0x42;
const ALLOWED_SEQ: u16 = 0x53;
/// An XISelectEvents driver: (fixture, client, request sequence, window).
type Select = fn(&mut NotifyFixture, ClientId, u16, ResourceId);

// ---- fixtures and drivers ------------------------------------------------

/// Seeds the touchpad (id 6) and the child window, with the sender's requests.
fn seed_hotplug(fixture: &mut NotifyFixture) {
    let device_id = seed_pointer_for_t3(&mut fixture.state);
    assert_eq!(device_id, POINTER_ID, "seeded touchpad id");
    xi_hotplug_set_enabled(
        &mut fixture.state,
        &mut fixture.backend,
        SENDER.0,
        1,
        device_id,
        true,
    );
    xi_hotplug_create_child(
        &mut fixture.state,
        &mut fixture.backend,
        SENDER.0,
        2,
        CHILD_WINDOW,
    );
}

pub(super) fn hotplug_fixture() -> (NotifyFixture, u16) {
    let mut fixture = NotifyFixture::new();
    seed_hotplug(&mut fixture);
    fixture.state.start_instant = std::time::Instant::now() + Duration::from_secs(30);
    for client in [SENDER, DENIED, ALLOWED] {
        fixture.drain(client);
    }
    (fixture, POINTER_ID)
}

/// Denied receiver's output is big-endian, so each row checks both byte orders.
fn denied_big_endian(fixture: &mut NotifyFixture) {
    fixture
        .state
        .clients
        .get_mut(&DENIED.0)
        .expect("denied receiver")
        .byte_order = ClientByteOrder::BigEndian;
}

fn hotplug_setup(fixture: &mut NotifyFixture) {
    seed_hotplug(fixture);
    denied_big_endian(fixture);
}

pub(super) fn disable_device(fixture: &mut NotifyFixture, device_id: u16) {
    xi_hotplug_set_enabled(
        &mut fixture.state,
        &mut fixture.backend,
        SENDER.0,
        3,
        device_id,
        false,
    );
}

fn disable_pointer(fixture: &mut NotifyFixture) {
    disable_device(fixture, POINTER_ID);
}

fn slave_switch(fixture: &mut NotifyFixture) {
    assert!(
        crate::xinput::hotplug::announce_xi2_slave_switch(
            &mut fixture.state,
            MASTER_POINTER,
            POINTER_ID,
        )
        .is_empty(),
        "notification denial is not a disconnect"
    );
}

pub(super) fn select_hierarchy_on_root_and_child(fixture: &mut NotifyFixture, client: ClientId) {
    xi_hotplug_select_hierarchy(
        &mut fixture.state,
        &mut fixture.backend,
        client.0,
        3,
        ROOT_WINDOW,
        true,
    );
    xi_hotplug_select_hierarchy(
        &mut fixture.state,
        &mut fixture.backend,
        client.0,
        4,
        CHILD_WINDOW,
        true,
    );
}

fn select_presence(
    fixture: &mut NotifyFixture,
    client: ClientId,
    sequence: u16,
    window: ResourceId,
) {
    xi_hotplug_select_presence(
        &mut fixture.state,
        &mut fixture.backend,
        client.0,
        sequence,
        window,
    );
}

fn select_hierarchy(
    fixture: &mut NotifyFixture,
    client: ClientId,
    sequence: u16,
    window: ResourceId,
) {
    xi_hotplug_select_hierarchy(
        &mut fixture.state,
        &mut fixture.backend,
        client.0,
        sequence,
        window,
        true,
    );
}

/// XISelectEvents with `mask` on `window` for `device`; the request must complete.
fn select_xi2(
    fixture: &mut NotifyFixture,
    client: ClientId,
    sequence: u16,
    window: ResourceId,
    device: u16,
    mask: u32,
) {
    let body = super::xi2_grabs::xi_dynamic_select_events_body(window.0, device, mask);
    let outcome = fixture
        .request(
            client,
            SequenceNumber(sequence),
            RequestHeader {
                opcode: XI_MAJOR,
                data: 46,
                length_units: 5,
            },
            &body,
        )
        .expect("XISelectEvents through production dispatcher");
    assert!(
        matches!(outcome, RequestOutcome::Handled),
        "XISelectEvents must complete without disconnecting its issuer"
    );
}

fn select_device_changed(
    fixture: &mut NotifyFixture,
    client: ClientId,
    sequence: u16,
    window: ResourceId,
    device: u16,
) {
    select_xi2(
        fixture,
        client,
        sequence,
        window,
        device,
        crate::xinput::XI2_DEVICE_CHANGED_MASK,
    );
}

fn select_master_device_changed(
    fixture: &mut NotifyFixture,
    client: ClientId,
    sequence: u16,
    window: ResourceId,
) {
    select_device_changed(fixture, client, sequence, window, MASTER_POINTER);
}

/// Both receivers select `select` on the child window.
fn select_pair(f: &mut NotifyFixture, select: Select) {
    hotplug_setup(f);
    select(f, DENIED, DENIED_SEQ, CHILD_WINDOW);
    select(f, ALLOWED, ALLOWED_SEQ, CHILD_WINDOW);
}

/// Label-free XI1 selection of one event class on `device`.
fn xi1_class(device_id: u16, event_offset: u8) -> u32 {
    (u32::from(device_id) << 8) | u32::from(crate::server::XI_FIRST_EVENT + event_offset)
}

fn select_xi1_class(
    fixture: &mut NotifyFixture,
    client: ClientId,
    sequence: u16,
    device_id: u16,
    event_offset: u8,
) {
    let body =
        xi1_select_extension_event_body(ROOT_WINDOW.0, &[xi1_class(device_id, event_offset)]);
    let outcome = fixture
        .request(
            client,
            SequenceNumber(sequence),
            RequestHeader {
                opcode: XI_MAJOR,
                data: 6,
                length_units: 4,
            },
            &body,
        )
        .expect("XI SelectExtensionEvent through production dispatcher");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert!(
        fixture.state.clients[&client.0]
            .xi1_event_classes
            .contains(&xi1_class(device_id, event_offset)),
        "SelectExtensionEvent stores the selected XI1 class"
    );
    assert!(
        fixture.drain(client).is_empty(),
        "selection has no reply or error"
    );
    assert!(crate::core_loop::client_io::failed_writers(&fixture.state.clients).is_empty());
}

fn select_xi2_property_event(fixture: &mut NotifyFixture, client: ClientId, sequence: u16) {
    select_xi2(
        fixture,
        client,
        sequence,
        ROOT_WINDOW,
        0, // XIAllDevices
        crate::xinput::XI2_PROPERTY_EVENT_MASK,
    );
    assert!(
        fixture.drain(client).is_empty(),
        "XISelectEvents has no reply or error"
    );
}

// ---- event descriptions --------------------------------------------------

fn presence_event() -> EventDescription {
    EventDescription::extension(crate::server::XI_FIRST_EVENT + 15, XI_MAJOR, 15)
}

fn hierarchy_event() -> EventDescription {
    EventDescription::extension(35, XI_MAJOR, 11)
}

fn device_changed_event() -> EventDescription {
    EventDescription::extension(35, XI_MAJOR, 1)
}

fn xi2_property_event() -> EventDescription {
    EventDescription::extension(35, XI_MAJOR, 12)
}

fn xi1_event(offset: u8) -> EventDescription {
    EventDescription::extension(
        crate::server::XI_FIRST_EVENT + offset,
        XI_MAJOR,
        u16::from(offset),
    )
}

/// Every XI1 and XI2 frame is checked; the description is read from its header.
fn xi_describe(
    _: &NotifyFixture,
    order: ClientByteOrder,
    frame: &[u8],
) -> Option<EventDescription> {
    let first = crate::server::XI_FIRST_EVENT;
    match frame[0] {
        35 => Some(EventDescription::extension(
            35,
            XI_MAJOR,
            read_u16(&frame[8..10], order),
        )),
        event if (first..first + 20).contains(&event) => Some(EventDescription::extension(
            event,
            XI_MAJOR,
            u16::from(event - first),
        )),
        _ => None,
    }
}

fn read_u16(bytes: &[u8], order: ClientByteOrder) -> u16 {
    let bytes: [u8; 2] = bytes.try_into().unwrap();
    match order {
        ClientByteOrder::LittleEndian => u16::from_le_bytes(bytes),
        ClientByteOrder::BigEndian => u16::from_be_bytes(bytes),
    }
}

fn enc16(order: ClientByteOrder, value: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    append_event_u16(&mut bytes, order, value);
    bytes
}

fn enc32(order: ClientByteOrder, value: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    append_event_u32(&mut bytes, order, value);
    bytes
}

/// Receive calls to both receivers for one subject and event.
fn receivers(
    request: Option<RequestOpcodes>,
    subject: EventSubject,
    event: EventDescription,
) -> Vec<ExpectedReceive> {
    [DENIED, ALLOWED]
        .into_iter()
        .map(|client| ExpectedReceive {
            client,
            request,
            subject,
            events: vec![event],
        })
        .collect()
}

fn opcodes(minor: u8) -> Option<RequestOpcodes> {
    request_opcodes(XI_MAJOR, minor)
}

// ---- state effects -------------------------------------------------------

/// Device list (attachment, enabled), properties, last slaves, and the XI1
/// and core mapping state. A denial must leave all of it as allow-all did.
fn xi_effects(f: &NotifyFixture) -> String {
    let devices: Vec<_> = f
        .state
        .xi_devices
        .devices()
        .iter()
        .map(|device| {
            let properties: Vec<_> = device
                .properties
                .iter()
                .map(|(atom, property)| (atom.0, property.data.clone()))
                .collect();
            (
                device.id,
                f.state.xi_devices.attachment(device.id),
                device.enabled,
                properties,
            )
        })
        .collect();
    let overrides: BTreeMap<_, _> = f.state.keymap_overrides.iter().collect();
    let buttons: BTreeMap<_, _> = f.state.xi1_button_map.iter().collect();
    let modifiers: BTreeMap<_, _> = f.state.xi1_modifier_map.iter().collect();
    format!(
        "{:?}",
        (
            devices,
            f.state.xi_last_slave(MASTER_POINTER),
            f.state.xi_last_slave(MASTER_KEYBOARD),
            overrides,
            buttons,
            modifiers,
        )
    )
}

// ---- mapping requests ----------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum XiMappingRequest {
    ChangeDeviceKeyMapping,
    SetDeviceModifierMapping,
    SetDeviceButtonMapping,
    ChangeKeyboardDevice,
}

fn mapping_device(request: XiMappingRequest) -> u16 {
    match request {
        XiMappingRequest::SetDeviceButtonMapping => MASTER_POINTER,
        XiMappingRequest::ChangeDeviceKeyMapping
        | XiMappingRequest::SetDeviceModifierMapping
        | XiMappingRequest::ChangeKeyboardDevice => MASTER_KEYBOARD,
    }
}

fn mapping_event_offset(request: XiMappingRequest) -> u8 {
    match request {
        XiMappingRequest::ChangeKeyboardDevice => crate::xinput::XI_CHANGE_DEVICE_NOTIFY_OFFSET,
        XiMappingRequest::ChangeDeviceKeyMapping
        | XiMappingRequest::SetDeviceModifierMapping
        | XiMappingRequest::SetDeviceButtonMapping => {
            crate::xinput::XI_DEVICE_MAPPING_NOTIFY_OFFSET
        }
    }
}

fn mapping_event(request: XiMappingRequest) -> EventDescription {
    xi1_event(mapping_event_offset(request))
}

/// Minor opcode and body of the request, with the device and the field the site sets.
fn mapping_request_body(request: XiMappingRequest) -> (u8, Vec<u8>) {
    match request {
        XiMappingRequest::ChangeDeviceKeyMapping => {
            let mut body = vec![MASTER_KEYBOARD as u8, 8, 1, 1];
            body.extend_from_slice(&0x0061_u32.to_le_bytes());
            (25, body)
        }
        XiMappingRequest::SetDeviceModifierMapping => {
            let mut body = vec![MASTER_KEYBOARD as u8, 1, 0, 0];
            body.extend_from_slice(&[50, 0, 37, 0, 0, 0, 0, 0]);
            (27, body)
        }
        XiMappingRequest::SetDeviceButtonMapping => (29, vec![2, 1, 0, 0, 2, 0, 0, 0]),
        XiMappingRequest::ChangeKeyboardDevice => (11, vec![MASTER_KEYBOARD as u8, 0, 0, 0]),
    }
}

/// Selects the mapping event for DENIED and ALLOWED (the receivers of every mapping row).
fn select_mapping_receivers(fixture: &mut NotifyFixture, request: XiMappingRequest) {
    let (device, offset) = (mapping_device(request), mapping_event_offset(request));
    select_xi1_class(fixture, DENIED, DENIED_SEQ, device, offset);
    select_xi1_class(fixture, ALLOWED, ALLOWED_SEQ, device, offset);
    denied_big_endian(fixture);
}

/// Issues the request from `issuer` (the sender, or a receiver that is also the originator).
fn issue_mapping_request(fixture: &mut NotifyFixture, issuer: ClientId, request: XiMappingRequest) {
    let (minor, body) = mapping_request_body(request);
    let outcome = fixture
        .request(
            issuer,
            SequenceNumber(ORIGINATOR),
            RequestHeader {
                opcode: XI_MAJOR,
                data: minor,
                length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
            },
            &body,
        )
        .expect("XI mapping request through production dispatcher");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert!(
        crate::core_loop::client_io::failed_writers(&fixture.state.clients).is_empty(),
        "mapping request and Receive denial do not fail a writer"
    );
}

/// Mapping event fields the site sets. DeviceMappingNotify carries the device
/// in byte 1, the request in byte 4 and the first key code in byte 5; DeviceChangeNotify
/// carries the device in byte 1 and the request in byte 8 (after its time).
fn mapping_fields(request: XiMappingRequest) -> FieldPins {
    let event = mapping_event(request);
    let device = (event, 1, vec![mapping_device(request) as u8]);
    match request {
        XiMappingRequest::ChangeKeyboardDevice => vec![device, (event, 8, vec![1])],
        XiMappingRequest::ChangeDeviceKeyMapping => {
            vec![device, (event, 4, vec![1]), (event, 5, vec![8])]
        }
        XiMappingRequest::SetDeviceModifierMapping => vec![device, (event, 4, vec![0])],
        XiMappingRequest::SetDeviceButtonMapping => vec![device, (event, 4, vec![2])],
    }
}

// ---- property events -----------------------------------------------------

const PROPERTY_ATOM_NAME: &str = "yserver-test-xi-property-notify";

fn property_atom(f: &NotifyFixture) -> u32 {
    f.state
        .atoms
        .id_for(PROPERTY_ATOM_NAME)
        .expect("property atom interned by the drive")
        .0
}

fn issue_property_change(fixture: &mut NotifyFixture) {
    let property = fixture.state.atoms.intern(PROPERTY_ATOM_NAME, false);
    let body = xi2_change_property_body(
        XTEST_POINTER,
        crate::xinput::XI_PROP_MODE_REPLACE,
        8,
        property.0,
        crate::xinput::XA_INTEGER.0,
        &[0x5a],
    );
    let outcome = fixture
        .request(
            SENDER,
            SequenceNumber(ORIGINATOR),
            RequestHeader {
                opcode: XI_MAJOR,
                data: 57,
                length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
            },
            &body,
        )
        .expect("XIChangeProperty through production dispatcher");
    assert!(matches!(outcome, RequestOutcome::Handled));
    assert_eq!(
        fixture
            .state
            .xi_devices
            .device(XTEST_POINTER)
            .unwrap()
            .properties[&property]
            .data,
        [0x5a],
        "the property write remains applied"
    );
}

/// A mapping row: `issuer` issues the request; both receivers get the site's copy.
macro_rules! mapping_row {
    ($name:literal, $request:expr, $issuer:expr) => {
        Row {
            name: $name,
            setup: |f| select_mapping_receivers(f, $request),
            drive: |f| issue_mapping_request(f, $issuer, $request),
            expect: |_| {
                receivers(
                    opcodes(mapping_request_body($request).0),
                    EventSubject::Device(mapping_device($request)),
                    mapping_event($request),
                )
            },
            order: Order::PerClient,
            describe: xi_describe,
            fields: |_, _| mapping_fields($request),
            effects: xi_effects,
        }
    };
}

/// A hotplug row: both receivers select the site's form on the child window and get its copy.
macro_rules! hotplug_row {
    ($name:literal, $setup:expr, $drive:expr, $request:expr, $event:expr, $fields:expr) => {
        Row {
            name: $name,
            setup: $setup,
            drive: $drive,
            expect: |_| receivers($request, EventSubject::Window(CHILD_WINDOW), $event()),
            order: Order::PerClient,
            describe: xi_describe,
            fields: $fields,
            effects: xi_effects,
        }
    };
}

// ---- rows: X1–X3 hotplug -------------------------------------------------

/// Presence copy: the change (3 = disabled), the device, and the control word (always 0).
fn presence_fields(order: ClientByteOrder) -> FieldPins {
    vec![
        (presence_event(), 8, vec![3]),
        (presence_event(), 9, vec![POINTER_ID as u8]),
        (presence_event(), 10, enc16(order, 0)),
    ]
}

/// X1 from a request: XIChangeProperty disables the device; presence goes to CHILD.
const X1_REQUEST: Row = hotplug_row!(
    "X1 DevicePresenceNotify from a disable request",
    |f| select_pair(f, select_presence),
    disable_pointer,
    opcodes(57),
    presence_event,
    |_, order| presence_fields(order)
);

/// X1 from server work: no request; the facet is disabled and published directly.
const X1_SERVER_WORK: Row = hotplug_row!(
    "X1 DevicePresenceNotify from server work",
    |f| select_pair(f, select_presence),
    |f| {
        assert!(f.state.xi_set_facet_client_disabled(POINTER_ID, true));
        crate::xinput::hotplug::publish_facet_disabled(&mut f.state, POINTER_ID);
    },
    None,
    presence_event,
    |_, order| presence_fields(order)
);

const X2_HIERARCHY: Row = hotplug_row!(
    "X2 HierarchyChanged from a disable request",
    |f| select_pair(f, select_hierarchy),
    disable_pointer,
    opcodes(57),
    hierarchy_event,
    // Flags word of the header, and the changed device's record (the last of five,
    // at byte 80) with its flags word at byte 88.
    |_, order| {
        vec![
            (hierarchy_event(), 16, enc32(order, 128)),
            (hierarchy_event(), 80, enc16(order, POINTER_ID)),
            (hierarchy_event(), 88, enc32(order, 128)),
        ]
    }
);

const X3_DEVICE_CHANGED: Row = hotplug_row!(
    "X3 DeviceChanged from a slave switch",
    |f| select_pair(f, select_master_device_changed),
    slave_switch,
    None,
    device_changed_event,
    |f, order| {
        let slave = f
            .state
            .xi_last_slave(MASTER_POINTER)
            .expect("slave switch recorded");
        vec![
            (device_changed_event(), 10, enc16(order, MASTER_POINTER)),
            (device_changed_event(), 18, enc16(order, slave)),
            // reason: XI_SLAVE_SWITCH = 1.
            (device_changed_event(), 20, vec![1]),
        ]
    }
);

// ---- rows: X5–X8 mapping -------------------------------------------------

/// X5: the sender changes the master keyboard's keymap; both receivers get the copy.
const X5_KEY_MAP_FANOUT: Row = mapping_row!(
    "X5 DeviceMappingNotify fanout from ChangeDeviceKeyMapping",
    XiMappingRequest::ChangeDeviceKeyMapping,
    SENDER
);

/// X5b: the XKB key-map change emits the XI1 copy; server work, no request.
const X5B_XKB_KEY_MAP: Row = Row {
    name: "X5b DeviceMappingNotify after an XKB key-map change",
    setup: |f| select_mapping_receivers(f, XiMappingRequest::ChangeDeviceKeyMapping),
    drive: |f| {
        crate::core_loop::xkb_select::send_legacy_map_notify(
            &mut f.state,
            crate::core_loop::xkb_select::LegacyCause::MapNotify,
            0x0002,
            8,
            1,
        );
    },
    expect: |_| {
        receivers(
            None,
            EventSubject::Device(MASTER_KEYBOARD),
            mapping_event(XiMappingRequest::ChangeDeviceKeyMapping),
        )
    },
    order: Order::PerClient,
    describe: xi_describe,
    fields: |_, _| mapping_fields(XiMappingRequest::ChangeDeviceKeyMapping),
    effects: xi_effects,
};

/// X6: the sender changes the keyboard device; both receivers get ChangeDeviceNotify.
const X6_CHANGE_DEVICE_FANOUT: Row = mapping_row!(
    "X6 ChangeDeviceNotify fanout from ChangeKeyboardDevice",
    XiMappingRequest::ChangeKeyboardDevice,
    SENDER
);

/// X7a (key map): DENIED is the originator, so its inline copy is checked as well.
const X7A_KEY_MAP_ORIGINATOR: Row = mapping_row!(
    "X7a originator DeviceMappingNotify, ChangeDeviceKeyMapping",
    XiMappingRequest::ChangeDeviceKeyMapping,
    DENIED
);

/// X7a (button map): the originator's inline copy follows the reply.
const X7A_BUTTON_MAP_ORIGINATOR: Row = mapping_row!(
    "X7a originator DeviceMappingNotify, SetDeviceButtonMapping",
    XiMappingRequest::SetDeviceButtonMapping,
    DENIED
);

/// X7b: the modifier-map write runs before the core MappingNotify and the reply.
const X7B_MODIFIER_MAP_ORIGINATOR: Row = mapping_row!(
    "X7b originator DeviceMappingNotify, SetDeviceModifierMapping",
    XiMappingRequest::SetDeviceModifierMapping,
    DENIED
);

/// X8: the originator's ChangeDeviceNotify is inline; the core MappingNotify and reply stay.
const X8_CHANGE_DEVICE_ORIGINATOR: Row = mapping_row!(
    "X8 originator ChangeDeviceNotify from ChangeKeyboardDevice",
    XiMappingRequest::ChangeKeyboardDevice,
    DENIED
);

// ---- rows: X9 and X10 property events -------------------------------------

/// X9 (XI2 PropertyEvent) and X10 (XI1 DevicePropertyNotify) from one XIChangeProperty.
/// Both receivers select both forms, so each trace is [X9 call, X10 call].
const X9_X10_PROPERTY: Row = Row {
    name: "X9+X10 PropertyEvent and DevicePropertyNotify on a device property",
    setup: |f| {
        denied_big_endian(f);
        for (client, sequence) in [(DENIED, DENIED_SEQ), (ALLOWED, ALLOWED_SEQ)] {
            select_xi2_property_event(f, client, sequence);
            select_xi1_class(
                f,
                client,
                sequence,
                XTEST_POINTER,
                crate::xinput::XI_DEVICE_PROPERTY_NOTIFY_OFFSET,
            );
        }
    },
    drive: issue_property_change,
    expect: |_| {
        let x1 = xi1_event(crate::xinput::XI_DEVICE_PROPERTY_NOTIFY_OFFSET);
        [DENIED, ALLOWED]
            .into_iter()
            .flat_map(|client| {
                [xi2_property_event(), x1].map(|event| ExpectedReceive {
                    client,
                    request: opcodes(57),
                    subject: EventSubject::Device(XTEST_POINTER),
                    events: vec![event],
                })
            })
            .collect()
    },
    order: Order::PerClient,
    describe: xi_describe,
    fields: |f, order| {
        let atom = property_atom(f);
        let x1 = xi1_event(crate::xinput::XI_DEVICE_PROPERTY_NOTIFY_OFFSET);
        vec![
            (xi2_property_event(), 10, enc16(order, XTEST_POINTER)),
            (xi2_property_event(), 16, enc32(order, atom)),
            (xi2_property_event(), 20, vec![1]), // PropertyCreated
            (x1, 1, vec![0]),                    // state: NewValue
            (x1, 8, enc32(order, atom)),
            (x1, 31, vec![XTEST_POINTER as u8]),
        ]
    },
    effects: xi_effects,
};

const ROWS: &[Row] = &[
    X1_REQUEST,
    X1_SERVER_WORK,
    X2_HIERARCHY,
    X3_DEVICE_CHANGED,
    X5_KEY_MAP_FANOUT,
    X5B_XKB_KEY_MAP,
    X6_CHANGE_DEVICE_FANOUT,
    X7A_KEY_MAP_ORIGINATOR,
    X7A_BUTTON_MAP_ORIGINATOR,
    X7B_MODIFIER_MAP_ORIGINATOR,
    X8_CHANGE_DEVICE_ORIGINATOR,
    X9_X10_PROPERTY,
];

#[test]
fn receive_xi_sites() {
    for row in ROWS {
        check_row(row);
    }
}

// ---- focused -------------------------------------------------------------

fn multiset(calls: &[ExpectedReceive]) -> Vec<String> {
    let mut keys: Vec<String> = calls.iter().map(|call| format!("{call:?}")).collect();
    keys.sort();
    keys
}

struct PairEmitter {
    name: &'static str,
    select: Select,
    drive: fn(&mut NotifyFixture),
    event: EventDescription,
    request: Option<RequestOpcodes>,
    /// Whether the emitter's frames carry class blocks to walk (X3).
    class_blocks: bool,
}

/// One client selects the root and the child window. Denies the FIRST Receive
/// check for that client (whichever window the emitter's map order visits
/// first). Returns the Receive trace, the client's bytes and the end state.
fn pair_run(emitter: &PairEmitter, deny_first: bool) -> (Vec<ExpectedReceive>, Vec<u8>, String) {
    let (mut fixture, _) = hotplug_fixture();
    denied_big_endian(&mut fixture);
    (emitter.select)(&mut fixture, DENIED, DENIED_SEQ, ROOT_WINDOW);
    (emitter.select)(&mut fixture, DENIED, DENIED_SEQ, CHILD_WINDOW);
    for client in [SENDER, DENIED, ALLOWED] {
        fixture.drain(client);
    }
    let seen = Arc::new(AtomicUsize::new(0));
    let calls = fixture.install_policy(move |_, call| {
        if deny_first
            && call.hook == ExtensionHook::Receive
            && call.client == DENIED
            && seen.fetch_add(1, Ordering::SeqCst) == 0
        {
            DENY
        } else {
            Decision::Allow
        }
    });
    (emitter.drive)(&mut fixture);
    let trace = receive_trace(emitter.name, "policy", &calls.lock().unwrap());
    (trace, fixture.drain(DENIED), xi_effects(&fixture))
}

/// X1, X2 and X3 each loop over windows: denying one (client, window) pair drops
/// that copy only, and the other window's copy still arrives. Map order inside one
/// client varies, so the checks are compared as a multiset.
#[test]
fn receive_xi_pair_loops_drop_only_the_denied_window() {
    let emitters = [
        PairEmitter {
            name: "X1 presence",
            select: select_presence,
            drive: disable_pointer,
            event: presence_event(),
            request: opcodes(57),
            class_blocks: false,
        },
        PairEmitter {
            name: "X2 hierarchy",
            select: select_hierarchy,
            drive: disable_pointer,
            event: hierarchy_event(),
            request: opcodes(57),
            class_blocks: false,
        },
        PairEmitter {
            name: "X3 DeviceChanged",
            select: select_master_device_changed,
            drive: slave_switch,
            event: device_changed_event(),
            request: None,
            class_blocks: true,
        },
    ];
    for emitter in &emitters {
        let root = ExpectedReceive {
            client: DENIED,
            request: emitter.request,
            subject: EventSubject::Window(ROOT_WINDOW),
            events: vec![emitter.event],
        };
        let child = ExpectedReceive {
            subject: EventSubject::Window(CHILD_WINDOW),
            ..root.clone()
        };
        let expected = [root, child];

        let (allow_trace, allow_bytes, allow_effects) = pair_run(emitter, false);
        assert_eq!(
            multiset(&allow_trace),
            multiset(&expected),
            "{}: one check per (client, window)",
            emitter.name
        );
        let allow_frames = split_frames(&allow_bytes, ClientByteOrder::BigEndian);
        assert_eq!(allow_frames.len(), 2, "{}: allow-all copies", emitter.name);
        if emitter.class_blocks {
            for frame in &allow_frames {
                assert_class_blocks_walk(frame, ClientByteOrder::BigEndian);
            }
        }

        let (deny_trace, deny_bytes, deny_effects) = pair_run(emitter, true);
        assert_eq!(
            multiset(&deny_trace),
            multiset(&expected),
            "{}: denial still checks both windows",
            emitter.name
        );
        assert_eq!(
            split_frames(&deny_bytes, ClientByteOrder::BigEndian),
            vec![allow_frames[0]],
            "{}: the second pair's copy still arrives, the first is dropped",
            emitter.name
        );
        assert_eq!(
            deny_effects, allow_effects,
            "{}: denial leaves the device state as allow-all left it",
            emitter.name
        );
    }
}

/// X4: the bootstrap emits one DeviceChanged per master, in master order. Denying the
/// first master's copy leaves the second; the calls, the order and the reply are unchanged.
#[test]
fn receive_xi_bootstrap_drops_only_the_denied_master() {
    let device_changed = |client| ExpectedReceive {
        client,
        request: opcodes(46),
        subject: EventSubject::Window(ROOT_WINDOW),
        events: vec![device_changed_event()],
    };
    let expected = vec![device_changed(DENIED), device_changed(DENIED)];
    let run = |deny_first: bool| {
        let (mut fixture, pointer_id, keyboard_id) = bootstrap_device_changed_fixture();
        assert_eq!(pointer_id, POINTER_ID);
        denied_big_endian(&mut fixture);
        let seen = Arc::new(AtomicUsize::new(0));
        let calls = fixture.install_policy(move |_, call| {
            if deny_first
                && call.hook == ExtensionHook::Receive
                && call.client == DENIED
                && seen.fetch_add(1, Ordering::SeqCst) == 0
            {
                DENY
            } else {
                Decision::Allow
            }
        });
        select_device_changed(&mut fixture, DENIED, DENIED_SEQ, ROOT_WINDOW, 0);
        assert!(
            fixture.state.clients[&DENIED.0]
                .xi2_masks
                .get(&(ROOT_WINDOW, 0))
                == Some(&u64::from(crate::xinput::XI2_DEVICE_CHANGED_MASK)),
            "XISelectEvents installs its selection under every policy"
        );
        let trace = receive_trace("bootstrap", "policy", &calls.lock().unwrap());
        (trace, fixture.drain(DENIED), keyboard_id)
    };

    let (allow_trace, allow_bytes, keyboard_id) = run(false);
    assert_eq!(
        allow_trace, expected,
        "two checks, master order, ROOT subject"
    );
    let allow_frames = split_frames(&allow_bytes, ClientByteOrder::BigEndian);
    assert_eq!(allow_frames.len(), 2);
    for frame in &allow_frames {
        assert_class_blocks_walk(frame, ClientByteOrder::BigEndian);
    }
    for (frame, (master, slave)) in allow_frames
        .iter()
        .zip([(MASTER_POINTER, POINTER_ID), (MASTER_KEYBOARD, keyboard_id)])
    {
        assert_eq!(read_u16(&frame[10..12], ClientByteOrder::BigEndian), master);
        assert_eq!(read_u16(&frame[18..20], ClientByteOrder::BigEndian), slave);
    }

    let (deny_trace, deny_bytes, _) = run(true);
    assert_eq!(deny_trace, expected, "both masters are still checked");
    assert_eq!(
        split_frames(&deny_bytes, ClientByteOrder::BigEndian),
        vec![allow_frames[1]],
        "the keyboard copy is the one that arrives"
    );
}

/// The class blocks after the 32-byte XI2 header are a well-formed list in the
/// client's byte order: `num_classes` (header bytes 16..18) blocks, each sized by
/// its own length field (class bytes 2..4, in 4-byte units), filling the frame.
fn assert_class_blocks_walk(frame: &[u8], order: ClientByteOrder) {
    let num_classes = read_u16(&frame[16..18], order);
    let mut offset = 32;
    for _ in 0..num_classes {
        assert!(
            offset + 4 <= frame.len(),
            "class block at {offset} runs past the frame"
        );
        let units = usize::from(read_u16(&frame[offset + 2..offset + 4], order));
        assert!(units > 0, "class block at {offset} has no length");
        offset += 4 * units;
    }
    assert_eq!(
        offset,
        frame.len(),
        "{num_classes} class blocks fill the frame in the client's byte order"
    );
}

/// The bootstrap fixture: the touchpad as the pointer slave, and a keyboard source.
fn bootstrap_device_changed_fixture() -> (NotifyFixture, u16, u16) {
    let mut fixture = NotifyFixture::new();
    let pointer_id = seed_pointer_for_t3(&mut fixture.state);
    let (_, keyboard_id) = xi_dynamic_grab_source(
        &mut fixture.state,
        0x4b45_5942,
        true,
        false,
        "Access test keyboard",
    );
    assert!(
        fixture
            .state
            .xi_record_last_slave(MASTER_POINTER, pointer_id)
    );
    assert!(
        fixture
            .state
            .xi_record_last_slave(MASTER_KEYBOARD, keyboard_id)
    );
    fixture.state.start_instant = std::time::Instant::now() + Duration::from_secs(30);
    for client in [SENDER, DENIED, ALLOWED] {
        fixture.drain(client);
    }
    (fixture, pointer_id, keyboard_id)
}

/// Mapping replies and events: each stream as (type byte, sequence) in production
/// order, with no policy installed. Pins the orders `control.rs` produces. The
/// receivers get the originator's event kinds minus the reply, on their own sequence.
#[test]
fn receive_xi_mapping_no_policy_order_matches_control() {
    const CORE_MAPPING_NOTIFY: u8 = 34;
    const REPLY: u8 = 1;
    let xi_mapping = crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_MAPPING_NOTIFY_OFFSET;
    // (request, the originator's (type byte, sequence) stream in production order).
    let cases = [
        (
            XiMappingRequest::SetDeviceButtonMapping,
            // Reply first, then the originator's inline copy.
            vec![(REPLY, ORIGINATOR), (xi_mapping, ORIGINATOR)],
        ),
        (
            XiMappingRequest::ChangeDeviceKeyMapping,
            // Core MappingNotify, then the XI copy.
            vec![(CORE_MAPPING_NOTIFY, ORIGINATOR), (xi_mapping, ORIGINATOR)],
        ),
        (
            XiMappingRequest::SetDeviceModifierMapping,
            // XI copy, core MappingNotify, then the reply.
            vec![
                (xi_mapping, ORIGINATOR),
                (CORE_MAPPING_NOTIFY, ORIGINATOR),
                (REPLY, ORIGINATOR),
            ],
        ),
    ];
    for (request, originator) in cases {
        let receiver = |sequence: u16| -> Vec<(u8, u16)> {
            originator
                .iter()
                .filter(|(byte, _)| *byte != REPLY)
                .map(|(byte, _)| (*byte, sequence))
                .collect()
        };
        let expected = [
            originator.clone(),
            receiver(DENIED_SEQ),
            receiver(ALLOWED_SEQ),
        ];

        let mut fixture = NotifyFixture::new();
        fixture.state.start_instant = std::time::Instant::now() + Duration::from_secs(30);
        select_xi1_class(
            &mut fixture,
            SENDER,
            ORIGINATOR,
            mapping_device(request),
            mapping_event_offset(request),
        );
        select_mapping_receivers(&mut fixture, request);
        for client in [SENDER, DENIED, ALLOWED] {
            fixture.drain(client);
        }
        issue_mapping_request(&mut fixture, SENDER, request);
        for (client, want) in [SENDER, DENIED, ALLOWED].into_iter().zip(expected) {
            let order = fixture.state.clients[&client.0].byte_order;
            let bytes = fixture.drain(client);
            let got: Vec<(u8, u16)> = split_frames(&bytes, order)
                .iter()
                .map(|frame| (frame[0], read_u16(&frame[2..4], order)))
                .collect();
            assert_eq!(got, want, "{request:?}: {client:?} stream");
        }
    }
}

/// XTEST DeviceChanged (`emit_xi2_device_changed_slave_pointer`) has no production
/// caller, so this test calls it directly; the named exception to the entries rule.
#[test]
fn receive_xtest_device_changed_checks_root_selectors() {
    let mut fixture = NotifyFixture::new();
    fixture.state.randr.screen_width = 800;
    fixture.state.randr.screen_height = 600;
    fixture.state.start_instant = std::time::Instant::now() + Duration::from_secs(30);
    denied_big_endian(&mut fixture);
    select_device_changed(&mut fixture, DENIED, DENIED_SEQ, ROOT_WINDOW, XTEST_POINTER);
    select_device_changed(
        &mut fixture,
        ALLOWED,
        ALLOWED_SEQ,
        ROOT_WINDOW,
        XTEST_POINTER,
    );
    for client in [SENDER, DENIED, ALLOWED] {
        fixture.drain(client);
    }
    let calls = fixture.install_policy(|_, call| {
        if call.hook == ExtensionHook::Receive && call.client == DENIED {
            DENY
        } else {
            Decision::Allow
        }
    });
    let before = xi_effects(&fixture);
    assert!(
        crate::core_loop::fanout::emit_xi2_device_changed_slave_pointer(&mut fixture.state, 137)
            .is_empty(),
        "policy denial is not a transport disconnect"
    );
    assert_eq!(
        xi_effects(&fixture),
        before,
        "denial leaves the device state unchanged"
    );
    assert!(
        crate::core_loop::client_io::failed_writers(&fixture.state.clients).is_empty(),
        "denial does not fail a writer"
    );
    let root = |client| ExpectedReceive {
        client,
        request: None,
        subject: EventSubject::Window(ROOT_WINDOW),
        events: vec![device_changed_event()],
    };
    assert_eq!(
        multiset(&receive_trace(
            "XTEST DeviceChanged",
            "policy",
            &calls.lock().unwrap()
        )),
        multiset(&[root(DENIED), root(ALLOWED)]),
        "the root selector of each receiver is checked"
    );
    assert!(
        fixture.drain(DENIED).is_empty(),
        "denied receiver gets nothing"
    );
    let allowed = fixture.drain(ALLOWED);
    let frames = split_frames(&allowed, ClientByteOrder::LittleEndian);
    assert_eq!(frames.len(), 1, "the other receiver gets its frame");
    assert_eq!(
        read_u16(&frames[0][2..4], ClientByteOrder::LittleEndian),
        ALLOWED_SEQ
    );
    assert_eq!(frames[0][0], 35);
    assert_eq!(
        read_u16(&frames[0][8..10], ClientByteOrder::LittleEndian),
        1
    );
}

// ---- literal hierarchy frame, pinned for the support runner's self-tests ----

pub(super) fn literal_hierarchy_disabled(sequence: u16) -> Vec<u8> {
    literal_hierarchy_disabled_with_order(sequence, ClientByteOrder::LittleEndian)
}

fn literal_hierarchy_disabled_with_order(sequence: u16, order: ClientByteOrder) -> Vec<u8> {
    let mut bytes = vec![35, XI_MAJOR];
    append_event_u16(&mut bytes, order, sequence);
    append_event_u32(&mut bytes, order, 15); // five 12-byte device records
    append_event_u16(&mut bytes, order, 11); // XI_HierarchyChanged
    append_event_u16(&mut bytes, order, 0); // XIAllDevices
    append_event_u32(&mut bytes, order, 0); // zero timestamp
    append_event_u32(&mut bytes, order, 128); // XI_DeviceDisabled
    append_event_u16(&mut bytes, order, 5);
    bytes.extend_from_slice(&[0; 10]); // header padding
    // Master pointer: attached to its paired master keyboard.
    append_hierarchy_record(&mut bytes, order, 2, 3, 1, true, 0);
    // Master keyboard: attached to its paired master pointer.
    append_hierarchy_record(&mut bytes, order, 3, 2, 2, true, 0);
    // Virtual XTEST pointer.
    append_hierarchy_record(&mut bytes, order, 4, 2, 3, true, 0);
    // Virtual XTEST keyboard.
    append_hierarchy_record(&mut bytes, order, 5, 3, 4, true, 0);
    // Disabled physical pointer facet (the changed device).
    append_hierarchy_record(&mut bytes, order, 6, 2, 3, false, 128);
    bytes
}

fn append_hierarchy_record(
    bytes: &mut Vec<u8>,
    order: ClientByteOrder,
    device_id: u16,
    attachment: u16,
    use_: u8,
    enabled: bool,
    flags: u32,
) {
    append_event_u16(bytes, order, device_id);
    append_event_u16(bytes, order, attachment);
    bytes.extend_from_slice(&[use_, u8::from(enabled)]);
    bytes.extend_from_slice(&[0; 2]);
    append_event_u32(bytes, order, flags);
}
