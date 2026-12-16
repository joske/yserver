use super::{
    access_device::{
        self, DeviceOutput, DeviceRow, DeviceRun, FixtureAction, no_action, row_with_data,
    },
    access_notify_support::NotifyFixture,
    extensions::ExtensionHook,
};
use crate::access::{AccessMode, DenyError, RequestOpcodes};
use yserver_protocol::x11::{self, ClientId, ResourceId};

const REQUESTER: ClientId = ClientId(1);
const VICTIM: ClientId = ClientId(2);
const PIXMAP: ResourceId = ResourceId(0x0200_0001);
const TEMP_PIXMAP: ResourceId = ResourceId(0x0200_0002);
const OWN_PIXMAP: ResourceId = ResourceId(0x0100_0001);
const KILL: RequestOpcodes = RequestOpcodes {
    major: 113,
    minor: 0,
};
const CLOSE_DOWN: RequestOpcodes = RequestOpcodes {
    major: 112,
    minor: 0,
};

fn create_pixmap(f: &mut NotifyFixture, owner: ClientId, id: ResourceId) {
    f.dispatch(
        owner,
        1,
        53,
        24,
        &super::access_resources::words(&[id.0, crate::resources::ROOT_WINDOW.0, 1 | (1 << 16)]),
    );
    assert!(f.state.resources.pixmap(id).is_some());
}
fn retain(f: &mut NotifyFixture, id: ResourceId, mode: u8) {
    create_pixmap(f, VICTIM, id);
    f.state.close_down_modes.insert(VICTIM.0, mode);
    crate::core_loop::process_disconnect::process_disconnect(&mut f.state, &mut f.backend, VICTIM);
}
fn live(f: &mut NotifyFixture, _: u16) {
    create_pixmap(f, VICTIM, PIXMAP);
}
fn zombie(f: &mut NotifyFixture, _: u16) {
    retain(f, PIXMAP, 1);
}
fn temporary(f: &mut NotifyFixture, _: u16) {
    retain(f, TEMP_PIXMAP, 2);
}
fn own(f: &mut NotifyFixture, _: u16) {
    create_pixmap(f, REQUESTER, OWN_PIXMAP);
}
fn request_body(f: &mut NotifyFixture) -> Vec<u8> {
    let id = if f.state.zombie_clients.get(&VICTIM.0) == Some(&2) {
        0
    } else if f.state.resources.pixmap(OWN_PIXMAP).is_some() {
        OWN_PIXMAP.0
    } else if f.state.resources.pixmap(PIXMAP).is_some() {
        PIXMAP.0
    } else {
        crate::resources::ROOT_WINDOW.0
    };
    id.to_le_bytes().to_vec()
}
fn empty_body(_: &mut NotifyFixture) -> Vec<u8> {
    Vec::new()
}

fn kill_row(name: &'static str, setup: FixtureAction, target: u16) -> DeviceRow {
    let mut row = row_with_data(
        name,
        setup,
        KILL,
        request_body,
        0,
        target,
        AccessMode::DESTROY,
        ExtensionHook::Client,
        no_action,
    );
    row.expected_denial = Some(kill_denial);
    row
}
fn close_row(name: &'static str, mode: u8) -> DeviceRow {
    let mut row = row_with_data(
        name,
        no_action,
        CLOSE_DOWN,
        empty_body,
        mode,
        REQUESTER.0 as u16,
        AccessMode::MANAGE,
        ExtensionHook::Client,
        no_action,
    );
    row.expected_denial = Some(access_device::expected_device_denial);
    row
}

fn kill_denial(row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    if row.name.contains("server-owned") {
        assert_eq!(
            runs[1]
                .calls
                .iter()
                .map(|call| call.hook)
                .collect::<Vec<_>>(),
            [ExtensionHook::Resource]
        );
        return runs[0].output.clone();
    }
    if row.name.contains("AllTemporary") {
        for run in runs {
            assert!(
                run.output
                    .effects
                    .contains("clients=[ClientId(1), ClientId(3)]")
            );
            assert!(run.output.effects.contains("pixmaps=[]"));
            assert!(run.output.effects.contains("zombies={}"));
        }
        return runs[0].output.clone();
    }
    let calls = &runs[1].calls;
    let resource = calls
        .iter()
        .position(|c| {
            c.hook == ExtensionHook::Resource
                && c.mode == Some(AccessMode::GET_ATTR)
                && c.request == Some(KILL)
        })
        .expect("KillClient Resource(GET_ATTR)");
    let client = calls
        .iter()
        .position(|c| c.hook == ExtensionHook::Client)
        .expect("KillClient Client(DESTROY)");
    assert!(
        resource < client,
        "resource GET_ATTR precedes client DESTROY"
    );
    access_device::expected_device_denial(row, runs)
}

// Mutations: wrong KillClient target; skipped zombie; teardown before denial; client before resource;
// a client check in AllTemporary; SERVER_OWNER asking; close-down stored early or checked after BadValue.
#[test]
fn kill_client_and_close_down_mode_use_client_policy() {
    let live = kill_row("KillClient live foreign owner", live, VICTIM.0 as u16);
    let zombie = kill_row("KillClient retained zombie owner", zombie, VICTIM.0 as u16);
    let root = kill_row("KillClient server-owned resource", no_action, u16::MAX);
    let all_temp = kill_row("KillClient AllTemporary", temporary, u16::MAX);
    let own = kill_row("KillClient requester resource", own, REQUESTER.0 as u16);
    let close = close_row("SetCloseDownMode RetainPermanent", 1);
    let mut invalid = close_row("SetCloseDownMode invalid mode", 3);
    invalid.denial.error = DenyError {
        code: x11::error::BAD_ACCESS,
        value: 0x00de_ad03,
    };
    access_device::device_rows(&[live, zombie, root, all_temp, own, close, invalid]);
}
