//! Replay, thaw and sync-freeze behavior under Receive policy (PR 4c part 2).
//!
//! Every row installs grabs and selections through requests, then drives
//! pointer or keyboard input through the host-event entry in the shared runner.
//! Checkpoint rows state the calls and grab/queue facts before a thaw or replay.

use super::{access_input_support::*, access_notify_support::NotifyFixture};
use crate::{
    core_loop::InputOrigin,
    host_x11::PointerEventKind,
    server::Xi1SyncState,
    xinput::{
        DEVICEID_MASTER_KEYBOARD, DEVICEID_MASTER_POINTER, DEVICEID_XTEST_KEYBOARD,
        DEVICEID_XTEST_POINTER, XI_DEVICE_BUTTON_PRESS_OFFSET,
    },
};
use yserver_protocol::x11::ClientId;

const XTEST_MASTER_POINTER: InputOrigin = InputOrigin::XTest(DEVICEID_MASTER_POINTER);
const XTEST_SLAVE_POINTER: InputOrigin = InputOrigin::XTest(DEVICEID_XTEST_POINTER);
const XTEST_MASTER_KEYBOARD: InputOrigin = InputOrigin::XTest(DEVICEID_MASTER_KEYBOARD);
const XTEST_SLAVE_KEYBOARD: InputOrigin = InputOrigin::XTest(DEVICEID_XTEST_KEYBOARD);
const CORE_BUTTON_PRESS: u32 = 1 << 2;
const CORE_MOTION: u32 = 1 << 6;
const XI_BUTTON_PRESS: u32 = 1 << 4;
const XI_RAW_KEY_PRESS: u32 = 1 << 13;
const MOTION_TO: (i16, i16) = (125, 125);
const FOCUS_EVENT: (i16, i16) = (20, 20);

const CORE_BUTTON_PRESS_CALL: CallKind = CallKind::Core;
const CORE_MOTION_CALL: CallKind = CallKind::Core;
const CORE_KEY_PRESS_CALL: CallKind = CallKind::Core;
const XI1_BUTTON_PRESS_CALL: CallKind =
    CallKind::Batch(&[Named::Xi1(XI_DEVICE_BUTTON_PRESS_OFFSET as u16)]);
const RAW_KEY_PRESS_CALL: CallKind = CallKind::Raw;

const fn pointer_event(origin: InputOrigin, kind: PointerEventKind, to: (i16, i16)) -> Step {
    Step::Event(Drive::Pointer {
        origin,
        kind,
        button: if matches!(kind, PointerEventKind::MotionNotify) {
            0
        } else {
            1
        },
        to,
        delta: (
            to.0 as i32 - POINTER.0 as i32,
            to.1 as i32 - POINTER.1 as i32,
        ),
    })
}

const fn button_press(origin: InputOrigin) -> Step {
    pointer_event(origin, PointerEventKind::ButtonPress, POINTER)
}

const fn motion(origin: InputOrigin) -> Step {
    pointer_event(origin, PointerEventKind::MotionNotify, MOTION_TO)
}

const fn key_press(origin: InputOrigin) -> Step {
    Step::Event(Drive::Entry {
        origin,
        pressed: true,
    })
}

const fn raw_key_press(origin: InputOrigin) -> Step {
    Step::Event(Drive::Raw {
        origin,
        pressed: true,
    })
}

fn xi1_pointer_class(offset: u8) -> u32 {
    xi1_pointer_class_for(DEVICEID_XTEST_POINTER, offset)
}

fn xi2_passive_button_grab(f: &mut NotifyFixture, device: u16) {
    const XI_PASSIVE_GRAB_DEVICE: u8 = 54;
    let mut body = Vec::with_capacity(36);
    body.extend_from_slice(&0_u32.to_le_bytes()); // CurrentTime
    body.extend_from_slice(&ROOT.to_le_bytes());
    body.extend_from_slice(&0_u32.to_le_bytes()); // no cursor
    body.extend_from_slice(&1_u32.to_le_bytes()); // button 1
    body.extend_from_slice(&device.to_le_bytes());
    body.extend_from_slice(&1_u16.to_le_bytes()); // one modifier
    body.extend_from_slice(&1_u16.to_le_bytes()); // one mask word
    body.extend_from_slice(&[0, 0, 1, 1]); // Button, sync device, async paired, owner_events
    body.extend_from_slice(&0_u16.to_le_bytes()); // pad
    body.extend_from_slice(&XI_BUTTON_PRESS.to_le_bytes());
    body.extend_from_slice(&0x8000_0000_u32.to_le_bytes()); // XIAnyModifier
    let _ = send_with_reply(f, A, XI_MAJOR, XI_PASSIVE_GRAB_DEVICE, &body);
}

fn setup_r4_replay_pointer(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, FOCUS, CORE_BUTTON_PRESS);
    select_core(f, B, CHILD, CORE_BUTTON_PRESS);
    grab_core_button(f, A, ROOT, false, 0); // synchronous passive GrabButton
}

fn setup_r5_replay_keyboard(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, B, FOCUS, KEY_PRESS);
    grab_key(f, A, ROOT, false, true);
}

fn setup_r5_replay_keyboard_continuation(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, FOCUS, KEY_PRESS);
    select_core(f, B, FOCUS, KEY_PRESS);
    grab_key(f, A, ROOT, false, true);
}

fn setup_r1_equal_key_xi1_queue(f: &mut NotifyFixture) {
    tree(f);
    register_physical_pointer(f);
    select_xi1(
        f,
        A,
        CHILD,
        &[
            xi1_pointer_class_for(DEVICEID_XTEST_POINTER, XI_DEVICE_BUTTON_PRESS_OFFSET),
            xi1_pointer_class_for(PHYSICAL_DEVICE, XI_DEVICE_BUTTON_PRESS_OFFSET),
        ],
    );
    grab_keyboard_modes(f, A, ROOT, false, 1, 0); // async pointer, sync keyboard
    xi2_passive_button_grab(f, DEVICEID_XTEST_POINTER);
    xi2_passive_button_grab(f, PHYSICAL_DEVICE);
}

fn setup_r6_queued_motion(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, CORE_MOTION);
    grab_core_button(f, A, ROOT, true, 0); // synchronous passive GrabButton
}

fn setup_r7_queued_key(f: &mut NotifyFixture) {
    tree(f);
    select_core(f, A, CHILD, KEY_PRESS);
    select_xi2(f, B, ROOT, DEVICEID_MASTER_KEYBOARD, XI_RAW_KEY_PRESS);
    grab_keyboard_modes(f, A, ROOT, true, 1, 0); // async pointer, sync keyboard
}

fn setup_r8_xi1_replay(f: &mut NotifyFixture) {
    tree(f);
    select_xi1(
        f,
        B,
        CHILD,
        &[xi1_pointer_class(XI_DEVICE_BUTTON_PRESS_OFFSET)],
    );
    select_xi1(
        f,
        A,
        FOCUS,
        &[xi1_pointer_class(XI_DEVICE_BUTTON_PRESS_OFFSET)],
    );
    grab_xi1_device_button(f, A, ROOT);
}

fn setup_r9_xi1_freeze_next(f: &mut NotifyFixture) {
    tree(f);
    grab_xi1_device(f, A, ROOT, DEVICEID_XTEST_POINTER, true);
    allow_xi1_pointer_events::<1>(f); // SyncThisDevice arms FreezeNextEvent.
    assert!(
        f.drain(ClientId(A)).is_empty(),
        "AllowDeviceEvents has no reply"
    );
}

const PASSIVE_CORE_POINTER: Grab = Grab::Pointer(PointerGrab {
    owner: A,
    window: ROOT,
    implicit: false,
    passive: true,
    via_xi2: false,
});

const CORE_POINTER_PRESS_FROZEN: Grab = Grab::Freeze {
    device: DEVICEID_MASTER_POINTER,
    state: Xi1SyncState::FrozenWithEvent,
    other: None,
    stored: Some(Held::HostPointer {
        kind: PointerEventKind::ButtonPress,
        detail: 1,
    }),
};

const MASTER_POINTER_MOTION_QUEUED: Grab = Grab::Queued {
    device: DEVICEID_MASTER_POINTER,
    held: Held::HostPointer {
        kind: PointerEventKind::MotionNotify,
        detail: 0,
    },
};

const XI1_POINTER_PRESS_STORED: Grab = Grab::Freeze {
    device: DEVICEID_XTEST_POINTER,
    state: Xi1SyncState::FrozenWithEvent,
    other: None,
    stored: Some(Held::Xi1Routed {
        evcode: crate::server::XI_FIRST_EVENT + XI_DEVICE_BUTTON_PRESS_OFFSET,
        detail: 1,
    }),
};

const MASTER_KEY_PRESS_FROZEN: Grab = Grab::Freeze {
    device: DEVICEID_MASTER_KEYBOARD,
    state: Xi1SyncState::FrozenWithEvent,
    other: None,
    stored: Some(Held::HostKeyTransition {
        pressed: true,
        keycode: KEYCODE,
        master: true,
        synthetic: false,
    }),
};

const PHYSICAL_POINTER_PRESS_STORED: Grab = Grab::Freeze {
    device: PHYSICAL_DEVICE,
    state: Xi1SyncState::FrozenWithEvent,
    other: None,
    stored: Some(Held::HostPointer {
        kind: PointerEventKind::ButtonPress,
        detail: 1,
    }),
};

const R1_XTEST_PRESS_STORED: Grab = Grab::Freeze {
    device: DEVICEID_XTEST_POINTER,
    state: Xi1SyncState::FrozenWithEvent,
    other: None,
    stored: Some(Held::HostPointer {
        kind: PointerEventKind::ButtonPress,
        detail: 1,
    }),
};

const R1_XTEST_PASSIVE_GRAB: Grab = Grab::SlavePointer {
    device: DEVICEID_XTEST_POINTER,
    grab: PointerGrab {
        owner: A,
        window: ROOT,
        implicit: false,
        passive: true,
        via_xi2: true,
    },
};

const R1_PHYSICAL_PASSIVE_GRAB: Grab = Grab::SlavePointer {
    device: PHYSICAL_DEVICE,
    grab: PointerGrab {
        owner: A,
        window: ROOT,
        implicit: false,
        passive: true,
        via_xi2: true,
    },
};

const R1_XTEST_XI1_QUEUED: Grab = Grab::Queued {
    device: DEVICEID_XTEST_POINTER,
    held: Held::Xi1Routed {
        evcode: crate::server::XI_FIRST_EVENT + XI_DEVICE_BUTTON_PRESS_OFFSET,
        detail: 1,
    },
};

const R1_PHYSICAL_XI1_QUEUED: Grab = Grab::Queued {
    device: PHYSICAL_DEVICE,
    held: Held::Xi1Routed {
        evcode: crate::server::XI_FIRST_EVENT + XI_DEVICE_BUTTON_PRESS_OFFSET,
        detail: 1,
    },
};

const XI1_KEYBOARD_QUEUE: Grab = Grab::Freeze {
    device: DEVICEID_MASTER_KEYBOARD,
    state: Xi1SyncState::FrozenNoEvent,
    other: None,
    stored: None,
};

const R4_PRESS: Scenario = Scenario {
    setup: setup_r4_replay_pointer,
    steps: &[button_press(XTEST_MASTER_POINTER)],
    allow: with_grab(
        frames_and_calls(
            &[(A, Kind::Core, ROOT)],
            &[(A, CORE_BUTTON_PRESS_CALL, ROOT)],
        ),
        &[PASSIVE_CORE_POINTER, CORE_POINTER_PRESS_FROZEN],
    ),
    order: CallOrder::Total,
};

const R4_REPLAY: Scenario = Scenario {
    setup: setup_r4_replay_pointer,
    steps: &[
        button_press(XTEST_MASTER_POINTER),
        Step::Request(
            allow_core_events::<2>,
            &[button_press(XTEST_MASTER_POINTER)],
        ),
    ],
    allow: with_grab(
        frames_and_calls(
            &[(A, Kind::Core, ROOT), (B, Kind::Core, CHILD)],
            &[
                (A, CORE_BUTTON_PRESS_CALL, ROOT),
                (B, CORE_BUTTON_PRESS_CALL, CHILD),
            ],
        ),
        &[Grab::Pointer(PointerGrab {
            owner: B,
            window: CHILD,
            implicit: true,
            passive: false,
            via_xi2: false,
        })],
    ),
    order: CallOrder::Total,
};

const R5_REPLAY: Scenario = Scenario {
    setup: setup_r5_replay_keyboard,
    steps: &[
        key_press(XTEST_MASTER_KEYBOARD),
        Step::Request(allow_core_events::<5>, &[key_press(XTEST_MASTER_KEYBOARD)]),
    ],
    allow: with_grab(
        frames_and_calls(
            &[(A, Kind::Core, ROOT), (B, Kind::Core, FOCUS)],
            &[
                (A, CORE_KEY_PRESS_CALL, ROOT),
                (B, CORE_KEY_PRESS_CALL, FOCUS),
            ],
        ),
        &[],
    ),
    order: CallOrder::Total,
};

const R5_PRESS: Scenario = Scenario {
    setup: setup_r5_replay_keyboard,
    steps: &[key_press(XTEST_MASTER_KEYBOARD)],
    allow: with_grab(
        frames_and_calls(&[(A, Kind::Core, ROOT)], &[(A, CORE_KEY_PRESS_CALL, ROOT)]),
        &[A_ROOT_KEYBOARD_GRAB, MASTER_KEY_PRESS_FROZEN],
    ),
    order: CallOrder::Total,
};

const R5_CONTINUATION: Scenario = Scenario {
    setup: setup_r5_replay_keyboard_continuation,
    steps: &[
        key_press(XTEST_MASTER_KEYBOARD),
        Step::Request(allow_core_events::<5>, &[key_press(XTEST_MASTER_KEYBOARD)]),
    ],
    allow: with_grab(
        frames_and_calls(
            &[
                (A, Kind::Core, ROOT),
                (A, Kind::Core, FOCUS),
                (B, Kind::Core, FOCUS),
            ],
            &[
                (A, CORE_KEY_PRESS_CALL, ROOT),
                (A, CORE_KEY_PRESS_CALL, FOCUS),
                (B, CORE_KEY_PRESS_CALL, FOCUS),
            ],
        ),
        &[],
    ),
    order: CallOrder::PerClient,
};

const R1_XI1_QUEUE: Scenario = Scenario {
    setup: setup_r1_equal_key_xi1_queue,
    steps: &[
        button_press(XTEST_SLAVE_POINTER),
        button_press(PHYSICAL_POINTER),
    ],
    allow: with_grab(
        frames_and_calls(
            &[
                (A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT),
                (A, Kind::Xi2(PHYSICAL_DEVICE), ROOT),
            ],
            &[(A, CallKind::Xi2, ROOT), (A, CallKind::Xi2, ROOT)],
        ),
        &[
            A_ROOT_KEYBOARD_GRAB,
            XTEST_POINTER_DETACHED,
            PHYSICAL_POINTER_DETACHED,
            R1_XTEST_PASSIVE_GRAB,
            R1_PHYSICAL_PASSIVE_GRAB,
            Grab::Freeze {
                device: DEVICEID_MASTER_KEYBOARD,
                state: Xi1SyncState::FrozenNoEvent,
                other: None,
                stored: None,
            },
            R1_XTEST_PRESS_STORED,
            PHYSICAL_POINTER_PRESS_STORED,
            R1_XTEST_XI1_QUEUED,
            R1_PHYSICAL_XI1_QUEUED,
        ],
    ),
    order: CallOrder::Total,
};

const R1_XI1_THAW: Scenario = Scenario {
    setup: setup_r1_equal_key_xi1_queue,
    steps: &[
        button_press(XTEST_SLAVE_POINTER),
        button_press(PHYSICAL_POINTER),
        Step::Request(allow_core_events::<6>, &[]),
    ],
    allow: with_grab(
        frames_and_calls(
            &[
                (A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT),
                (A, Kind::Xi2(PHYSICAL_DEVICE), ROOT),
                (A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
                (A, Kind::Xi1(PHYSICAL_DEVICE), CHILD),
            ],
            &[
                (A, CallKind::Xi2, ROOT),
                (A, CallKind::Xi2, ROOT),
                (A, XI1_BUTTON_PRESS_CALL, CHILD),
                (A, XI1_BUTTON_PRESS_CALL, CHILD),
            ],
        ),
        &[
            A_ROOT_KEYBOARD_GRAB,
            XTEST_POINTER_DETACHED,
            PHYSICAL_POINTER_DETACHED,
            R1_XTEST_PASSIVE_GRAB,
            R1_PHYSICAL_PASSIVE_GRAB,
        ],
    ),
    order: CallOrder::Total,
};

const R6_QUEUE: Scenario = Scenario {
    setup: setup_r6_queued_motion,
    steps: &[
        button_press(XTEST_MASTER_POINTER),
        motion(XTEST_MASTER_POINTER),
    ],
    allow: with_grab(
        frames_and_calls(
            &[(A, Kind::Core, ROOT)],
            &[(A, CORE_BUTTON_PRESS_CALL, ROOT)],
        ),
        &[
            PASSIVE_CORE_POINTER,
            CORE_POINTER_PRESS_FROZEN,
            MASTER_POINTER_MOTION_QUEUED,
        ],
    ),
    order: CallOrder::Total,
};

const R6_THAW: Scenario = Scenario {
    setup: setup_r6_queued_motion,
    steps: &[
        button_press(XTEST_MASTER_POINTER),
        motion(XTEST_MASTER_POINTER),
        Step::Request(allow_core_events::<0>, &[]),
    ],
    allow: with_grab(
        frames_and_calls(
            &[(A, Kind::Core, ROOT), (A, Kind::Core, CHILD)],
            &[
                (A, CORE_BUTTON_PRESS_CALL, ROOT),
                (A, CORE_MOTION_CALL, CHILD),
            ],
        ),
        &[PASSIVE_CORE_POINTER],
    ),
    order: CallOrder::Total,
};

const R7_QUEUE: Scenario = Scenario {
    setup: setup_r7_queued_key,
    steps: &[
        raw_key_press(XTEST_SLAVE_KEYBOARD),
        key_press(XTEST_SLAVE_KEYBOARD),
    ],
    allow: Outcome {
        grab: Some(&[
            A_ROOT_KEYBOARD_GRAB,
            XI1_KEYBOARD_QUEUE,
            Grab::Queued {
                device: DEVICEID_MASTER_KEYBOARD,
                held: Held::RawKey {
                    pressed: true,
                    keycode: KEYCODE,
                },
            },
            Grab::Queued {
                device: DEVICEID_MASTER_KEYBOARD,
                held: Held::HostKeyTransition {
                    pressed: true,
                    keycode: KEYCODE,
                    master: true,
                    synthetic: false,
                },
            },
        ]),
        ..NOTHING
    },
    order: CallOrder::Total,
};

const R7_THAW: Scenario = Scenario {
    setup: setup_r7_queued_key,
    steps: &[
        raw_key_press(XTEST_SLAVE_KEYBOARD),
        key_press(XTEST_SLAVE_KEYBOARD),
        Step::Request(
            allow_core_events::<3>,
            &[
                raw_key_press(XTEST_SLAVE_KEYBOARD),
                key_press(XTEST_SLAVE_KEYBOARD),
            ],
        ),
    ],
    allow: with_grab(
        frames_and_calls(
            &[
                (B, Kind::Raw(DEVICEID_MASTER_KEYBOARD), ROOT),
                (A, Kind::Core, CHILD),
            ],
            &[
                (B, CallKind::Batch(&[Named::Raw(13)]), ROOT),
                (A, CallKind::Batch(&[Named::Core(2)]), CHILD),
            ],
        ),
        &[A_ROOT_KEYBOARD_GRAB],
    ),
    order: CallOrder::Total,
};

const R8_REPLAY: Scenario = Scenario {
    setup: setup_r8_xi1_replay,
    steps: &[
        button_press(XTEST_SLAVE_POINTER),
        Step::Request(
            allow_xi1_pointer_events::<2>,
            &[button_press(XTEST_SLAVE_POINTER)],
        ),
    ],
    allow: with_grab(
        frames_and_calls(
            &[
                (A, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT),
                (B, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
            ],
            &[
                (A, XI1_BUTTON_PRESS_CALL, ROOT),
                (B, XI1_BUTTON_PRESS_CALL, CHILD),
            ],
        ),
        &[B_CHILD_XI1_POINTER_GRAB],
    ),
    order: CallOrder::Total,
};

const R9_XI1_FREEZE: Scenario = Scenario {
    setup: setup_r9_xi1_freeze_next,
    steps: &[button_press(XTEST_SLAVE_POINTER)],
    allow: with_grab(
        frames_and_calls(
            &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), ROOT)],
            &[(A, XI1_BUTTON_PRESS_CALL, ROOT)],
        ),
        &[A_ROOT_XI1_POINTER_GRAB, XI1_POINTER_PRESS_STORED],
    ),
    order: CallOrder::Total,
};

const ROWS: &[InputRow] = &[
    // Mutation: hoist ReceiveMemo out of `xi1_compute_freezes`' per-entry
    // router call. The different devices have the same client/window/batch
    // key, so thaw must still ask Receive once for each queued write.
    InputRow {
        name: "r1_equal_key_xi1_routed_entries_share_freeze_pass@queue",
        scenario: &R1_XI1_QUEUE,
        deny: &[],
        denied: with_grab(
            frames_and_calls(
                &[
                    (A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT),
                    (A, Kind::Xi2(PHYSICAL_DEVICE), ROOT),
                ],
                &[(A, CallKind::Xi2, ROOT), (A, CallKind::Xi2, ROOT)],
            ),
            &[
                A_ROOT_KEYBOARD_GRAB,
                XTEST_POINTER_DETACHED,
                PHYSICAL_POINTER_DETACHED,
                R1_XTEST_PASSIVE_GRAB,
                R1_PHYSICAL_PASSIVE_GRAB,
                Grab::Freeze {
                    device: DEVICEID_MASTER_KEYBOARD,
                    state: Xi1SyncState::FrozenNoEvent,
                    other: None,
                    stored: None,
                },
                R1_XTEST_PRESS_STORED,
                PHYSICAL_POINTER_PRESS_STORED,
                R1_XTEST_XI1_QUEUED,
                R1_PHYSICAL_XI1_QUEUED,
            ],
        ),
    },
    InputRow {
        name: "r1_equal_key_xi1_routed_entries_share_freeze_pass",
        scenario: &R1_XI1_THAW,
        deny: &[],
        denied: with_grab(
            frames_and_calls(
                &[
                    (A, Kind::Xi2(DEVICEID_XTEST_POINTER), ROOT),
                    (A, Kind::Xi2(PHYSICAL_DEVICE), ROOT),
                    (A, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD),
                    (A, Kind::Xi1(PHYSICAL_DEVICE), CHILD),
                ],
                &[
                    (A, CallKind::Xi2, ROOT),
                    (A, CallKind::Xi2, ROOT),
                    (A, XI1_BUTTON_PRESS_CALL, CHILD),
                    (A, XI1_BUTTON_PRESS_CALL, CHILD),
                ],
            ),
            &[
                A_ROOT_KEYBOARD_GRAB,
                XTEST_POINTER_DETACHED,
                PHYSICAL_POINTER_DETACHED,
                R1_XTEST_PASSIVE_GRAB,
                R1_PHYSICAL_PASSIVE_GRAB,
            ],
        ),
    },
    // Mutation: gate passive storage on the original activating write's
    // Receive result. Denying A@ROOT must still leave ReplayPointer able to
    // deliver the press; Xorg 21.1.24 `dix/events.c:3833-3919` stores it.
    // Kill probe: `t3r1-r4-passive-store-gated-on-original-write-check`.
    InputRow {
        name: "r4_replay_pointer_rechecks_the_natural_target@press",
        scenario: &R4_PRESS,
        deny: &[(A, CORE_BUTTON_PRESS_CALL, ROOT)],
        denied: with_grab(
            calls_only(&[(A, CORE_BUTTON_PRESS_CALL, ROOT)]),
            &[PASSIVE_CORE_POINTER, CORE_POINTER_PRESS_FROZEN],
        ),
    },
    // Mutation: make the replay's core selection route selection-only. B's
    // denial must let A at FOCUS receive the press; Xorg 21.1.24 replay
    // rematches below the released grab (`dix/events.c:1318-1371`).
    // Kill probe: `t4-r4-extra-receive-on-replay-choice` rejects a check made
    // when AllowEvents chooses the stored press.
    InputRow {
        name: "r4_replay_pointer_rechecks_the_natural_target",
        scenario: &R4_REPLAY,
        deny: &[(A, CORE_BUTTON_PRESS_CALL, ROOT)],
        denied: with_grab(
            frames_and_calls(
                &[(B, Kind::Core, CHILD)],
                &[
                    (A, CORE_BUTTON_PRESS_CALL, ROOT),
                    (B, CORE_BUTTON_PRESS_CALL, CHILD),
                ],
            ),
            &[Grab::Pointer(PointerGrab {
                owner: B,
                window: CHILD,
                implicit: true,
                passive: false,
                via_xi2: false,
            })],
        ),
    },
    InputRow {
        name: "r4_replay_pointer_rechecks_the_natural_target_denied_at_B",
        scenario: &R4_REPLAY,
        deny: &[
            (A, CORE_BUTTON_PRESS_CALL, ROOT),
            (B, CORE_BUTTON_PRESS_CALL, CHILD),
        ],
        denied: with_grab(
            with_moved(
                frames_and_calls(
                    &[(A, Kind::Core, FOCUS)],
                    &[
                        (A, CORE_BUTTON_PRESS_CALL, ROOT),
                        (B, CORE_BUTTON_PRESS_CALL, CHILD),
                        (A, CORE_BUTTON_PRESS_CALL, FOCUS),
                    ],
                ),
                &[moved(A, Kind::Core, FOCUS, CHILD, FOCUS_EVENT)],
            ),
            &[Grab::Pointer(PointerGrab {
                owner: A,
                window: FOCUS,
                implicit: true,
                passive: false,
                via_xi2: false,
            })],
        ),
    },
    // Mutation: gate activation storage on the original denied write. The
    // checkpoint still requires A's active grab and stored transition, with
    // no B call. Kill probe: `t3r1-r5-key-store-gated-on-activation-check`.
    InputRow {
        name: "r5_replay_keyboard_rechecks_the_focus@press",
        scenario: &R5_PRESS,
        deny: &[(A, CORE_KEY_PRESS_CALL, ROOT)],
        denied: with_grab(
            calls_only(&[(A, CORE_KEY_PRESS_CALL, ROOT)]),
            &[A_ROOT_KEYBOARD_GRAB, MASTER_KEY_PRESS_FROZEN],
        ),
    },
    // Mutation: gate the stored activating transition on its original
    // Receive result. ReplayKeyboard must still hand a denied A copy to B.
    // Kill probe: `t3r1-r5-key-store-gated-on-activation-check`.
    InputRow {
        name: "r5_replay_keyboard_rechecks_the_focus_denied_activation",
        scenario: &R5_REPLAY,
        deny: &[(A, CORE_KEY_PRESS_CALL, ROOT)],
        denied: with_grab(
            frames_and_calls(
                &[(B, Kind::Core, FOCUS)],
                &[
                    (A, CORE_KEY_PRESS_CALL, ROOT),
                    (B, CORE_KEY_PRESS_CALL, FOCUS),
                ],
            ),
            &[],
        ),
    },
    // Mutation: a denied selector at the focused window vetoes another
    // client's allowed copy. Kill probe: `t3r1-r5-key-denial-does-not-veto`.
    InputRow {
        name: "r5_replay_keyboard_rechecks_the_focus_denied_selector_continues",
        scenario: &R5_CONTINUATION,
        deny: &[
            (A, CORE_KEY_PRESS_CALL, ROOT),
            (B, CORE_KEY_PRESS_CALL, FOCUS),
        ],
        denied: with_grab(
            frames_and_calls(
                &[(A, Kind::Core, FOCUS)],
                &[
                    (A, CORE_KEY_PRESS_CALL, ROOT),
                    (A, CORE_KEY_PRESS_CALL, FOCUS),
                    (B, CORE_KEY_PRESS_CALL, FOCUS),
                ],
            ),
            &[],
        ),
    },
    // Mutation: skip Receive for the replayed key's focus write. A denied
    // focus copy must be dropped; Xorg 21.1.24 replays to focus at `dix/events.c:1360`.
    InputRow {
        name: "r5_replay_keyboard_rechecks_the_focus",
        scenario: &R5_REPLAY,
        deny: &[
            (A, CORE_KEY_PRESS_CALL, ROOT),
            (B, CORE_KEY_PRESS_CALL, FOCUS),
        ],
        denied: with_grab(
            calls_only(&[
                (A, CORE_KEY_PRESS_CALL, ROOT),
                (B, CORE_KEY_PRESS_CALL, FOCUS),
            ]),
            &[],
        ),
    },
    // Pin only: queueing the motion makes no Receive call and preserves it;
    // Xorg `ComputeFreezes` queues without a Receive hook (`dix/events.c:1320`).
    InputRow {
        name: "r6_thawed_queued_motion_is_checked_at_its_write@queue",
        scenario: &R6_QUEUE,
        deny: &[],
        denied: with_grab(
            frames_and_calls(
                &[(A, Kind::Core, ROOT)],
                &[(A, CORE_BUTTON_PRESS_CALL, ROOT)],
            ),
            &[
                PASSIVE_CORE_POINTER,
                CORE_POINTER_PRESS_FROZEN,
                MASTER_POINTER_MOTION_QUEUED,
            ],
        ),
    },
    // Mutation: bypass `fanout::receive_allows` while
    // `state.playing_sync_events` in the thawed pointer write. The denied
    // natural owner copy must fall back to a fresh grab-window check, per
    // Xorg 21.1.24 `dix/events.c:4388-4398`.
    InputRow {
        name: "r6_thawed_queued_motion_is_checked_at_its_write",
        scenario: &R6_THAW,
        deny: &[(A, CallKind::Batch(&[Named::Core(6)]), CHILD)],
        denied: with_grab(
            with_moved(
                frames_and_calls(
                    &[(A, Kind::Core, ROOT), (A, Kind::Core, ROOT)],
                    &[
                        (A, CORE_BUTTON_PRESS_CALL, ROOT),
                        (A, CORE_MOTION_CALL, CHILD),
                        (A, CORE_MOTION_CALL, ROOT),
                    ],
                ),
                &[moved(A, Kind::Core, ROOT, FOCUS, MOTION_TO)],
            ),
            &[PASSIVE_CORE_POINTER],
        ),
    },
    InputRow {
        name: "r6_thawed_queued_motion_denied_at_both_writes_stays_grabbed",
        scenario: &R6_THAW,
        deny: &[
            (A, CallKind::Batch(&[Named::Core(6)]), CHILD),
            (A, CallKind::Batch(&[Named::Core(6)]), ROOT),
        ],
        denied: Outcome {
            frames: &[(A, Kind::Core, ROOT)],
            calls: &[
                (A, CORE_BUTTON_PRESS_CALL, ROOT),
                (A, CORE_MOTION_CALL, CHILD),
                (A, CORE_MOTION_CALL, ROOT),
            ],
            grab: Some(&[PASSIVE_CORE_POINTER]),
            ..NOTHING
        },
    },
    // Pin only: queueing the raw and cooked key makes no Receive call; Xorg
    // queues during `ComputeFreezes` without a Receive hook (`dix/events.c:1320`).
    InputRow {
        name: "r7_thawed_queued_key_is_checked_at_its_write@queue",
        scenario: &R7_QUEUE,
        deny: &[],
        denied: Outcome {
            grab: Some(&[
                A_ROOT_KEYBOARD_GRAB,
                XI1_KEYBOARD_QUEUE,
                Grab::Queued {
                    device: DEVICEID_MASTER_KEYBOARD,
                    held: Held::RawKey {
                        pressed: true,
                        keycode: KEYCODE,
                    },
                },
                Grab::Queued {
                    device: DEVICEID_MASTER_KEYBOARD,
                    held: Held::HostKeyTransition {
                        pressed: true,
                        keycode: KEYCODE,
                        master: true,
                        synthetic: false,
                    },
                },
            ]),
            ..NOTHING
        },
    },
    // Mutation: skip Receive during `playing_sync_events`. Both the queued
    // RawKey root copy and HostKeyTransition natural copy are fresh writes;
    // Xorg 21.1.24 routes each on thaw at `dix/events.c:1320-1371`.
    InputRow {
        name: "r7_thawed_queued_key_is_checked_at_its_write",
        scenario: &R7_THAW,
        deny: &[
            (B, RAW_KEY_PRESS_CALL, ROOT),
            (A, CORE_KEY_PRESS_CALL, CHILD),
        ],
        denied: with_grab(
            with_moved(
                frames_and_calls(
                    &[(A, Kind::Core, ROOT)],
                    &[
                        (B, CallKind::Batch(&[Named::Raw(13)]), ROOT),
                        (A, CallKind::Batch(&[Named::Core(2)]), CHILD),
                        (A, CallKind::Batch(&[Named::Core(2)]), ROOT),
                    ],
                ),
                &[moved(A, Kind::Core, ROOT, FOCUS, (120, 120))],
            ),
            &[A_ROOT_KEYBOARD_GRAB],
        ),
    },
    // Mutation: playback calls Receive for the ROOT fallback but discards its
    // denial. Kill probe: `t4-r7-playback-discards-root-receive-denial`.
    InputRow {
        name: "r7_thawed_queued_key_denied_at_child_and_root_stays_grabbed",
        scenario: &R7_THAW,
        deny: &[
            (B, RAW_KEY_PRESS_CALL, ROOT),
            (A, CORE_KEY_PRESS_CALL, CHILD),
            (A, CORE_KEY_PRESS_CALL, ROOT),
        ],
        denied: with_grab(
            calls_only(&[
                (B, CallKind::Batch(&[Named::Raw(13)]), ROOT),
                (A, CallKind::Batch(&[Named::Core(2)]), CHILD),
                (A, CallKind::Batch(&[Named::Core(2)]), ROOT),
            ]),
            &[A_ROOT_KEYBOARD_GRAB],
        ),
    },
    // Mutation: gate XI1 activation storage on the original write's Receive
    // result. A denied activation still stores it for ReplayThisDevice;
    // Xorg 21.1.24 `dix/events.c:3833-3919` keeps activation independent.
    // Kill probe: `t3r1-r8-xi1-store-gated-on-original-write-check`.
    InputRow {
        name: "r8_denied_xi1_activating_write_still_replays",
        scenario: &R8_REPLAY,
        deny: &[(A, XI1_BUTTON_PRESS_CALL, ROOT)],
        denied: Outcome {
            frames: &[(B, Kind::Xi1(DEVICEID_XTEST_POINTER), CHILD)],
            calls: &[
                (A, XI1_BUTTON_PRESS_CALL, ROOT),
                (B, XI1_BUTTON_PRESS_CALL, CHILD),
            ],
            grab: Some(&[B_CHILD_XI1_POINTER_GRAB]),
            ..NOTHING
        },
    },
    InputRow {
        name: "r8_denied_xi1_activating_write_rechecks_the_replayed_selector",
        scenario: &R8_REPLAY,
        deny: &[
            (A, XI1_BUTTON_PRESS_CALL, ROOT),
            (B, XI1_BUTTON_PRESS_CALL, CHILD),
        ],
        denied: with_grab(
            with_moved(
                frames_and_calls(
                    &[(A, Kind::Xi1(DEVICEID_XTEST_POINTER), FOCUS)],
                    &[
                        (A, XI1_BUTTON_PRESS_CALL, ROOT),
                        (B, XI1_BUTTON_PRESS_CALL, CHILD),
                        (A, XI1_BUTTON_PRESS_CALL, FOCUS),
                    ],
                ),
                &[moved(
                    A,
                    Kind::Xi1(DEVICEID_XTEST_POINTER),
                    FOCUS,
                    CHILD,
                    FOCUS_EVENT,
                )],
            ),
            &[Grab::Xi1 {
                device: DEVICEID_XTEST_POINTER,
                owner: A,
                window: FOCUS,
            }],
        ),
    },
    // Mutation: gate `xi1_freeze_this_event_if_needed` on `deliver`. A denied
    // grab-window write must still trip FreezeNextEvent and store the press;
    // Xorg 21.1.24 `dix/events.c:4390,4467-4473` counts it as delivered.
    InputRow {
        name: "r9_denied_xi1_grab_window_write_trips_freeze_next",
        scenario: &R9_XI1_FREEZE,
        deny: &[(A, XI1_BUTTON_PRESS_CALL, ROOT)],
        denied: with_grab(
            calls_only(&[(A, XI1_BUTTON_PRESS_CALL, ROOT)]),
            &[A_ROOT_XI1_POINTER_GRAB, XI1_POINTER_PRESS_STORED],
        ),
    },
];

#[test]
fn replay_rows() {
    check_rows(ROWS)
}
