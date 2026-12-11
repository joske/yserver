//! Receive checks for selected RANDR notification copies.
use super::{
    access_notify_support::{
        DENY, ExpectedReceive, NOTIFY_RECEIVER_ALLOWED as ALLOWED,
        NOTIFY_RECEIVER_DENIED as DENIED, NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row,
        check_row, create_notify_window, expected_receive, receive_trace, split_frames,
    },
    access_randr::{output_change_property_body, output_get_property_body},
    access_resources::words,
    extensions::ExtensionHook,
    randr_output::{randr_output_source_body, randr_provider},
};
use crate::{
    access::{Decision, EventDescription, EventSubject, RequestOpcodes},
    resources::ROOT_WINDOW,
};
use yserver_protocol::x11::{ClientByteOrder, ClientId, ResourceId, randr as rr, read_u32};

pub(crate) const SCREEN: EventDescription =
    EventDescription::extension(89, crate::nested::RANDR_MAJOR_OPCODE, 0);
pub(crate) const NOTIFY: EventDescription =
    EventDescription::extension(90, crate::nested::RANDR_MAJOR_OPCODE, 1);
const CHILD: ResourceId = ResourceId(0x0051_0101);
const PRIMARY_MASK: u16 = rr::NOTIFY_MASK_SCREEN_CHANGE | rr::NOTIFY_MASK_OUTPUT_CHANGE;
pub(crate) const TOPOLOGY_MASK: u16 =
    rr::NOTIFY_MASK_SCREEN_CHANGE | rr::NOTIFY_MASK_CRTC_CHANGE | rr::NOTIFY_MASK_OUTPUT_CHANGE;
const SET_PRIMARY: u8 = rr::RR_SET_OUTPUT_PRIMARY;
const GET_PROPERTY: u8 = rr::RR_GET_OUTPUT_PROPERTY;
const SET_PROVIDER_SOURCE: u8 = rr::RR_SET_PROVIDER_OUTPUT_SOURCE;

fn dispatch(f: &mut NotifyFixture, client: ClientId, sequence: u16, minor: u8, body: &[u8]) {
    f.dispatch(client, sequence, 128, minor, body);
}

pub(crate) fn select_randr(f: &mut NotifyFixture, client: ClientId, window: ResourceId, mask: u16) {
    let body = words(&[window.0, u32::from(mask)]);
    dispatch(f, client, 1, rr::RR_SELECT_INPUT, &body);
}
fn describe(_: &NotifyFixture, _: ClientByteOrder, frame: &[u8]) -> Option<EventDescription> {
    match frame[0] & 0x7f {
        89 => Some(SCREEN),
        90 => Some(NOTIFY),
        _ => None,
    }
}
pub(crate) fn recv(
    client: ClientId,
    minor: Option<u8>,
    event: EventDescription,
) -> ExpectedReceive {
    expected_receive(
        client,
        minor.map(|minor| RequestOpcodes { major: 128, minor }),
        EventSubject::Window(ROOT_WINDOW),
        event,
    )
}
fn two_outputs(f: &mut NotifyFixture) {
    let mut second = f.state.randr.outputs[0].clone();
    second.name = "notify-output-2".into();
    second.output_id += 10;
    second.crtc_id += 10;
    second.x = i16::try_from(second.width).unwrap();
    f.state.randr.outputs.push(second);
}
fn primary_drive(f: &mut NotifyFixture) {
    let body = words(&[ROOT_WINDOW.0, f.state.randr.outputs[1].output_id]);
    dispatch(f, SENDER, 30, SET_PRIMARY, &body);
}
fn hotplug_receive(event: EventDescription) -> ExpectedReceive {
    expected_receive(DENIED, None, EventSubject::Window(ROOT_WINDOW), event)
}

#[test]
fn layout_property_and_provider_rows() {
    // Mutations: remove L1/P1/V1 gates; skip primary commit or property delete; skip the provider backend or fail its void request.
    let rows = [
        Row {
            name: "L1",
            setup: |f| {
                two_outputs(f);
                for c in [DENIED, ALLOWED] {
                    select_randr(f, c, ROOT_WINDOW, PRIMARY_MASK);
                }
            },
            drive: primary_drive,
            expect: |_| {
                [DENIED, ALLOWED]
                    .into_iter()
                    .flat_map(|c| [SCREEN, NOTIFY, NOTIFY].map(|e| recv(c, Some(SET_PRIMARY), e)))
                    .collect()
            },
            order: Order::PerClient,
            describe,
            fields: |_, _| Vec::new(),
            effects: |f| f.state.randr.primary_output.to_string(),
        },
        Row {
            name: "P1",
            setup: |f| {
                let o = ResourceId(f.state.randr.outputs[0].output_id);
                let p = f.state.atoms.intern("ACCESS_RANDR_NOTIFY", false).0;
                let body = output_change_property_body(o, p, 31, 0, 8, &[7]);
                dispatch(f, DENIED, 1, rr::RR_CHANGE_OUTPUT_PROPERTY, &body);
                select_randr(f, DENIED, ROOT_WINDOW, rr::NOTIFY_MASK_OUTPUT_PROPERTY);
            },
            drive: |f| {
                let o = ResourceId(f.state.randr.outputs[0].output_id);
                let p = f.state.atoms.intern("ACCESS_RANDR_NOTIFY", false).0;
                let body = output_get_property_body(o, p, 1);
                dispatch(f, DENIED, 2, GET_PROPERTY, &body);
            },
            expect: |_| vec![recv(DENIED, Some(GET_PROPERTY), NOTIFY)],
            order: Order::PerClient,
            describe,
            fields: |_, _| Vec::new(),
            effects: |f| format!("{:?}", f.state.randr_output_properties),
        },
        Row {
            name: "V1",
            setup: |f| {
                f.state.randr.set_providers(vec![
                    randr_provider(10, rr::PROVIDER_CAPABILITY_SOURCE_OUTPUT),
                    randr_provider(11, rr::PROVIDER_CAPABILITY_SINK_OUTPUT),
                ]);
                f.backend.provider_output_source_changed = true;
                for c in [DENIED, ALLOWED] {
                    select_randr(f, c, ROOT_WINDOW, rr::NOTIFY_MASK_PROVIDER_CHANGE);
                }
            },
            drive: |f| {
                let body = randr_output_source_body(11, 10, 0);
                dispatch(f, SENDER, 35, SET_PROVIDER_SOURCE, &body);
            },
            expect: |_| {
                [DENIED, ALLOWED]
                    .map(|c| recv(c, Some(SET_PROVIDER_SOURCE), NOTIFY))
                    .into()
            },
            order: Order::PerClient,
            describe,
            fields: |_, _| Vec::new(),
            effects: |f| format!("{:?}", f.backend.calls()),
        },
    ];
    for row in &rows {
        check_row(row);
    }
}

#[test]
fn screen_denial_keeps_output_copies_for_each_selection() {
    // Mutations: continue after a denied Screen copy; encode ROOT_WINDOW in layout Output copies.
    let mut f = NotifyFixture::new();
    two_outputs(&mut f);
    create_notify_window(&mut f, SENDER, CHILD, 40, 30);
    select_randr(&mut f, DENIED, ROOT_WINDOW, PRIMARY_MASK);
    select_randr(&mut f, DENIED, CHILD, PRIMARY_MASK);
    let calls = f.install_policy(|_, c| {
        if c.hook == ExtensionHook::Receive
            && c.client == DENIED
            && c.receive == Some(EventSubject::Window(CHILD))
            && c.events == Some(vec![SCREEN])
        {
            DENY
        } else {
            Decision::Allow
        }
    });
    primary_drive(&mut f);
    let got = receive_trace("layout copies", "policy", &calls.lock().unwrap());
    for (window, expected) in [
        (ROOT_WINDOW, vec![SCREEN, NOTIFY, NOTIFY]),
        (CHILD, vec![SCREEN, NOTIFY, NOTIFY]),
    ] {
        assert_eq!(
            got.iter()
                .filter(|c| c.subject == EventSubject::Window(window))
                .flat_map(|c| c.events.iter().copied())
                .collect::<Vec<_>>(),
            expected
        );
    }
    let mut wire: Vec<_> = split_frames(&f.drain(DENIED), ClientByteOrder::LittleEndian)
        .into_iter()
        .map(|frame| {
            let kind = frame[0] & 0x7f;
            (
                kind,
                read_u32(
                    ClientByteOrder::LittleEndian,
                    &frame[if kind == 89 { 16 } else { 12 }..],
                ),
            )
        })
        .collect();
    wire.sort_unstable();
    assert_eq!(
        wire,
        [
            (89, ROOT_WINDOW.0),
            (90, ROOT_WINDOW.0),
            (90, ROOT_WINDOW.0),
            (90, CHILD.0),
            (90, CHILD.0)
        ]
    );
}

#[test]
fn topology_checks_each_dirty_crtc_and_output() {
    // The five-call trace pins hotplug decision multiplicity and request scope; ignored denials are caught by the deferred test's exact stream in `run/tests.rs`.
    let mut f = NotifyFixture::new();
    select_randr(&mut f, DENIED, ROOT_WINDOW, TOPOLOGY_MASK);
    let calls = f.install_policy(|_, _| DENY);
    let output = f.state.randr.outputs[0].clone();
    let changes = [
        (output.output_id, output.crtc_id, output.mode_id),
        (output.output_id + 1, output.crtc_id + 1, output.mode_id + 1),
    ];
    crate::core_loop::randr_notify::emit_randr_connector_change_notifications(
        &mut f.state,
        &changes,
        &changes,
    );
    assert_eq!(
        receive_trace("dirty entries", "policy", &calls.lock().unwrap()),
        [SCREEN, NOTIFY, NOTIFY, NOTIFY, NOTIFY].map(hotplug_receive)
    );
}
