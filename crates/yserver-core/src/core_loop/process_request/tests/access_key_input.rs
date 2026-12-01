//! Receive decisions in the focused key walk and XI2-over-core shadowing
//! (PR 4c part 2, plan 1, task 2).
//!
//! Each row builds its windows, selections, detectable repeat and slave grab
//! through requests, pins the pointer and focus, drives one host key through a
//! production key entry, and checks three runs: no policy, an explicit
//! allow-all policy, and a policy that denies the listed (client, check,
//! window) Receive calls.
//!
//! Every run is checked against literal per-client frames (kind, XI2 device,
//! event window, sequence, keycode) and literal per-client Receive calls. The
//! no-policy and allow-all streams must be byte-identical. A frame that both
//! the allow-all and the denied run write has the same bytes in both. A frame
//! only the denied run writes (a denial moved the walk to another window) is
//! pinned in full by the row's literal `moved` entry: child, event coordinates
//! and state. Every such frame must have a `moved` entry, and every entry must
//! be written.
//!
//! Receive calls are compared per client: `state.clients` is a HashMap, so the
//! order across clients is not part of the contract.
use super::{access_input_support::*, access_notify_support::NotifyFixture};
use crate::{
    core_loop::InputOrigin,
    server::Xi1SyncState,
    xinput::{DEVICEID_MASTER_KEYBOARD, DEVICEID_XTEST_KEYBOARD},
};

// ---- rows ----------------------------------------------------------------

fn setup_child_core_and_focus_core(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K1: Row = Row {
    name: "k1_denied_pointer_window_selector_advances_the_focus_walk",
    setup: setup_child_core_and_focus_core,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, FOCUS)],
        calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, FOCUS)],
    },
    denied_grab: None,
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

fn setup_k2(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
    select_core(f, SEND_CLIENT, FOCUS, KEY_PRESS);
}

const K2: Row = Row {
    name: "k2_one_allowed_selector_stops_the_walk",
    setup: setup_k2,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD), (B, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, CHILD)],
    },
    denied_grab: None,
    moved: &[],
};

/// A selects XI2 (master) and core on CHILD; B selects core on FOCUS.
fn setup_k3(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K3_XI2_DENIED: Row = Row {
    name: "k3_denied_xi2_copy_reopens_core_for_that_client",
    setup: setup_k3,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
    },
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: CHILD,
        child: 0,
        event: (10, 10),
    }],
};

const K3_BOTH_DENIED: Row = Row {
    name: "k3_both_denied_walks_on_to_the_focus",
    setup: setup_k3,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, FOCUS)],
        calls: &[
            (A, CallKind::Xi2, CHILD),
            (A, CallKind::Core, CHILD),
            (B, CallKind::Core, FOCUS),
        ],
    },
    denied_grab: None,
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// A selects XI2 on the master (3) and slave (5) keyboards and core on CHILD.
fn setup_k4(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(
        f,
        A,
        CHILD,
        DEVICEID_MASTER_KEYBOARD,
        XI_KEY_PRESS_AND_RELEASE,
    );
    select_xi2(
        f,
        A,
        CHILD,
        DEVICEID_XTEST_KEYBOARD,
        XI_KEY_PRESS_AND_RELEASE,
    );
}

const K4_ALLOWED: Row = Row {
    name: "k4_xi2_forms_share_one_check_allowed",
    setup: setup_k4,
    drive: Drive::Entry {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied_grab: None,
    moved: &[],
};

const K4_XI2_DENIED: Row = Row {
    name: "k4_xi2_forms_share_one_check_denied_reopens_core",
    setup: setup_k4,
    drive: Drive::Entry {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
    },
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: CHILD,
        child: 0,
        event: (10, 10),
    }],
};

/// Synthetic release: A selects only XI2 KeyRelease on CHILD; B core on FOCUS.
fn setup_k5_xi2_release(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
}

const K5_XI2_SUPPRESSED: Row = Row {
    name: "k5_suppressed_xi2_release_stops_without_a_check",
    setup: setup_k5_xi2_release,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    denied_grab: None,
    moved: &[],
};

/// Synthetic release with a detectable-repeat core selector on CHILD.
fn setup_k5_detectable(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
    set_detectable_repeat(f, A);
}

const K5_DETECTABLE_SUPPRESSED: Row = Row {
    name: "k5_suppressed_detectable_core_release_stops_without_a_check",
    setup: setup_k5_detectable,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    denied_grab: None,
    moved: &[],
};

/// Slave origin with the master transition rejected: the core form is excluded
/// on this path. A selects slave XI2 and core on CHILD; B slave XI2 on FOCUS.
fn setup_k5b(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(f, B, FOCUS, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

const K5B_EXCLUDED_FORM_STILL_STOPS: Row = Row {
    name: "k5b_form_excluded_by_the_include_flags_still_stops",
    setup: setup_k5b,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
        master: false,
        synthetic: false,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied_grab: None,
    moved: &[],
};

/// Slave origin with the master transition rejected: A also selects the master
/// XI2 form on CHILD, which the include flags exclude, so it stops the walk with
/// no copy and no Receive call. B selects the slave form on FOCUS.
fn setup_k5b_master(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_PRESS);
    select_xi2(f, B, FOCUS, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

const K5B_EXCLUDED_MASTER_FORM_STILL_STOPS: Row = Row {
    name: "k5b_excluded_master_form_still_stops",
    setup: setup_k5b_master,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
        master: false,
        synthetic: false,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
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

/// The slave origin through its exact XI2 grab: the grab owner gets the copy.
fn setup_k5c_grab(f: &mut NotifyFixture) {
    tree(f);
    grab_slave_keyboard(f, A, FOCUS);
}

const K5C_SLAVE_GRAB_OWNER: Row = Row {
    name: "k5c_slave_grab_write_is_checked",
    setup: setup_k5c_grab,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
        master: false,
        synthetic: false,
    },
    deny: &[(A, CallKind::Xi2, FOCUS)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), FOCUS)],
        calls: &[(A, CallKind::Xi2, FOCUS)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Xi2, FOCUS)],
    },
    denied_grab: None,
    moved: &[],
};

/// The slave origin through the slave focus path, with no grab.
fn setup_k5c_focus(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

const K5C_SLAVE_FOCUS_PATH: Row = Row {
    name: "k5c_slave_focus_path_is_checked",
    setup: setup_k5c_focus,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
        master: false,
        synthetic: false,
    },
    deny: &[(A, CallKind::Xi2, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Xi2, CHILD)],
    },
    denied_grab: None,
    moved: &[],
};

/// A selects core on CHILD and FOCUS; B selects core on FOCUS.
fn setup_k6a(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K6A_ALL_DENIED_LANDS_ON_FOCUS: Row = Row {
    name: "k6_all_denied_lands_on_focus_with_a_stopping_focus_selector",
    setup: setup_k6a,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Core, FOCUS)],
        calls: &[
            (A, CallKind::Core, CHILD),
            (A, CallKind::Core, FOCUS),
            (B, CallKind::Core, FOCUS),
        ],
    },
    denied_grab: None,
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// Only A selects, on CHILD and FOCUS, and A is denied everywhere.
fn setup_k6b(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

const K6B_ATTEMPT_LANDS_ON_FOCUS: Row = Row {
    name: "k6_only_selector_denied_lands_on_focus_and_writes_nothing",
    setup: setup_k6b,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
    denied_grab: None,
    moved: &[],
};

// ---- grabbed rows: A is the grab owner (O), B is the foreign selector (F) ----

/// A grabs the keyboard with owner_events on the root and selects core presses
/// on CHILD (the pointer window) and FOCUS.
fn setup_k7(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

const K7_OWNER_DENIED_ON_POINTER_WINDOW: Row = Row {
    name: "k7_denied_owner_copy_continues_the_natural_walk",
    setup: setup_k7,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, FOCUS)],
        calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// A grabs with owner_events on the root and selects core on CHILD; B selects
/// core on CHILD too. A is denied at CHILD, so B's allowed copy is the
/// foreign rejection and the grab window gets the key.
fn setup_k8(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
}

const K8_ALLOWED_FOREIGN_FALLS_BACK: Row = Row {
    name: "k8_denied_owner_with_allowed_foreign_falls_back",
    setup: setup_k8,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[
            (A, CallKind::Core, CHILD),
            (B, CallKind::Core, CHILD),
            (A, CallKind::Core, ROOT),
        ],
    },
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: ROOT,
        child: FOCUS,
        event: (120, 120),
    }],
};

/// B alone selects core on CHILD and is denied there, so it does not reject;
/// A selects core on FOCUS, which is allowed.
fn setup_k9(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, B, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

const K9_DENIED_FOREIGN_DOES_NOT_REJECT: Row = Row {
    name: "k9_denied_foreign_selector_does_not_reject",
    setup: setup_k9,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(B, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, FOCUS)],
        calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
    },
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// A and B both select core on CHILD and B is denied. A qualifies first, so the
/// walk stops at CHILD and no check is made for B.
fn setup_k9_same_window(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
}

const K9_OWNER_QUALIFIES_FIRST: Row = Row {
    name: "k9_owner_on_the_same_window_qualifies_first",
    setup: setup_k9_same_window,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(B, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied_grab: None,
    moved: &[],
};

/// A selects core release on FOCUS and grabs with owner_events on the root. B
/// selects XI2 release on CHILD: the synthetic release of that form is
/// suppressed, so B stops the walk with no copy and no Receive call.
fn setup_k10(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, FOCUS, KEY_RELEASE);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_RELEASE);
}

const K10_SUPPRESSED_FOREIGN_STILL_REJECTS: Row = Row {
    name: "k10_suppressed_foreign_selector_still_rejects",
    setup: setup_k10,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied_grab: None,
    moved: &[],
};

/// A grabs with owner_events false on the root; B selects core press on FOCUS.
/// The grab-window copy is denied: no bytes, and B gets nothing.
fn setup_k11(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, false);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K11_GRAB_WINDOW_DENIAL_DELIVERS: Row = Row {
    name: "k11_denied_grab_window_copy_is_delivered",
    setup: setup_k11,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, ROOT)],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied_grab: None,
    moved: &[],
};

/// A holds a synchronous passive GrabKey on the root (owner_events false) and
/// B selects core press on FOCUS. The activating press is denied to A: the
/// grab still activates and freezes with the press stored.
fn setup_k12(f: &mut NotifyFixture) {
    tree(f);
    grab_key(f, A, ROOT, false, true);
    select_core(f, B, FOCUS, KEY_PRESS);
}

const K12_ACTIVATING_DENIAL_ACTIVATES: Row = Row {
    name: "k12_denied_activating_press_still_activates_and_freezes",
    setup: setup_k12,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, ROOT)],
    allow: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Core, ROOT)],
    },
    denied_grab: None,
    moved: &[],
};

/// A holds the slave keyboard's exact XI2 grab on FOCUS (owner_events false).
/// The synthetic XI2 release is suppressed in the grab's protocol: no bytes and
/// no Receive call.
const K13_SYNTHETIC_XI2_RELEASE_SUPPRESSED: Row = Row {
    name: "k13_synthetic_xi2_release_to_a_grab_owner_is_suppressed",
    setup: setup_k5c_grab,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: false,
        master: false,
        synthetic: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    denied_grab: None,
    moved: &[],
};

/// A holds a core keyboard grab on the root (owner_events false) and has
/// detectable repeat. The synthetic core release is suppressed for A: no bytes,
/// no Receive call.
fn setup_k13_detectable(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, false);
    set_detectable_repeat(f, A);
}

const K13_DETECTABLE_CORE_RELEASE_SUPPRESSED: Row = Row {
    name: "k13_synthetic_detectable_core_release_to_a_grab_owner_is_suppressed",
    setup: setup_k13_detectable,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    denied_grab: None,
    moved: &[],
};

/// A grabs with owner_events on the root. A, B and SEND_CLIENT select core
/// press on CHILD. A is denied there; B and SEND_CLIENT are allowed. Every
/// foreign selector is asked, and A falls back to the root grab window.
fn setup_k9b(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
    select_core(f, SEND_CLIENT, CHILD, KEY_PRESS);
}

const K9B_EVERY_FOREIGN_SELECTOR_IS_CHECKED: Row = Row {
    name: "k9b_every_foreign_selector_is_checked",
    setup: setup_k9b,
    drive: Drive::Entry {
        origin: InputOrigin::NestedHost,
        pressed: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Core, CHILD)],
        calls: &[(A, CallKind::Core, CHILD)],
    },
    denied: Expect {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[
            (A, CallKind::Core, CHILD),
            (B, CallKind::Core, CHILD),
            (SEND_CLIENT, CallKind::Core, CHILD),
            (A, CallKind::Core, ROOT),
        ],
    },
    denied_grab: None,
    moved: &[Moved {
        client: A,
        window: ROOT,
        child: FOCUS,
        event: (120, 120),
    }],
};

/// A grabs with owner_events on the root and has detectable repeat. A selects
/// core release on CHILD and B selects core release on FOCUS. A's synthetic
/// release is suppressed in the grab's protocol, so A qualifies at CHILD with
/// no Receive call, the walk stops there, and nothing is written. The denial
/// of A at CHILD changes nothing, because no copy is checked.
fn setup_k13_natural(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    set_detectable_repeat(f, A);
    select_core(f, A, CHILD, KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
}

const K13_SUPPRESSED_OWNER_QUALIFIES_ON_THE_NATURAL_WALK: Row = Row {
    name: "k13_suppressed_owner_qualifies_on_the_natural_walk",
    setup: setup_k13_natural,
    drive: Drive::After {
        origin: InputOrigin::NestedHost,
        pressed: false,
        master: true,
        synthetic: true,
    },
    deny: &[(A, CallKind::Core, CHILD)],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    denied_grab: None,
    moved: &[],
};

#[test]
fn k1_denied_pointer_window_selector_advances_the_focus_walk() {
    check_row(&K1);
}

#[test]
fn k2_one_allowed_selector_stops_the_walk() {
    check_row(&K2);
}

#[test]
fn k3_denied_xi2_copy_reopens_core_for_that_client() {
    check_row(&K3_XI2_DENIED);
}

#[test]
fn k3_both_denied_walks_on_to_the_focus() {
    check_row(&K3_BOTH_DENIED);
}

#[test]
fn k4_xi2_forms_share_one_check_allowed() {
    check_row(&K4_ALLOWED);
}

#[test]
fn k4_xi2_forms_share_one_check_denied_reopens_core() {
    check_row(&K4_XI2_DENIED);
}

#[test]
fn k5_suppressed_xi2_release_stops_without_a_check() {
    check_row(&K5_XI2_SUPPRESSED);
}

#[test]
fn k5_suppressed_detectable_core_release_stops_without_a_check() {
    check_row(&K5_DETECTABLE_SUPPRESSED);
}

#[test]
fn k5b_form_excluded_by_the_include_flags_still_stops() {
    check_row(&K5B_EXCLUDED_FORM_STILL_STOPS);
}

#[test]
fn k5b_excluded_master_form_still_stops() {
    check_row(&K5B_EXCLUDED_MASTER_FORM_STILL_STOPS);
}

#[test]
fn k5c_slave_grab_write_is_checked() {
    check_row(&K5C_SLAVE_GRAB_OWNER);
}

#[test]
fn k5c_slave_focus_path_is_checked() {
    check_row(&K5C_SLAVE_FOCUS_PATH);
}

#[test]
fn k6_all_denied_lands_on_focus_with_a_stopping_focus_selector() {
    check_row(&K6A_ALL_DENIED_LANDS_ON_FOCUS);
}

#[test]
fn k6_only_selector_denied_lands_on_focus_and_writes_nothing() {
    check_row(&K6B_ATTEMPT_LANDS_ON_FOCUS);
}

#[test]
fn k7_denied_owner_copy_continues_the_natural_walk() {
    check_row(&K7_OWNER_DENIED_ON_POINTER_WINDOW);
}

#[test]
fn k8_denied_owner_with_allowed_foreign_falls_back() {
    check_row(&K8_ALLOWED_FOREIGN_FALLS_BACK);
}

#[test]
fn k9_denied_foreign_selector_does_not_reject() {
    check_row(&K9_DENIED_FOREIGN_DOES_NOT_REJECT);
}

#[test]
fn k9_owner_on_the_same_window_qualifies_first() {
    check_row(&K9_OWNER_QUALIFIES_FIRST);
}

#[test]
fn k10_suppressed_foreign_selector_still_rejects() {
    check_row(&K10_SUPPRESSED_FOREIGN_STILL_REJECTS);
}

#[test]
fn k11_denied_grab_window_copy_is_delivered() {
    check_row(&K11_GRAB_WINDOW_DENIAL_DELIVERS);
    let denied = run(
        &K11_GRAB_WINDOW_DENIAL_DELIVERS,
        Some(K11_GRAB_WINDOW_DENIAL_DELIVERS.deny),
    );
    assert!(
        denied
            .grab
            .iter()
            .any(|fact| matches!(fact, Grab::Keyboard { .. })),
        "the denied grab-window copy leaves the keyboard grab active"
    );
}

#[test]
fn k12_denied_activating_press_still_activates_and_freezes() {
    check_row(&K12_ACTIVATING_DENIAL_ACTIVATES);
    let denied = run(
        &K12_ACTIVATING_DENIAL_ACTIVATES,
        Some(K12_ACTIVATING_DENIAL_ACTIVATES.deny),
    );
    assert!(
        denied
            .grab
            .iter()
            .any(|fact| matches!(fact, Grab::Keyboard { .. })),
        "the denied activating press activates the keyboard grab"
    );
    assert!(
        denied.grab.contains(&Grab::KeyboardFreeze {
            state: Xi1SyncState::FrozenWithEvent,
            stored: Some((true, KEYCODE)),
        }),
        "the denied activating press freezes with the press stored"
    );
}

#[test]
fn k13_synthetic_xi2_release_to_a_grab_owner_is_suppressed() {
    check_row(&K13_SYNTHETIC_XI2_RELEASE_SUPPRESSED);
}

#[test]
fn k13_synthetic_detectable_core_release_to_a_grab_owner_is_suppressed() {
    check_row(&K13_DETECTABLE_CORE_RELEASE_SUPPRESSED);
}

#[test]
fn k9b_every_foreign_selector_is_checked() {
    check_row(&K9B_EVERY_FOREIGN_SELECTOR_IS_CHECKED);
}

#[test]
fn k13_suppressed_owner_qualifies_on_the_natural_walk() {
    check_row(&K13_SUPPRESSED_OWNER_QUALIFIES_ON_THE_NATURAL_WALK);
}

// ---- raw key copies (task 4) ---------------------------------------------

/// A and B select RawKeyPress on the root for the master keyboard. SEND_CLIENT
/// (the slave-form selector) selects it for the slave keyboard.
fn setup_k13_raw(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
    select_xi2(f, B, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
    select_xi2(
        f,
        SEND_CLIENT,
        ROOT,
        DEVICEID_XTEST_KEYBOARD,
        XI_RAW_KEY_PRESS,
    );
}

/// The slave-form copy goes first (slave pass), then the master copies of A
/// and B. Denying A's master root copy drops only A's copy.
const K13_RAW_ROOT_COPY_DENIAL: Row = Row {
    name: "k13_denied_raw_root_copy_drops_only_that_copy",
    setup: setup_k13_raw,
    drive: Drive::Raw {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, CallKind::Raw, ROOT)],
    allow: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (B, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_KEYBOARD), ROOT),
        ],
        calls: &[
            (SEND_CLIENT, CallKind::Raw, ROOT),
            (A, CallKind::Raw, ROOT),
            (B, CallKind::Raw, ROOT),
        ],
    },
    denied: Expect {
        frames: &[
            (B, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_KEYBOARD), ROOT),
        ],
        calls: &[
            (SEND_CLIENT, CallKind::Raw, ROOT),
            (A, CallKind::Raw, ROOT),
            (B, CallKind::Raw, ROOT),
        ],
    },
    denied_grab: None,
    moved: &[],
};

#[test]
fn k13_denied_raw_root_copy_drops_only_that_copy() {
    check_row(&K13_RAW_ROOT_COPY_DENIAL);
}

/// A holds the master keyboard's XI2 grab on CHILD with owner_events, the grab
/// mask selects RawKeyPress, and focus is PointerRoot. A selects RawKeyPress on
/// the root for the master keyboard, so the natural walk reaches it.
fn setup_k14(f: &mut NotifyFixture) {
    setup_k14_with_mask(f, XI_KEY_PRESS | XI_RAW_KEY_PRESS);
}

fn setup_k14_with_mask(f: &mut NotifyFixture, mask: u32) {
    tree(f);
    set_focus_pointer_root(f);
    grab_keyboard_device(f, A, DEVICEID_MASTER_KEYBOARD, CHILD, true, mask);
    select_xi2(f, A, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
}

fn setup_k14_without_raw_bit(f: &mut NotifyFixture) {
    setup_k14_with_mask(f, XI_KEY_PRESS);
}

/// Denying A's root copy: the natural copy falls back to the grab window (a
/// fresh check with CHILD as subject), and the root fanout is denied too.
const K14_RAW_OWNER_FALLS_BACK_TO_GRAB_WINDOW: Row = Row {
    name: "k14_denied_raw_owner_root_copy_falls_back_to_the_grab_window",
    setup: setup_k14,
    drive: Drive::Raw {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, CallKind::Raw, ROOT)],
    allow: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        ],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    denied: Expect {
        frames: &[(A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT)],
        calls: &[
            (A, CallKind::Raw, ROOT),
            (A, CallKind::Raw, CHILD),
            (A, CallKind::Raw, ROOT),
        ],
    },
    denied_grab: None,
    moved: &[],
};

#[test]
fn k14_denied_raw_owner_root_copy_falls_back_to_the_grab_window() {
    check_row(&K14_RAW_OWNER_FALLS_BACK_TO_GRAB_WINDOW);
}

/// Same as k14 without RawKeyPress in the grab mask: nothing falls back, so
/// the owner gets no copy when its root copy is denied.
const K14_NO_RAW_BIT_NO_FALLBACK: Row = Row {
    name: "k14b_denied_raw_owner_without_raw_grab_bit_gets_nothing",
    setup: setup_k14_without_raw_bit,
    drive: Drive::Raw {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, CallKind::Raw, ROOT)],
    allow: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        ],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    denied: Expect {
        frames: &[],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    denied_grab: None,
    moved: &[],
};

#[test]
fn k14b_denied_raw_owner_without_raw_grab_bit_gets_nothing() {
    check_row(&K14_NO_RAW_BIT_NO_FALLBACK);
}

/// An allowed natural copy is the only copy from the grab leg: the grab window
/// is never asked.
const K15_ALLOWED_NATURAL_SKIPS_GRAB_WINDOW: Row = Row {
    name: "k15_allowed_natural_raw_leg_skips_the_grab_window_check",
    setup: setup_k14,
    drive: Drive::Raw {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[],
    allow: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        ],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    denied: Expect {
        frames: &[
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
            (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        ],
        calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    },
    denied_grab: None,
    moved: &[],
};

#[test]
fn k15_allowed_natural_raw_leg_skips_the_grab_window_check() {
    check_row(&K15_ALLOWED_NATURAL_SKIPS_GRAB_WINDOW);
}

// ---- XI1 router (plan 2, task 5) -------------------------------------------

const XI1_KEY_PRESS_CALL: CallKind =
    CallKind::Batch(&[Named::Xi1(crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET as u16)]);
const XI1_KEY_RELEASE_CALL: CallKind = CallKind::Batch(&[Named::Xi1(
    crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET as u16,
)]);

fn xi1_key_class(offset: u8) -> u32 {
    (u32::from(DEVICEID_XTEST_KEYBOARD) << 8) | u32::from(crate::server::XI_FIRST_EVENT + offset)
}

fn setup_k16(f: &mut NotifyFixture) {
    tree(f);
    let class = xi1_key_class(crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET);
    select_xi1(f, A, CHILD, &[class]);
    select_xi1(f, B, FOCUS, &[class]);
}

const K16: Row = Row {
    name: "k16_xi1_focused_key_denial_advances_the_focus_walk",
    setup: setup_k16,
    drive: Drive::Entry {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: true,
    },
    deny: &[(A, XI1_KEY_PRESS_CALL, CHILD)],
    allow: Expect {
        frames: &[(A, Kind::Xi1Key(DEVICEID_XTEST_KEYBOARD), CHILD)],
        calls: &[(A, XI1_KEY_PRESS_CALL, CHILD)],
    },
    denied: Expect {
        frames: &[(B, Kind::Xi1Key(DEVICEID_XTEST_KEYBOARD), FOCUS)],
        calls: &[
            (A, XI1_KEY_PRESS_CALL, CHILD),
            (B, XI1_KEY_PRESS_CALL, FOCUS),
        ],
    },
    denied_grab: None,
    moved: &[Moved {
        client: B,
        window: FOCUS,
        child: CHILD,
        event: (20, 20),
    }],
};

/// XTEST keyboard origin; X selects the XI1 `DeviceKeyPress` on C (the pointer
/// window, under focus F), Y on F. X's copy denied: the focus walk goes on and
/// Y gets it at F. Mutation: a denied XI1 selector stops the walk.
#[test]
fn k16_xi1_focused_key_denial_advances_the_focus_walk() {
    check_row(&K16);
}

fn setup_k17(f: &mut NotifyFixture) {
    tree(f);
    let class = xi1_key_class(crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET);
    select_xi1(f, A, CHILD, &[class]);
    select_xi1(f, B, FOCUS, &[class]);
    set_detectable_repeat(f, A);
}

const K17: Row = Row {
    name: "k17_xi1_detectable_repeat_release_stops_without_a_check",
    setup: setup_k17,
    drive: Drive::After {
        origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
        pressed: false,
        master: false,
        synthetic: true,
    },
    deny: &[(A, XI1_KEY_RELEASE_CALL, CHILD)],
    allow: Expect {
        frames: &[],
        calls: &[],
    },
    denied: Expect {
        frames: &[],
        calls: &[],
    },
    denied_grab: None,
    moved: &[],
};

/// A synthetic repeat release to a detectable-repeat client gets no copy but
/// stops the walk: nothing is written, X is not asked, Y is not reached.
/// Mutation: X is asked (a call) or the walk goes past it (Y gets a frame).
#[test]
fn k17_xi1_detectable_repeat_release_stops_without_a_check() {
    check_row(&K17);
}
