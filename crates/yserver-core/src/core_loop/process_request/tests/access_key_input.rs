//! Receive decisions in the focused key walk and XI2-over-core shadowing
//! (PR 4c part 2, keyboard).
//!
//! Each row names a scenario (windows, selections, detectable repeat and grabs
//! built through requests, then one host key driven through a production key
//! entry) and a denial. `check_rows` runs it three ways: no policy, an explicit
//! allow-all policy, and the denial; every run's frames and Receive trace are
//! compared with the stated outcome, frames only the denial writes are compared
//! by their decoded window, child and event coordinates, and the grab and
//! freeze facts are compared exactly.
use super::{access_input_support::*, access_notify_support::NotifyFixture};
use crate::{
    core_loop::InputOrigin,
    server::Xi1SyncState,
    xinput::{DEVICEID_MASTER_KEYBOARD, DEVICEID_XTEST_KEYBOARD},
};

// ---- setups --------------------------------------------------------------

/// A selects core on CHILD; B selects core on FOCUS.
fn setup_k1(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

fn setup_k2(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
    select_core(f, SEND_CLIENT, FOCUS, KEY_PRESS);
}

/// A selects XI2 (master) and core on CHILD; B selects core on FOCUS.
fn setup_k3(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

/// A selects XI2 on the master (3) and slave (5) keyboards and core on CHILD.
fn setup_k4(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    for device in [DEVICEID_MASTER_KEYBOARD, DEVICEID_XTEST_KEYBOARD] {
        select_xi2(f, A, CHILD, device, XI_KEY_PRESS_AND_RELEASE);
    }
}

/// Synthetic release: A selects only XI2 KeyRelease on CHILD; B core on FOCUS.
fn setup_k5_xi2_release(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
}

/// Synthetic release with a detectable-repeat core selector on CHILD.
fn setup_k5_detectable(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
    set_detectable_repeat(f, A);
}

/// Slave origin with the master transition rejected: the core form is excluded
/// on this path. A selects slave XI2 and core on CHILD; B slave XI2 on FOCUS.
fn setup_k5b(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(f, B, FOCUS, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

/// Slave origin with the master transition rejected: A selects the master XI2
/// form on CHILD, which the include flags exclude, so it stops the walk with no
/// copy and no Receive call. B selects the slave form on FOCUS.
fn setup_k5b_master(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_PRESS);
    select_xi2(f, B, FOCUS, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

/// The slave origin through its exact XI2 grab: the grab owner gets the copy.
fn setup_k5c_grab(f: &mut NotifyFixture) {
    tree(f);
    grab_slave_keyboard(f, A, FOCUS);
}

/// The slave origin through the slave focus path, with no grab.
fn setup_k5c_focus(f: &mut NotifyFixture) {
    tree(f);
    select_xi2(f, A, CHILD, DEVICEID_XTEST_KEYBOARD, XI_KEY_PRESS);
}

/// A selects core on CHILD and FOCUS; B selects core on FOCUS.
fn setup_k6a(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
}

/// Only A selects, on CHILD and FOCUS.
fn setup_k6b(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

// Grabbed rows: A is the grab owner, B the foreign selector.

/// A grabs the keyboard with owner_events on the root and selects core presses
/// on CHILD (the pointer window) and FOCUS.
fn setup_k7(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

/// A grabs with owner_events on the root and selects core on CHILD; B selects
/// core on CHILD too. With A denied at CHILD, B's allowed copy is the foreign
/// rejection and the grab window gets the key (k8); with B denied, A qualifies
/// first and B is not asked (k9, same window).
fn setup_k8(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, CHILD, KEY_PRESS);
    select_core(f, B, CHILD, KEY_PRESS);
}

/// B alone selects core on CHILD and is denied there, so it does not reject;
/// A selects core on FOCUS, which is allowed.
fn setup_k9(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, B, CHILD, KEY_PRESS);
    select_core(f, A, FOCUS, KEY_PRESS);
}

/// A grabs with owner_events on the root. A, B and SEND_CLIENT select core
/// press on CHILD. A is denied there; B and SEND_CLIENT are allowed. Every
/// foreign selector is asked, and A falls back to the root grab window.
fn setup_k9b(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    for client in [A, B, SEND_CLIENT] {
        select_core(f, client, CHILD, KEY_PRESS);
    }
}

/// A selects core release on FOCUS and grabs with owner_events on the root. B
/// selects XI2 release on CHILD: the synthetic release of that form is
/// suppressed, so B stops the walk with no copy and no Receive call.
fn setup_k10(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    select_core(f, A, FOCUS, KEY_RELEASE);
    select_xi2(f, B, CHILD, DEVICEID_MASTER_KEYBOARD, XI_KEY_RELEASE);
}

/// A grabs with owner_events false on the root; B selects core press on FOCUS.
fn setup_k11(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, false);
    select_core(f, B, FOCUS, KEY_PRESS);
}

/// A holds a synchronous passive GrabKey on the root (owner_events false) and
/// B selects core press on FOCUS.
fn setup_k12(f: &mut NotifyFixture) {
    tree(f);
    grab_key(f, A, ROOT, false, true);
    select_core(f, B, FOCUS, KEY_PRESS);
}

/// A holds a core keyboard grab on the root (owner_events false) and has
/// detectable repeat.
fn setup_k13_detectable(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, false);
    set_detectable_repeat(f, A);
}

/// A grabs with owner_events on the root and has detectable repeat. A selects
/// core release on CHILD and B selects core release on FOCUS.
fn setup_k13_natural(f: &mut NotifyFixture) {
    tree(f);
    grab_keyboard(f, A, ROOT, true);
    set_detectable_repeat(f, A);
    select_core(f, A, CHILD, KEY_RELEASE);
    select_core(f, B, FOCUS, KEY_RELEASE);
}

/// A and B select RawKeyPress on the root for the master keyboard. SEND_CLIENT
/// (the slave-form selector) selects it for the slave keyboard.
fn setup_k13_raw(f: &mut NotifyFixture) {
    tree(f);
    for client in [A, B] {
        select_xi2(f, client, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
    }
    select_xi2(
        f,
        SEND_CLIENT,
        ROOT,
        DEVICEID_XTEST_KEYBOARD,
        XI_RAW_KEY_PRESS,
    );
}

/// A holds the master keyboard's XI2 grab on CHILD with owner_events, the grab
/// mask selects RawKeyPress, and focus is PointerRoot. A selects RawKeyPress on
/// the root for the master keyboard, so the natural walk reaches it.
fn setup_k14(f: &mut NotifyFixture) {
    setup_k14_with_mask(f, XI_KEY_PRESS | XI_RAW_KEY_PRESS);
}

/// The same without RawKeyPress in the grab mask.
fn setup_k14_without_raw_bit(f: &mut NotifyFixture) {
    setup_k14_with_mask(f, XI_KEY_PRESS);
}

fn setup_k14_with_mask(f: &mut NotifyFixture, mask: u32) {
    tree(f);
    set_focus_pointer_root(f);
    xi_grab_device(f, A, DEVICEID_MASTER_KEYBOARD, CHILD, true, mask);
    select_xi2(f, A, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
}

const XI1_KEY_PRESS_CALL: CallKind =
    CallKind::Batch(&[Named::Xi1(crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET as u16)]);
const XI1_KEY_RELEASE_CALL: CallKind = CallKind::Batch(&[Named::Xi1(
    crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET as u16,
)]);

fn xi1_key_class(offset: u8) -> u32 {
    (u32::from(DEVICEID_XTEST_KEYBOARD) << 8) | u32::from(crate::server::XI_FIRST_EVENT + offset)
}

/// A selects the XI1 `DeviceKeyPress` of the slave keyboard on CHILD, B on FOCUS.
fn setup_k16(f: &mut NotifyFixture) {
    tree(f);
    let class = xi1_key_class(crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET);
    select_xi1(f, A, CHILD, &[class]);
    select_xi1(f, B, FOCUS, &[class]);
}

/// The same for `DeviceKeyRelease`, with A on detectable repeat.
fn setup_k17(f: &mut NotifyFixture) {
    tree(f);
    let class = xi1_key_class(crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET);
    select_xi1(f, A, CHILD, &[class]);
    select_xi1(f, B, FOCUS, &[class]);
    set_detectable_repeat(f, A);
}

// ---- scenarios -----------------------------------------------------------

const PRESS: Step = Step::Event(Drive::Entry {
    origin: InputOrigin::NestedHost,
    pressed: true,
});
const XTEST_PRESS: Step = Step::Event(Drive::Entry {
    origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
    pressed: true,
});
/// The press of a slave origin whose master transition was rejected.
const SLAVE_PRESS: Step = Step::Event(Drive::After {
    origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
    pressed: true,
    master: false,
    synthetic: false,
});
/// The synthetic (auto-repeat) release of the master keyboard.
const SYNTH_RELEASE: Step = Step::Event(Drive::After {
    origin: InputOrigin::NestedHost,
    pressed: false,
    master: true,
    synthetic: true,
});
const XTEST_RAW_PRESS: Step = Step::Event(Drive::Raw {
    origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
    pressed: true,
});

/// The grab facts of A's exact XI2 grab of the slave keyboard on FOCUS (it
/// detaches the slave from its master).
const A_GRABS_SLAVE: &[Grab] = &[
    Grab::SlaveKeyboard {
        device: DEVICEID_XTEST_KEYBOARD,
        owner: A,
        window: FOCUS,
    },
    Grab::Detached {
        device: DEVICEID_XTEST_KEYBOARD,
        master: DEVICEID_MASTER_KEYBOARD,
    },
];

/// The grab facts of an active core keyboard grab by A on the root.
const A_GRABS_ROOT: &[Grab] = &[Grab::Keyboard {
    owner: A,
    window: ROOT,
}];

/// A press delivered by an allow-all policy to A at CHILD by a core selection.
const A_AT_CHILD: Outcome = Outcome {
    frames: &[(A, Kind::Core, CHILD)],
    calls: &[(A, CallKind::Core, CHILD)],
    ..NOTHING
};

const K1_SCENARIO: Scenario = Scenario {
    setup: setup_k1,
    steps: &[PRESS],
    allow: A_AT_CHILD,
    order: CallOrder::Total,
};

const K3_SCENARIO: Scenario = Scenario {
    setup: setup_k3,
    steps: &[PRESS],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
        ..NOTHING
    },
    order: CallOrder::Total,
};

const K4_SCENARIO: Scenario = Scenario {
    setup: setup_k4,
    steps: &[XTEST_PRESS],
    allow: Outcome {
        frames: &[
            (A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD),
            (A, Kind::Xi2(DEVICEID_MASTER_KEYBOARD), CHILD),
        ],
        calls: &[(A, CallKind::Xi2, CHILD)],
        ..NOTHING
    },
    order: CallOrder::Total,
};

/// A selector the walk stops at without a copy or a check: nothing is written
/// or asked, whatever the denial says.
const SUPPRESSED: Scenario = Scenario {
    setup: setup_k5_xi2_release,
    steps: &[SYNTH_RELEASE],
    allow: NOTHING,
    order: CallOrder::Total,
};

const K5_DETECTABLE_SCENARIO: Scenario = Scenario {
    setup: setup_k5_detectable,
    steps: &[SYNTH_RELEASE],
    allow: NOTHING,
    order: CallOrder::Total,
};

const K5B_SCENARIO: Scenario = Scenario {
    setup: setup_k5b,
    steps: &[SLAVE_PRESS],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
        ..NOTHING
    },
    order: CallOrder::Total,
};

const K5B_MASTER_SCENARIO: Scenario = Scenario {
    setup: setup_k5b_master,
    steps: &[SLAVE_PRESS],
    allow: NOTHING,
    order: CallOrder::Total,
};

const K5C_GRAB_SCENARIO: Scenario = Scenario {
    setup: setup_k5c_grab,
    steps: &[SLAVE_PRESS],
    allow: Outcome {
        grab: Some(A_GRABS_SLAVE),
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), FOCUS)],
        calls: &[(A, CallKind::Xi2, FOCUS)],
        ..NOTHING
    },
    order: CallOrder::Total,
};

const K5C_FOCUS_SCENARIO: Scenario = Scenario {
    setup: setup_k5c_focus,
    steps: &[SLAVE_PRESS],
    allow: Outcome {
        frames: &[(A, Kind::Xi2(DEVICEID_XTEST_KEYBOARD), CHILD)],
        calls: &[(A, CallKind::Xi2, CHILD)],
        ..NOTHING
    },
    order: CallOrder::Total,
};

const K7_SCENARIO: Scenario = Scenario {
    setup: setup_k7,
    steps: &[PRESS],
    allow: Outcome {
        grab: Some(A_GRABS_ROOT),
        ..A_AT_CHILD
    },
    order: CallOrder::Total,
};

const K8_SCENARIO: Scenario = Scenario {
    setup: setup_k8,
    steps: &[PRESS],
    allow: Outcome {
        grab: Some(A_GRABS_ROOT),
        ..A_AT_CHILD
    },
    order: CallOrder::PerClient,
};

const K10_SCENARIO: Scenario = Scenario {
    setup: setup_k10,
    steps: &[SYNTH_RELEASE],
    allow: Outcome {
        frames: &[(A, Kind::Core, ROOT)],
        calls: &[(A, CallKind::Core, ROOT)],
        grab: Some(A_GRABS_ROOT),
        ..NOTHING
    },
    order: CallOrder::Total,
};

const A_ROOT_COPY: Outcome = Outcome {
    frames: &[(A, Kind::Core, ROOT)],
    calls: &[(A, CallKind::Core, ROOT)],
    grab: Some(A_GRABS_ROOT),
    ..NOTHING
};

/// A holds the activating sync grab: the press freezes the master keyboard
/// with the press stored.
const K12_GRABS: &[Grab] = &[
    Grab::Keyboard {
        owner: A,
        window: ROOT,
    },
    Grab::Freeze {
        device: DEVICEID_MASTER_KEYBOARD,
        state: Xi1SyncState::FrozenWithEvent,
        other: None,
        stored: Some(Held::HostKeyTransition {
            pressed: true,
            keycode: KEYCODE,
            master: true,
            synthetic: false,
        }),
    },
];

const K13_RAW_SCENARIO: Scenario = Scenario {
    setup: setup_k13_raw,
    steps: &[XTEST_RAW_PRESS],
    allow: Outcome {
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
        ..NOTHING
    },
    order: CallOrder::PerClient,
};

/// The grab owner's raw copies: the natural copy at the root and the grab
/// leg's copy, which the root fanout repeats. An allowed natural copy is the
/// only grab-leg copy; the grab window is never asked.
const K14_GRABS: &[Grab] = &[Grab::Keyboard {
    owner: A,
    window: CHILD,
}];
const K14_ALLOW: Outcome = Outcome {
    frames: &[
        (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
        (A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
    ],
    calls: &[(A, CallKind::Raw, ROOT), (A, CallKind::Raw, ROOT)],
    grab: Some(K14_GRABS),
    ..NOTHING
};

// ---- rows ----------------------------------------------------------------

const ROWS: &[InputRow] = &[
    InputRow {
        name: "k1_denied_pointer_window_selector_advances_the_focus_walk",
        scenario: &K1_SCENARIO,
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Core, FOCUS)],
            moved: &[moved(B, Kind::Core, FOCUS, CHILD, (20, 20))],
            calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, FOCUS)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k2_one_allowed_selector_stops_the_walk",
        scenario: &Scenario {
            setup: setup_k2,
            steps: &[PRESS],
            allow: Outcome {
                frames: &[(A, Kind::Core, CHILD), (B, Kind::Core, CHILD)],
                calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, CHILD)],
                ..NOTHING
            },
            order: CallOrder::PerClient,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Core, CHILD)],
            calls: &[(A, CallKind::Core, CHILD), (B, CallKind::Core, CHILD)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k3_denied_xi2_copy_reopens_core_for_that_client",
        scenario: &K3_SCENARIO,
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, CHILD)],
            moved: &[moved(A, Kind::Core, CHILD, 0, (10, 10))],
            calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k3_both_denied_walks_on_to_the_focus",
        scenario: &K3_SCENARIO,
        deny: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Core, FOCUS)],
            moved: &[moved(B, Kind::Core, FOCUS, CHILD, (20, 20))],
            calls: &[
                (A, CallKind::Xi2, CHILD),
                (A, CallKind::Core, CHILD),
                (B, CallKind::Core, FOCUS),
            ],
            ..NOTHING
        },
    },
    // The XI2 forms of one key share one check. With that check allowed the
    // denial list is empty, so the allowed row is this scenario's allow run.
    InputRow {
        name: "k4_xi2_forms_share_one_check_denied_reopens_core",
        scenario: &K4_SCENARIO,
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, CHILD)],
            moved: &[moved(A, Kind::Core, CHILD, 0, (10, 10))],
            calls: &[(A, CallKind::Xi2, CHILD), (A, CallKind::Core, CHILD)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k5_suppressed_xi2_release_stops_without_a_check",
        scenario: &SUPPRESSED,
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: NOTHING,
    },
    InputRow {
        name: "k5_suppressed_detectable_core_release_stops_without_a_check",
        scenario: &K5_DETECTABLE_SCENARIO,
        deny: &[(A, CallKind::Core, CHILD)],
        denied: NOTHING,
    },
    InputRow {
        name: "k5b_form_excluded_by_the_include_flags_still_stops",
        scenario: &K5B_SCENARIO,
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            calls: &[(A, CallKind::Xi2, CHILD)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k5b_excluded_master_form_still_stops",
        scenario: &K5B_MASTER_SCENARIO,
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: NOTHING,
    },
    InputRow {
        name: "k5c_slave_grab_write_is_checked",
        scenario: &K5C_GRAB_SCENARIO,
        deny: &[(A, CallKind::Xi2, FOCUS)],
        denied: Outcome {
            calls: &[(A, CallKind::Xi2, FOCUS)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k5c_slave_focus_path_is_checked",
        scenario: &K5C_FOCUS_SCENARIO,
        deny: &[(A, CallKind::Xi2, CHILD)],
        denied: Outcome {
            calls: &[(A, CallKind::Xi2, CHILD)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k6_all_denied_lands_on_focus_with_a_stopping_focus_selector",
        scenario: &Scenario {
            setup: setup_k6a,
            steps: &[PRESS],
            allow: A_AT_CHILD,
            order: CallOrder::PerClient,
        },
        deny: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
        denied: Outcome {
            frames: &[(B, Kind::Core, FOCUS)],
            moved: &[moved(B, Kind::Core, FOCUS, CHILD, (20, 20))],
            calls: &[
                (A, CallKind::Core, CHILD),
                (A, CallKind::Core, FOCUS),
                (B, CallKind::Core, FOCUS),
            ],
            ..NOTHING
        },
    },
    InputRow {
        name: "k6_only_selector_denied_lands_on_focus_and_writes_nothing",
        scenario: &Scenario {
            setup: setup_k6b,
            steps: &[PRESS],
            allow: A_AT_CHILD,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
        denied: Outcome {
            calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k7_denied_owner_copy_continues_the_natural_walk",
        scenario: &K7_SCENARIO,
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, FOCUS)],
            moved: &[moved(A, Kind::Core, FOCUS, CHILD, (20, 20))],
            calls: &[(A, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
            ..NOTHING
        },
    },
    InputRow {
        name: "k8_denied_owner_with_allowed_foreign_falls_back",
        scenario: &K8_SCENARIO,
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, ROOT)],
            moved: &[moved(A, Kind::Core, ROOT, FOCUS, (120, 120))],
            calls: &[
                (A, CallKind::Core, CHILD),
                (B, CallKind::Core, CHILD),
                (A, CallKind::Core, ROOT),
            ],
            ..NOTHING
        },
    },
    InputRow {
        name: "k9_denied_foreign_selector_does_not_reject",
        scenario: &Scenario {
            setup: setup_k9,
            steps: &[PRESS],
            allow: Outcome {
                frames: &[(A, Kind::Core, ROOT)],
                calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, ROOT)],
                grab: Some(A_GRABS_ROOT),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(B, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, FOCUS)],
            moved: &[moved(A, Kind::Core, FOCUS, CHILD, (20, 20))],
            calls: &[(B, CallKind::Core, CHILD), (A, CallKind::Core, FOCUS)],
            ..NOTHING
        },
    },
    // A and B both select on CHILD and B is denied. A qualifies first, so the
    // walk stops at CHILD and no check is made for B.
    InputRow {
        name: "k9_owner_on_the_same_window_qualifies_first",
        scenario: &K8_SCENARIO,
        deny: &[(B, CallKind::Core, CHILD)],
        denied: K8_SCENARIO.allow,
    },
    InputRow {
        name: "k9b_every_foreign_selector_is_checked",
        scenario: &Scenario {
            setup: setup_k9b,
            steps: &[PRESS],
            allow: Outcome {
                grab: Some(A_GRABS_ROOT),
                ..A_AT_CHILD
            },
            order: CallOrder::PerClient,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: Outcome {
            frames: &[(A, Kind::Core, ROOT)],
            moved: &[moved(A, Kind::Core, ROOT, FOCUS, (120, 120))],
            calls: &[
                (A, CallKind::Core, CHILD),
                (B, CallKind::Core, CHILD),
                (SEND_CLIENT, CallKind::Core, CHILD),
                (A, CallKind::Core, ROOT),
            ],
            ..NOTHING
        },
    },
    InputRow {
        name: "k10_suppressed_foreign_selector_still_rejects",
        scenario: &K10_SCENARIO,
        deny: &[],
        denied: K10_SCENARIO.allow,
    },
    // The grab-window copy is denied: no bytes, and B gets nothing, but the
    // keyboard grab stays active.
    InputRow {
        name: "k11_denied_grab_window_copy_is_delivered",
        scenario: &Scenario {
            setup: setup_k11,
            steps: &[PRESS],
            allow: A_ROOT_COPY,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, ROOT)],
        denied: Outcome {
            calls: &[(A, CallKind::Core, ROOT)],
            ..NOTHING
        },
    },
    // The activating press is denied to A: the grab still activates and
    // freezes with the press stored.
    InputRow {
        name: "k12_denied_activating_press_still_activates_and_freezes",
        scenario: &Scenario {
            setup: setup_k12,
            steps: &[PRESS],
            allow: Outcome {
                grab: Some(K12_GRABS),
                ..A_ROOT_COPY
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, ROOT)],
        denied: Outcome {
            calls: &[(A, CallKind::Core, ROOT)],
            ..NOTHING
        },
    },
    // A holds the slave keyboard's exact XI2 grab on FOCUS (owner_events
    // false): the synthetic XI2 release is suppressed in the grab's protocol.
    InputRow {
        name: "k13_synthetic_xi2_release_to_a_grab_owner_is_suppressed",
        scenario: &Scenario {
            setup: setup_k5c_grab,
            steps: &[Step::Event(Drive::After {
                origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
                pressed: false,
                master: false,
                synthetic: true,
            })],
            allow: Outcome {
                grab: Some(A_GRABS_SLAVE),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[],
        denied: NOTHING,
    },
    InputRow {
        name: "k13_synthetic_detectable_core_release_to_a_grab_owner_is_suppressed",
        scenario: &Scenario {
            setup: setup_k13_detectable,
            steps: &[SYNTH_RELEASE],
            allow: Outcome {
                grab: Some(A_GRABS_ROOT),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[],
        denied: NOTHING,
    },
    // The synthetic release is suppressed for A, so A qualifies at CHILD with
    // no Receive call and nothing is written; denying A at CHILD changes
    // nothing, because no copy is checked.
    InputRow {
        name: "k13_suppressed_owner_qualifies_on_the_natural_walk",
        scenario: &Scenario {
            setup: setup_k13_natural,
            steps: &[SYNTH_RELEASE],
            allow: Outcome {
                grab: Some(A_GRABS_ROOT),
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Core, CHILD)],
        denied: NOTHING,
    },
    // The slave-form copy goes first (slave pass), then the master copies of A
    // and B. Denying A's master root copy drops only A's copy.
    InputRow {
        name: "k13_denied_raw_root_copy_drops_only_that_copy",
        scenario: &K13_RAW_SCENARIO,
        deny: &[(A, CallKind::Raw, ROOT)],
        denied: Outcome {
            frames: &[
                (B, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
                (SEND_CLIENT, Kind::Raw(DEVICEID_XTEST_KEYBOARD), ROOT),
            ],
            calls: K13_RAW_SCENARIO.allow.calls,
            ..NOTHING
        },
    },
    // Denying A's root copy: the natural copy falls back to the grab window (a
    // fresh check with CHILD as subject), and the root fanout is denied too.
    // This row's allow run is also the allowed natural raw leg: the grab
    // window is never asked when the natural copy is allowed.
    InputRow {
        name: "k14_denied_raw_owner_root_copy_falls_back_to_the_grab_window",
        scenario: &Scenario {
            setup: setup_k14,
            steps: &[XTEST_RAW_PRESS],
            allow: K14_ALLOW,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Raw, ROOT)],
        denied: Outcome {
            frames: &[(A, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT)],
            calls: &[
                (A, CallKind::Raw, ROOT),
                (A, CallKind::Raw, CHILD),
                (A, CallKind::Raw, ROOT),
            ],
            ..NOTHING
        },
    },
    // Without RawKeyPress in the grab mask nothing falls back, so the owner
    // gets no copy when its root copy is denied.
    InputRow {
        name: "k14b_denied_raw_owner_without_raw_grab_bit_gets_nothing",
        scenario: &Scenario {
            setup: setup_k14_without_raw_bit,
            steps: &[XTEST_RAW_PRESS],
            allow: K14_ALLOW,
            order: CallOrder::Total,
        },
        deny: &[(A, CallKind::Raw, ROOT)],
        denied: Outcome {
            calls: K14_ALLOW.calls,
            ..NOTHING
        },
    },
    // X selects the XI1 `DeviceKeyPress` on C (the pointer window, under focus
    // F), Y on F. X's copy is denied: the focus walk goes on and Y gets it at F.
    // Mutation: a denied XI1 selector stops the walk.
    InputRow {
        name: "k16_xi1_focused_key_denial_advances_the_focus_walk",
        scenario: &Scenario {
            setup: setup_k16,
            steps: &[XTEST_PRESS],
            allow: Outcome {
                frames: &[(A, Kind::Xi1Key(DEVICEID_XTEST_KEYBOARD), CHILD)],
                calls: &[(A, XI1_KEY_PRESS_CALL, CHILD)],
                ..NOTHING
            },
            order: CallOrder::Total,
        },
        deny: &[(A, XI1_KEY_PRESS_CALL, CHILD)],
        denied: Outcome {
            frames: &[(B, Kind::Xi1Key(DEVICEID_XTEST_KEYBOARD), FOCUS)],
            moved: &[moved(
                B,
                Kind::Xi1Key(DEVICEID_XTEST_KEYBOARD),
                FOCUS,
                CHILD,
                (20, 20),
            )],
            calls: &[
                (A, XI1_KEY_PRESS_CALL, CHILD),
                (B, XI1_KEY_PRESS_CALL, FOCUS),
            ],
            ..NOTHING
        },
    },
    // A synthetic repeat release to a detectable-repeat client gets no copy but
    // stops the walk: nothing is written, X is not asked, Y is not reached.
    // Mutation: X is asked (a call) or the walk goes past it (Y gets a frame).
    InputRow {
        name: "k17_xi1_detectable_repeat_release_stops_without_a_check",
        scenario: &Scenario {
            setup: setup_k17,
            steps: &[Step::Event(Drive::After {
                origin: InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD),
                pressed: false,
                master: false,
                synthetic: true,
            })],
            allow: NOTHING,
            order: CallOrder::Total,
        },
        deny: &[(A, XI1_KEY_RELEASE_CALL, CHILD)],
        denied: NOTHING,
    },
];

#[test]
fn key_rows() {
    check_rows(ROWS);
}
