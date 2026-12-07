//! Receive checks for selected-extension notifications covered by PR 4d.

use super::access_notify_support::{
    ExpectedReceive, NOTIFY_RECEIVER_ALLOWED as ALLOWED, NOTIFY_RECEIVER_DENIED as DENIED,
    NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row, check_row, enc32, receive_trace,
    request_opcodes,
};
use crate::access::{Decision, EventDescription, EventSubject};
use yserver_protocol::x11::{
    ClientByteOrder, RequestHeader, ResourceId, SequenceNumber, shape as x11shape,
};

const SHAPE_WINDOW: ResourceId = ResourceId(0x0051_0021);

/// Select ShapeNotify on `window` for both receivers through SHAPE dispatch.
fn select_shape(f: &mut NotifyFixture, window: ResourceId) {
    for (index, client) in [DENIED, ALLOWED].into_iter().enumerate() {
        let mut body = window.0.to_le_bytes().to_vec();
        body.extend_from_slice(&[1, 0, 0, 0]);
        f.request(
            client,
            SequenceNumber(u16::try_from(index + 1).unwrap()),
            RequestHeader {
                opcode: crate::nested::SHAPE_MAJOR_OPCODE,
                data: x11shape::SELECT_INPUT,
                length_units: 3,
            },
            &body,
        )
        .expect("ShapeSelectInput through production dispatcher");
    }
}

fn setup(f: &mut NotifyFixture) {
    f.state.resources.create_window(
        SENDER,
        yserver_protocol::x11::CreateWindowRequest {
            depth: 24,
            window: SHAPE_WINDOW,
            parent: crate::resources::ROOT_WINDOW,
            width: 48,
            height: 48,
            class: 1,
            visual: crate::resources::ROOT_VISUAL,
            ..Default::default()
        },
    );
    select_shape(f, SHAPE_WINDOW);
}

fn shape_rectangles_body(window: ResourceId) -> Vec<u8> {
    let mut body = vec![
        x11shape::OP_SET,
        x11shape::KIND_BOUNDING,
        x11shape::ORDERING_YX_BANDED,
        0,
    ];
    body.extend_from_slice(&window.0.to_le_bytes());
    body.extend_from_slice(&0_i16.to_le_bytes());
    body.extend_from_slice(&0_i16.to_le_bytes());
    body.extend_from_slice(&7_i16.to_le_bytes());
    body.extend_from_slice(&9_i16.to_le_bytes());
    body.extend_from_slice(&13_u16.to_le_bytes());
    body.extend_from_slice(&11_u16.to_le_bytes());
    body
}

fn drive(f: &mut NotifyFixture) {
    let body = shape_rectangles_body(SHAPE_WINDOW);
    f.request(
        SENDER,
        SequenceNumber(7),
        RequestHeader {
            opcode: crate::nested::SHAPE_MAJOR_OPCODE,
            data: x11shape::RECTANGLES,
            length_units: u32::try_from(1 + body.len().div_ceil(4)).unwrap(),
        },
        &body,
    )
    .expect("ShapeRectangles through production dispatcher");
}

fn expect(_: &NotifyFixture) -> Vec<ExpectedReceive> {
    [DENIED, ALLOWED]
        .into_iter()
        .map(|client| ExpectedReceive {
            client,
            request: request_opcodes(crate::nested::SHAPE_MAJOR_OPCODE, x11shape::RECTANGLES),
            subject: EventSubject::Window(SHAPE_WINDOW),
            events: vec![EventDescription::extension(
                crate::nested::SHAPE_FIRST_EVENT,
                crate::nested::SHAPE_MAJOR_OPCODE,
                0,
            )],
        })
        .collect()
}

fn describe(_: &NotifyFixture, _: ClientByteOrder, frame: &[u8]) -> Option<EventDescription> {
    (frame[0] == crate::nested::SHAPE_FIRST_EVENT).then(|| {
        EventDescription::extension(
            crate::nested::SHAPE_FIRST_EVENT,
            crate::nested::SHAPE_MAJOR_OPCODE,
            0,
        )
    })
}

fn fields(_: &NotifyFixture, order: ClientByteOrder) -> Vec<(EventDescription, usize, Vec<u8>)> {
    vec![(
        EventDescription::extension(
            crate::nested::SHAPE_FIRST_EVENT,
            crate::nested::SHAPE_MAJOR_OPCODE,
            0,
        ),
        4,
        enc32(order, SHAPE_WINDOW.0),
    )]
}

/// Receive denial must leave the window's bounding shape region unchanged.
fn effects(f: &NotifyFixture) -> String {
    format!(
        "{:?}",
        crate::nested::shape_region_or_default(&f.state, SHAPE_WINDOW, x11shape::KIND_BOUNDING)
    )
}

// Mutations: changing the checked subject to Global mismatches the Receive trace;
// ignoring Receive's decision while keeping the hook call lets DENIED receive the frame.
const ROWS: &[Row] = &[Row {
    name: "S1 ShapeNotify from ShapeRectangles",
    setup,
    drive,
    expect,
    order: Order::PerClient,
    describe,
    fields,
    effects,
}];

#[test]
fn selected_extension_notifications_match_receive_checks() {
    for row in ROWS {
        check_row(row);
    }
}

// Mutation: remove the `client.gone` policy-enabled precheck in shared fanout;
// this records a Receive call for the gone DENIED selector.
#[test]
fn shape_notify_skips_gone_recipient_before_receive() {
    let mut f = NotifyFixture::new();
    setup(&mut f);
    f.state.clients.get_mut(&DENIED.0).unwrap().gone = true;
    let calls = f.install_policy(|_, _| Decision::Allow);

    drive(&mut f);

    let trace = receive_trace(
        "gone ShapeNotify selector",
        "policy",
        &calls.lock().unwrap(),
    );
    assert_eq!(
        trace.iter().map(|call| call.client).collect::<Vec<_>>(),
        vec![ALLOWED],
        "only the live ShapeNotify selector is asked to Receive"
    );
}
