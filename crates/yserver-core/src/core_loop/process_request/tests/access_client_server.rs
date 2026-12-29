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
fn list_fonts_body(_: &mut NotifyFixture) -> Vec<u8> {
    vec![1, 0, 1, 0, b'*', 0, 0, 0]
}
fn set_font_path_body(_: &mut NotifyFixture) -> Vec<u8> {
    vec![1, 0, 0, 0, 1, b'a', 0, 0]
}
fn surplus_set_font_path_body(_: &mut NotifyFixture) -> Vec<u8> {
    // Three name bytes align the STR list exactly; only the following four are surplus.
    let mut body = vec![1, 0, 0, 0, 3, b'a', b'b', b'c'];
    body.extend_from_slice(&[0; 4]);
    body
}
fn malformed_set_font_path_body(_: &mut NotifyFixture) -> Vec<u8> {
    // Mutation: moving the SetFontPath check before or into framing beats BadLength.
    vec![1, 0, 0, 0, 4, b'a', b'b', b'c']
}
fn grab_server_for_regrab(f: &mut NotifyFixture, _: u16) {
    f.dispatch(ClientId(REQUESTER), 10, 36, 0, &[]);
}
fn server_row(
    name: &'static str,
    opcode: u8,
    request_body: BodyBuilder,
    mode: Mode,
    setup: ad::FixtureAction,
) -> DeviceRow {
    let mut row = ad::row(
        name,
        setup,
        crate::access::RequestOpcodes {
            major: opcode,
            minor: 0,
        },
        request_body,
        0,
        mode,
        no_action,
    );
    row.denial.hook = Hook::Server;
    row
}
fn malformed_set_font_path_denial(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    assert!(!runs[0].output.effects.contains("SetFontPath"));
    runs[0].output.clone()
}
fn setup_operand(f: &mut NotifyFixture, kind: u16) {
    match kind {
        1 => create_notify_window(f, ClientId(VICTIM), WINDOW, 8, 8),
        2 => retain(f, 1),
        3 => f.dispatch(ClientId(VICTIM), 1, 142, 2, &words(&[COUNTER.0, 0, 0])),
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
    let resource_mode = match (opcodes.major, opcodes.minor) {
        (crate::nested::XI2_MAJOR_OPCODE, 44) => Mode::MANAGE,
        _ => Mode::GET_ATTR,
    };
    let resource_id = match row.name {
        "XISet zombie pixmap" => PIXMAP,
        "SYNC GetPriority counter" => COUNTER,
        _ => WINDOW,
    };
    let trace: Vec<_> = runs[1]
        .calls
        .iter()
        .filter(|call| matches!(call.hook, Hook::Resource | Hook::Client))
        .collect();
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0].hook, Hook::Resource);
    assert_eq!(trace[1].hook, Hook::Client);
    let resource = trace[0];
    // Mutation: XISetClientPointer checks the root Resource while Client still checks the pixmap owner.
    assert_eq!(resource.target.map(|target| target.id), Some(resource_id));
    assert_eq!(resource.owner, Some(ClientId(VICTIM)));
    assert_eq!(resource.request, Some(opcodes));
    assert_eq!(resource.mode, Some(resource_mode));
    ad::expected_device_denial(row, runs)
}

fn root_window_resource_check(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let calls = &runs[1].calls;
    let wanted = (Hook::Resource, Some(Mode::GET_ATTR));
    let checked = calls.iter().any(|c| (c.hook, c.mode) == wanted);
    assert!(checked);
    runs[0].output.clone()
}

fn get_priority_zero_reply(_row: &DeviceRow, runs: [&DeviceRun; 3]) -> DeviceOutput {
    let streams = &runs[0].output.request_streams;
    let reply = &streams
        .iter()
        .find(|stream| stream.0 == ClientId(REQUESTER))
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
    // Mutations: rewrite policy error/value, requester/mode/resolver, zombie owner, or check order.
    let xi = crate::nested::XI2_MAJOR_OPCODE;
    let sync_major = crate::nested::SYNC_MAJOR_OPCODE;
    use yserver_protocol::x11::sync;
    let xi_set = req(xi, 44);
    let xi_get = req(xi, 45);
    let sync_set = req(sync_major, sync::SET_PRIORITY);
    let sync_get = req(sync_major, sync::GET_PRIORITY);
    ad::device_rows(&[
        owner_row(
            "XISet zombie pixmap",
            xi_set,
            zombie_set_pointer_body,
            2,
            Mode::MANAGE,
        ),
        owner_row("XIGet window", xi_get, window_body, 1, Mode::GET_ATTR),
        owner_row(
            "SYNC SetPriority window",
            sync_set,
            set_priority_window_body,
            1,
            Mode::SET_ATTR,
        ),
        owner_row(
            "SYNC GetPriority window",
            sync_get,
            window_body,
            1,
            Mode::GET_ATTR,
        ),
        owner_row(
            "SYNC GetPriority counter",
            sync_get,
            get_priority_counter_body,
            3,
            Mode::GET_ATTR,
        ),
    ]);
}

#[test]
fn arbitrary_client_operands_skip_absent_unresolved_and_server_owned_ids() {
    // Mutations: ask absent/unresolved/server ids, skip root Resource(GET_ATTR), or return priority 1.
    use yserver_protocol::x11::sync;
    let xi = crate::nested::XI2_MAJOR_OPCODE;
    let sync_major = crate::nested::SYNC_MAJOR_OPCODE;
    let xi_set = req(xi, 44);
    let xi_get = req(xi, 45);
    let sync_set = req(sync_major, sync::SET_PRIORITY);
    let sync_get = req(sync_major, sync::GET_PRIORITY);
    let mut root = no_client_row("root-window", xi_get, root_body);
    root.expected_denial = Some(root_window_resource_check);
    let mut get_priority_none = no_client_row("SYNC Get None", sync_get, temporary_body);
    get_priority_none.expected_denial = Some(get_priority_zero_reply);
    ad::device_rows(&[
        no_client_row("XISet None", xi_set, xi_set_none_body),
        no_client_row("XIGet None", xi_get, temporary_body),
        no_client_row("SYNC Set None", sync_set, none_operands_body),
        get_priority_none,
        no_client_row("unresolved", xi_get, unresolved_body),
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
                && w[1].hook == Hook::Client),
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

// Mutations: early backend, wrong mode/opcode, first-grab-only, pre-framing or
// zero-path-only SetFontPath; hard-coded BadAccess with policy value kept; policy-only ListFontsWithInfo reply drop.
#[test]
fn remaining_server_requests_use_server_policy() {
    use crate::access::AccessMode;

    let mut malformed = server_row(
        "SetFontPath malformed framing",
        51,
        malformed_set_font_path_body,
        AccessMode::MANAGE,
        no_action,
    );
    malformed.denial.device_mode = None;
    malformed.expected_calls.clear();
    malformed.expected_wire_error = Some((x11::error::BAD_LENGTH, 0));
    malformed.expected_denial = Some(malformed_set_font_path_denial);

    let mut surplus = server_row(
        "SetFontPath four surplus bytes",
        51,
        surplus_set_font_path_body,
        AccessMode::MANAGE,
        no_action,
    );
    surplus.denial.device_mode = None;
    surplus.expected_calls.clear();
    surplus.expected_wire_error = Some((x11::error::BAD_LENGTH, 0));
    surplus.expected_denial = Some(malformed_set_font_path_denial); // Mutation: change >= 4 to > 4 or move the surplus check after MANAGE.

    ad::device_rows(&[
        server_row("GrabServer", 36, empty_body, AccessMode::GRAB, no_action),
        server_row(
            "GrabServer re-grab",
            36,
            empty_body,
            AccessMode::GRAB,
            grab_server_for_regrab,
        ),
        server_row(
            "ListFonts",
            49,
            list_fonts_body,
            AccessMode::GET_ATTR,
            no_action,
        ),
        server_row(
            "ListFontsWithInfo",
            50,
            list_fonts_body,
            AccessMode::GET_ATTR,
            no_action,
        ),
        server_row(
            "SetFontPath",
            51,
            set_font_path_body,
            AccessMode::MANAGE,
            no_action,
        ),
        server_row(
            "GetFontPath",
            52,
            empty_body,
            AccessMode::GET_ATTR,
            no_action,
        ),
        malformed,
        surplus,
    ]);
}

#[test]
fn core_dispatch_order() {
    use super::extensions::RecordingExtensionPolicy;
    use crate::access::Decision;
    use std::sync::Arc;
    use x11::error::{BAD_ACCESS, BAD_LENGTH, BAD_REQUEST, BAD_VALUE};

    let render = crate::nested::EXTENSIONS
        .iter()
        .find(|e| e.name == "RENDER")
        .unwrap()
        .major_opcode;
    let mut bad_mask = vec![0u8; 32];
    bad_mask[24..28].copy_from_slice(&(1u32 << 15).to_le_bytes());

    let mut f = NotifyFixture::new();
    let calls = Arc::default();
    let mut policy = RecordingExtensionPolicy::new(Decision::Allow, Arc::clone(&calls));
    policy.deny_core_dispatch = Some(DenyError {
        code: BAD_VALUE,
        value: 0x55,
    });
    f.state.install_access_policy(Arc::new(policy));

    let rows = [
        ("short", 1, vec![0; 24], Some(BAD_LENGTH), false),
        ("mask", 1, bad_mask, Some(BAD_ACCESS), true),
        (
            "font",
            51,
            malformed_set_font_path_body(&mut f),
            Some(BAD_LENGTH),
            false,
        ),
        ("0", 0, Vec::new(), Some(BAD_REQUEST), false),
        ("120", 120, Vec::new(), Some(BAD_REQUEST), false),
        ("RENDER", render, vec![0, 11, 0, 0, 0, 0, 0, 0], None, false),
        ("NoOp", 127, Vec::new(), Some(BAD_ACCESS), true),
    ];
    for (i, (name, op, body, err, called)) in rows.into_iter().enumerate() {
        calls.lock().unwrap().clear();
        f.dispatch(ClientId(REQUESTER), i as u16 + 1, op, 0, &body);
        let reply = f.drain(ClientId(REQUESTER));
        if let Some(code) = err {
            assert_eq!(
                (reply[0], reply[1], &reply[4..8], reply[10]),
                (0, code, &[0; 4][..], op),
                "{name}"
            );
        } else {
            assert_eq!(reply[0], 1, "{name}");
        }
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .any(|c| c.hook == Hook::CoreDispatch),
            called,
            "{name}"
        );
    }
}

fn security_fixture(with_policy: bool) -> NotifyFixture {
    let mut f = NotifyFixture::new();
    f.backend.dri3_caps.version = (1, 2);
    f.backend.xkb_info_result = Some((crate::nested::XKB_MAJOR_OPCODE, 85, 0));
    f.state.randr.timestamp = 0x1122_3344;
    f.state.randr.config_timestamp = 0x5566_7788;
    if with_policy {
        f.state
            .install_access_policy(std::sync::Arc::new(crate::security::SecurityPolicy::new()));
        super::make_untrusted(&mut f.state, ClientId(REQUESTER));
    }
    f
}

fn assert_core_error(reply: &[u8], code: u8, major: u8, minor: u16) {
    assert_eq!(reply.len(), 32, "one X error packet");
    assert_eq!(
        (reply[0], reply[1], &reply[4..8], &reply[8..10], reply[10],),
        (0, code, &[0; 4][..], &minor.to_le_bytes()[..], major)
    );
}

#[test]
fn untrusted_requests_follow_the_table() {
    use super::extensions::{
        absent_query_reply, dispatch_error, names_from_list_reply, query_extension_body,
    };
    let trusted = ClientId(3);
    let intern_body = {
        let mut b = vec![8, 0, 0, 0];
        b.extend_from_slice(b"SEC_TEST");
        b
    };
    let screen_size_body = words(&[ROOT_WINDOW.0, 0x0300_0400, 300, 200]);
    let saver_body = words(&[0x0384_012c, 0x0100]);
    let mit_shm_body = query_extension_body("MIT-SHM");
    let dri3_body = vec![0u8; 8];

    let rows: [(&str, u8, u8, &[u8]); 9] = [
        ("GrabServer", 36, 0, &[]),
        ("SetScreenSaver", 107, 0, &saver_body),
        ("ForceScreenSaver", 115, 1, &[]),
        ("KillClient AllTemporary", 113, 0, &[0; 4]),
        ("RANDR SetScreenSize", 128, 7, &screen_size_body),
        ("DRI3 QueryVersion", 147, 0, &dri3_body),
        ("QueryExtension MIT-SHM", 98, 0, &mit_shm_body),
        ("ListExtensions", 99, 0, &[]),
        ("InternAtom", 16, 0, &intern_body),
    ];

    let mut plain = security_fixture(false);
    retain(&mut plain, 2);
    let mut guarded = security_fixture(true);
    retain(&mut guarded, 2);

    // The length is checked before the silent answer, the values are not.
    guarded.dispatch(ClientId(REQUESTER), 1, 107, 0, &[0; 4]);
    let reply = guarded.drain(ClientId(REQUESTER));
    assert_core_error(&reply, x11::error::BAD_LENGTH, 107, 0);
    guarded.dispatch(ClientId(REQUESTER), 1, 115, 2, &[]);
    assert!(guarded.drain(ClientId(REQUESTER)).is_empty());

    for (i, (name, major, minor, req_body)) in rows.into_iter().enumerate() {
        let seq = i as u16 + 1;
        guarded.dispatch(ClientId(REQUESTER), seq, major, minor, req_body);
        let u_reply = guarded.drain(ClientId(REQUESTER));
        match name {
            "GrabServer" => {
                assert!(u_reply.is_empty(), "{name}: no error");
                assert_eq!(guarded.state.server_grab_owner, None, "{name}: no owner");
                guarded.dispatch(trusted, seq, 16, 0, &intern_body);
                assert_eq!(guarded.drain(trusted)[0], 1, "{name}: other client goes on");
            }
            "SetScreenSaver" => {
                assert!(u_reply.is_empty(), "{name}: no error");
                let s = &guarded.state.screensaver;
                assert_eq!(
                    (
                        s.timeout_ms,
                        s.interval_ms,
                        s.prefer_blanking,
                        s.allow_exposures
                    ),
                    (600_000, 600_000, true, true),
                    "{name}: unchanged"
                );
            }
            "ForceScreenSaver" => {
                assert!(u_reply.is_empty(), "{name}: no error");
                assert_eq!(
                    guarded.state.screensaver.active,
                    crate::server::ScreenSaverActive::Off,
                    "{name}: unchanged"
                );
            }
            "KillClient AllTemporary" => {
                assert_core_error(&u_reply, x11::error::BAD_ACCESS, 113, 0);
                assert!(guarded.state.resources.pixmap(PIXMAP).is_some(), "{name}");
            }
            "RANDR SetScreenSize" => dispatch_error(&u_reply, seq, 7, 128),
            "DRI3 QueryVersion" => dispatch_error(&u_reply, seq, 0, 147),
            "QueryExtension MIT-SHM" => absent_query_reply(&u_reply),
            "ListExtensions" => {
                let got = names_from_list_reply(&u_reply);
                let mut want: Vec<&str> =
                    crate::core_loop::process_request::misc::advertised_extension_names(
                        &mut guarded.backend,
                    )
                    .into_iter()
                    .filter(|ext| crate::security::VISIBLE_EXTENSIONS.contains(ext))
                    .collect();
                want.sort_unstable();
                let mut got_sorted: Vec<&str> = got.iter().map(String::as_str).collect();
                got_sorted.sort_unstable();
                assert_eq!(got_sorted, want, "{name}");
                assert!(
                    want.len() == 13 && !want.contains(&"RENDER"),
                    "RecordingBackend hides RENDER: {want:?}"
                );
            }
            "InternAtom" => assert_eq!(u_reply[0], 1, "{name}"),
            _ => unreachable!("{name}"),
        }

        plain.dispatch(trusted, seq, major, minor, req_body);
        let expected = plain.drain(trusted);
        guarded.dispatch(trusted, seq, major, minor, req_body);
        let actual = guarded.drain(trusted);
        assert_eq!(actual, expected, "trusted {name}");
        if name == "GrabServer" {
            assert_eq!(guarded.state.server_grab_owner, Some(trusted), "{name}");
            plain.dispatch(trusted, seq + 100, 37, 0, &[]);
            guarded.dispatch(trusted, seq + 100, 37, 0, &[]);
        } else if name == "SetScreenSaver" {
            let s = &guarded.state.screensaver;
            assert_eq!(
                (
                    s.timeout_ms,
                    s.interval_ms,
                    s.prefer_blanking,
                    s.allow_exposures
                ),
                (300_000, 900_000, false, true),
                "trusted {name}"
            );
        } else if name == "ForceScreenSaver" {
            assert_eq!(
                guarded.state.screensaver.active,
                crate::server::ScreenSaverActive::On,
                "trusted {name}"
            );
        }
    }
}

#[test]
fn denied_with_status_changes_nothing() {
    use yserver_protocol::x11::randr as rr;
    let mut f = security_fixture(true);
    let output = f.state.randr.outputs[0].clone();
    let (crtc, mode, oid) = (output.crtc_id, output.mode_id, output.output_id);
    let cts = f.state.randr.config_timestamp;
    let ts = f.state.randr.timestamp;
    let bad_id = 0x7fff_0001u32;

    let screen_ok = super::screen_config_body(cts, ts, 0, 1, None);
    let mut screen_bad = screen_ok.clone();
    screen_bad[..4].copy_from_slice(&bad_id.to_le_bytes());

    let crtc_ok = super::randr_crtc_config_body(crtc, output.x, output.y, mode, &[oid]);
    let crtc_bad = super::randr_crtc_config_body(bad_id, 0, 0, 0, &[]);

    let mut pan_ok = vec![0u8; 32];
    pan_ok[..4].copy_from_slice(&crtc.to_le_bytes());
    let mut pan_bad = vec![0u8; 32];
    pan_bad[..4].copy_from_slice(&bad_id.to_le_bytes());

    let mut grab_ok = vec![0u8; 16];
    grab_ok[..4].copy_from_slice(&ROOT_WINDOW.0.to_le_bytes());
    grab_ok[13] = 2;
    let mut grab_bad = grab_ok.clone();
    grab_bad[13] = 0xff;

    let ctl_ok = vec![1, 0, 2, 0, 1, 0, 8, 0, 0, 0, 0, 0];
    let ctl_bad = vec![1, 0, 0xff, 0, 1, 0, 8, 0, 0, 0, 0, 0];

    let rows = [
        ("RRSetScreenConfig", 128, 2, screen_ok, screen_bad, 12),
        ("RRSetCrtcConfig", 128, 21, crtc_ok, crtc_bad, 20),
        ("RRSetPanning", 128, 29, pan_ok, pan_bad, 28),
        (
            "XISetDeviceMode",
            137,
            5,
            vec![2, 0, 0, 0],
            vec![0xff, 0, 0, 0],
            0,
        ),
        (
            "XIChangeKeyboardDevice",
            137,
            11,
            vec![3, 0, 0, 0],
            vec![0xff, 0, 0, 0],
            0,
        ),
        (
            "XIChangePointerDevice",
            137,
            12,
            vec![2, 0, 0, 0],
            vec![0xff, 0, 0, 0],
            0,
        ),
        ("XIGrabDevice", 137, 13, grab_ok, grab_bad, 12),
        (
            "XISetDeviceModifierMapping",
            137,
            27,
            vec![3, 0, 0, 0],
            vec![0xff, 0, 0, 0],
            0,
        ),
        (
            "XISetDeviceButtonMapping",
            137,
            29,
            vec![2, 0, 0, 0],
            vec![0xff, 0, 0, 0],
            0,
        ),
        (
            "XISetDeviceValuators",
            137,
            33,
            vec![2, 0, 0, 0],
            vec![0xff, 0, 0, 0],
            0,
        ),
        ("XIChangeDeviceControl", 137, 35, ctl_ok, ctl_bad, 8),
    ];

    let mut seq = 1u16;
    for (name, major, minor, valid, unknown, short_len) in rows {
        let want = |s: u16| match (major, minor) {
            (128, 2) => rr::encode_set_screen_config_reply(
                x11::ClientByteOrder::LittleEndian,
                x11::SequenceNumber(s),
                rr::SET_CONFIG_FAILED,
                ts,
                cts,
                ROOT_WINDOW.0,
            ),
            (128, 21) => {
                let mut r = x11::fixed_reply(
                    x11::ClientByteOrder::LittleEndian,
                    x11::SequenceNumber(s),
                    rr::SET_CONFIG_FAILED,
                    0,
                );
                r.extend_from_slice(&ts.to_le_bytes());
                r.extend_from_slice(&[0u8; 20]);
                r
            }
            (128, 29) => rr::encode_set_panning_reply(
                x11::ClientByteOrder::LittleEndian,
                x11::SequenceNumber(s),
                rr::SET_CONFIG_FAILED,
                ts,
            ),
            _ => {
                let mut r = x11::fixed_reply(
                    x11::ClientByteOrder::LittleEndian,
                    x11::SequenceNumber(s),
                    0,
                    0,
                );
                r.push(1);
                r.extend_from_slice(&[0u8; 23]);
                r
            }
        };

        for (label, body) in [("valid", &valid[..]), ("unknown", &unknown[..])] {
            f.dispatch(ClientId(REQUESTER), seq, major, minor, body);
            let reply = f.drain(ClientId(REQUESTER));
            assert_eq!(reply, want(seq), "{name} {label}");
            assert!(f.backend.calls().is_empty(), "{name} {label}: backend call");
            seq += 1;
        }
        f.dispatch(ClientId(REQUESTER), seq, major, minor, &valid[..short_len]);
        let reply = f.drain(ClientId(REQUESTER));
        assert_core_error(&reply, x11::error::BAD_LENGTH, major, u16::from(minor));
        assert!(f.backend.calls().is_empty(), "{name} short: backend call");
        seq += 1;
    }
}
