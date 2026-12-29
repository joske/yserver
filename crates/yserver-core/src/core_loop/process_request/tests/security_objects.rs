use std::sync::Arc;

use yserver_protocol::x11::{self, AtomId, ClientId, CreateWindowRequest, ResourceId};

use super::{
    access_notify_support::{
        NotifyFixture, PROPERTY_CHANGE_MASK, create_notify_window, property_change_body,
    },
    access_resources::words,
    free_pixmap_body, make_untrusted, xi_hotplug_create_window_body,
};
use crate::{
    core_loop::process_disconnect::process_disconnect,
    resources::{ROOT_VISUAL, ROOT_WINDOW},
    security::SecurityPolicy,
};

const TRUSTED: ClientId = ClientId(1);
const UNTRUSTED: ClientId = ClientId(2);
const OTHER: ClientId = ClientId(3);
const WM_NAME: AtomId = AtomId(39);

const T_WIN: u32 = 0x100_0001;
const T_PIX: u32 = 0x100_0002;
const T_GC: u32 = 0x100_0003;
const T_CTX: u32 = 0x100_0004;
const O_WIN: u32 = 0x300_0001;
const O_PIX: u32 = 0x300_0002;
const O_GC: u32 = 0x300_0003;
const O_CTX: u32 = 0x300_0004;
const U_WIN: u32 = 0x200_0001;
const U_PIX: u32 = 0x200_0002;
const U_GC: u32 = 0x200_0003;
const U_FRAMED: u32 = 0x200_0004;

fn fixture(with_policy: bool) -> NotifyFixture {
    let mut f = NotifyFixture::new();
    if with_policy {
        f.state
            .install_access_policy(Arc::new(SecurityPolicy::new()));
        make_untrusted(&mut f.state, UNTRUSTED);
        make_untrusted(&mut f.state, OTHER);
    }
    for (owner, win, pix, gc, ctx) in [
        (TRUSTED, T_WIN, T_PIX, T_GC, T_CTX),
        (OTHER, O_WIN, O_PIX, O_GC, O_CTX),
    ] {
        create_notify_window(&mut f, owner, ResourceId(win), 16, 16);
        f.dispatch(owner, 1, 53, 24, &words(&[pix, ROOT_WINDOW.0, 0x0010_0010]));
        f.dispatch(owner, 2, 55, 0, &words(&[gc, ROOT_WINDOW.0, 0]));
        f.dispatch(owner, 3, 148, 3, &words(&[ctx, ROOT_VISUAL.0, 0, 0, 1]));
    }
    create_notify_window(&mut f, UNTRUSTED, ResourceId(U_WIN), 16, 16);
    f.dispatch(
        UNTRUSTED,
        1,
        53,
        24,
        &words(&[U_PIX, ROOT_WINDOW.0, 0x0010_0010]),
    );
    f.dispatch(UNTRUSTED, 2, 55, 0, &words(&[U_GC, ROOT_WINDOW.0, 0]));
    f.state.resources.create_window(
        UNTRUSTED,
        CreateWindowRequest {
            depth: 24,
            window: ResourceId(U_FRAMED),
            parent: ResourceId(T_WIN),
            width: 8,
            height: 8,
            class: 1,
            visual: ROOT_VISUAL,
            ..Default::default()
        },
    );
    for c in [TRUSTED, UNTRUSTED, OTHER] {
        f.drain(c);
    }
    f
}

fn bad_access(value: u32, major: u8, minor: u8, seq: u16) -> Vec<u8> {
    let mut pkt = vec![0, x11::error::BAD_ACCESS];
    pkt.extend_from_slice(&seq.to_le_bytes());
    pkt.extend_from_slice(&value.to_le_bytes());
    pkt.extend_from_slice(&u16::from(minor).to_le_bytes());
    pkt.push(major);
    pkt.resize(32, 0);
    pkt
}

#[derive(Clone, Copy)]
enum Expect {
    Same,
    Deny(u32),
}

fn run(with_policy: bool, who: ClientId, major: u8, data: u8, body: &[u8]) -> (Vec<u8>, usize) {
    let mut f = fixture(with_policy);
    let before = f.backend.calls().len();
    f.dispatch(who, 9, major, data, body);
    let bytes = f.drain(who);
    let delta = f.backend.calls().len() - before;
    (bytes, delta)
}

#[test]
fn untrusted_objects() {
    use Expect::{Deny, Same};
    let pg = |w: u32| words(&[w, WM_NAME.0, 0, 0, 100]);
    let pc = |w: u32| property_change_body(ResourceId(w), WM_NAME, b"x");
    let img = |d: u32| words(&[d, 0, 0x0001_0001, u32::MAX]);
    let copy = |s: u32| words(&[s, U_PIX, U_GC, 0, 0, 0x0001_0001]);
    let glx = |s: u32| words(&[0x0200_0099, ROOT_VISUAL.0, 0, s, 1]);
    let r = ROOT_WINDOW.0;
    let cw = xi_hotplug_create_window_body(0x0200_0091, r);
    let cases = [
        ("get_prop t", 20, 0, pg(T_WIN), Deny(T_WIN)),
        ("chg_prop t", 18, 0, pc(T_WIN), Deny(T_WIN)),
        ("get_img t", 73, 2, img(T_PIX), Deny(T_PIX)),
        ("free_pix t", 54, 0, free_pixmap_body(T_PIX), Deny(T_PIX)),
        ("chg_gc t", 56, 0, words(&[T_GC, 0]), Deny(T_GC)),
        ("copy_area t", 62, 0, copy(T_PIX), Deny(T_PIX)),
        ("map_win t", 8, 0, words(&[T_WIN]), Deny(T_WIN)),
        ("save_set t", 6, 0, words(&[T_WIN]), Deny(T_WIN)),
        ("glx_share t", 148, 3, glx(T_CTX), Deny(T_CTX)),
        ("get_prop o", 20, 0, pg(O_WIN), Same),
        ("chg_prop o", 18, 0, pc(O_WIN), Same),
        ("get_img o", 73, 2, img(O_PIX), Same),
        ("free_pix o", 54, 0, free_pixmap_body(O_PIX), Same),
        ("chg_gc o", 56, 0, words(&[O_GC, 0]), Same),
        ("copy_area o", 62, 0, copy(O_PIX), Same),
        ("map_win o", 8, 0, words(&[O_WIN]), Same),
        ("save_set o", 6, 0, words(&[O_WIN]), Same),
        ("glx_share o", 148, 3, glx(O_CTX), Same),
        ("root gc", 55, 0, words(&[0x0200_0090, r, 0]), Same),
        ("root win", 1, 24, cw, Same),
        ("root get_prop", 20, 0, pg(r), Same),
        ("root del_prop", 20, 1, pg(r), Deny(r)),
        ("root get_img", 73, 2, img(r), Deny(r)),
        ("root rot_prop", 114, 0, words(&[r, 1, WM_NAME.0]), Deny(r)),
        ("root dst_sub", 5, 0, words(&[r]), Deny(r)),
        ("dst own", 4, 0, words(&[U_FRAMED]), Same),
        ("dst frame", 4, 0, words(&[T_WIN]), Deny(T_WIN)),
        ("dst_sub frame", 5, 0, words(&[T_WIN]), Deny(T_WIN)),
        ("cwa recv t", 2, 0, words(&[T_WIN, 0x0800, 0]), Same),
        ("xi_ptr own", 137, 44, words(&[U_WIN, 2]), Same),
        ("xi_ptr t", 137, 44, words(&[T_WIN, 2]), Deny(T_WIN)),
        ("xi_ptr o", 137, 44, words(&[O_WIN, 2]), Deny(O_WIN)),
        ("sync_prio o", 142, 13, words(&[O_WIN]), Same),
        ("sync_prio t", 142, 13, words(&[T_WIN]), Deny(T_WIN)),
    ];

    for (name, major, data, body, expect) in &cases {
        let minor = if *major < 128 { 0 } else { *data };
        let (got, delta) = run(true, UNTRUSTED, *major, *data, body);
        match *expect {
            Same => assert_eq!(got, run(false, UNTRUSTED, *major, *data, body).0, "{name}"),
            Deny(id) => {
                assert_eq!(got, bad_access(id, *major, minor, 9), "{name}");
                assert_eq!(delta, 0, "{name}: backend called");
            }
        }
    }

    for (name, major, data, body, _) in cases.iter().take(9) {
        let got = run(true, TRUSTED, *major, *data, body).0;
        assert_eq!(got, run(false, TRUSTED, *major, *data, body).0, "t {name}");
    }

    for (owner, pix, denied) in [(OTHER, O_PIX, false), (TRUSTED, T_PIX, true)] {
        let retained = |with_policy| {
            let mut f = fixture(with_policy);
            f.state.close_down_modes.insert(owner.0, 1);
            process_disconnect(&mut f.state, &mut f.backend, owner);
            let before = f.backend.calls().len();
            f.dispatch(UNTRUSTED, 9, 54, 0, &free_pixmap_body(pix));
            (f.drain(UNTRUSTED), f.backend.calls().len() - before)
        };
        let (got, calls) = retained(true);
        if denied {
            assert_eq!(
                (got, calls),
                (bad_access(pix, 54, 0, 9), 0),
                "retained trusted"
            );
        } else {
            assert_eq!((got, calls), retained(false), "retained untrusted");
        }
    }
}

#[test]
fn root_property_writes() {
    let mut f = fixture(true);
    let r = ROOT_WINDOW;
    let cut = f.state.atoms.intern("SDL_CUTBUFFER", false);
    let qt = f.state.atoms.intern("_QT_GET_TIMESTAMP", false);
    let tc = f.state.clients.get_mut(&TRUSTED.0).unwrap();
    tc.event_masks.insert(r, PROPERTY_CHANGE_MASK);
    let pc = property_change_body;
    f.dispatch(TRUSTED, 1, 18, 0, &pc(r, cut, b"ok"));
    f.drain(TRUSTED);

    fn prop(f: &NotifyFixture, w: ResourceId, a: AtomId) -> Option<&[u8]> {
        f.state
            .resources
            .window_property(w, a)
            .map(|p| p.data.as_slice())
    }
    let uwin = ResourceId(U_WIN);
    let cases = [
        ("root chg", 18, pc(r, cut, b"no"), r, cut, b"ok".as_slice()),
        ("root del", 19, words(&[r.0, cut.0]), r, cut, b"ok"),
        ("qt", 18, pc(r, qt, b"ts"), r, qt, b"ts"),
        ("own", 18, pc(uwin, WM_NAME, b"me"), uwin, WM_NAME, b"me"),
    ];
    for (i, (name, op, body, w, a, want)) in cases.into_iter().enumerate() {
        f.dispatch(UNTRUSTED, i as u16 + 2, op, 0, &body);
        assert!(f.drain(UNTRUSTED).is_empty(), "{name}");
        assert_eq!(prop(&f, w, a), Some(want), "{name}");
        let ev = f.drain(TRUSTED);
        if name == "qt" {
            let want_ev = (28, &r.0.to_le_bytes()[..], &qt.0.to_le_bytes()[..], 0);
            assert_eq!(ev.len(), 32, "{name} notify");
            assert_eq!((ev[0], &ev[4..8], &ev[8..12], ev[16]), want_ev);
        } else {
            assert!(ev.is_empty(), "{name} no notify");
        }
    }
    let mut bad = pc(r, cut, b"x");
    bad[8..12].copy_from_slice(&0x7fff_0001u32.to_le_bytes());
    f.dispatch(UNTRUSTED, 6, 18, 0, &bad);
    let e = f.drain(UNTRUSTED);
    let want_e = (
        32,
        0,
        x11::error::BAD_ATOM,
        &0x7fff_0001u32.to_le_bytes()[..],
        18,
    );
    assert_eq!((e.len(), e[0], e[1], &e[4..8], e[10]), want_e);
    f.dispatch(UNTRUSTED, 7, 18, 0, &pc(ResourceId(T_WIN), WM_NAME, b"x"));
    assert_eq!(f.drain(UNTRUSTED), bad_access(T_WIN, 18, 0, 7));
}
