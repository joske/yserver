use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use yserver_protocol::x11::{
    self, AtomId, ClientId, CreateWindowRequest, ResourceId, composite as x11composite,
    glx as x11glx, present as x11present, randr as rr, shape as x11shape, sync as x11sync,
    xfixes as x11xfixes,
};

use super::{
    access_notify_support::{
        NotifyFixture, PROPERTY_CHANGE_MASK, create_notify_window, property_change_body,
    },
    access_resources::words,
    free_pixmap_body, make_untrusted, xi_hotplug_create_window_body,
    xi1_select_extension_event_body,
    xi2::xi_select_body,
};
use crate::{
    access::{AccessContext, AccessPolicy, SelectionKind},
    core_loop::{
        message::InputOrigin, pointer_fanout::pointer_event_fanout_to_state,
        process_disconnect::process_disconnect,
    },
    host_x11::{HostPointerEvent, HostXidMap, PointerEventKind},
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
    bad_error(x11::error::BAD_ACCESS, value, major, minor, seq)
}

fn bad_error(code: u8, value: u32, major: u8, minor: u8, seq: u16) -> Vec<u8> {
    let mut pkt = vec![0, code];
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
        (
            "cwa attr t",
            2,
            0,
            words(&[T_WIN, 0x0802, 0, 0]),
            Deny(T_WIN),
        ),
        ("root xi_sel", 137, 60, words(&[r]), Same),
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
    f.dispatch(UNTRUSTED, 6, 20, 0, &words(&[r.0, cut.0, 0, 0, 100]));
    let reply = f.drain(UNTRUSTED);
    assert_eq!((reply[0], &reply[32..34]), (1, &b"ok"[..]), "root read");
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

/// Refuses every selection after the first `.0`.
struct RefuseAfter(usize, AtomicUsize);

impl AccessPolicy for RefuseAfter {
    fn filter_selection(
        &self,
        _ctx: &AccessContext<'_>,
        _client: ClientId,
        _window: ResourceId,
        _kind: SelectionKind,
        mask: u64,
    ) -> Option<u64> {
        (self.1.fetch_add(1, Ordering::Relaxed) < self.0).then_some(mask)
    }
}

fn xi_entry_masks(f: &NotifyFixture, c: ClientId, w: ResourceId) -> (Vec<u32>, Vec<(u16, u64)>) {
    let (mut xi1, mut xi2) = (Vec::new(), Vec::new());
    for entry in f
        .state
        .xi_input_clients
        .get(&w)
        .into_iter()
        .flatten()
        .filter(|e| e.client == c)
    {
        xi1.extend(entry.xi1_masks.values().flatten().copied());
        xi2.extend(entry.xi2_masks.iter().map(|(&d, &m)| (d, m)));
    }
    xi1.sort_unstable();
    xi2.sort_unstable();
    (xi1, xi2)
}

fn has_xi_entry(f: &NotifyFixture, c: ClientId, w: ResourceId) -> bool {
    f.state
        .xi_input_clients
        .get(&w)
        .is_some_and(|es| es.iter().any(|e| e.client == c))
}

fn select_all_five(f: &mut NotifyFixture, c: ClientId, w: ResourceId, core: u32) {
    let xi2_all = xi_select_body(w.0, &[(0, &[u32::MAX, 1])]);
    let xi1_all = xi1_select_extension_event_body(w.0, &[256 << 8, (2 << 8) | 68]);
    let shape = [w.0.to_le_bytes(), [1, 0, 0, 0]].concat();
    for (i, (maj, min, body)) in [
        (2u8, 0u8, words(&[w.0, 0x0800, core])),
        (137, 6, xi1_all),
        (137, 46, xi2_all),
        (128, rr::RR_SELECT_INPUT, words(&[w.0, u32::from(u16::MAX)])),
        (141, x11shape::SELECT_INPUT, shape),
    ]
    .into_iter()
    .enumerate()
    {
        f.dispatch(c, i as u16 + 1, maj, min, &body);
        assert!(
            f.drain(c).is_empty(),
            "c={} w=0x{:x} ({maj},{min})",
            c.0,
            w.0
        );
    }
}

#[test]
fn selections_are_filtered() {
    const CORE_NO_REDIR: u32 = 0x01ff_ffff & !(0x0010_0000 | 0x0004_0000);
    const CORE_ROOT: u32 = PROPERTY_CHANGE_MASK | 0x0002_0000;
    const XI2_ALL: u64 = u64::MAX >> 31;
    const XI2_ROOT: u64 = (1 << 1) | (1 << 11) | (1 << 17);
    const PRESENCE: u32 = 256 << 8;
    const XI1_ORD: u32 = (2 << 8) | 68;
    let (r, tw, uw, ow) = (
        ROOT_WINDOW,
        ResourceId(T_WIN),
        ResourceId(U_WIN),
        ResourceId(O_WIN),
    );
    let missing = ResourceId(0x7fff_0001);

    let mut f = fixture(true);
    for (c, w, req_core, want_core, want_xi1, want_xi2, want_rr, want_sh) in [
        (
            UNTRUSTED,
            r,
            CORE_NO_REDIR,
            Some(CORE_ROOT),
            vec![PRESENCE],
            vec![(0, XI2_ROOT)],
            Some(u16::MAX),
            None,
        ),
        (
            UNTRUSTED,
            tw,
            CORE_NO_REDIR,
            None,
            vec![],
            vec![],
            None,
            None,
        ),
        (
            UNTRUSTED,
            uw,
            0x01ff_ffff,
            Some(0x01ff_ffff),
            vec![XI1_ORD, PRESENCE],
            vec![(0, XI2_ALL)],
            Some(u16::MAX),
            Some(true),
        ),
        (
            TRUSTED,
            r,
            0x01ff_ffff,
            Some(0x01ff_ffff),
            vec![XI1_ORD, PRESENCE],
            vec![(0, XI2_ALL)],
            Some(u16::MAX),
            Some(true),
        ),
    ] {
        let mut g = fixture(true);
        select_all_five(&mut g, c, w, req_core);
        assert_eq!(
            g.state.clients[&c.0].event_masks.get(&w).copied(),
            want_core,
            "core"
        );
        assert_eq!(xi_entry_masks(&g, c, w), (want_xi1, want_xi2), "xi");
        assert_eq!(
            g.state.randr_select_masks.get(&(c.0, w)).copied(),
            want_rr,
            "rr"
        );
        assert_eq!(
            g.state.shape_select_masks.get(&(c.0, w)).copied(),
            want_sh,
            "shape"
        );
        if c == UNTRUSTED && w == tw {
            assert!(!has_xi_entry(&g, c, w), "no empty xi entry on trusted win");
        }
    }

    for (w, bit) in [
        (r, 0x0010_0000),
        (r, 0x0004_0000),
        (tw, 0x0010_0000),
        (tw, 0x0004_0000),
    ] {
        f.dispatch(UNTRUSTED, 10, 2, 0, &words(&[w.0, 0x0800, bit]));
        assert_eq!(f.drain(UNTRUSTED), bad_access(w.0, 2, 0, 10));
        assert_eq!(f.state.clients[&UNTRUSTED.0].event_masks.get(&w), None);
    }
    let old_bg = f.state.resources.window(r).unwrap().background_pixel;
    f.dispatch(
        UNTRUSTED,
        11,
        2,
        0,
        &words(&[r.0, 0x0802, 0x00ab_cdef, PROPERTY_CHANGE_MASK]),
    );
    assert_eq!(f.drain(UNTRUSTED), bad_access(r.0, 2, 0, 11));
    assert_eq!(
        f.state.resources.window(r).unwrap().background_pixel,
        old_bg
    );
    assert_eq!(f.state.clients[&UNTRUSTED.0].event_masks.get(&r), None);

    f.dispatch(
        UNTRUSTED,
        12,
        137,
        46,
        &xi_select_body(r.0, &[(0, &[0, 1 << 1])]),
    );
    let e = f.drain(UNTRUSTED);
    assert_eq!(
        (e[0], e[1], &e[4..8]),
        (0, x11::error::BAD_VALUE, &33u32.to_le_bytes()[..])
    );

    f.dispatch(
        UNTRUSTED,
        13,
        141,
        x11shape::SELECT_INPUT,
        &[missing.0.to_le_bytes(), [1, 0, 0, 0]].concat(),
    );
    assert!(f.drain(UNTRUSTED).is_empty());
    assert!(
        !f.state
            .shape_select_masks
            .contains_key(&(UNTRUSTED.0, missing))
    );

    select_all_five(&mut f, UNTRUSTED, ow, CORE_NO_REDIR);
    let shape_off = [ow.0.to_le_bytes(), [0, 0, 0, 0]].concat();
    for (maj, min, body) in [
        (2u8, 0u8, words(&[ow.0, 0x0800, 0])),
        (137, 46, xi_select_body(ow.0, &[(0, &[0])])),
        (
            137,
            6,
            xi1_select_extension_event_body(ow.0, &[(2 << 8) | 9]),
        ),
        (128, rr::RR_SELECT_INPUT, words(&[ow.0, 0])),
        (141, x11shape::SELECT_INPUT, shape_off),
    ] {
        f.dispatch(UNTRUSTED, 14, maj, min, &body);
        assert!(f.drain(UNTRUSTED).is_empty());
    }
    assert_eq!(xi_entry_masks(&f, UNTRUSTED, ow), (vec![PRESENCE], vec![]));
    assert!(!f.state.clients[&UNTRUSTED.0].event_masks.contains_key(&ow));
    assert!(
        !f.state.clients[&UNTRUSTED.0]
            .xi2_masks
            .contains_key(&(ow, 0))
    );
    assert!(!f.state.randr_select_masks.contains_key(&(UNTRUSTED.0, ow)));
    assert!(!f.state.shape_select_masks.contains_key(&(UNTRUSTED.0, ow)));
    for (c, stored) in [(TRUSTED, true), (UNTRUSTED, false)] {
        let mut g = fixture(true);
        let body = xi1_select_extension_event_body(tw.0, &[PRESENCE, (99 << 8) | 66]);
        g.dispatch(c, 15, 137, 6, &body);
        let err = g.drain(c);
        assert_eq!((err[0], err[1]), (0, crate::nested::XI2_FIRST_ERROR + 4));
        assert_eq!(xi_entry_masks(&g, c, tw).0.contains(&PRESENCE), stored);
    }

    let mut p = fixture(false);
    p.state
        .install_access_policy(Arc::new(RefuseAfter(0, AtomicUsize::new(0))));
    p.dispatch(
        UNTRUSTED,
        16,
        2,
        0,
        &words(&[r.0, 0x0802, 0x0012_3456, PROPERTY_CHANGE_MASK]),
    );
    assert_eq!(p.drain(UNTRUSTED), bad_access(r.0, 2, 0, 16));
    assert_eq!(
        p.state.resources.window(r).unwrap().background_pixel,
        0x0012_3456
    );
    assert!(!p.state.clients[&UNTRUSTED.0].event_masks.contains_key(&r));

    // A bad class wins over the refusal.
    let body = xi1_select_extension_event_body(tw.0, &[PRESENCE, (99 << 8) | 66]);
    p.dispatch(UNTRUSTED, 17, 137, 6, &body);
    assert_eq!(p.drain(UNTRUSTED)[1], crate::nested::XI2_FIRST_ERROR + 4);

    let mut q = fixture(false);
    q.state
        .install_access_policy(Arc::new(RefuseAfter(1, AtomicUsize::new(0))));
    let two = xi_select_body(tw.0, &[(2, &[1 << 2]), (3, &[1 << 2])]);
    q.dispatch(UNTRUSTED, 17, 137, 46, &two);
    assert_eq!(q.drain(UNTRUSTED), bad_access(tw.0, 137, 46, 17));
    assert!(!q.state.xi_input_clients.contains_key(&tw));
}

#[test]
fn dropped_selection_leaves_no_trace() {
    const BP: u32 = 1 << 2;
    const XI1_GRAB: u32 = (2 << 8) | 7;
    let tw = ResourceId(T_WIN);
    let run_case = |with_untrusted: bool| {
        let mut f = fixture(true);
        if with_untrusted {
            for (seq, maj, min, body) in [
                (1, 2u8, 0u8, words(&[T_WIN, 0x0800, BP])),
                (
                    2,
                    137,
                    6,
                    xi1_select_extension_event_body(T_WIN, &[XI1_GRAB]),
                ),
                (3, 137, 46, xi_select_body(T_WIN, &[(2, &[1 << 4])])),
                (4, 137, 46, xi_select_body(T_WIN, &[(2, &[0])])),
            ] {
                f.dispatch(UNTRUSTED, seq, maj, min, &body);
                assert!(f.drain(UNTRUSTED).is_empty());
            }
            assert!(!has_xi_entry(&f, UNTRUSTED, tw));
        }
        f.dispatch(TRUSTED, 1, 8, 0, &words(&[T_WIN]));
        for (seq, maj, min, body) in [
            (2, 2u8, 0u8, words(&[T_WIN, 0x0800, BP])),
            (
                3,
                137,
                6,
                xi1_select_extension_event_body(T_WIN, &[XI1_GRAB]),
            ),
            (4, 137, 46, xi_select_body(T_WIN, &[(2, &[1 << 4])])),
        ] {
            f.dispatch(TRUSTED, seq, maj, min, &body);
            assert!(f.drain(TRUSTED).is_empty());
        }
        f.dispatch(TRUSTED, 5, 3, 0, &words(&[T_WIN]));
        let attrs = f.drain(TRUSTED);
        let all_masks = u32::from_le_bytes(attrs[32..36].try_into().unwrap());
        let press = HostPointerEvent {
            origin: InputOrigin::NestedHost,
            kind: PointerEventKind::ButtonPress,
            detail: 1,
            host_xid: 0,
            time: 1,
            root_x: 4,
            root_y: 4,
            event_x: 4,
            event_y: 4,
            state: 0,
            crossing_mode: 0,
            child: 0,
            raw_motion: Default::default(),
            tree_change: false,
            device_axes: None,
        };
        let _ = pointer_event_fanout_to_state(
            &mut f.state,
            &mut f.backend,
            &HostXidMap::new(),
            press,
            true,
            false,
        );
        (all_masks, f.drain(TRUSTED), f.drain(UNTRUSTED))
    };
    let without = run_case(false);
    assert!(!without.1.is_empty(), "button press reached trusted client");
    assert_eq!(run_case(true), without);

    let mut rev = fixture(true);
    rev.dispatch(TRUSTED, 1, 2, 0, &words(&[T_WIN, 0x0800, BP]));
    rev.dispatch(
        TRUSTED,
        2,
        137,
        6,
        &xi1_select_extension_event_body(T_WIN, &[XI1_GRAB]),
    );
    assert!(rev.drain(TRUSTED).is_empty());
    rev.dispatch(UNTRUSTED, 1, 2, 0, &words(&[T_WIN, 0x0800, BP]));
    rev.dispatch(
        UNTRUSTED,
        2,
        137,
        6,
        &xi1_select_extension_event_body(T_WIN, &[XI1_GRAB]),
    );
    assert!(rev.drain(UNTRUSTED).is_empty());
    assert!(!has_xi_entry(&rev, UNTRUSTED, tw));
}

#[test]
fn trusted_into_untrusted() {
    const U_PIC: u32 = 0x200_0005;
    const U_ALARM: u32 = 0x200_0006;
    const U_FONT: u32 = 0x200_0007;
    const U_CUR: u32 = 0x200_0008;
    const NEW_WIN: u32 = 0x100_0091;

    let setup = |with_policy: bool| {
        let mut f = fixture(with_policy);
        f.dispatch(TRUSTED, 1, 56, 0, &words(&[T_GC, 0x04, 0x1234]));
        f.dispatch(UNTRUSTED, 1, 133, 33, &words(&[U_PIC, 0, 0]));
        f.dispatch(
            UNTRUSTED,
            2,
            142,
            x11sync::CREATE_ALARM,
            &words(&[U_ALARM, 0]),
        );
        let mut font = words(&[U_FONT, 5]);
        font.extend_from_slice(b"fixed\0\0\0");
        f.dispatch(UNTRUSTED, 3, 45, 0, &font);
        f.state
            .resources
            .create_cursor(UNTRUSTED, ResourceId(U_CUR));
        for c in [TRUSTED, UNTRUSTED] {
            f.drain(c);
        }
        f
    };

    let mut poly = words(&[U_WIN, U_GC, 0]);
    poly.push(255);
    poly.extend_from_slice(&U_FONT.to_be_bytes());
    let denied = [
        (
            "create_win",
            1,
            24,
            xi_hotplug_create_window_body(NEW_WIN, U_WIN),
            U_WIN,
        ),
        ("reparent", 7, 0, words(&[T_WIN, U_WIN, 0]), U_WIN),
        ("chg_gc", 56, 0, words(&[U_GC, 0x04, 0x1234]), U_GC),
        ("copy_gc", 57, 0, words(&[T_GC, U_GC, 0x04]), U_GC),
        ("chg_pic", 133, 5, words(&[U_PIC, 0x01, 1]), U_PIC),
        ("poly_text8", 74, 0, poly.clone(), U_GC),
        ("poly_text16", 75, 0, poly, U_GC),
        (
            "chg_alarm",
            142,
            x11sync::CHANGE_ALARM,
            words(&[U_ALARM, x11sync::CA_COUNTER, x11sync::IDLETIME_COUNTER]),
            U_ALARM,
        ),
    ];
    for (name, major, data, body, target) in denied {
        let minor = if major < 128 { 0 } else { data };
        let mut f = setup(true);
        let before = f.backend.calls().len();
        f.dispatch(TRUSTED, 9, major, data, &body);
        assert_eq!(
            f.drain(TRUSTED),
            bad_access(target, major, minor, 9),
            "{name}"
        );
        assert_eq!(f.backend.calls().len() - before, 0, "{name}: backend");
        assert!(f.state.resources.window(ResourceId(NEW_WIN)).is_none());
        assert_eq!(
            f.state.resources.window(ResourceId(T_WIN)).unwrap().parent,
            ROOT_WINDOW
        );
        let gc = f.state.resources.gc(ResourceId(U_GC)).unwrap();
        assert_eq!((gc.foreground, gc.font), (0, None), "{name}: gc");
        assert_eq!(f.state.sync_alarms[&U_ALARM].counter, 0, "{name}: alarm");
    }

    for (name, major, data, body) in [
        ("cwa_cursor", 2, 0, words(&[U_WIN, 0x4000, U_CUR])),
        ("save_set", 6, 0, words(&[U_WIN])),
        ("frame", 7, 0, words(&[U_WIN, T_WIN, 0])),
        (
            "picture",
            133,
            4,
            words(&[0x0100_0092, U_WIN, x11::RENDER_FMT_XRGB32, 0]),
        ),
        (
            "redirect",
            144,
            x11composite::REDIRECT_WINDOW,
            words(&[U_WIN, 0]),
        ),
        ("configure", 12, 0, words(&[U_WIN, 0x04, 24])),
    ] {
        let mut with = setup(true);
        let mut without = setup(false);
        with.dispatch(TRUSTED, 9, major, data, &body);
        without.dispatch(TRUSTED, 9, major, data, &body);
        let got = with.drain(TRUSTED);
        assert_eq!(got, without.drain(TRUSTED), "{name}");
        assert!(got.is_empty(), "{name}");
    }
}

#[test]
fn missing_window() {
    const MISSING: u32 = 0x7fff_0001;
    const EID: u32 = 0x200_0090;
    let present_sel = words(&[EID, MISSING, 1]);
    // The window is looked up before the invalid ordering.
    let shape_rects = words(&[99 << 16, MISSING, 0]);
    let xfixes_shape = words(&[MISSING, 0, 0, 0]);
    let cases = [
        (
            "present_select",
            145,
            x11present::SELECT_INPUT,
            present_sel.as_slice(),
        ),
        ("shape_rects", 141, x11shape::RECTANGLES, &shape_rects),
        (
            "xfixes_shape",
            140,
            x11xfixes::SET_WINDOW_SHAPE_REGION,
            &xfixes_shape,
        ),
    ];
    for (name, major, minor, body) in cases {
        let mut f = fixture(true);
        f.dispatch(UNTRUSTED, 1, 140, 0, &words(&[5, 0]));
        f.drain(UNTRUSTED);
        f.dispatch(UNTRUSTED, 9, major, minor, body);
        assert_eq!(
            f.drain(UNTRUSTED),
            bad_error(x11::error::BAD_WINDOW, MISSING, major, minor, 9),
            "{name}"
        );
        assert!(!f.state.present_event_selections.contains_key(&EID));
        assert!(crate::nested::shape_region(&f.state, ResourceId(MISSING), 0).is_none());

        let mut tw = fixture(true);
        let mut to = fixture(false);
        for g in [&mut tw, &mut to] {
            g.dispatch(TRUSTED, 1, 140, 0, &words(&[5, 0]));
            g.drain(TRUSTED);
            let mut body = body.to_vec();
            if name == "shape_rects" {
                body[2] = 0;
            }
            if name == "present_select" {
                body[..4].copy_from_slice(&0x0100_0090u32.to_le_bytes());
            }
            g.dispatch(TRUSTED, 9, major, minor, &body);
        }
        let got = tw.drain(TRUSTED);
        assert_eq!(got, to.drain(TRUSTED), "t {name}");
        assert!(got.is_empty(), "t {name}");
    }
}

#[test]
fn glx_backing_window() {
    const MISSING: u32 = 0x7fff_0001;
    const NEW_GLX: u32 = 0x200_0095;
    const U_GLX: u32 = 0x200_0096;

    let mut f = fixture(true);
    let missing_create = words(&[0, 0x101, MISSING, NEW_GLX]);
    f.dispatch(UNTRUSTED, 9, 148, x11glx::CREATE_WINDOW, &missing_create);
    assert_eq!(
        f.drain(UNTRUSTED),
        bad_error(
            x11::error::BAD_WINDOW,
            MISSING,
            148,
            x11glx::CREATE_WINDOW,
            9
        )
    );
    assert!(!f.state.glx_drawables.contains_key(&NEW_GLX));
    // A new id in use is refused first, whatever the window is.
    let bad_id = words(&[0, 0x101, MISSING, U_PIX]);
    f.dispatch(UNTRUSTED, 10, 148, x11glx::CREATE_WINDOW, &bad_id);
    assert_eq!(f.drain(UNTRUSTED)[1], x11::error::BAD_ID_CHOICE);

    let mut tw = fixture(true);
    let mut to = fixture(false);
    let t_create = words(&[0, 0x101, MISSING, 0x100_0095]);
    tw.dispatch(TRUSTED, 9, 148, x11glx::CREATE_WINDOW, &t_create);
    to.dispatch(TRUSTED, 9, 148, x11glx::CREATE_WINDOW, &t_create);
    let got = tw.drain(TRUSTED);
    assert_eq!(got, to.drain(TRUSTED));
    assert!(got.is_empty() && tw.state.glx_drawables.contains_key(&0x100_0095));

    let bind = words(&[
        x11glx::VENDOR_CODE_BIND_TEX_IMAGE,
        0,
        U_GLX,
        x11glx::GLX_FRONT_LEFT_EXT,
    ]);
    let mut g = fixture(true);
    g.dispatch(
        UNTRUSTED,
        1,
        148,
        x11glx::CREATE_WINDOW,
        &words(&[0, 0x101, U_WIN, U_GLX]),
    );
    g.dispatch(UNTRUSTED, 2, 4, 0, &words(&[U_WIN]));
    create_notify_window(&mut g, TRUSTED, ResourceId(U_WIN), 8, 8);
    g.drain(UNTRUSTED);
    for is_pix in [false, true] {
        if is_pix {
            g.dispatch(TRUSTED, 1, 4, 0, &words(&[U_WIN]));
            g.dispatch(
                TRUSTED,
                2,
                53,
                24,
                &words(&[U_WIN, ROOT_WINDOW.0, 0x0008_0008]),
            );
            g.drain(TRUSTED);
        }
        let label = if is_pix { "pixmap" } else { "window" };
        g.dispatch(
            UNTRUSTED,
            9,
            148,
            x11glx::GET_DRAWABLE_ATTRIBUTES,
            &words(&[U_GLX]),
        );
        assert_eq!(
            g.drain(UNTRUSTED),
            bad_access(U_WIN, 148, x11glx::GET_DRAWABLE_ATTRIBUTES, 9),
            "attrs {label}"
        );
        let before = g.backend.calls().len();
        g.dispatch(UNTRUSTED, 10, 148, x11glx::VENDOR_PRIVATE, &bind);
        assert_eq!(
            g.drain(UNTRUSTED),
            bad_access(U_WIN, 148, x11glx::VENDOR_PRIVATE, 10),
            "bind {label}"
        );
        assert_eq!(g.backend.calls().len() - before, 0, "bind {label}: backend");
    }
}

#[test]
fn untrusted_redirect_does_not_stop_a_compositor() {
    const MOVED: u32 = 0x200_0005;
    let manual = |w: u32| words(&[w, 1]);
    let mut f = fixture(true);
    let child = xi_hotplug_create_window_body(MOVED, U_WIN);
    f.dispatch(UNTRUSTED, 1, 1, 24, &child);
    for w in [U_WIN, MOVED] {
        f.dispatch(UNTRUSTED, 2, 144, x11composite::REDIRECT_WINDOW, &manual(w));
    }
    let screen = manual(ROOT_WINDOW.0);
    f.dispatch(TRUSTED, 1, 144, x11composite::REDIRECT_SUBWINDOWS, &screen);
    f.dispatch(UNTRUSTED, 3, 7, 0, &words(&[MOVED, ROOT_WINDOW.0, 0]));
    assert!(f.drain(TRUSTED).is_empty() && f.drain(UNTRUSTED).is_empty());
    for w in [T_WIN, U_WIN, MOVED] {
        let records = f.state.composite_redirects.window_records(ResourceId(w));
        assert!(records.iter().any(|r| r.owner == TRUSTED), "0x{w:x}");
    }
    f.dispatch(OTHER, 4, 144, x11composite::REDIRECT_WINDOW, &manual(O_WIN));
    let refused = bad_access(O_WIN, 144, x11composite::REDIRECT_WINDOW, 4);
    assert_eq!(f.drain(OTHER), refused);
}
