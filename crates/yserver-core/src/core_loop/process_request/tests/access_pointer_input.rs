//! Natural pointer walks under a Receive denial (PR 4c part 2, pointer and XI1).
//!
//! The tree is root > P (FOCUS) > C (CHILD), with the pointer over C. Rows use
//! the master pointer origin `XTest(2)` and ButtonPress unless they state
//! otherwise. Each row runs the no-policy, allow-all and denied modes through
//! `check_row`, so the literal frames and Receive calls per client are pinned.
//! The mutation each test must kill is named in its comment.

use super::{
    access_input_support::*,
    access_notify_support::{DENY, NotifyFixture, split_frames},
    access_xi_notify::xi1_class,
    extensions::ExtensionHook,
};
use crate::{
    access::{Decision, EventSubject},
    core_loop::{DeviceInfo, InputOrigin, pointer_fanout::pointer_event_fanout_to_state},
    host_x11::{HostPointerEvent, HostXidMap, PointerEventKind},
    server::{QueuedInputEvent, ServerState, Xi1SyncState},
    xinput::{DEVICEID_MASTER_POINTER, DEVICEID_XTEST_POINTER, InputCapabilities, InputSourceId},
};
use yserver_protocol::x11::{ClientId, ResourceId};

/// Core ButtonPressMask and MotionNotify mask bits.
const CORE_BUTTON_PRESS: u32 = 1 << 2;
const CORE_MOTION: u32 = 1 << 6;
const CORE_BUTTON_RELEASE: u32 = 1 << 3;
/// XI2 mask bits, one per event type: ButtonPress (4) and Motion (6).
const XI_BUTTON_PRESS: u32 = 1 << 4;
const XI_MOTION: u32 = 1 << 6;
/// XIAllDevices, the device id that selects every device.
const XI_ALL_DEVICES: u16 = 0;
/// The source id of the physical pointer in the Physical-origin row.
const PHYSICAL_SOURCE: u64 = 0xA75_400;

const XTEST_MASTER: InputOrigin = InputOrigin::XTest(DEVICEID_MASTER_POINTER);
const XTEST_SLAVE: InputOrigin = InputOrigin::XTest(DEVICEID_XTEST_POINTER);

const fn press(origin: InputOrigin) -> Drive {
    Drive::Pointer {
        origin,
        kind: PointerEventKind::ButtonPress,
        button: 1,
        to: POINTER,
        delta: (0, 0),
    }
}

/// The root position of the motion rows: still over C.
const MOTION_TO: (i16, i16) = (125, 125);

/// A move from the pointer's place to `MOTION_TO`.
const fn motion(origin: InputOrigin) -> Drive {
    Drive::Pointer {
        origin,
        kind: PointerEventKind::MotionNotify,
        button: 0,
        to: MOTION_TO,
        delta: (5, 5),
    }
}

/// The root origins of P (FOCUS) and C (CHILD) in the tree.
const P_ORIGIN: (i16, i16) = (100, 100);
const C_ORIGIN: (i16, i16) = (110, 110);

/// The event P gives a copy of the pointer at the press position (`POINTER`).
const P_EVENT: (i16, i16) = (POINTER.0 - P_ORIGIN.0, POINTER.1 - P_ORIGIN.1);
/// The event C gives a copy of the pointer at the press position (`POINTER`).
const C_EVENT: (i16, i16) = (POINTER.0 - C_ORIGIN.0, POINTER.1 - C_ORIGIN.1);
/// The event P gives a copy of the pointer at the motion target (`MOTION_TO`).
const MOTION_EVENT_AT_P: (i16, i16) = (MOTION_TO.0 - P_ORIGIN.0, MOTION_TO.1 - P_ORIGIN.1);

/// Registers a physical pointer source with the XI registry.
fn register_physical_pointer(state: &mut ServerState) {
    let info = DeviceInfo {
        source_id: InputSourceId(PHYSICAL_SOURCE),
        enabled: true,
        resume_key: None,
        capabilities: InputCapabilities {
            keyboard: false,
            pointer: true,
            touch: false,
        },
        name: format!("pointer source {PHYSICAL_SOURCE}"),
        device_node: format!("/dev/input/event{PHYSICAL_SOURCE}"),
        sysname: format!("event{PHYSICAL_SOURCE}"),
        vendor_id: 1,
        product_id: PHYSICAL_SOURCE as u32,
        is_touchpad: false,
        config: crate::core_loop::message::LibinputConfigSnapshot::default(),
    };
    let _ = state.xi_register_source(&info);
}

/// Moves the sprite onto the pointer's place before the row's event, so the
/// slave pass starts from C as it does in a session (Xorg delivers slave motion
/// to the window the sprite left). Nothing is selected yet, so nothing is sent.
fn park_pointer(f: &mut NotifyFixture) {
    park_pointer_at(f, POINTER);
}

/// As `park_pointer`, at the root position `at`.
fn park_pointer_at(f: &mut NotifyFixture, at: (i16, i16)) {
    let dropped = pointer_event_fanout_to_state(
        &mut f.state,
        &mut f.backend,
        &HostXidMap::new(),
        HostPointerEvent {
            origin: XTEST_MASTER,
            kind: PointerEventKind::MotionNotify,
            host_xid: 0,
            detail: 0,
            time: TIME,
            root_x: at.0,
            root_y: at.1,
            event_x: at.0,
            event_y: at.1,
            state: 0,
            crossing_mode: 0,
            child: 0,
            raw_dx: 0,
            raw_dy: 0,
            device_axes: None,
            tree_change: false,
        },
        true,
        false,
    );
    assert!(
        dropped.is_empty(),
        "parking the pointer queued a disconnect"
    );
}

// ---- P1 ------------------------------------------------------------------

fn setup_p1(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
}

const P1: Row = Row {
    name: "p1_denied_core_selector_does_not_stop_the_core_walk",
    setup: setup_p1,
    drive: press(XTEST_MASTER),
    deny: &[(B, CallKind::Core, CHILD)],
    denied_grab: Some(&[Grab::Pointer(PointerGrab {
        owner: A,
        window: FOCUS,
        implicit: true,
        passive: false,
        via_xi2: false,
    })]),
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(B, Kind::Core, CHILD)],
        calls: &[(B, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, FOCUS)],
        calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
};

/// Mutation: the core walk stops at any window with a core selector, without
/// asking Receive (selection-only stop). A then never sees the press.
#[test]
fn p1_denied_core_selector_does_not_stop_the_core_walk() {
    check_row(&P1);
}

// ---- P2 ------------------------------------------------------------------

fn setup_p2(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
}

const P2: Row = Row {
    name: "p2_denied_xi2_selector_does_not_absorb_core",
    setup: setup_p2,
    drive: press(XTEST_MASTER),
    deny: &[(B, CallKind::Xi2, CHILD)],
    denied_grab: Some(&[Grab::Pointer(PointerGrab {
        owner: A,
        window: FOCUS,
        implicit: true,
        passive: false,
        via_xi2: false,
    })]),
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, FOCUS)],
        calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Core, FOCUS)],
    },
};

/// Mutation: an XI2 selection absorbs the walk whether or not its copy is
/// allowed (selection-only absorption), or the denied XI2 copy is checked twice.
#[test]
fn p2_denied_xi2_selector_does_not_absorb_core() {
    check_row(&P2);
}

// ---- P3 ------------------------------------------------------------------

fn setup_p3(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
}

const P3: Row = Row {
    name: "p3_xi2_walk_skips_a_denied_window",
    setup: setup_p3,
    drive: press(XTEST_MASTER),
    deny: &[(B, CallKind::Xi2, CHILD)],
    denied_grab: Some(&[Grab::Pointer(PointerGrab {
        owner: A,
        window: FOCUS,
        implicit: true,
        passive: false,
        via_xi2: true,
    })]),
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
        calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Xi2, FOCUS)],
    },
};

/// Mutation: the XI2 route window is the first window with a selection rather
/// than the first with an allowed one, so the denied copy at C ends the walk.
#[test]
fn p3_xi2_walk_skips_a_denied_window() {
    check_row(&P3);
}

// ---- P4 ------------------------------------------------------------------

fn setup_p4(f: &mut NotifyFixture) {
    tree(f);
    park_pointer(f);
    select_xi2(f, B, CHILD, XI_ALL_DEVICES, XI_MOTION);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_MOTION);
}

/// Allow-all: B's slave and master forms at C come from one check.
const P4_ALLOWED: Row = Row {
    name: "p4_slave_and_master_forms_share_one_check",
    setup: setup_p4,
    drive: motion(XTEST_SLAVE),
    deny: &[],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[
            (B, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
            (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[
            (B, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
            (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
};

/// Denied: B's one check covers both forms, so B gets neither and A's master
/// form at P is the only copy.
const P4_DENIED: Row = Row {
    name: "p4_slave_and_master_forms_share_one_check",
    setup: setup_p4,
    drive: motion(XTEST_SLAVE),
    deny: &[(B, CallKind::Xi2, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: MOTION_EVENT_AT_P,
    }],
    allow: Expect {
        frames: &[
            (B, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
            (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
        calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Xi2, FOCUS)],
    },
};

/// Mutation: the slave and master forms each ask Receive (two calls for B),
/// or the master form is checked at the slave pass's window.
#[test]
fn p4_slave_and_master_forms_share_one_check() {
    check_row(&P4_ALLOWED);
    check_row(&P4_DENIED);
}

// ---- P4b -----------------------------------------------------------------

/// The pointer sits on P outside C, so the slave pass starts from P while the
/// live target is C.
const OUTSIDE_C: (i16, i16) = (105, 105);

fn setup_p4b(f: &mut NotifyFixture) {
    tree(f);
    park_pointer_at(f, OUTSIDE_C);
    select_xi2(f, B, CHILD, DEVICEID_XTEST_POINTER, XI_MOTION);
}

/// A slave motion moves the sprite from P into C. B selects the slave form on C
/// only, so the slave form (routed from P) has no recipient and B gets nothing,
/// in every mode. The route from the live target C writes no slave copy, so it
/// asks nothing.
const P4B: Row = Row {
    name: "p4b_no_check_for_the_slave_route_from_the_live_target",
    setup: setup_p4b,
    drive: motion(XTEST_SLAVE),
    deny: &[(B, CallKind::Xi2, CHILD)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
};

/// Mutation: the slave form's route from the live target (not the earlier
/// window) goes through the memo (`slave_form_checked` there), so B's selection
/// on C is asked although no copy of it is ever written.
#[test]
fn p4b_no_check_for_the_slave_route_from_the_live_target() {
    check_row(&P4B);
}

// ---- P4c -----------------------------------------------------------------

fn setup_p4c(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, XI_ALL_DEVICES, XI_BUTTON_PRESS);
}

/// Allow-all: B's slave press copy (routed by the slave press route) and its
/// master copy at C share the one check the master route made.
const P4C_ALLOWED: Row = Row {
    name: "p4c_slave_press_and_master_forms_share_one_check",
    setup: setup_p4c,
    drive: press(XTEST_SLAVE),
    deny: &[],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[
            (B, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
            (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[
            (B, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
            (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
};

/// Denied: neither form is written, and the one call is not repeated.
const P4C_DENIED: Row = Row {
    name: "p4c_slave_press_and_master_forms_share_one_check",
    setup: setup_p4c,
    drive: press(XTEST_SLAVE),
    deny: &[(B, CallKind::Xi2, CHILD)],
    denied_grab: Some(&[]),
    moved: &[],
    allow: Expect {
        frames: &[
            (B, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
            (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(B, CallKind::Xi2, CHILD)],
    },
};

/// Mutation: the slave press copy (not a grab attempt) takes a fresh
/// `receive_allows` instead of the dispatch memo, so B is asked twice.
#[test]
fn p4c_slave_press_and_master_forms_share_one_check() {
    check_row(&P4C_ALLOWED);
    check_row(&P4C_DENIED);
}

// ---- P5 ------------------------------------------------------------------

fn setup_p5(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
}

/// Allow-all: A's master XI2 copy shadows its core copy at C.
const P5_ALLOWED: Row = Row {
    name: "p5_denied_xi2_reopens_that_clients_core",
    setup: setup_p5,
    drive: press(XTEST_MASTER),
    deny: &[],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
};

/// Denied: A's XI2 copy is refused, so its core copy at C is delivered.
const P5_DENIED: Row = Row {
    name: "p5_denied_xi2_reopens_that_clients_core",
    setup: setup_p5,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Xi2, CHILD)],
    denied_grab: Some(&[Grab::Pointer(PointerGrab {
        owner: A,
        window: CHILD,
        implicit: true,
        passive: false,
        via_xi2: false,
    })]),
    moved: &[Moved {
        client: A,
        window: CHILD,
        child: 0,
        event: C_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
    },
};

/// Mutation: A's core copy is shadowed by its XI2 selection, not by the copy
/// that is allowed, so the denied XI2 still hides the core copy at C.
#[test]
fn p5_denied_xi2_reopens_that_clients_core() {
    check_row(&P5_ALLOWED);
    check_row(&P5_DENIED);
}

// ---- P5b -----------------------------------------------------------------

fn setup_p5b(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, B, FOCUS, CORE_BUTTON_PRESS);
}

/// Denying A's core copy at C changes nothing: a shadowed core copy is not
/// checked, and the walk stops at C as it does with allow-all.
const P5B_CORE_DENIED: Row = Row {
    name: "p5b_shadow_follows_the_master_copy_anywhere",
    setup: setup_p5b,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, CHILD)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
        calls: &[(A, CallKind::Xi2, FOCUS)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
        calls: &[(A, CallKind::Xi2, FOCUS)],
    },
};

/// Denying A's master XI2 copy at P reopens A's core copy at C, and the walk
/// stops there, so B at P gets nothing.
const P5B_XI2_DENIED: Row = Row {
    name: "p5b_shadow_follows_the_master_copy_anywhere",
    setup: setup_p5b,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Xi2, FOCUS)],
    denied_grab: Some(&[Grab::Pointer(PointerGrab {
        owner: A,
        window: CHILD,
        implicit: true,
        passive: false,
        via_xi2: false,
    })]),
    moved: &[Moved {
        client: A,
        window: CHILD,
        child: 0,
        event: C_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
        calls: &[(A, CallKind::Xi2, FOCUS)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Xi2, FOCUS), (A, CallKind::Core, CHILD)],
    },
};

/// Mutation: a shadow that only applies at the same window (the core copy at C
/// is checked and then deduplicated), or a shadowed core copy that is still
/// checked before the walk stops.
#[test]
fn p5b_shadow_follows_the_master_copy_anywhere() {
    check_row(&P5B_CORE_DENIED);
    check_row(&P5B_XI2_DENIED);
}

// ---- P5c -----------------------------------------------------------------

fn setup_p5c(f: &mut NotifyFixture) {
    tree(f);
    park_pointer(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_MOTION);
    select_core(f, A, CHILD, CORE_MOTION);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_MOTION);
    select_xi2(f, A, FOCUS, DEVICEID_XTEST_POINTER, XI_MOTION);
}

/// Denied: the master route is P (A's master copy), so A's core copy at C is
/// shadowed and A gets its slave and master forms at P, with no core copy.
const P5C_DENIED: Row = Row {
    name: "p5c_shadow_uses_the_allowed_master_route",
    setup: setup_p5c,
    drive: motion(XTEST_SLAVE),
    deny: &[(B, CallKind::Xi2, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: MOTION_EVENT_AT_P,
    }],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_POINTER), FOCUS),
            (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Xi2, FOCUS)],
    },
    denied: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_POINTER), FOCUS),
            (A, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS),
        ],
        calls: &[(B, CallKind::Xi2, CHILD), (A, CallKind::Xi2, FOCUS)],
    },
};

/// Mutation: the shadow uses the selection-only master route, which ends at C
/// (B's selection); A then keeps its core copy at C and gets no XI2 at P.
#[test]
fn p5c_shadow_uses_the_allowed_master_route() {
    check_row(&P5C_DENIED);
}

// ---- P6 ------------------------------------------------------------------

fn setup_p6(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
}

/// A slave press: A's core copy is deferred behind the slave pass. Denying it
/// drops that copy at admission, after the slave XI2 copy was written.
const P6_DENIED: Row = Row {
    name: "p6_deferred_core_copy_is_checked_at_admission",
    setup: setup_p6,
    drive: press(XTEST_SLAVE),
    deny: &[(A, CallKind::Core, CHILD)],
    denied_grab: Some(&[Grab::SlavePointer {
        device: DEVICEID_XTEST_POINTER,
        grab: PointerGrab {
            owner: A,
            window: CHILD,
            implicit: true,
            passive: false,
            via_xi2: true,
        },
    }]),
    moved: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD),
            (A, Kind::Core, CHILD),
        ],
        calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Xi2, CHILD)],
    },
};

/// Mutation: the deferred core copy is checked again at the flush (two calls),
/// or never checked (the copy is written with no call).
#[test]
fn p6_deferred_core_copy_is_checked_at_admission() {
    check_row(&P6_DENIED);
}

// ---- P7 ------------------------------------------------------------------

/// A physical pointer holds button 1; the XTest slave then presses button 1,
/// so the master form is not written and B's master XI2 copy is never checked.
/// The physical press runs first, before B selects, so no grab exists when the
/// second press routes: the master form's `master_accepted` is the only thing
/// that keeps the natural call from happening.
fn setup_p7(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(&mut f.state);
    drive(
        f,
        Drive::Pointer {
            origin: InputOrigin::Physical(InputSourceId(PHYSICAL_SOURCE)),
            kind: PointerEventKind::ButtonPress,
            button: 1,
            to: POINTER,
            delta: (0, 0),
        },
    );
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
}

const P7: Row = Row {
    name: "p7_no_check_for_a_form_not_emitted",
    setup: setup_p7,
    drive: press(XTEST_SLAVE),
    deny: &[(B, CallKind::Xi2, CHILD)],
    denied_grab: Some(&[]),
    moved: &[],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
};

/// Guard: a master form that is not written asks nothing, so denying B's copy
/// changes nothing. Passes today.
#[test]
fn p7_no_check_for_a_form_not_emitted() {
    check_row(&P7);
}

// ---- grabs and passive activation ---------------------------------
//
// O is client A, the foreign selector F is client B. Core grabs go through
// `GrabPointer`/`GrabButton`, XI2 grabs through `XIGrabDevice`/
// `XIPassiveGrabDevice`. The grab window G is the root unless a row says
// otherwise: it is on no selection of the rows below.

const CORE_GRAB_POINTER: u8 = 26;
const CORE_GRAB_BUTTON: u8 = 28;
const XI_PASSIVE_GRAB_DEVICE: u8 = 54;
const XI_ALLOW_EVENTS: u8 = 53;

/// `GrabPointer` by `owner` on `window`, asynchronous, with the core event mask.
fn grab_pointer(f: &mut NotifyFixture, owner: u32, window: u32, owner_events: bool, mask: u32) {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&(mask as u16).to_le_bytes());
    body.extend_from_slice(&[1, 1]); // async pointer, async keyboard
    body.extend_from_slice(&[0; 12]); // no confinement, no cursor, CurrentTime
    let bytes = send_with_reply(f, owner, CORE_GRAB_POINTER, u8::from(owner_events), &body);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[1]), (1, 0), "GrabPointer replies Success");
}

/// `GrabButton` of button 1 by `owner` on `window` for ButtonPress|Release,
/// with any modifier and the given pointer mode (0 = sync).
fn grab_button(f: &mut NotifyFixture, owner: u32, window: u32, owner_events: bool, sync: bool) {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0x000c_u16.to_le_bytes());
    body.extend_from_slice(&[u8::from(!sync), 1]); // pointer mode (0 sync), async keyboard
    body.extend_from_slice(&[0; 8]); // no confinement, no cursor
    body.extend_from_slice(&[1, 0]); // button 1, pad
    body.extend_from_slice(&0x8000_u16.to_le_bytes()); // AnyModifier
    send(f, owner, CORE_GRAB_BUTTON, u8::from(owner_events), &body);
}

/// `XIGrabDevice` of the master pointer by `owner` on `window`.
fn xi_grab_master_pointer(
    f: &mut NotifyFixture,
    owner: u32,
    window: u32,
    owner_events: bool,
    mask: u32,
) {
    grab_keyboard_device(
        f,
        owner,
        DEVICEID_MASTER_POINTER,
        window,
        owner_events,
        mask,
    );
}

/// `XIPassiveGrabDevice` of button 1 on `device` by `owner` on `window`, any
/// modifier, with the XI2 event mask and the given mode (0 = sync).
fn xi_passive_grab_button(
    f: &mut NotifyFixture,
    owner: u32,
    device: u16,
    window: u32,
    sync: bool,
    owner_events: bool,
    mask: u32,
) {
    let mut body = Vec::with_capacity(36);
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes()); // no cursor
    body.extend_from_slice(&1_u32.to_le_bytes()); // button 1
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&1_u16.to_le_bytes()); // one modifier
    body.extend_from_slice(&1_u16.to_le_bytes()); // one mask word
    body.extend_from_slice(&[0, u8::from(!sync), 1, u8::from(owner_events)]); // Button, mode, async paired, owner_events
    body.extend_from_slice(&0_u16.to_le_bytes()); // pad
    body.extend_from_slice(&mask.to_le_bytes());
    body.extend_from_slice(&0x8000_0000_u32.to_le_bytes()); // XIAnyModifier
    send_with_reply(f, owner, XI_MAJOR, XI_PASSIVE_GRAB_DEVICE, &body);
}

/// The literal frame the grab-window fallback writes to A: event window the
/// root, child its child toward the pointer (P), coordinates the root's.
const AT_ROOT: Moved = Moved {
    client: A,
    window: ROOT,
    child: FOCUS,
    event: POINTER,
};

// ---- P8 ------------------------------------------------------------------

fn setup_p8(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

const P8: Row = Row {
    name: "p8_denied_owner_copy_continues_the_natural_walk",
    setup: setup_p8,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, FOCUS)],
        calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
};

/// Mutation: the owner qualifies by selection (the route returns C although the
/// copy there is denied, so nothing is written), or the natural core write asks
/// again (a second call for A at C when allowed).
#[test]
fn p8_denied_owner_copy_continues_the_natural_walk() {
    check_row(&P8);
}

// ---- P9 ------------------------------------------------------------------

/// O selects the master XI2 press on C, F selects the core press on C (a core
/// ButtonPress selection is exclusive per window, so the two cannot both be core).
fn setup_p9(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    // A also selects on P: a walk the denial did not reject would end there.
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

const P9: Row = Row {
    name: "p9_denied_owner_with_allowed_foreign_falls_back",
    setup: setup_p9,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Xi2, CHILD)],
    denied_grab: None,
    moved: &[AT_ROOT],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[
            (A, CallKind::Xi2, CHILD),
            (B, CallKind::Core, CHILD),
            (A, CallKind::Core, ROOT),
        ],
    },
};

/// The core grab window is C itself: O core on C (denied), F master XI2 on C
/// (allowed). The core fallback is a distinct attempt, so O is asked at C again.
fn setup_p9_core_same_window(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    grab_pointer(f, A, CHILD, true, CORE_BUTTON_PRESS);
}

const P9_CORE_SAME_WINDOW: Row = Row {
    name: "p9_denied_owner_with_allowed_foreign_falls_back",
    setup: setup_p9_core_same_window,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, CHILD)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[
            (A, CallKind::Core, CHILD),
            (B, CallKind::Xi2, CHILD),
            (A, CallKind::Core, CHILD),
        ],
    },
};

/// Mutation: the denied owner keeps walking (or is dropped) although an allowed
/// foreign selector rejects the walk, so the grab window gets no copy; or the
/// core fallback takes the memo's result for (O, G, core) instead of a fresh
/// check (the same-window row then has one call for O, not two).
#[test]
fn p9_denied_owner_with_allowed_foreign_falls_back() {
    check_row(&P9);
    check_row(&P9_CORE_SAME_WINDOW);
}

// ---- P10 -----------------------------------------------------------------

fn setup_p10(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

const P10: Row = Row {
    name: "p10_denied_foreign_selector_does_not_reject",
    setup: setup_p10,
    drive: press(XTEST_MASTER),
    deny: &[(B, CallKind::Core, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, FOCUS)],
        calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
};

/// Mutation: a foreign selector rejects the walk by selection (the denied
/// selector at C sends A to the grab window instead of on to P).
#[test]
fn p10_denied_foreign_selector_does_not_reject() {
    check_row(&P10);
}

// ---- P11 -----------------------------------------------------------------

fn setup_p11(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

const P11: Row = Row {
    name: "p11_owner_qualifies_in_a_later_protocol",
    setup: setup_p11,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, CHILD)],
    denied_grab: None,
    moved: &[AT_ROOT],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[
            (A, CallKind::Core, CHILD),
            (B, CallKind::Xi2, CHILD),
            (A, CallKind::Core, ROOT),
        ],
    },
};

/// A selects the master XI2 press (denied) and the core press (allowed) on C:
/// it qualifies through the later protocol.
fn setup_p11_own_protocols(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, true, CORE_BUTTON_PRESS);
}

const P11_OWN_PROTOCOLS: Row = Row {
    name: "p11_owner_qualifies_in_a_later_protocol",
    setup: setup_p11_own_protocols,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Xi2, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: CHILD,
        child: 0,
        event: C_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
    },
};

/// Mutation: the foreign selectors are evaluated before the owner (an extra
/// call for B when A qualifies), F's master XI2 copy is asked under the
/// grab-owned master form (a call for B in the allowed run), or the owner
/// qualifies only through the first protocol it selected (the second row falls
/// back to the grab window).
#[test]
fn p11_owner_qualifies_in_a_later_protocol() {
    check_row(&P11);
    check_row(&P11_OWN_PROTOCOLS);
}

// ---- P12 -----------------------------------------------------------------

fn setup_p12(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, false, CORE_BUTTON_PRESS);
}

const P12: Row = Row {
    name: "p12_grab_window_denial_counts_as_delivered",
    setup: setup_p12,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, ROOT)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, ROOT)],
    },
};

/// The grab mask lacks ButtonPress: no frame in any mode, but the check still
/// comes first, so the trace has the call at G.
fn setup_p12_mask(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    grab_pointer(f, A, ROOT, false, CORE_MOTION);
}

const P12_MASK: Row = Row {
    name: "p12_grab_window_denial_counts_as_delivered",
    setup: setup_p12_mask,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, ROOT)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, ROOT)],
    },
};

/// An XI2 master grab with owner_events false: the grab-window copy is the
/// only call; F's master XI2 selector on C is never asked.
fn setup_p12_xi2(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    xi_grab_master_pointer(f, A, ROOT, false, XI_BUTTON_PRESS);
}

const P12_XI2: Row = Row {
    name: "p12_grab_window_denial_counts_as_delivered",
    setup: setup_p12_xi2,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Xi2, ROOT)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
        calls: &[(A, CallKind::Xi2, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Xi2, ROOT)],
    },
};

/// Mutation: the check moves behind the grab mask (second row has no call), the
/// denial is not a delivery (C's selectors get the press), or the XI2 grab asks
/// F's selector (a call for B).
#[test]
fn p12_grab_window_denial_counts_as_delivered() {
    check_row(&P12);
    check_row(&P12_MASK);
    check_row(&P12_XI2);
}

// ---- P13 -----------------------------------------------------------------

fn setup_p13(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    xi_grab_master_pointer(f, A, ROOT, true, XI_BUTTON_PRESS);
}

const P13: Row = Row {
    name: "p13_xi2_owner_events_fallback_is_fresh",
    setup: setup_p13,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Xi2, CHILD)],
    denied_grab: None,
    moved: &[AT_ROOT],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
        calls: &[
            (A, CallKind::Xi2, CHILD),
            (B, CallKind::Xi2, CHILD),
            (A, CallKind::Xi2, ROOT),
        ],
    },
};

/// The grab window is C itself: the fallback is a distinct attempt, so A is
/// asked a second time at C (and denied again), not served from the memo.
fn setup_p13_same_window(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    xi_grab_master_pointer(f, A, CHILD, true, XI_BUTTON_PRESS);
}

const P13_SAME_WINDOW: Row = Row {
    name: "p13_xi2_owner_events_fallback_is_fresh",
    setup: setup_p13_same_window,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Xi2, CHILD)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[
            (A, CallKind::Xi2, CHILD),
            (B, CallKind::Xi2, CHILD),
            (A, CallKind::Xi2, CHILD),
        ],
    },
};

/// Mutation: the XI2 owner qualifies by selection (nothing is written at C),
/// the natural XI2 write asks again (two calls for A at C when allowed), or the
/// fallback reuses the memo for G (one call for A at C in the same-window row).
#[test]
fn p13_xi2_owner_events_fallback_is_fresh() {
    check_row(&P13);
    check_row(&P13_SAME_WINDOW);
}

// ---- P14 -----------------------------------------------------------------

/// What one denied activating press left behind: the Receive calls
/// (client, event window, XI2 or core), the bytes each client got, and the
/// fixture to inspect the grab, freeze and queue.
struct Activation {
    f: NotifyFixture,
    seen: std::sync::Arc<std::sync::Mutex<Vec<super::extensions::RecordedExtensionCheck>>>,
    calls: Vec<(u32, u32, bool)>,
}

/// Runs the activating press of `origin` with every Receive call of `client`
/// at `window` denied, after `setup`.
fn activate_denied(
    setup: fn(&mut NotifyFixture),
    origin: InputOrigin,
    client: u32,
    window: u32,
) -> Activation {
    let mut f = NotifyFixture::new();
    setup(&mut f);
    for id in [SEND_CLIENT, A, B] {
        f.drain(ClientId(id));
    }
    let seen = f.install_policy(move |_, call| {
        let denied = call.hook == ExtensionHook::Receive
            && call.client.0 == client
            && call.receive == Some(EventSubject::Window(ResourceId(window)));
        if denied { DENY } else { Decision::Allow }
    });
    drive(&mut f, press(origin));
    let mut run = Activation {
        f,
        seen,
        calls: Vec::new(),
    };
    run.calls = run.receive_calls();
    run
}

impl Activation {
    /// Every Receive call so far: (client, event window, XI2 or core).
    fn receive_calls(&self) -> Vec<(u32, u32, bool)> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.hook == ExtensionHook::Receive)
            .map(|call| {
                let Some(EventSubject::Window(subject)) = call.receive else {
                    panic!("pointer Receive subject {:?}", call.receive);
                };
                let events = call.events.as_deref().expect("Receive batch");
                (call.client.0, subject.0, events[0].extension.is_some())
            })
            .collect()
    }

    /// No client was sent a byte, in particular nobody got the denied press.
    fn assert_no_bytes(&mut self) {
        for id in [SEND_CLIENT, A, B] {
            assert_eq!(self.f.drain(ClientId(id)), Vec::<u8>::new(), "client {id}");
        }
    }

    /// The sync freeze of `device` holds the press: state and stored event.
    fn assert_frozen_with_press(&self, device: u16) {
        let freeze = self.f.state.xi1_frozen.get(&device).expect("freeze entry");
        assert_eq!(freeze.state, Xi1SyncState::FrozenWithEvent);
        assert!(
            matches!(&freeze.stored, Some(QueuedInputEvent::HostPointer(event))
                if event.kind == PointerEventKind::ButtonPress),
            "the press is stored: {:?}",
            freeze.stored
        );
    }

    /// The devices and shape of the queued events, in order.
    fn queued(&self) -> Vec<(u16, &'static str)> {
        self.f
            .state
            .sync_pending
            .iter()
            .map(|pending| {
                let shape = match &pending.event {
                    QueuedInputEvent::HostPointer(_) => "HostPointer",
                    QueuedInputEvent::HostPointerMaster(..) => "HostPointerMaster",
                    _ => "other",
                };
                (pending.device, shape)
            })
            .collect()
    }
}

fn setup_p14_core(f: &mut NotifyFixture) {
    tree(f);
    grab_button(f, A, ROOT, false, true);
}

/// A sync `GrabButton` on G: the activating press is denied to its owner, and
/// the grab still activates, freezes and stores the press. Mutation (all three
/// p14 tests): the denial skips the activation, the freeze or the stored press
/// (a `delivered` gate on the freeze), or a second owner call is made, or the
/// unchecked owner write under `xi2_grab_delivery` delivers the denied copy.
#[test]
fn p14_denied_activating_press_still_activates_and_freezes() {
    let mut run = activate_denied(setup_p14_core, XTEST_MASTER, A, ROOT);
    assert_eq!(run.calls, vec![(A, ROOT, false)], "one fresh check at G");
    run.assert_no_bytes();
    let grab = run.f.state.active_pointer_grab.expect("the grab activated");
    assert_eq!(
        (grab.owner.0, grab.grab_window.0, grab.passive),
        (A, ROOT, true)
    );
    run.assert_frozen_with_press(DEVICEID_MASTER_POINTER);
    follow_with_motion(&mut run, XTEST_MASTER);
    assert_eq!(run.queued(), vec![(DEVICEID_MASTER_POINTER, "HostPointer")]);
}

fn setup_p14_xi2_master_from_slave(f: &mut NotifyFixture) {
    tree(f);
    xi_passive_grab_button(
        f,
        A,
        DEVICEID_MASTER_POINTER,
        ROOT,
        true,
        false,
        XI_BUTTON_PRESS,
    );
}

fn setup_p14_xi2_master_origin(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    xi_passive_grab_button(
        f,
        A,
        DEVICEID_MASTER_POINTER,
        ROOT,
        true,
        false,
        XI_BUTTON_PRESS,
    );
}

/// The motion that follows the activating press, from `origin`.
fn follow_with_motion(run: &mut Activation, origin: InputOrigin) {
    drive(
        &mut run.f,
        Drive::Pointer {
            origin,
            kind: PointerEventKind::MotionNotify,
            button: 0,
            to: MOTION_TO,
            delta: (5, 5),
        },
    );
    run.assert_no_bytes();
}

/// A sync `XIPassiveGrabDevice` on the master from an attached slave origin:
/// A's copy on G is denied, nobody else gets the press, and the grab still
/// freezes with the press stored. The next motion delivers its slave part and
/// defers the master part behind the freeze. Mutation: the XI2 master block asks
/// for the grab window without the emitted-form gate (a phantom call after the
/// motion, and a second one at the thaw).
#[test]
fn p14_denied_xi2_activating_press_still_freezes_from_a_slave_origin() {
    let mut run = activate_denied(setup_p14_xi2_master_from_slave, XTEST_SLAVE, A, ROOT);
    assert_eq!(run.calls, vec![(A, ROOT, true)], "one fresh XI2 check at G");
    run.assert_no_bytes();
    let grab = run.f.state.active_pointer_grab.expect("the grab activated");
    assert_eq!(
        (grab.owner.0, grab.grab_window.0, grab.passive, grab.via_xi2),
        (A, ROOT, true, true)
    );
    run.assert_frozen_with_press(DEVICEID_MASTER_POINTER);
    follow_with_motion(&mut run, XTEST_SLAVE);
    assert_eq!(
        run.queued(),
        vec![(DEVICEID_MASTER_POINTER, "HostPointerMaster")]
    );
    // The deferred master part is not written yet, so nobody is asked for it.
    assert_eq!(
        run.receive_calls(),
        run.calls,
        "no call for the deferred master part"
    );
    // Thawing runs the master part: that is the one attempt, asked once.
    let mut body = Vec::with_capacity(8);
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&DEVICEID_MASTER_POINTER.to_le_bytes());
    body.extend_from_slice(&[0, 0]); // XIAsyncDevice
    send(&mut run.f, A, XI_MAJOR, XI_ALLOW_EVENTS, &body);
    let mut expected = run.calls.clone();
    expected.push((A, ROOT, true));
    assert_eq!(
        run.receive_calls(),
        expected,
        "one call when the master part runs"
    );
}

/// The same grab from a master origin (`xi2_grab_delivery`): A also selects the
/// master XI2 press on C, which is the window its copy is routed to. Denying
/// that copy writes nothing, asks once, and still freezes with the press stored.
#[test]
fn p14_denied_xi2_activating_press_from_a_master_origin_still_freezes() {
    let mut run = activate_denied(setup_p14_xi2_master_origin, XTEST_MASTER, A, CHILD);
    assert_eq!(run.calls, vec![(A, CHILD, true)], "one XI2 check, at C");
    run.assert_no_bytes();
    assert!(
        run.f
            .state
            .active_pointer_grab
            .is_some_and(|grab| grab.passive)
    );
    run.assert_frozen_with_press(DEVICEID_MASTER_POINTER);
    follow_with_motion(&mut run, XTEST_MASTER);
    assert_eq!(run.queued(), vec![(DEVICEID_MASTER_POINTER, "HostPointer")]);
}

// ---- I2 ------------------------------------------------------------------

/// An async `GrabButton` with owner_events on G: the activation dispatch writes
/// only the activating press, on G. O selects core on C and XI2 on P. The core
/// grab block did not route this dispatch, so the XI2 route asks nothing about
/// O's core copy at C, and a denial there changes nothing.
fn setup_activation_owner_events(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
    select_xi2(f, A, FOCUS, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    grab_button(f, A, ROOT, true, false);
}

const ACTIVATION_OWNER_EVENTS: Row = Row {
    name: "activation_route_asks_no_core_copy",
    setup: setup_activation_owner_events,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, CHILD)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
};

/// Mutation: the XI2 block's route asks the core leg in an activation dispatch
/// (`core_checked` true): the denied run then has an O@C core call and walks
/// on to an XI2 press at P.
#[test]
fn activation_route_asks_no_core_copy() {
    check_row(&ACTIVATION_OWNER_EVENTS);
}

fn setup_p14_owner_events_from_slave(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_MOTION);
    xi_passive_grab_button(
        f,
        A,
        DEVICEID_MASTER_POINTER,
        ROOT,
        true,
        true,
        XI_BUTTON_PRESS | XI_MOTION,
    );
}

/// The same sync master grab with owner_events, and A selecting the master XI2
/// motion on C: the follow-up slave motion defers its master part, so the
/// route that would ask A@C for that copy must not ask yet.
/// Mutation: the master block's route takes the memo although the master form
/// is not emitted in this dispatch (a phantom A@C call).
#[test]
fn p14_deferred_master_part_asks_nothing_in_the_route() {
    let mut run = activate_denied(setup_p14_owner_events_from_slave, XTEST_SLAVE, A, ROOT);
    let before = run.receive_calls();
    follow_with_motion(&mut run, XTEST_SLAVE);
    assert_eq!(
        run.queued(),
        vec![(DEVICEID_MASTER_POINTER, "HostPointerMaster")]
    );
    assert_eq!(
        run.receive_calls(),
        before,
        "no call for the deferred master part"
    );
}

// ---- P15-P20: implicit grabs and the slave press protocol -----------------

/// The class value of an XI1 `DeviceButtonGrab` selection, which the router
/// reads as "this input client selected the button grab" (the low byte is the
/// class code, not an event code).
const fn xi1_grab_class(device: u16) -> u32 {
    ((device as u32) << 8) | crate::xinput::XI1_DEVICE_BUTTON_GRAB_CLASS as u32
}

/// The XI1 class of the slave's `DeviceButtonPress`.
fn xi1_slave_press() -> u32 {
    xi1_class(
        DEVICEID_XTEST_POINTER,
        crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET,
    )
}

/// The Receive batch of an XI1 `DeviceButtonPress` copy.
const XI1_PRESS_CALL: CallKind = CallKind::Batch(&[Named::Xi1(
    crate::xinput::XI_DEVICE_BUTTON_PRESS_OFFSET as u16,
)]);

/// The grab fact of a core implicit grab.
const fn core_implicit(owner: u32, window: u32) -> Grab {
    Grab::Pointer(PointerGrab {
        owner,
        window,
        implicit: true,
        passive: false,
        via_xi2: false,
    })
}

const fn xi1_implicit(owner: u32, window: u32) -> Grab {
    Grab::Xi1 {
        device: DEVICEID_XTEST_POINTER,
        owner,
        window,
    }
}

fn setup_p15(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS | CORE_BUTTON_RELEASE);
    select_core(f, B, FOCUS, CORE_BUTTON_PRESS | CORE_BUTTON_RELEASE);
}

const P15: Row = Row {
    name: "p15_denied_candidate_is_not_the_implicit_owner",
    setup: setup_p15,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, CHILD)],
    denied_grab: Some(&[core_implicit(B, FOCUS)]),
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, FOCUS)],
        calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, FOCUS)],
    },
};

/// A denied on C: B on P gets the press and owns the implicit grab; the release,
/// with the pointer still over C, goes to B at P. Mutation (the core
/// candidate): the candidate is any walk recipient, denied or not, so A owns the
/// grab and the release goes to A at C.
#[test]
fn p15_denied_candidate_is_not_the_implicit_owner() {
    check_row(&P15);
    let mut f = NotifyFixture::new();
    setup_p15(&mut f);
    for id in [SEND_CLIENT, A, B] {
        f.drain(ClientId(id));
    }
    f.install_policy(|_, call| {
        let denied = call.hook == ExtensionHook::Receive
            && call.client.0 == A
            && call.receive == Some(EventSubject::Window(ResourceId(CHILD)));
        if denied { DENY } else { Decision::Allow }
    });
    drive(&mut f, press(XTEST_MASTER));
    for id in [A, B] {
        f.drain(ClientId(id));
    }
    drive(
        &mut f,
        Drive::Pointer {
            origin: XTEST_MASTER,
            kind: PointerEventKind::ButtonRelease,
            button: 1,
            to: POINTER,
            delta: (0, 0),
        },
    );
    let mut released = Vec::new();
    for id in [A, B] {
        let order = f.state.clients[&id].byte_order;
        for frame in split_frames(&f.drain(ClientId(id)), order) {
            released.extend(decode(frame, order).map(|seen| (id, seen)));
        }
    }
    assert_eq!(released, vec![(B, (Kind::Core, FOCUS))], "release owner");
}

fn setup_p16(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_BUTTON_PRESS);
}

const P16: Row = Row {
    name: "p16_all_denied_no_implicit_grab",
    setup: setup_p16,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Core, CHILD)],
    denied_grab: Some(&[]),
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, CHILD)],
    },
};

/// A alone on C, denied: nobody receives the press and no pointer grab is
/// active afterwards. Mutation (the core candidate): the denied recipient
/// still qualifies, so A owns an implicit grab it never received a press for.
#[test]
fn p16_all_denied_no_implicit_grab() {
    check_row(&P16);
}

fn setup_p17(f: &mut NotifyFixture) {
    tree(f);
    // A owns C, so it is the implicit-grab owner among equal candidates there.
    f.state
        .resources
        .window_mut(ResourceId(CHILD))
        .expect("C")
        .owner = ClientId(A);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_POINTER, XI_BUTTON_PRESS);
}

const P17: Row = Row {
    name: "p17_xi2_owner_preference_among_allowed",
    setup: setup_p17,
    drive: press(XTEST_MASTER),
    deny: &[(A, CallKind::Xi2, CHILD)],
    denied_grab: Some(&[Grab::Pointer(PointerGrab {
        owner: B,
        window: CHILD,
        implicit: true,
        passive: false,
        via_xi2: true,
    })]),
    moved: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
            (B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, CHILD), (B, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD), (B, CallKind::Xi2, CHILD)],
    },
};

/// Both select the master pointer's XI2 press on C; A is the window's owner and
/// wins with allow-all, and with A denied B owns the grab. Mutation (the
/// XI2 candidate): a denied copy still enters the owner preference.
#[test]
fn p17_xi2_owner_preference_among_allowed() {
    check_row(&P17);
    // The allow-all grab fact is A (the owner), not B.
    let allow = run(&P17, Some(&[]));
    assert_eq!(
        allow.grab,
        vec![Grab::Pointer(PointerGrab {
            owner: A,
            window: CHILD,
            implicit: true,
            passive: false,
            via_xi2: true,
        })]
    );
}

fn setup_p18(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_POINTER, XI_BUTTON_PRESS);
    select_xi1(f, B, CHILD, &[xi1_slave_press()]);
}

const P18: Row = Row {
    name: "p18_denied_slave_xi2_falls_to_xi1",
    setup: setup_p18,
    drive: press(XTEST_SLAVE),
    deny: &[(A, CallKind::Xi2, CHILD)],
    denied_grab: Some(&[xi1_implicit(B, CHILD)]),
    moved: &[Moved {
        client: B,
        window: CHILD,
        child: 0,
        event: C_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD), (B, XI1_PRESS_CALL, CHILD)],
    },
};

/// Slave origin; A selects the slave's XI2 press on C, B its XI1 press on C. A
/// denied: B gets the XI1 form at C and owns the XI1 implicit grab, with one
/// call. Mutation: the protocol is chosen by selection (the XI2 selector wins
/// though denied: B gets nothing); or the XI1 copy is checked a second time.
#[test]
fn p18_denied_slave_xi2_falls_to_xi1() {
    check_row(&P18);
}

fn setup_p19(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(f, B, FOCUS, &[xi1_slave_press()]);
}

const P19: Row = Row {
    name: "p19_denied_xi1_press_continues",
    setup: setup_p19,
    drive: press(XTEST_SLAVE),
    deny: &[(A, XI1_PRESS_CALL, CHILD)],
    denied_grab: Some(&[xi1_implicit(B, FOCUS)]),
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, XI1_PRESS_CALL, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
        calls: &[(A, XI1_PRESS_CALL, CHILD), (B, XI1_PRESS_CALL, FOCUS)],
    },
};

/// A's XI1 press selector on C is denied, B's on P is not: the walk continues
/// and B gets the press at P. Mutation: a denied XI1 selector stops the walk
/// (selection decides the window), so B gets nothing.
#[test]
fn p19_denied_xi1_press_continues() {
    check_row(&P19);
}

fn setup_p20(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(
        f,
        B,
        CHILD,
        &[xi1_slave_press(), xi1_grab_class(DEVICEID_XTEST_POINTER)],
    );
}

const P20: Row = Row {
    name: "p20_xi1_implicit_owner_from_allowed",
    setup: setup_p20,
    drive: press(XTEST_SLAVE),
    deny: &[(B, XI1_PRESS_CALL, CHILD)],
    denied_grab: Some(&[xi1_implicit(A, CHILD)]),
    moved: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
            (B, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
        ],
        calls: &[(A, XI1_PRESS_CALL, CHILD), (B, XI1_PRESS_CALL, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, XI1_PRESS_CALL, CHILD), (B, XI1_PRESS_CALL, CHILD)],
    },
};

/// Two XI1 press selectors on C, the one that also selected the button grab
/// class is denied: the other owns the XI1 implicit grab (allow-all: the grab
/// class holder). Mutation: the owner is chosen among the selectors, not among
/// the allowed recipients, so the denied B owns the grab.
#[test]
fn p20_xi1_implicit_owner_from_allowed() {
    check_row(&P20);
    let allow = run(&P20, Some(&[]));
    assert_eq!(allow.grab, vec![xi1_implicit(B, CHILD)]);
}

fn setup_p20b(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    f.state
        .xi1_passive_grabs
        .push(crate::server::Xi1PassiveGrab {
            owner: ClientId(B),
            deviceid: DEVICEID_XTEST_POINTER,
            grab_window: ResourceId(FOCUS),
            detail: 0,
            modifiers: 0x8000,
            owner_events: false,
            this_mode: 1,
            other_mode: 1,
            is_key: false,
        });
}

const P20B: Row = Row {
    name: "p20b_xi1_passive_activation_asks_no_selector",
    setup: setup_p20b,
    drive: press(XTEST_SLAVE),
    deny: &[(A, XI1_PRESS_CALL, CHILD)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
        calls: &[(B, XI1_PRESS_CALL, FOCUS)],
    },
    denied: Expect {
        frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
        calls: &[(B, XI1_PRESS_CALL, FOCUS)],
    },
};

/// An XI1 passive grab takes the slave press, so the router never reaches the
/// selection walk: A's selector copy is not written and Receive is not asked
/// (the activating write is the grab owner's one fresh check). Mutation: the
/// route asks the XI1 selectors although a passive grab matches (`xi1_routed`
/// ignores it). With the owner denied the grab still activates and nobody gets
/// the press; mutation: the activating write is unchecked.
#[test]
fn p20b_xi1_passive_activation_asks_no_selector() {
    check_row(&P20B);
    check_row(&Row {
        name: "p20b_xi1_passive_activation_owner_denied",
        deny: &[(B, XI1_PRESS_CALL, FOCUS)],
        denied: Expect {
            frames: &[],
            calls: &[(B, XI1_PRESS_CALL, FOCUS)],
        },
        ..P20B
    });
}

/// The press over a root that nothing can hit (unmapped, as `unhit_root`
/// makes it): there is no top level, so the XI2 fanout does not run while the
/// XI1 router still does. A real server always has a mapped root, so this
/// state cannot occur there; the rows pin the ask/write rule (XI2 not asked
/// without a top level, XI1 selectors checked) for the code path that would see it.
const BARE_ROOT: (i16, i16) = (10, 10);

fn unhit_root(f: &mut NotifyFixture) {
    f.state
        .resources
        .window_mut(ResourceId(ROOT))
        .expect("root")
        .map_state = crate::resources::MapState::Unmapped;
}

const fn press_at_bare_root(origin: InputOrigin) -> Drive {
    Drive::Pointer {
        origin,
        kind: PointerEventKind::ButtonPress,
        button: 1,
        to: BARE_ROOT,
        delta: (0, 0),
    }
}

fn setup_i1a(f: &mut NotifyFixture) {
    tree(f);
    park_pointer_at(f, BARE_ROOT);
    unhit_root(f);
    select_xi2(f, A, ROOT, DEVICEID_XTEST_POINTER, XI_BUTTON_PRESS);
    select_xi1(f, B, ROOT, &[xi1_slave_press()]);
}

const I1A: Row = Row {
    name: "i1a_bare_root_slave_xi2_is_not_asked",
    setup: setup_i1a,
    drive: press_at_bare_root(XTEST_SLAVE),
    deny: &[(A, CallKind::Xi2, ROOT)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
};

/// A selects the slave's XI2 press on the root, B its XI1 press, and the press
/// is over the bare root: no XI2 copy is written, so Receive is not asked for
/// A's, and a denial must not hand the press to B (nor give B an XI1 grab).
/// Mutation: the XI2 leg is asked without the top-level condition.
#[test]
fn i1a_bare_root_slave_xi2_is_not_asked() {
    check_row(&I1A);
}

fn setup_i1b(f: &mut NotifyFixture) {
    tree(f);
    park_pointer_at(f, BARE_ROOT);
    unhit_root(f);
    select_xi1(f, A, ROOT, &[xi1_slave_press()]);
    select_xi1(f, B, ROOT, &[xi1_slave_press()]);
}

const I1B: Row = Row {
    name: "i1b_bare_root_xi1_selectors_are_checked",
    setup: setup_i1b,
    drive: press_at_bare_root(XTEST_SLAVE),
    deny: &[(A, XI1_PRESS_CALL, ROOT)],
    denied_grab: Some(&[xi1_implicit(B, ROOT)]),
    moved: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT),
            (B, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT),
        ],
        calls: &[(A, XI1_PRESS_CALL, ROOT), (B, XI1_PRESS_CALL, ROOT)],
    },
    denied: Expect {
        frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT)],
        calls: &[(A, XI1_PRESS_CALL, ROOT), (B, XI1_PRESS_CALL, ROOT)],
    },
};

/// Only XI1 selectors on the root, the press over the bare root: the router
/// writes the XI1 form, so each selector is asked once and the denied one gets
/// nothing. Mutation: the XI1 check is gated on the XI2 flag (here false).
#[test]
fn i1b_bare_root_xi1_selectors_are_checked() {
    check_row(&I1B);
}

// ---- raw copies and smooth scroll -----------------------------------
//
// X is client A, Y is client B, S is the send client.

/// XI2 raw and Motion selection bits.
const XI_RAW_BUTTON_PRESS: u32 = 1 << 15;
const RAW_BUTTON_PRESS_CALL: CallKind = CallKind::Batch(&[Named::Raw(15)]);

/// The device id the registry gives the physical pointer of these rows.
const PHYSICAL_DEVICE: u16 = 6;
const PHYSICAL_SOURCE_ORIGIN: InputOrigin = InputOrigin::Physical(InputSourceId(PHYSICAL_SOURCE));

fn setup_p21(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, ROOT, DEVICEID_MASTER_POINTER, XI_RAW_BUTTON_PRESS);
    select_xi2(f, B, ROOT, DEVICEID_MASTER_POINTER, XI_RAW_BUTTON_PRESS);
    select_xi2(
        f,
        SEND_CLIENT,
        ROOT,
        DEVICEID_XTEST_POINTER,
        XI_RAW_BUTTON_PRESS,
    );
}

const P21: Row = Row {
    name: "p21_denied_raw_root_copy_drops_only_that_copy",
    setup: setup_p21,
    drive: press(XTEST_SLAVE),
    deny: &[(A, RAW_BUTTON_PRESS_CALL, ROOT)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[
            (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_POINTER), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_POINTER), ROOT),
            (B, Kind::Raw(DEVICEID_MASTER_POINTER), ROOT),
        ],
        calls: &[
            (SEND_CLIENT, RAW_BUTTON_PRESS_CALL, ROOT),
            (A, RAW_BUTTON_PRESS_CALL, ROOT),
            (B, RAW_BUTTON_PRESS_CALL, ROOT),
        ],
    },
    denied: Expect {
        frames: &[
            (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_POINTER), ROOT),
            (B, Kind::Raw(DEVICEID_MASTER_POINTER), ROOT),
        ],
        calls: &[
            (SEND_CLIENT, RAW_BUTTON_PRESS_CALL, ROOT),
            (A, RAW_BUTTON_PRESS_CALL, ROOT),
            (B, RAW_BUTTON_PRESS_CALL, ROOT),
        ],
    },
};

/// A and B select the master raw press on the root, S the slave's; A is
/// denied: only A's copy goes, B and S keep theirs, in the same order.
/// Mutation: the raw copies are written unchecked (every denied-run assertion
/// fails), or a denial stops the raw fanout (B or S lose theirs).
#[test]
fn p21_denied_raw_root_copy_drops_only_that_copy() {
    check_row(&P21);
}

/// A physical wheel press (button 4) at C; the master XI2 Motion selectors
/// are X (A) on C and Y (B) on P.
fn setup_scroll_walk(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(&mut f.state);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_POINTER, XI_MOTION);
    select_xi2(f, B, FOCUS, DEVICEID_MASTER_POINTER, XI_MOTION);
}

const SCROLL_MOTION_CALL: CallKind = CallKind::Batch(&[Named::Xi2(6)]);

const P22: Row = Row {
    name: "p22_scroll_motion_follows_the_walk",
    setup: setup_scroll_walk,
    drive: Drive::Pointer {
        origin: PHYSICAL_SOURCE_ORIGIN,
        kind: PointerEventKind::ButtonPress,
        button: 4,
        to: POINTER,
        delta: (0, 0),
    },
    deny: &[(A, SCROLL_MOTION_CALL, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD)],
        calls: &[(A, SCROLL_MOTION_CALL, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Xi2(DEVICEID_MASTER_POINTER), FOCUS)],
        calls: &[
            (A, SCROLL_MOTION_CALL, CHILD),
            (B, SCROLL_MOTION_CALL, FOCUS),
        ],
    },
};

/// The scroll Motion of a wheel press follows the ordinary walk: X's denied
/// copy on C does not stop it, and Y at P gets the Motion.
/// Mutation: the scroll Motion routes by selection only (the denied row then
/// writes nothing for Y and asks nothing of Y), or is written unchecked.
#[test]
fn p22_scroll_motion_follows_the_walk() {
    check_row(&P22);
}

const STOP_BATCH: CallKind = CallKind::Batch(&[Named::Xi2(6), Named::Xi2(6)]);

const fn scroll_stop() -> Drive {
    Drive::ScrollStop {
        origin: PHYSICAL_SOURCE_ORIGIN,
        at: POINTER,
    }
}

const P23_ALLOWED_AND_DENIED: Row = Row {
    name: "p23_scroll_stop_is_not_rerouted",
    setup: setup_scroll_walk,
    drive: scroll_stop(),
    deny: &[(A, STOP_BATCH, CHILD)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(A, STOP_BATCH, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, STOP_BATCH, CHILD)],
    },
};

fn setup_scroll_stop_two_forms(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(&mut f.state);
    select_xi2(f, A, CHILD, XI_ALL_DEVICES, XI_MOTION);
}

const P23_TWO_FORMS: Row = Row {
    name: "p23_scroll_stop_is_not_rerouted",
    setup: setup_scroll_stop_two_forms,
    drive: scroll_stop(),
    deny: &[],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(PHYSICAL_DEVICE), CHILD),
            (A, Kind::Xi2(PHYSICAL_DEVICE), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(A, STOP_BATCH, CHILD)],
    },
    denied: Expect {
        frames: &[
            (A, Kind::Xi2(PHYSICAL_DEVICE), CHILD),
            (A, Kind::Xi2(PHYSICAL_DEVICE), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_POINTER), CHILD),
        ],
        calls: &[(A, STOP_BATCH, CHILD)],
    },
};

const P23_TWO_FORMS_DENIED: Row = Row {
    deny: &[(A, STOP_BATCH, CHILD)],
    denied: Expect {
        frames: &[],
        calls: &[(A, STOP_BATCH, CHILD)],
    },
    ..P23_TWO_FORMS
};

/// The stop routes from its own probe hit, as today. X's denied batch on C
/// drops X's two Motions and the walk does not resume (Y at P gets nothing
/// and is not asked); allowed, X gets both. A client with both device forms on
/// one window is asked once for both forms' four events.
/// Mutations: the stop routes through the memo (Y gets it at P and is asked);
/// one check per event (two calls for X); one check per form (two calls in
/// the two-form row).
#[test]
fn p23_scroll_stop_is_not_rerouted() {
    check_row(&P23_ALLOWED_AND_DENIED);
    check_row(&P23_TWO_FORMS);
    check_row(&P23_TWO_FORMS_DENIED);
}

/// A's XIGrabDevice on the master pointer at the root, owner_events false,
/// selecting Motion only: a wheel press writes A the scroll Motion at the grab
/// window and no button event.
fn setup_p22_grab(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(&mut f.state);
    xi_grab_master_pointer(f, A, ROOT, false, XI_MOTION);
}

const P22_GRAB_PRESS_CALL: CallKind = CallKind::Batch(&[Named::Xi2(4)]);

const P22_GRAB_MOTION_DENIED: Row = Row {
    name: "p22_scroll_motion_grab_window_has_its_own_check",
    setup: setup_p22_grab,
    deny: &[(A, SCROLL_MOTION_CALL, ROOT)],
    denied: Expect {
        frames: &[],
        calls: &[
            (A, P22_GRAB_PRESS_CALL, ROOT),
            (A, SCROLL_MOTION_CALL, ROOT),
        ],
    },
    ..P22_GRAB_PRESS_DENIED
};

const P22_GRAB_PRESS_DENIED: Row = Row {
    name: "p22_scroll_motion_grab_window_has_its_own_check",
    setup: setup_p22_grab,
    drive: P22.drive,
    deny: &[(A, P22_GRAB_PRESS_CALL, ROOT)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
        calls: &[
            (A, P22_GRAB_PRESS_CALL, ROOT),
            (A, SCROLL_MOTION_CALL, ROOT),
        ],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_POINTER), ROOT)],
        calls: &[
            (A, P22_GRAB_PRESS_CALL, ROOT),
            (A, SCROLL_MOTION_CALL, ROOT),
        ],
    },
};

/// The scroll Motion of an XI2 grab with owner_events false is a grab-window
/// copy of its own: one fresh check, whatever the press's check at that
/// window said. Denying the press check leaves the Motion written; denying the
/// Motion check drops it.
/// Mutation: the Motion reuses the press's grab-window result (the first row
/// then drops the Motion), or is written unchecked (the second row writes it).
#[test]
fn p22_scroll_motion_grab_window_has_its_own_check() {
    check_row(&P22_GRAB_PRESS_DENIED);
    check_row(&P22_GRAB_MOTION_DENIED);
}

// ---- P24-P28: the XI1 router ----------------------------------------------

/// The XI1 class of the slave's `DeviceMotionNotify`.
fn xi1_slave_motion() -> u32 {
    xi1_class(
        DEVICEID_XTEST_POINTER,
        crate::xinput::XI_DEVICE_MOTION_NOTIFY_OFFSET,
    )
}

/// The Receive batch of an XI1 `DeviceMotionNotify` copy: the motion event and
/// its `DeviceValuator` continuation are one batch (`dix/eventconvert.c:369`).
const XI1_MOTION_CALL: CallKind = CallKind::Batch(&[
    Named::Xi1(crate::xinput::XI_DEVICE_MOTION_NOTIFY_OFFSET as u16),
    Named::Xi1(crate::xinput::XI_DEVICE_VALUATOR_OFFSET as u16),
]);

fn setup_p24(f: &mut NotifyFixture) {
    tree(f);
    park_pointer(f);
    select_xi1(f, A, CHILD, &[xi1_slave_motion()]);
    select_xi1(f, B, FOCUS, &[xi1_slave_motion()]);
}

const P24: Row = Row {
    name: "p24_denied_xi1_selector_advances_the_walk",
    setup: setup_p24,
    drive: motion(XTEST_SLAVE),
    deny: &[(A, XI1_MOTION_CALL, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: MOTION_EVENT_AT_P,
    }],
    allow: Expect {
        frames: &[
            (A, Kind::Xi1Motion(DEVICEID_XTEST_POINTER), CHILD),
            (A, Kind::Xi1Valuator(DEVICEID_XTEST_POINTER), 0),
        ],
        calls: &[(A, XI1_MOTION_CALL, CHILD)],
    },
    denied: Expect {
        frames: &[
            (B, Kind::Xi1Motion(DEVICEID_XTEST_POINTER), FOCUS),
            (B, Kind::Xi1Valuator(DEVICEID_XTEST_POINTER), 0),
        ],
        calls: &[(A, XI1_MOTION_CALL, CHILD), (B, XI1_MOTION_CALL, FOCUS)],
    },
};

/// Slave motion over C: A selects XI1 `DeviceMotionNotify` on C, B on P. A's
/// copy denied: the walk goes on and B gets it at P. Mutation: a denied XI1
/// selector stops the walk (selection decides the window), so B gets nothing.
#[test]
fn p24_denied_xi1_selector_advances_the_walk() {
    check_row(&P24);
}

fn setup_p25(f: &mut NotifyFixture) {
    tree(f);
    park_pointer(f);
    select_xi1(f, A, CHILD, &[xi1_slave_motion()]);
}

const P25: Row = Row {
    name: "p25_device_motion_and_valuator_are_one_batch",
    setup: setup_p25,
    drive: motion(XTEST_SLAVE),
    deny: &[(A, XI1_MOTION_CALL, CHILD)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi1Motion(DEVICEID_XTEST_POINTER), CHILD),
            (A, Kind::Xi1Valuator(DEVICEID_XTEST_POINTER), 0),
        ],
        calls: &[(A, XI1_MOTION_CALL, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, XI1_MOTION_CALL, CHILD)],
    },
};

/// The motion event and its valuator continuation are decided by one call with
/// the two-description batch: denied writes neither frame. Mutation: the route
/// or the write checks per event (two calls; the denied batch never matches
/// either single-description call, so both frames are written).
#[test]
fn p25_device_motion_and_valuator_are_one_batch() {
    check_row(&P25);
}

/// The XI1 `GrabDevice` of the slave pointer by `owner` on `window`.
fn xi1_grab_device(f: &mut NotifyFixture, owner: u32, window: u32, owner_events: bool) {
    const XI_GRAB_DEVICE_XI1: u8 = 13;
    let mut body = Vec::with_capacity(16);
    body.extend_from_slice(&window.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&0_u16.to_le_bytes()); // no event classes
    body.extend_from_slice(&[1, 1, u8::from(owner_events)]); // async modes
    body.push(DEVICEID_XTEST_POINTER as u8);
    body.extend_from_slice(&[0, 0]);
    let bytes = send_with_reply(f, owner, XI_MAJOR, XI_GRAB_DEVICE_XI1, &body);
    let reply = &bytes[bytes.len() - 32..];
    assert_eq!((reply[0], reply[8]), (1, 0), "GrabDevice replies Success");
}

fn setup_p26_owner_events(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(f, B, CHILD, &[xi1_slave_press()]);
    xi1_grab_device(f, A, ROOT, true);
}

fn xi1_grab_fact(window: u32) -> Grab {
    Grab::Xi1 {
        device: DEVICEID_XTEST_POINTER,
        owner: A,
        window,
    }
}

const P26_OWNER_DENIED: Row = Row {
    name: "p26_xi1_grab_owner_denied_falls_to_the_grab_window",
    setup: setup_p26_owner_events,
    drive: press(XTEST_SLAVE),
    deny: &[(A, XI1_PRESS_CALL, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: ROOT,
        child: FOCUS,
        event: POINTER,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, XI1_PRESS_CALL, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT)],
        calls: &[
            (A, XI1_PRESS_CALL, CHILD),
            (B, XI1_PRESS_CALL, CHILD),
            (A, XI1_PRESS_CALL, ROOT),
        ],
    },
};

fn setup_p26_not_owner_events(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(f, B, CHILD, &[xi1_slave_press()]);
    xi1_grab_device(f, A, ROOT, false);
}

const P26_NO_OWNER_EVENTS: Row = Row {
    name: "p26_xi1_grab_without_owner_events_asks_only_the_grab_window",
    setup: setup_p26_not_owner_events,
    drive: press(XTEST_SLAVE),
    deny: &[(A, XI1_PRESS_CALL, ROOT)],
    denied_grab: None,
    moved: &[],
    allow: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT)],
        calls: &[(A, XI1_PRESS_CALL, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, XI1_PRESS_CALL, ROOT)],
    },
};

const P26_OWNER_ALLOWED: Row = Row {
    name: "p26_xi1_grab_owner_allowed_asks_no_foreign_selector",
    setup: setup_p26_owner_events,
    deny: &[],
    moved: &[],
    denied: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, XI1_PRESS_CALL, CHILD)],
    },
    ..P26_OWNER_DENIED
};

fn setup_p26_foreign_rejects(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(f, A, FOCUS, &[xi1_slave_press()]);
    select_xi1(f, B, CHILD, &[xi1_slave_press()]);
    xi1_grab_device(f, A, ROOT, true);
}

/// O denied on C, F allowed on C: F's copy rejects the walk, so O does not
/// reach its own selector on P: it gets the event at G.
const P26_FOREIGN_REJECTS: Row = Row {
    name: "p26_xi1_grab_foreign_copy_rejects_the_walk",
    setup: setup_p26_foreign_rejects,
    allow: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, XI1_PRESS_CALL, CHILD)],
    },
    ..P26_OWNER_DENIED
};

/// Slave origin, XI1 `GrabDevice` by A on G (the root). With `owner_events`
/// and A's own copy on C allowed A gets it at C and the foreign selector B is
/// not asked. With A denied, B (allowed) sends the event to G: A gets one fresh
/// check there. Without `owner_events` the natural walk is not checked at all:
/// only A's copy at G, and a denial there is a delivery (grab stays).
/// Mutations: the owner copy is not checked in the route (selection decides);
/// the foreign selector is asked before the owner; the grab-window copy is
/// written unchecked or the natural walk is asked without `owner_events`.
#[test]
fn p26_xi1_grab() {
    check_row(&P26_OWNER_DENIED);
    check_row(&P26_OWNER_ALLOWED);
    check_row(&P26_NO_OWNER_EVENTS);
    check_row(&P26_FOREIGN_REJECTS);
    for row in [
        &P26_OWNER_DENIED,
        &P26_NO_OWNER_EVENTS,
        &P26_FOREIGN_REJECTS,
    ] {
        assert_eq!(run(row, Some(row.deny)).grab, vec![xi1_grab_fact(ROOT)]);
    }
}

fn setup_p27(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    grab_keyboard_device(f, A, DEVICEID_XTEST_POINTER, ROOT, true, XI_BUTTON_PRESS);
}

const P27: Row = Row {
    name: "p27_xi1_slave_grab_filter_agrees_with_the_xi2_route",
    setup: setup_p27,
    drive: press(XTEST_SLAVE),
    deny: &[(A, XI1_PRESS_CALL, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: ROOT,
        child: FOCUS,
        event: POINTER,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
        calls: &[(A, XI1_PRESS_CALL, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT)],
        calls: &[(A, XI1_PRESS_CALL, CHILD), (A, CallKind::Xi2, ROOT)],
    },
};

/// An XIGrabDevice on the slave with `owner_events` and ButtonPress in its
/// mask; A selects the XI1 press on C. A's XI1 copy denied: the XI2 route
/// falls back to the grab window and the XI1 selection path delivers nothing
/// to A (one XI1 call, one XI2 grab-window call). Mutation: the filter is
/// selection-only (A also gets the XI1 copy at C: double delivery), or the
/// router asks again.
#[test]
fn p27_xi1_slave_grab_filter_agrees_with_the_xi2_route() {
    check_row(&P27);
}

/// Drains every client and appends the frames the walks write.
fn collect_frames(f: &mut NotifyFixture, frames: &mut Vec<(u32, Kind, u32)>) {
    for id in [SEND_CLIENT, A, B] {
        let order = f.state.clients[&id].byte_order;
        let bytes = f.drain(ClientId(id));
        for frame in split_frames(&bytes, order) {
            if let Some((kind, window)) = decode(frame, order) {
                frames.push((id, kind, window));
            }
        }
    }
}

fn setup_p27_later_window(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, B, CHILD, &[xi1_slave_press()]);
    select_xi1(f, A, FOCUS, &[xi1_slave_press()]);
    grab_keyboard_device(f, A, DEVICEID_XTEST_POINTER, ROOT, true, XI_BUTTON_PRESS);
}

/// B's foreign XI1 copy on C is denied, A's own is on P. Allow-all: B's copy
/// rejects the walk, A gets the XI2 grab-window copy. Denied: the route reaches
/// A's selector on P and the router writes it there, though a selection-only
/// walk would stop at B's selector on C and give A nothing. Mutation: the
/// router walks the selectors again without the memo.
const P27_LATER_WINDOW: Row = Row {
    name: "p27_xi1_slave_grab_filter_writes_at_the_route_window",
    setup: setup_p27_later_window,
    drive: press(XTEST_SLAVE),
    deny: &[(B, XI1_PRESS_CALL, CHILD)],
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: P_EVENT,
    }],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT)],
        calls: &[(B, XI1_PRESS_CALL, CHILD), (A, CallKind::Xi2, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
        calls: &[(B, XI1_PRESS_CALL, CHILD), (A, XI1_PRESS_CALL, FOCUS)],
    },
};

#[test]
fn p27_xi1_slave_grab_filter_writes_at_the_route_window() {
    check_row(&P27_LATER_WINDOW);
}

/// What the thaw replay of p28 left: Receive calls and frames per client.
struct Replay {
    calls: Vec<(u32, u32)>,
    frames: Vec<(u32, Kind, u32)>,
    grab: Vec<Grab>,
}

fn setup_p28(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(f, A, CHILD, &[xi1_slave_press()]);
    select_xi1(
        f,
        B,
        CHILD,
        &[xi1_slave_press(), xi1_grab_class(DEVICEID_XTEST_POINTER)],
    );
    // A sync `GrabDeviceButton` by the requester on P, any button and modifier.
    f.state
        .xi1_passive_grabs
        .push(crate::server::Xi1PassiveGrab {
            owner: ClientId(SEND_CLIENT),
            deviceid: DEVICEID_XTEST_POINTER,
            grab_window: ResourceId(FOCUS),
            detail: 0,
            modifiers: 0x8000,
            owner_events: false,
            this_mode: 0,
            other_mode: 1,
            is_key: false,
        });
}

/// Runs p28: the press activates the sync grab and is stored, then the owner's
/// `AllowDeviceEvents(ReplayThisDevice)` re-routes it. `denied` denies B's XI1
/// press copy at C.
fn replay_p28(denied: bool) -> Replay {
    const XI_ALLOW_DEVICE_EVENTS_XI1: u8 = 19;
    let mut f = NotifyFixture::new();
    setup_p28(&mut f);
    for id in [SEND_CLIENT, A, B] {
        f.drain(ClientId(id));
    }
    let seen = f.install_policy(move |_, call| {
        let hit = denied
            && call.hook == ExtensionHook::Receive
            && call.client.0 == B
            && call.receive == Some(EventSubject::Window(ResourceId(CHILD)));
        if hit { DENY } else { Decision::Allow }
    });
    drive(&mut f, press(XTEST_SLAVE));
    let freeze = f
        .state
        .xi1_frozen
        .get(&DEVICEID_XTEST_POINTER)
        .expect("the sync grab froze the slave");
    assert_eq!(freeze.state, Xi1SyncState::FrozenWithEvent);
    let activation_calls = seen.lock().unwrap().len();
    assert_eq!(activation_calls, 1, "the activating write: one fresh check");
    let mut frames = Vec::new();
    collect_frames(&mut f, &mut frames);
    let mut body = Vec::new();
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&[2, DEVICEID_XTEST_POINTER as u8, 0, 0]); // ReplayThisDevice
    send(
        &mut f,
        SEND_CLIENT,
        XI_MAJOR,
        XI_ALLOW_DEVICE_EVENTS_XI1,
        &body,
    );
    let calls = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.hook == ExtensionHook::Receive)
        .map(|call| {
            let Some(EventSubject::Window(window)) = call.receive else {
                panic!("Receive subject {:?}", call.receive);
            };
            (call.client.0, window.0)
        })
        .collect();
    collect_frames(&mut f, &mut frames);
    Replay {
        calls,
        frames,
        grab: grab_facts(&f.state),
    }
}

/// A sync `GrabDeviceButton` by the requester on P activates on the press and
/// stores it; its `AllowDeviceEvents(ReplayThisDevice)` re-routes the press
/// through the thaw with no decided delivery. Two XI1 press selectors on C; the
/// one that also selected the grab class (B) is denied: the other (A) owns the
/// XI1 implicit grab. Allow-all: B, the grab class holder. Mutation: the
/// implicit owner is chosen among the selectors (the denied B owns the grab),
/// or the replay walk is unchecked (B gets the copy).
#[test]
fn p28_thawed_xi1_press_picks_the_owner_from_allowed() {
    let xi1 = |client| (client, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD);
    let owner = |client| {
        vec![Grab::Xi1 {
            device: DEVICEID_XTEST_POINTER,
            owner: client,
            window: CHILD,
        }]
    };
    let allow = replay_p28(false);
    // The activating write first, then one call per selector (their order is
    // the selection order, not part of the contract).
    assert_eq!(allow.calls[0], (SEND_CLIENT, FOCUS));
    let mut replay_calls = allow.calls[1..].to_vec();
    replay_calls.sort_unstable();
    assert_eq!(replay_calls, vec![(A, CHILD), (B, CHILD)]);
    assert!(allow.frames.contains(&xi1(A)) && allow.frames.contains(&xi1(B)));
    assert_eq!(allow.grab, owner(B));
    let denied = replay_p28(true);
    assert_eq!(
        denied.calls, allow.calls,
        "one call per recipient per attempt"
    );
    assert!(denied.frames.contains(&xi1(A)) && !denied.frames.contains(&xi1(B)));
    assert_eq!(denied.grab, owner(A));
}
