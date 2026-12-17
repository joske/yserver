use super::{
    access_device::{self as ad, BodyBuilder, DeviceOutput, DeviceRow, DeviceRun, no_action},
    access_notify_support::{NotifyFixture, create_notify_window},
    access_resources::words,
    extensions::ExtensionHook as Hook,
};
use crate::{
    access::{AccessMode as Mode, DenyError},
    core_loop::process_disconnect::process_disconnect,
    resources::ROOT_WINDOW,
};
use yserver_protocol::x11::{self, ClientId, ResourceId};

const REQUESTER: u32 = 1;
const VICTIM: u32 = 2;
const PIXMAP: ResourceId = ResourceId(0x0200_0001);
const WINDOW: ResourceId = ResourceId(0x0200_0002);
const COUNTER: ResourceId = ResourceId(0x0200_0003);
const OWN_PIXMAP: ResourceId = ResourceId(0x0100_0001);
const BAD_ACCESS: DenyError = DenyError {
    code: x11::error::BAD_ACCESS,
    value: 0x00de_ad03,
};
fn pixmap(f: &mut NotifyFixture, owner: u32, id: ResourceId) {
    let body = words(&[id.0, ROOT_WINDOW.0, 0x1_0001]);
    f.dispatch(ClientId(owner), 1, 53, 24, &body);
}
fn retain(f: &mut NotifyFixture, mode: u8) {
    pixmap(f, VICTIM, PIXMAP);
    f.state.close_down_modes.insert(VICTIM, mode);
    process_disconnect(&mut f.state, &mut f.backend, ClientId(VICTIM));
}
fn setup(f: &mut NotifyFixture, tag: u16) {
    match tag {
        1 => pixmap(f, VICTIM, PIXMAP),
        2 | 3 => retain(f, (tag - 1) as u8),
        4 => pixmap(f, REQUESTER, OWN_PIXMAP),
        _ => (),
    }
}
fn body(id: u32) -> Vec<u8> {
    id.to_le_bytes().to_vec()
}
fn foreign_body(_: &mut NotifyFixture) -> Vec<u8> {
    body(PIXMAP.0)
}
fn own_body(_: &mut NotifyFixture) -> Vec<u8> {
    body(OWN_PIXMAP.0)
}
fn root_body(_: &mut NotifyFixture) -> Vec<u8> {
    body(ROOT_WINDOW.0)
}
fn temporary_body(_: &mut NotifyFixture) -> Vec<u8> {
    body(0)
}
fn window_body(_: &mut NotifyFixture) -> Vec<u8> {
    body(WINDOW.0)
}
fn zombie_set_pointer_body(f: &mut NotifyFixture) -> Vec<u8> {
    let mut body = foreign_body(f);
    body.extend_from_slice(&[2, 0, 0, 0]);
    body
}
fn unresolved_body(_: &mut NotifyFixture) -> Vec<u8> {
    body(0x7fff_0001)
}
fn none_operands_body(_: &mut NotifyFixture) -> Vec<u8> {
    vec![0; 8]
}
fn xi_set_none_body(_: &mut NotifyFixture) -> Vec<u8> {
    words(&[0, 2])
}
fn set_priority_window_body(_: &mut NotifyFixture) -> Vec<u8> {
    let mut body = body(WINDOW.0);
    body.extend_from_slice(&0i32.to_le_bytes());
    body
}
fn get_priority_counter_body(_: &mut NotifyFixture) -> Vec<u8> {
    body(COUNTER.0)
}
fn setup_operand(f: &mut NotifyFixture, kind: u16) {
    match kind {
        1 => create_notify_window(f, ClientId(VICTIM), WINDOW, 8, 8),
        2 => retain(f, 1),
        3 => {
            f.dispatch(ClientId(VICTIM), 1, 142, 2, &words(&[COUNTER.0, 0, 0]));
        }
        _ => {}
    }
}
fn arbitrary_operand_row(
    name: &'static str,
    opcodes: crate::access::RequestOpcodes,
    request_body: BodyBuilder,
    setup: u16,
    target: u16,
    mode: Mode,
) -> DeviceRow {
    let mut row = ad::row(
        name,
        setup_operand,
        opcodes,
        request_body,
        setup,
        mode,
        no_action,
    );
    row.expected_calls = if target == u16::MAX {
        Vec::new()
    } else {
        vec![(ClientId(REQUESTER), target, mode, Some(opcodes))]
    };
    row.denial.hook = Hook::Client;
    row.denial.device_mode = (target != u16::MAX).then_some((target, mode));
    row.denial.error = DenyError {
        code: x11::error::BAD_VALUE,
        value: BAD_ACCESS.value,
    };
    row.expected_denial = (target != u16::MAX).then_some(arbitrary_operand_denial);
    row
}
fn owner_row(
    name: &'static str,
    opcodes: crate::access::RequestOpcodes,
    body: BodyBuilder,
    setup: u16,
    mode: Mode,
) -> DeviceRow {
    arbitrary_operand_row(name, opcodes, body, setup, VICTIM as u16, mode)
}
fn no_client_row(
    name: &'static str,
    opcodes: crate::access::RequestOpcodes,
    body: BodyBuilder,
) -> DeviceRow {
    arbitrary_operand_row(name, opcodes, body, 0, u16::MAX, Mode::GET_ATTR)
}
fn req(major: u8, minor: u8) -> crate::access::RequestOpcodes {
    crate::access::RequestOpcodes { major, minor }
}

fn arbitrary_operand_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let opcodes = row.expected_calls[0].3.unwrap();
    let resource_mode = if opcodes.major == crate::nested::XI2_MAJOR_OPCODE && opcodes.minor == 44 {
        Mode::MANAGE
    } else {
        Mode::GET_ATTR
    };
    let trace: Vec<_> = runs[1]
        .calls
        .iter()
        .filter(|call| matches!(call.hook, Hook::Resource | Hook::Client))
        .map(|call| (call.hook, call.mode))
        .collect();
    assert_eq!(
        trace.iter().map(|(hook, _)| *hook).collect::<Vec<_>>(),
        [Hook::Resource, Hook::Client]
    );
    assert_eq!(trace[0].1, Some(resource_mode));
    ad::expected_device_denial(row, runs)
}

fn root_window_resource_check(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert!(
        runs[1]
            .calls
            .iter()
            .any(|call| { call.hook == Hook::Resource && call.mode == Some(Mode::GET_ATTR) })
    );
    runs[0].output.clone()
}

fn get_priority_zero_reply(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let reply = &runs[0]
        .output
        .request_streams
        .iter()
        .find(|(client, _)| *client == ClientId(REQUESTER))
        .unwrap()
        .1;
    // Mutation: change GetPriority(None)'s successful priority field from 0 to 1.
    assert_eq!(
        reply,
        &[
            1, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0,
        ]
    );
    runs[0].output.clone()
}

#[test]
fn arbitrary_client_operands_use_owner_and_mode() {
    // Mutations: force BadAccess but keep the policy value; ask about the requester, swap modes,
    // use only core resources, skip retained owners, or check the client before its resource.
    let xi = crate::nested::XI2_MAJOR_OPCODE;
    let sync_major = crate::nested::SYNC_MAJOR_OPCODE;
    use yserver_protocol::x11::sync;
    ad::device_rows(&[
        owner_row(
            "XISet zombie pixmap",
            req(xi, 44),
            zombie_set_pointer_body,
            2,
            Mode::MANAGE,
        ),
        owner_row("XIGet window", req(xi, 45), window_body, 1, Mode::GET_ATTR),
        owner_row(
            "SYNC SetPriority window",
            req(sync_major, sync::SET_PRIORITY),
            set_priority_window_body,
            1,
            Mode::SET_ATTR,
        ),
        owner_row(
            "SYNC GetPriority window",
            req(sync_major, sync::GET_PRIORITY),
            window_body,
            1,
            Mode::GET_ATTR,
        ),
        owner_row(
            "SYNC GetPriority counter",
            req(sync_major, sync::GET_PRIORITY),
            get_priority_counter_body,
            3,
            Mode::GET_ATTR,
        ),
    ]);
}

#[test]
fn arbitrary_client_operands_skip_absent_unresolved_and_server_owned_ids() {
    // Mutations: ask about absent/unresolved/server-owned ids, skip root Resource(GET_ATTR), or
    // change GetPriority(None)'s reply priority from 0 to 1.
    use yserver_protocol::x11::sync;
    let xi = crate::nested::XI2_MAJOR_OPCODE;
    let sync_major = crate::nested::SYNC_MAJOR_OPCODE;
    let mut root = no_client_row("root-window", req(xi, 45), root_body);
    root.expected_denial = Some(root_window_resource_check);
    let mut get_priority_none = no_client_row(
        "SYNC Get None",
        req(sync_major, sync::GET_PRIORITY),
        temporary_body,
    );
    get_priority_none.expected_denial = Some(get_priority_zero_reply);
    ad::device_rows(&[
        no_client_row("XISet None", req(xi, 44), xi_set_none_body),
        no_client_row("XIGet None", req(xi, 45), temporary_body),
        no_client_row(
            "SYNC Set None",
            req(sync_major, sync::SET_PRIORITY),
            none_operands_body,
        ),
        get_priority_none,
        no_client_row("unresolved", req(xi, 45), unresolved_body),
        root,
    ]);
}
fn empty_body(_: &mut NotifyFixture) -> Vec<u8> {
    Vec::new()
}

fn kill(n: &'static str, tag: u16, b: BodyBuilder, target: u16) -> DeviceRow {
    let op = ad::core_opcodes(113);
    let mut r = ad::row(n, setup, op, b, tag, Mode::DESTROY, no_action);
    r.expected_calls = if target == u16::MAX {
        Vec::new()
    } else {
        vec![(ClientId(1), target, Mode::DESTROY, Some(op))]
    };
    r.denial.hook = Hook::Client;
    r.denial.device_mode = (target != u16::MAX).then_some((target, Mode::DESTROY));
    r.expected_denial = Some(kill_denial);
    r
}
fn close(n: &'static str, mode: u8) -> DeviceRow {
    let op = ad::core_opcodes(112);
    let mut r = ad::row(n, no_action, op, empty_body, 1, Mode::MANAGE, no_action);
    r.denial.hook = Hook::Client;
    ad::row_with_data(r, mode)
}

fn kill_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let calls = &runs[1].calls;
    if row.name.contains("AllTemporary") {
        let before = &runs[0].before_effects;
        let after = &runs[0].output.effects;
        assert!(
            before.contains("{2: 2}")
                && !before.contains("FreePixmap")
                && runs[0].pixmaps_before_requests.contains(&PIXMAP.0)
                && after.contains("FreePixmap")
                && !runs[0].pixmaps_after_requests.contains(&PIXMAP.0)
                && runs
                    .iter()
                    .all(|run| { !run.zombie_clients_after_requests.contains_key(&VICTIM) }),
            "AllTemporary destroys retained pixmap and removes client 2 from zombie_clients"
        );
        return runs[0].output.clone();
    } else if row.name.contains("server-owned") {
        assert!(calls.len() == 1 && calls[0].hook == Hook::Resource);
        return runs[0].output.clone();
    } else {
        assert!(
            calls.windows(2).any(|w| w[0].hook == Hook::Resource
                && w[0].mode == Some(Mode::GET_ATTR)
                && w[0].request == Some(ad::core_opcodes(113))
                && w[1].hook == Hook::Client
                && w[1].mode == Some(Mode::DESTROY)),
            "resource GET_ATTR precedes client DESTROY"
        );
    }
    ad::expected_device_denial(row, runs)
}

// Mutations: wrong target; skipped zombie; early teardown; client/resource order; AllTemporary; SERVER_OWNER target; early mode store; late mode-3 check.
// Also catch denied KillClient removing the victim pixmap XID but keeping its backend allocation, or AllTemporary leaving client 2 registered as mode 1.
#[test]
fn kill_client_and_close_down_mode_use_client_policy() {
    let mut invalid = close("SetCloseDownMode invalid mode", 3);
    invalid.expected_wire_error = Some((x11::error::BAD_VALUE, 3));
    invalid.denial.error = BAD_ACCESS;
    ad::device_rows(&[
        kill("live foreign owner", 1, foreign_body, VICTIM as u16),
        kill("retained zombie owner", 2, foreign_body, VICTIM as u16),
        kill("server-owned resource", 0, root_body, u16::MAX),
        kill("AllTemporary", 3, temporary_body, u16::MAX),
        kill("requester resource", 4, own_body, REQUESTER as u16),
        close("SetCloseDownMode RetainPermanent", 1),
        invalid,
    ]);
}
