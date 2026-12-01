//! Natural pointer walks under a Receive denial (PR 4c part 2, plan 2, task 1a).
//!
//! The tree is root > P (FOCUS) > C (CHILD), with the pointer over C. Rows use
//! the master pointer origin `XTest(2)` and ButtonPress unless they state
//! otherwise. Each row runs the no-policy, allow-all and denied modes through
//! `check_row`, so the literal frames and Receive calls per client are pinned.
//! The mutation each test must kill is named in its comment.

use super::{access_input_support::*, access_notify_support::NotifyFixture};
use crate::{
    core_loop::{DeviceInfo, InputOrigin, pointer_fanout::pointer_event_fanout_to_state},
    host_x11::{HostPointerEvent, HostXidMap, PointerEventKind},
    server::ServerState,
    xinput::{DEVICEID_MASTER_POINTER, DEVICEID_XTEST_POINTER, InputCapabilities, InputSourceId},
};

/// Core ButtonPressMask and MotionNotify mask bits.
const CORE_BUTTON_PRESS: u32 = 1 << 2;
const CORE_MOTION: u32 = 1 << 6;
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
