use super::{
    extensions::{ExtensionHook, RecordedExtensionCheck, RecordingExtensionPolicy},
    *,
};
use crate::{
    access::{Decision, DenyError, EventDescription, EventSubject, RequestOpcodes},
    backend::recording::RecordingBackend,
};
use std::{
    collections::{BTreeMap, HashMap},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};
use yserver_protocol::x11::{ClientByteOrder, ClientId, CreateWindowRequest, read_u32};

pub(super) type Streams = Vec<(ClientId, Vec<u8>)>;

pub(super) const NOTIFY_SENDER: ClientId = ClientId(1);
pub(crate) const NOTIFY_RECEIVER_DENIED: ClientId = ClientId(2);
pub(super) const NOTIFY_RECEIVER_ALLOWED: ClientId = ClientId(3);
pub(super) const NOTIFY_WINDOW: ResourceId = ResourceId(0x0051_0001);
pub(super) const PROPERTY_CHANGE_MASK: u32 = 1 << 22;

pub(super) fn literal_event_header(
    event_type: u8,
    detail: u8,
    sequence: u16,
    order: ClientByteOrder,
) -> Vec<u8> {
    let mut event = vec![event_type, detail];
    append_event_u16(&mut event, order, sequence);
    event
}

pub(super) fn append_event_u16(event: &mut Vec<u8>, order: ClientByteOrder, value: u16) {
    match order {
        ClientByteOrder::LittleEndian => event.extend_from_slice(&value.to_le_bytes()),
        ClientByteOrder::BigEndian => event.extend_from_slice(&value.to_be_bytes()),
    }
}

pub(super) fn append_event_u32(event: &mut Vec<u8>, order: ClientByteOrder, value: u32) {
    match order {
        ClientByteOrder::LittleEndian => event.extend_from_slice(&value.to_le_bytes()),
        ClientByteOrder::BigEndian => event.extend_from_slice(&value.to_be_bytes()),
    }
}

pub(super) fn finish_literal_event(mut event: Vec<u8>) -> Vec<u8> {
    assert!(event.len() <= 32, "core event fields fit one frame");
    event.resize(32, 0);
    event
}

pub(crate) struct NotifyFixture {
    pub(crate) state: ServerState,
    pub(crate) backend: RecordingBackend,
    pub(super) peers: HashMap<u32, UnixStream>,
}

pub(super) fn create_notify_window(
    fixture: &mut NotifyFixture,
    owner: ClientId,
    window: ResourceId,
    width: u16,
    height: u16,
) {
    fixture.state.resources.create_window(
        owner,
        CreateWindowRequest {
            depth: 24,
            window,
            parent: crate::resources::ROOT_WINDOW,
            width,
            height,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
}

impl NotifyFixture {
    pub(crate) fn new() -> Self {
        let mut state = ServerState::new();
        let peers = [
            NOTIFY_SENDER,
            NOTIFY_RECEIVER_DENIED,
            NOTIFY_RECEIVER_ALLOWED,
        ]
        .into_iter()
        .map(|client| (client.0, install_client(&mut state, client.0)))
        .collect();
        Self {
            state,
            backend: RecordingBackend::new(),
            peers,
        }
    }

    pub(crate) fn request(
        &mut self,
        client: ClientId,
        sequence: SequenceNumber,
        header: RequestHeader,
        body: &[u8],
    ) -> io::Result<RequestOutcome> {
        process_request(
            &mut self.state,
            &mut self.backend,
            client,
            sequence,
            header,
            body,
            None,
        )
    }

    pub(super) fn dispatch(
        &mut self,
        client: ClientId,
        sequence: u16,
        major: u8,
        minor: u8,
        body: &[u8],
    ) {
        self.request(
            client,
            SequenceNumber(sequence),
            RequestHeader {
                opcode: major,
                data: minor,
                length_units: u32::try_from((4 + body.len()).div_ceil(4)).unwrap(),
            },
            body,
        )
        .expect("request through production dispatcher");
    }

    pub(crate) fn drain(&mut self, client: ClientId) -> Vec<u8> {
        let peer = self.peers.get_mut(&client.0).expect("fixture client peer");
        read_all_or_buffered(&mut self.state, client.0, peer)
    }

    pub(crate) fn install_policy(
        &mut self,
        decide: impl Fn(usize, &RecordedExtensionCheck) -> Decision + Send + Sync + 'static,
    ) -> Arc<Mutex<Vec<RecordedExtensionCheck>>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        self.state
            .install_access_policy(Arc::new(RecordingExtensionPolicy::custom(
                Arc::clone(&calls),
                "",
                decide,
            )));
        calls
    }
}

pub(super) fn property_change_body(window: ResourceId, property: AtomId, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(20 + data.len().div_ceil(4) * 4);
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&property.0.to_le_bytes());
    body.extend_from_slice(&31_u32.to_le_bytes()); // STRING
    body.extend_from_slice(&[8, 0, 0, 0]);
    body.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    body.extend_from_slice(data);
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    body
}

pub(super) fn select_property_change(fixture: &mut NotifyFixture) {
    fixture.state.resources.create_window(
        NOTIFY_RECEIVER_DENIED,
        yserver_protocol::x11::CreateWindowRequest {
            depth: 24,
            window: NOTIFY_WINDOW,
            parent: crate::resources::ROOT_WINDOW,
            width: 100,
            height: 100,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
    for client in [NOTIFY_RECEIVER_DENIED, NOTIFY_RECEIVER_ALLOWED] {
        fixture
            .state
            .clients
            .get_mut(&client.0)
            .expect("fixture client")
            .event_masks
            .insert(NOTIFY_WINDOW, PROPERTY_CHANGE_MASK);
    }
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_DENIED.0)
        .expect("denied receiver")
        .byte_order = ClientByteOrder::BigEndian;
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_DENIED.0)
        .expect("denied receiver")
        .last_sequence
        .store(0x1234, std::sync::atomic::Ordering::Relaxed);
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_ALLOWED.0)
        .expect("allowed receiver")
        .byte_order = ClientByteOrder::LittleEndian;
    fixture
        .state
        .clients
        .get_mut(&NOTIFY_RECEIVER_ALLOWED.0)
        .expect("allowed receiver")
        .last_sequence
        .store(0x5678, std::sync::atomic::Ordering::Relaxed);
    // Fix PropertyNotify's timestamp at zero for literal wire assertions.
    fixture.state.start_instant = std::time::Instant::now() + std::time::Duration::from_secs(30);
}

pub(super) fn run_property_change(
    fixture: &mut NotifyFixture,
    sequence: u16,
    property: AtomId,
    data: &[u8],
) -> RequestOutcome {
    fixture
        .request(
            NOTIFY_SENDER,
            SequenceNumber(sequence),
            RequestHeader {
                opcode: 18,
                data: 0,
                length_units: u32::try_from(
                    (4 + property_change_body(NOTIFY_WINDOW, property, data).len()) / 4,
                )
                .unwrap(),
            },
            &property_change_body(NOTIFY_WINDOW, property, data),
        )
        .expect("ChangeProperty through production dispatcher")
}

pub(super) fn literal_property_notify(
    order: ClientByteOrder,
    sequence: u16,
    property: AtomId,
) -> Vec<u8> {
    let mut bytes = vec![28, 0]; // PropertyNotify, detail
    match order {
        ClientByteOrder::LittleEndian => {
            bytes.extend_from_slice(&sequence.to_le_bytes());
            bytes.extend_from_slice(&NOTIFY_WINDOW.0.to_le_bytes());
            bytes.extend_from_slice(&property.0.to_le_bytes());
        }
        ClientByteOrder::BigEndian => {
            bytes.extend_from_slice(&sequence.to_be_bytes());
            bytes.extend_from_slice(&NOTIFY_WINDOW.0.to_be_bytes());
            bytes.extend_from_slice(&property.0.to_be_bytes());
        }
    }
    bytes.extend_from_slice(&[0; 20]); // timestamp, state, and pad
    bytes
}

pub(super) const fn request_opcodes(major: u8, minor: u8) -> Option<RequestOpcodes> {
    Some(RequestOpcodes { major, minor })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExpectedReceive {
    pub(super) client: ClientId,
    pub(super) request: Option<RequestOpcodes>,
    pub(super) subject: EventSubject,
    pub(super) events: Vec<EventDescription>,
}

pub(crate) fn expected_receive(
    client: ClientId,
    request: Option<RequestOpcodes>,
    subject: EventSubject,
    event: EventDescription,
) -> ExpectedReceive {
    ExpectedReceive {
        client,
        request,
        subject,
        events: vec![event],
    }
}

pub(crate) fn receive_trace(
    name: &str,
    mode: &str,
    calls: &[RecordedExtensionCheck],
) -> Vec<ExpectedReceive> {
    calls
        .iter()
        .filter(|call| call.hook == ExtensionHook::Receive)
        .map(|call| ExpectedReceive {
            client: call.client,
            request: call.request,
            subject: call
                .receive
                .unwrap_or_else(|| panic!("{name} [{mode}]: Receive call has no subject")),
            events: call
                .events
                .clone()
                .unwrap_or_else(|| panic!("{name} [{mode}]: Receive call has no event list")),
        })
        .collect()
}

// ---- shared Receive row runner -------------------------------------------

pub(super) const DENY: Decision = Decision::Deny(DenyError {
    code: yserver_protocol::x11::error::BAD_ACCESS,
    value: 0,
});

/// How a row compares the recorded Receive trace with its `expect`.
#[derive(Clone, Copy)]
pub(super) enum Order {
    /// Whole trace, in call order: production sorts the calls, or the row derives the order.
    Total,
    /// Calls grouped by client: order is checked within one client, not across clients.
    PerClient,
    /// As `PerClient`, over the recorded calls the filter keeps. For a row whose drive
    /// also makes calls this row does not pin (for example natural pointer copies).
    PerClientOnly(fn(&ExpectedReceive) -> bool),
}

/// `(description, byte offset, bytes)` pins of a row's fields.
pub(super) type FieldPins = Vec<(EventDescription, usize, Vec<u8>)>;

/// One site, driven through its production entry under three policy modes
/// (no policy, allow-all, deny every Receive for `NOTIFY_RECEIVER_DENIED`).
pub(super) struct Row {
    pub(super) name: &'static str,
    pub(super) setup: fn(&mut NotifyFixture),
    pub(super) drive: fn(&mut NotifyFixture),
    /// Receive calls the site makes; evaluated after the drive, so it may read fixture ids.
    pub(super) expect: fn(&NotifyFixture) -> Vec<ExpectedReceive>,
    pub(super) order: Order,
    /// Describes the frames this row checks.
    pub(super) describe: fn(&NotifyFixture, ClientByteOrder, &[u8]) -> Option<EventDescription>,
    /// `(description, byte offset, bytes)`: fields the site chooses, pinned on each checked
    /// frame of that description, in the recipient's byte order.
    pub(super) fields: fn(&NotifyFixture, ClientByteOrder) -> FieldPins,
    /// End state a Receive denial must leave as allow-all left it.
    pub(super) effects: fn(&NotifyFixture) -> String,
}

impl Row {
    /// The row compares only the calls `keep` selects, grouped by client.
    pub(super) const fn only_calls(mut self, keep: fn(&ExpectedReceive) -> bool) -> Self {
        self.order = Order::PerClientOnly(keep);
        self
    }
}

/// Splits one client's stream into frames: 32 bytes each, except replies
/// (type 1) and GenericEvents (type 35), whose length in the client's byte
/// order gives `32 + 4 * length`.
pub(super) fn split_frames(bytes: &[u8], order: ClientByteOrder) -> Vec<&[u8]> {
    let mut frames = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let size = if rest[0] == 1 || (rest[0] & 0x7f) == 35 {
            let length = read_u32(order, &rest[4..8]);
            32 + 4 * usize::try_from(length).unwrap()
        } else {
            32
        };
        assert!(size <= rest.len(), "truncated event frame");
        let (frame, tail) = rest.split_at(size);
        frames.push(frame);
        rest = tail;
    }
    frames
}

pub(super) fn by_client(calls: &[ExpectedReceive]) -> BTreeMap<u32, Vec<ExpectedReceive>> {
    let mut grouped: BTreeMap<u32, Vec<ExpectedReceive>> = BTreeMap::new();
    for call in calls {
        grouped.entry(call.client.0).or_default().push(call.clone());
    }
    grouped
}

/// Little-endian or big-endian encoding of one 16-bit field, for pinned frame bytes.
pub(super) fn enc16(order: ClientByteOrder, value: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    append_event_u16(&mut bytes, order, value);
    bytes
}

/// Encoding of one 32-bit field, in `order`, for pinned frame bytes.
pub(super) fn enc32(order: ClientByteOrder, value: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    append_event_u32(&mut bytes, order, value);
    bytes
}

/// Decoding of one 16-bit field of a frame in `order`; the reader of `enc16`.
pub(super) fn dec16(bytes: &[u8], order: ClientByteOrder) -> u16 {
    let bytes: [u8; 2] = bytes.try_into().expect("u16 field bytes");
    match order {
        ClientByteOrder::LittleEndian => u16::from_le_bytes(bytes),
        ClientByteOrder::BigEndian => u16::from_be_bytes(bytes),
    }
}

/// Decoding of one 32-bit field of a frame in `order`; the reader of `enc32`.
pub(super) fn dec32(bytes: &[u8], order: ClientByteOrder) -> u32 {
    let bytes: [u8; 4] = bytes.try_into().expect("u32 field bytes");
    match order {
        ClientByteOrder::LittleEndian => u32::from_le_bytes(bytes),
        ClientByteOrder::BigEndian => u32::from_be_bytes(bytes),
    }
}

/// Decodes the event type and GenericEvent header once for the notification
/// rows shared by the extension and Present tests.
pub(super) fn event_frame_matches(
    frame: &[u8],
    order: ClientByteOrder,
    description: EventDescription,
) -> bool {
    let wire_type = frame[0] & 0x7f;
    if wire_type != description.type_code {
        return false;
    }
    if wire_type != 35 {
        return true;
    }
    match (description.extension, frame.get(1), frame.get(8..10)) {
        (Some(expected), Some(major), Some(event_type)) => {
            *major == expected.major_opcode && dec16(event_type, order) == expected.event_type
        }
        _ => false,
    }
}

/// Decode Present GenericEvents from one client stream into `(event_type, eid, bytes)`.
pub(super) fn present_frames(bytes: &[u8], order: ClientByteOrder) -> Vec<(u16, u32, &[u8])> {
    split_frames(bytes, order)
        .into_iter()
        .map(|frame| {
            assert_eq!(
                frame[0] & 0x7f,
                35,
                "Present stream frame is a GenericEvent"
            );
            assert_eq!(frame[1], 145, "GenericEvent belongs to Present");
            (
                dec16(&frame[8..10], order),
                dec32(&frame[12..16], order),
                frame,
            )
        })
        .collect()
}

fn assert_row_trace(
    name: &str,
    order: Order,
    expected: &[ExpectedReceive],
    actual: &[ExpectedReceive],
    mode: &str,
) {
    match order {
        Order::Total => assert_eq!(actual, expected, "{name} [{mode}]: Receive calls"),
        Order::PerClient | Order::PerClientOnly(_) => assert_eq!(
            by_client(actual),
            by_client(expected),
            "{} [{mode}]: Receive calls per client",
            name
        ),
    }
}

/// Builds the row fresh, runs its drive under `decide` (None = no policy), and
/// returns the fixture, every client's bytes, the Receive trace and the effects.
fn run_row(
    row: &Row,
    decide: Option<fn(&RecordedExtensionCheck) -> Decision>,
) -> (NotifyFixture, Streams, Vec<ExpectedReceive>, String) {
    let mut f = NotifyFixture::new();
    f.state.start_instant = std::time::Instant::now() + Duration::from_secs(30);
    (row.setup)(&mut f);
    let mut clients: Vec<ClientId> = f.peers.keys().copied().map(ClientId).collect();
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
        let mut trace = receive_trace(row.name, "policy", &calls.lock().unwrap());
        if let Order::PerClientOnly(keep) = row.order {
            trace.retain(keep);
        }
        trace
    });
    let effects = (row.effects)(&f);
    (f, streams, trace, effects)
}

/// Runs a row under the three modes and checks the Receive trace, the frames,
/// the pinned fields, the sequence and the denial's effect on every stream.
pub(super) fn check_row(row: &Row) {
    let name = row.name;
    let (_, plain, _, plain_effects) = run_row(row, None);
    let (allow, streams, trace, allow_effects) = run_row(row, Some(|_| Decision::Allow));
    assert_row_trace(name, row.order, &(row.expect)(&allow), &trace, "allow-all");
    assert_eq!(streams, plain, "{name}: allow-all changed the bytes");
    assert_eq!(
        allow_effects, plain_effects,
        "{name}: allow-all changed state"
    );
    assert!(
        trace
            .iter()
            .any(|call| call.client == NOTIFY_RECEIVER_DENIED),
        "{name}: denies nothing"
    );

    let mut matched = Vec::new();
    for (client, bytes) in &streams {
        let state = &allow.state.clients[&client.0];
        let order = state.byte_order;
        let sequence = state.last_sequence.load(Ordering::Relaxed);
        let sequence = match order {
            ClientByteOrder::LittleEndian => sequence.to_le_bytes(),
            ClientByteOrder::BigEndian => sequence.to_be_bytes(),
        };
        let frames = split_frames(bytes, order);
        let delivered: Vec<Vec<EventDescription>> = frames
            .iter()
            .filter_map(|frame| (row.describe)(&allow, order, frame))
            .map(|description| vec![description])
            .collect();
        let checked: Vec<Vec<EventDescription>> = trace
            .iter()
            .filter(|call| call.client == *client)
            .map(|call| call.events.clone())
            .collect();
        assert_eq!(
            delivered, checked,
            "{name}: client {client:?} frames vs checks"
        );
        for frame in &frames {
            if (row.describe)(&allow, order, frame).is_some() {
                assert_eq!(
                    &frame[2..4],
                    sequence.as_slice(),
                    "{name}: client {client:?} sequence"
                );
            }
        }

        let fields = (row.fields)(&allow, order);
        matched.resize(fields.len().max(matched.len()), 0_usize);
        for (index, (description, offset, want)) in fields.iter().enumerate() {
            for frame in &frames {
                if (row.describe)(&allow, order, frame).as_ref() == Some(description) {
                    matched[index] += 1;
                    assert_eq!(
                        &frame[*offset..*offset + want.len()],
                        want.as_slice(),
                        "{name}: client {client:?} {description:?} @{offset}"
                    );
                }
            }
        }
    }
    assert!(
        matched.iter().all(|count| *count > 0),
        "{name}: a pinned field matched no delivered frame"
    );

    let deny = |call: &RecordedExtensionCheck| {
        if call.hook == ExtensionHook::Receive && call.client == NOTIFY_RECEIVER_DENIED {
            DENY
        } else {
            Decision::Allow
        }
    };
    let (denied_fixture, denied, denied_trace, denied_effects) = run_row(row, Some(deny));
    assert_row_trace(
        name,
        row.order,
        &(row.expect)(&denied_fixture),
        &denied_trace,
        "denial",
    );
    assert_eq!(
        denied_effects, allow_effects,
        "{name}: denial changed state"
    );
    for ((client, allowed), (_, got)) in streams.iter().zip(&denied) {
        let want =
            if *client == NOTIFY_RECEIVER_DENIED && matches!(row.order, Order::PerClientOnly(_)) {
                // The drive's other copies (not pinned by the row) are checked too, so the
                // denied receiver gets nothing at all.
                Vec::new()
            } else if *client == NOTIFY_RECEIVER_DENIED {
                let order = allow.state.clients[&client.0].byte_order;
                split_frames(allowed, order)
                    .into_iter()
                    .filter(|frame| (row.describe)(&allow, order, frame).is_none())
                    .flatten()
                    .copied()
                    .collect()
            } else {
                allowed.clone()
            };
        assert_eq!(*got, want, "{name}: client {client:?} bytes under denial");
    }
}

#[cfg(test)]
mod split_frame_tests {
    use super::*;

    #[test]
    fn split_frames_honours_generic_event_length() {
        for order in [ClientByteOrder::LittleEndian, ClientByteOrder::BigEndian] {
            let core = vec![0_u8; 32];
            let mut generic = vec![0_u8; 40];
            generic[0] = 35;
            let length = match order {
                ClientByteOrder::LittleEndian => 2_u32.to_le_bytes(),
                ClientByteOrder::BigEndian => 2_u32.to_be_bytes(),
            };
            generic[4..8].copy_from_slice(&length);
            let stream = [core, generic].concat();
            let lengths: Vec<usize> = split_frames(&stream, order)
                .iter()
                .map(|frame| frame.len())
                .collect();
            assert_eq!(lengths, [32, 40], "{order:?}");
        }
    }

    #[test]
    fn split_frames_honours_variable_reply_length() {
        for order in [ClientByteOrder::LittleEndian, ClientByteOrder::BigEndian] {
            let mut reply = vec![0_u8; 36];
            reply[0] = 1;
            let length = match order {
                ClientByteOrder::LittleEndian => 1_u32.to_le_bytes(),
                ClientByteOrder::BigEndian => 1_u32.to_be_bytes(),
            };
            reply[4..8].copy_from_slice(&length);
            let event = vec![0_u8; 32];
            let stream = [reply, event].concat();
            let frames = split_frames(&stream, order);
            assert_eq!(
                frames.iter().map(|frame| frame.len()).collect::<Vec<_>>(),
                [36, 32],
                "{order:?}"
            );
            assert_eq!(frames[0][0], 1, "{order:?}: reply stays one frame");
        }
    }
}
