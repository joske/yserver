//! Receive checks for selected RANDR notification copies.
use super::{
    access_notify_support::{
        DENY, ExpectedReceive, NOTIFY_RECEIVER_ALLOWED as ALLOWED,
        NOTIFY_RECEIVER_DENIED as DENIED, NOTIFY_SENDER as SENDER, NotifyFixture, Order, Row,
        check_row, create_notify_window, expected_receive, receive_trace, request_opcodes,
        split_frames,
    },
    access_resources::words,
    extensions::ExtensionHook,
};
use crate::{
    access::{Decision, EventDescription, EventSubject},
    resources::ROOT_WINDOW,
};
use yserver_protocol::x11::{ClientByteOrder, ClientId, ResourceId, randr as rr};

const SCREEN: EventDescription =
    EventDescription::extension(89, crate::nested::RANDR_MAJOR_OPCODE, 0);
const NOTIFY: EventDescription =
    EventDescription::extension(90, crate::nested::RANDR_MAJOR_OPCODE, 1);
const CHILD: ResourceId = ResourceId(0x0051_0101);

fn select(f: &mut NotifyFixture, client: ClientId, window: ResourceId, mask: u16) {
    f.dispatch(
        client,
        1,
        128,
        rr::RR_SELECT_INPUT,
        &words(&[window.0, u32::from(mask)]),
    );
}
fn describe(_: &NotifyFixture, _: ClientByteOrder, frame: &[u8]) -> Option<EventDescription> {
    match frame[0] & 0x7f {
        89 => Some(SCREEN),
        90 => Some(NOTIFY),
        _ => None,
    }
}
fn two_outputs(f: &mut NotifyFixture) {
    let mut second = f.state.randr.outputs[0].clone();
    second.name = "notify-output-2".into();
    second.output_id += 10;
    second.crtc_id += 10;
    second.x = i16::try_from(second.width).unwrap();
    f.state.randr.outputs.push(second);
}
fn primary_setup(f: &mut NotifyFixture) {
    two_outputs(f);
    for client in [DENIED, ALLOWED] {
        select(
            f,
            client,
            ROOT_WINDOW,
            rr::NOTIFY_MASK_SCREEN_CHANGE | rr::NOTIFY_MASK_OUTPUT_CHANGE,
        );
    }
}
fn property_setup(f: &mut NotifyFixture) {
    let (o, p) = (
        f.state.randr.outputs[0].output_id,
        f.state.atoms.intern("ACCESS_RANDR_NOTIFY", false).0,
    );
    let mut body = words(&[o, p, 31]);
    body.extend_from_slice(&[8, 0, 0, 0]);
    body.extend_from_slice(&1_u32.to_le_bytes());
    body.extend_from_slice(&[7, 0, 0, 0]);
    f.dispatch(DENIED, 1, 128, rr::RR_CHANGE_OUTPUT_PROPERTY, &body);
    select(f, DENIED, ROOT_WINDOW, rr::NOTIFY_MASK_OUTPUT_PROPERTY);
}
fn provider_setup(f: &mut NotifyFixture) {
    let provider = |provider_id, capabilities| crate::randr::RandrProvider {
        provider_id,
        name: format!("notify-provider-{provider_id}"),
        capabilities,
        is_gpu: true,
        crtcs: vec![],
        outputs: vec![],
        associations: vec![],
    };
    f.state.randr.set_providers(vec![
        provider(10, rr::PROVIDER_CAPABILITY_SOURCE_OUTPUT),
        provider(11, rr::PROVIDER_CAPABILITY_SINK_OUTPUT),
    ]);
    f.backend.provider_output_source_changed = true;
    for client in [DENIED, ALLOWED] {
        select(f, client, ROOT_WINDOW, rr::NOTIFY_MASK_PROVIDER_CHANGE);
    }
}
fn mask(f: &NotifyFixture) -> u16 {
    *f.state.randr_select_masks.values().next().unwrap()
}
fn drive(f: &mut NotifyFixture) {
    match mask(f) {
        rr::NOTIFY_MASK_OUTPUT_PROPERTY => {
            let (o, p) = (
                f.state.randr.outputs[0].output_id,
                f.state.atoms.intern("ACCESS_RANDR_NOTIFY", false).0,
            );
            f.dispatch(
                DENIED,
                2,
                128,
                rr::RR_GET_OUTPUT_PROPERTY,
                &words(&[o, p, 0, 0, 1])
                    .into_iter()
                    .chain([1, 0, 0, 0])
                    .collect::<Vec<_>>(),
            );
        }
        rr::NOTIFY_MASK_PROVIDER_CHANGE => {
            f.dispatch(
                SENDER,
                35,
                128,
                rr::RR_SET_PROVIDER_OUTPUT_SOURCE,
                &words(&[11, 10, 0]),
            );
            assert!(
                f.drain(SENDER).is_empty(),
                "successful provider request has no error"
            );
        }
        _ => f.dispatch(
            SENDER,
            30,
            128,
            rr::RR_SET_OUTPUT_PRIMARY,
            &words(&[ROOT_WINDOW.0, f.state.randr.outputs[1].output_id]),
        ),
    }
}
fn expected(f: &NotifyFixture) -> Vec<ExpectedReceive> {
    let (minor, events): (u8, &[EventDescription]) = match mask(f) {
        rr::NOTIFY_MASK_OUTPUT_PROPERTY => (rr::RR_GET_OUTPUT_PROPERTY, &[NOTIFY]),
        rr::NOTIFY_MASK_PROVIDER_CHANGE => (rr::RR_SET_PROVIDER_OUTPUT_SOURCE, &[NOTIFY]),
        _ => (rr::RR_SET_OUTPUT_PRIMARY, &[SCREEN, NOTIFY, NOTIFY]),
    };
    f.state
        .randr_select_masks
        .keys()
        .flat_map(|(owner, _)| {
            events.iter().map(move |event| {
                expected_receive(
                    ClientId(*owner),
                    request_opcodes(128, minor),
                    EventSubject::Window(ROOT_WINDOW),
                    *event,
                )
            })
        })
        .collect()
}
fn effects(f: &NotifyFixture) -> String {
    match mask(f) {
        rr::NOTIFY_MASK_OUTPUT_PROPERTY => format!("{:?}", f.state.randr_output_properties),
        rr::NOTIFY_MASK_PROVIDER_CHANGE => format!("{:?}", f.backend.calls()),
        _ => f.state.randr.primary_output.to_string(),
    }
}
macro_rules! row {
    ($name:literal, $setup:ident) => {
        Row {
            name: $name,
            setup: $setup,
            drive,
            expect: expected,
            order: Order::PerClient,
            describe,
            fields: |_, _| Vec::new(),
            effects,
        }
    };
}
const L1: Row = row!("L1 SetOutputPrimary", primary_setup);
const P1: Row = row!("P1 GetOutputProperty", property_setup);
const V1: Row = row!("V1 ProviderChange", provider_setup);

#[test]
fn layout_property_and_provider_rows() {
    // Mutations: remove the layout gate; omit the property gate; omit the provider gate.
    for row in [&L1, &P1, &V1] {
        check_row(row);
    }
}

#[test]
fn screen_denial_keeps_output_copies_for_each_selection() {
    // Mutation: continue the selection loop when a ScreenChangeNotify copy is denied.
    let mut f = NotifyFixture::new();
    two_outputs(&mut f);
    create_notify_window(&mut f, SENDER, CHILD, 40, 30);
    let mask = rr::NOTIFY_MASK_SCREEN_CHANGE | rr::NOTIFY_MASK_OUTPUT_CHANGE;
    select(&mut f, DENIED, ROOT_WINDOW, mask);
    select(&mut f, DENIED, CHILD, mask);
    let calls = f.install_policy(|_, call| {
        if call.hook == ExtensionHook::Receive
            && call.client == DENIED
            && call.receive == Some(EventSubject::Window(CHILD))
            && call.events == Some(vec![SCREEN])
        {
            DENY
        } else {
            Decision::Allow
        }
    });
    drive(&mut f);
    let got = receive_trace("screen denial", "policy", &calls.lock().unwrap());
    for (window, want) in [
        (ROOT_WINDOW, vec![SCREEN, NOTIFY, NOTIFY]),
        (CHILD, vec![SCREEN, NOTIFY, NOTIFY]),
    ] {
        assert_eq!(
            got.iter()
                .filter(|c| c.subject == EventSubject::Window(window))
                .flat_map(|c| c.events.iter().copied())
                .collect::<Vec<_>>(),
            want,
            "one Receive call per selected copy"
        );
    }
    let wire = f.drain(DENIED);
    let delivered = split_frames(&wire, ClientByteOrder::LittleEndian)
        .into_iter()
        .filter_map(|frame| describe(&f, ClientByteOrder::LittleEndian, frame))
        .collect::<Vec<_>>();
    assert_eq!(
        delivered.iter().filter(|event| **event == SCREEN).count(),
        1
    );
    assert_eq!(
        delivered.iter().filter(|event| **event == NOTIFY).count(),
        4
    );
}

#[test]
fn topology_checks_each_dirty_crtc_and_output() {
    // Mutation: hoist the Receive check out of either dirty-entry loop.
    let mut f = NotifyFixture::new();
    select(
        &mut f,
        DENIED,
        ROOT_WINDOW,
        rr::NOTIFY_MASK_SCREEN_CHANGE | rr::NOTIFY_MASK_CRTC_CHANGE | rr::NOTIFY_MASK_OUTPUT_CHANGE,
    );
    let calls = f.install_policy(|_, _| Decision::Allow);
    let (o, c, m) = {
        let x = &f.state.randr.outputs[0];
        (x.output_id, x.crtc_id, x.mode_id)
    };
    let changes = [(o, c, m), (o + 1, c + 1, m + 1)];
    crate::core_loop::randr_notify::emit_randr_connector_change_notifications(
        &mut f.state,
        &changes,
        &changes,
    );
    let got = receive_trace("dirty entries", "policy", &calls.lock().unwrap());
    assert_eq!(
        got.iter()
            .map(|c| (c.request, c.subject, c.events[0]))
            .collect::<Vec<_>>(),
        [SCREEN, NOTIFY, NOTIFY, NOTIFY, NOTIFY].map(|e| (
            None,
            EventSubject::Window(ROOT_WINDOW),
            e
        ))
    );
    assert_eq!(f.state.receive_request, None);
}
