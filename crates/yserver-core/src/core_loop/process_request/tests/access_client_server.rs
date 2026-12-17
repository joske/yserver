use super::{
    access_device::{self as ad, BodyBuilder, DeviceOutput, DeviceRow, DeviceRun, no_action},
    access_notify_support::NotifyFixture,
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
        let pixmap = format!("pixmaps={{{}}};", PIXMAP.0);
        assert!(
            before.contains("{2: 2}")
                && !before.contains("FreePixmap")
                && before.contains(&pixmap)
                && after.contains("FreePixmap")
                && !after.contains(&pixmap)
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
