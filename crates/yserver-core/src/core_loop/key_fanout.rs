//! State-borrowing key event fanout.
//!
//! KeyPress / KeyRelease delivery follows the X11 keyboard model: at
//! most one window receives the event (the active grab's window if a
//! grab is in effect, otherwise the focused window). The event is
//! emitted to subscribers with `KeyPressMask` / `KeyReleaseMask` on
//! that window. XI2 device-event subscribers on the same window also
//! receive a parallel XI2 KeyPress / KeyRelease.
//!
//! "Focus" comes from the per-client `ClientState::focused_window`.
//! In practice all clients share the same value (every `SetInputFocus`
//! mirrors it across clients), so the helper picks the first non-ROOT
//! focus it sees. When every client is rooted, the event is dropped.

use yserver_protocol::x11::{self, ClientByteOrder, ClientId, ResourceId, SequenceNumber};

use crate::{
    access::{EventBatch, EventDescription, EventSubject},
    core_loop::fanout::{
        fanout_event_to_clients, fanout_event_to_clients_with_receive, receive_allows,
    },
    host_x11::HostKeyEvent,
    nested::XI2_MAJOR_OPCODE,
    resources::ROOT_WINDOW,
    server::{ActiveKeyboardGrab, ActiveKeyboardGrabSource, ServerState, xi2_mask_for_client},
};

const KEY_PRESS_MASK: u32 = 0x0000_0001;
const KEY_RELEASE_MASK: u32 = 0x0000_0002;
const XI2_KEYPRESS_EVTYPE: u16 = 2;
const XI2_KEYRELEASE_EVTYPE: u16 = 3;
/// XIKeyRepeat is bit 16 in the XI2 device-event flags word for key presses.
const XI2_KEY_REPEAT_FLAG: u32 = 0x0001_0000;
const XI2_MASTER_KEYBOARD_DEVICE_ID: u16 = 3;
const XI2_RAW_KEY_PRESS_EVTYPE: u16 = 13;
const XI2_RAW_KEY_RELEASE_EVTYPE: u16 = 14;
/// XISelectEvents wildcard deviceids.
const XI2_ALL_DEVICES: u16 = 0;
const XI2_ALL_MASTER_DEVICES: u16 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyXiSource {
    slave_deviceid: Option<u16>,
    sourceid: u16,
    attached_master: Option<u16>,
}

/// Resolve the keyboard XI forms represented by an input origin. Unknown,
/// removed, suspended, disabled, and non-keyboard XTEST targets have no
/// source. A known physical source without an allocated keyboard facet and
/// nested host input use master identity 3 for both deviceid and sourceid.
fn resolve_key_xi_source(
    state: &ServerState,
    origin: crate::core_loop::InputOrigin,
) -> Option<KeyXiSource> {
    use crate::{core_loop::InputOrigin, xinput::XiFacetKind};
    match origin {
        InputOrigin::Physical(source) => {
            state
                .xi_devices
                .source(source)
                .filter(|info| info.enabled)?;
            if let Some(device_id) = state.xi_devices.facet(source, XiFacetKind::Keyboard) {
                let device = state.xi_devices.device(device_id)?;
                if !device.enabled
                    || device
                        .attached_master
                        .is_some_and(|master| master != XI2_MASTER_KEYBOARD_DEVICE_ID)
                {
                    return None;
                }
                return Some(KeyXiSource {
                    slave_deviceid: Some(device_id),
                    sourceid: device_id,
                    attached_master: device.attached_master,
                });
            }
            Some(KeyXiSource {
                slave_deviceid: None,
                sourceid: XI2_MASTER_KEYBOARD_DEVICE_ID,
                attached_master: Some(XI2_MASTER_KEYBOARD_DEVICE_ID),
            })
        }
        InputOrigin::XTest(device_id) => {
            let device = state.xi_devices.device(device_id)?;
            if !device.enabled {
                return None;
            }
            match state.xi_devices.role(device_id)? {
                crate::xinput::XiDeviceRole::MasterKeyboard => Some(KeyXiSource {
                    slave_deviceid: None,
                    sourceid: device_id,
                    attached_master: Some(device_id),
                }),
                crate::xinput::XiDeviceRole::SlaveKeyboard => Some(KeyXiSource {
                    slave_deviceid: Some(device_id),
                    sourceid: device_id,
                    attached_master: device.attached_master,
                }),
                crate::xinput::XiDeviceRole::MasterPointer
                | crate::xinput::XiDeviceRole::SlavePointer => None,
            }
        }
        InputOrigin::NestedHost => Some(KeyXiSource {
            slave_deviceid: None,
            sourceid: XI2_MASTER_KEYBOARD_DEVICE_ID,
            attached_master: Some(XI2_MASTER_KEYBOARD_DEVICE_ID),
        }),
    }
}

/// KMS checks physical identity before cooking keys or mutating backend
/// XKB/held state. The fanout repeats this validation for queued input.
pub fn keyboard_origin_is_live(state: &ServerState, origin: crate::core_loop::InputOrigin) -> bool {
    resolve_key_xi_source(state, origin).is_some()
}

/// The independently guarded state transition represented by one host key.
/// A slave may accept its transition while the attached master suppresses a
/// duplicate press or release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyTransition {
    pub device_accepted: bool,
    pub master_accepted: bool,
}

/// Whether this origin currently holds `keycode` in its own XI keyboard view.
/// For unpublished physical sources the equivalent internal source map is
/// used; master-only origins use the core/master QueryKeymap bitmap.
pub fn keyboard_key_is_down(
    state: &ServerState,
    origin: crate::core_loop::InputOrigin,
    keycode: u8,
) -> bool {
    use crate::core_loop::InputOrigin;
    let Some(source) = resolve_key_xi_source(state, origin) else {
        return false;
    };
    match origin {
        InputOrigin::Physical(source_id) if source.slave_deviceid.is_none() => state
            .unpublished_keyboard_keys_down
            .get(&source_id)
            .is_some_and(|keys| keys.contains_key(&keycode)),
        InputOrigin::Physical(_) | InputOrigin::XTest(_) if source.slave_deviceid.is_some() => {
            state
                .key_down_by_device
                .get(&source.slave_deviceid.unwrap_or_default())
                .is_some_and(|keys| keys.contains_key(&keycode))
        }
        InputOrigin::XTest(_) | InputOrigin::NestedHost => master_key_is_down(state, keycode),
        InputOrigin::Physical(_) => false,
    }
}

/// Check the generating keyboard guard independently from the attached
/// master's down guard. The master release deliberately accepts the first
/// valid release from any attached slave (Xi/exevents.c:922-943).
pub fn key_transition_status(
    state: &ServerState,
    origin: crate::core_loop::InputOrigin,
    keycode: u8,
    pressed: bool,
) -> Option<KeyTransition> {
    use crate::core_loop::InputOrigin;
    let source = resolve_key_xi_source(state, origin)?;
    let device_was_down = match origin {
        InputOrigin::Physical(source_id) if source.slave_deviceid.is_none() => state
            .unpublished_keyboard_keys_down
            .get(&source_id)
            .is_some_and(|keys| keys.contains_key(&keycode)),
        InputOrigin::Physical(_) | InputOrigin::XTest(_) if source.slave_deviceid.is_some() => {
            state
                .key_down_by_device
                .get(&source.slave_deviceid.unwrap_or_default())
                .is_some_and(|keys| keys.contains_key(&keycode))
        }
        InputOrigin::XTest(_) | InputOrigin::NestedHost => master_key_is_down(state, keycode),
        InputOrigin::Physical(_) => false,
    };
    let device_accepted = pressed != device_was_down;
    let master_accepted = match origin {
        InputOrigin::Physical(_) if source.attached_master.is_some() => {
            if pressed {
                !master_key_is_down(state, keycode)
            } else {
                master_key_is_down(state, keycode)
            }
        }
        // Xorg's master-copy path returns no master event for a floating
        // slave (mi/mieq.c:385-398); XTEST addressed to an attached slave
        // follows its paired master as usual.
        InputOrigin::XTest(_)
            if source.slave_deviceid.is_some() && source.attached_master.is_some() =>
        {
            if pressed {
                !master_key_is_down(state, keycode)
            } else {
                master_key_is_down(state, keycode)
            }
        }
        InputOrigin::XTest(_) | InputOrigin::NestedHost if source.attached_master.is_some() => {
            // Master-targeted XTEST and nested input have a single guard.
            device_accepted
        }
        _ => false,
    };
    Some(KeyTransition {
        device_accepted,
        master_accepted,
    })
}

/// Commit one accepted generating-device transition and, independently, an
/// accepted master transition. Call only after `key_transition_status` has
/// accepted the slave/device edge.
pub fn commit_key_transition(
    state: &mut ServerState,
    origin: crate::core_loop::InputOrigin,
    keycode: u8,
    pressed: bool,
    transition: KeyTransition,
) {
    use crate::core_loop::InputOrigin;
    if !transition.device_accepted {
        return;
    }
    let Some(source) = resolve_key_xi_source(state, origin) else {
        return;
    };
    match origin {
        InputOrigin::Physical(source_id) if source.slave_deviceid.is_none() => {
            let keys = state
                .unpublished_keyboard_keys_down
                .entry(source_id)
                .or_default();
            if pressed {
                keys.insert(keycode, origin);
            } else {
                keys.remove(&keycode);
                if keys.is_empty() {
                    state.unpublished_keyboard_keys_down.remove(&source_id);
                }
            }
        }
        InputOrigin::Physical(_) | InputOrigin::XTest(_) if source.slave_deviceid.is_some() => {
            let device_id = source.slave_deviceid.unwrap_or_default();
            let keys = state.key_down_by_device.entry(device_id).or_default();
            if pressed {
                keys.insert(keycode, origin);
            } else {
                keys.remove(&keycode);
                if keys.is_empty() {
                    state.key_down_by_device.remove(&device_id);
                }
            }
        }
        InputOrigin::XTest(_) | InputOrigin::NestedHost | InputOrigin::Physical(_) => {}
    }

    if transition.master_accepted {
        set_master_key_down(state, keycode, pressed);
    }
}

fn master_key_is_down(state: &ServerState, keycode: u8) -> bool {
    let byte = usize::from(keycode / 8);
    let bit = 1u8 << (keycode % 8);
    state.keys_down[byte] & bit != 0
}

fn set_master_key_down(state: &mut ServerState, keycode: u8, pressed: bool) {
    let byte = usize::from(keycode / 8);
    let bit = 1u8 << (keycode % 8);
    if pressed {
        state.keys_down[byte] |= bit;
    } else {
        state.keys_down[byte] &= !bit;
    }
}

/// Resolve the device-indexed grab/freeze key for an input origin.
fn key_origin_device(
    state: &ServerState,
    origin: crate::core_loop::InputOrigin,
) -> (u16, Option<u16>) {
    resolve_key_xi_source(state, origin).map_or((XI2_MASTER_KEYBOARD_DEVICE_ID, None), |source| {
        (
            source.slave_deviceid.unwrap_or(source.sourceid),
            source.attached_master,
        )
    })
}

/// Whether `origin` names a keyboard facet that is currently floating under
/// an explicit XI2 grab. KMS uses this before touching master XKB state.
pub fn keyboard_origin_is_floating(
    state: &ServerState,
    origin: crate::core_loop::InputOrigin,
) -> bool {
    let (device_id, master_id) = key_origin_device(state, origin);
    matches!(
        state.xi_devices.role(device_id),
        Some(crate::xinput::XiDeviceRole::SlaveKeyboard)
    ) && master_id.is_none()
}

fn active_keyboard_grab_for_origin(
    state: &ServerState,
    device_id: u16,
    master_id: Option<u16>,
) -> Option<(ActiveKeyboardGrab, bool)> {
    state
        .xi2_keyboard_grabs
        .get(&device_id)
        .copied()
        .map(|grab| (grab, false))
        .or_else(|| {
            (device_id == XI2_MASTER_KEYBOARD_DEVICE_ID
                || master_id == Some(XI2_MASTER_KEYBOARD_DEVICE_ID))
            .then_some(state.active_keyboard_grab)
            .flatten()
            .map(|grab| (grab, true))
        })
}

/// Fan a host key event out to nested clients.
///
/// Returns the deduped list of clients whose outbound buffer overflowed
/// during the fanout — the caller (run_core) issues
/// `Message::ClientDisconnected` for each.
pub fn key_event_fanout_to_state(
    state: &mut ServerState,
    backend: &mut dyn crate::backend::Backend,
    event: HostKeyEvent,
) -> Vec<ClientId> {
    let Some(transition) = key_transition_status(state, event.origin, event.keycode, event.pressed)
    else {
        return Vec::new();
    };
    if !transition.device_accepted {
        return Vec::new();
    }
    commit_key_transition(
        state,
        event.origin,
        event.keycode,
        event.pressed,
        transition,
    );
    key_event_fanout_after_transition(state, backend, event, transition.master_accepted, false)
}

/// Fan an already guarded host key transition out to clients. KMS calls this
/// after it has updated its XKB state only when the master transition was
/// accepted; queued replay paths retain the original transition decision.
pub fn key_event_fanout_after_transition(
    state: &mut ServerState,
    backend: &mut dyn crate::backend::Backend,
    event: HostKeyEvent,
    master_transition_accepted: bool,
    synthetic_repeat: bool,
) -> Vec<ClientId> {
    let Some(xi_source) = resolve_key_xi_source(state, event.origin) else {
        return Vec::new();
    };
    let device_id = xi_source.slave_deviceid.unwrap_or(xi_source.sourceid);
    let master_id = xi_source.attached_master;
    let mut switch_dropped = Vec::new();
    if let (Some(sourceid), Some(master_id)) = (xi_source.slave_deviceid, master_id) {
        switch_dropped =
            crate::xinput::hotplug::announce_xi2_slave_switch(state, master_id, sourceid);
    }
    // DPMS: any key resets the idle timer; from any non-On level
    // we wake the screen *before* fanning out, so the first event
    // of the resumed session lands on a visible scanout.
    let now = std::time::Instant::now();
    // Capture priors BEFORE mutating; needed by the IDLETIME wake handler.
    #[allow(clippy::cast_possible_truncation)]
    let prior_global = now
        .duration_since(state.dpms.last_activity)
        .as_millis()
        .min(u128::from(u32::MAX)) as i64;
    // XI2 master device IDs are always small (3 here); cast u16 → u8 is safe.
    // Per-device prior: fall back to global if no per-device entry yet.
    // Matches `idletime_baseline`'s fallback (server.rs Task 1) — without
    // this, the very first input event for a device whose baseline isn't
    // recorded would compute prior_device=0 and a per-device Negative
    // alarm (whose wait_value > 0) would not see the `old > wait` half of
    // its trigger.
    let prior_device = state
        .per_device_last_activity
        .get(&(XI2_MASTER_KEYBOARD_DEVICE_ID as u8))
        .copied()
        .map(|t| {
            #[allow(clippy::cast_possible_truncation)]
            let v = now.duration_since(t).as_millis().min(u128::from(u32::MAX)) as i64;
            v
        })
        .unwrap_or(prior_global);

    state.dpms.last_activity = now;
    state
        .per_device_last_activity
        .insert(XI2_MASTER_KEYBOARD_DEVICE_ID as u8, now);

    // IDLETIME wake: fires Negative-* alarms before the input event itself
    // reaches clients (predictable ordering).
    crate::core_loop::process_request::evaluate_idletime_negative_alarms_on_input_wake(
        state,
        XI2_MASTER_KEYBOARD_DEVICE_ID as u8,
        prior_global,
        prior_device,
    );

    if state.dpms.enabled && state.dpms.power_level != 0 {
        crate::core_loop::process_request::apply_dpms_transition(state, backend, 0);
        // DPMS coupling tail already flipped SS Off if it was On.
    }
    if matches!(
        state.screensaver.active,
        crate::server::ScreenSaverActive::On
    ) {
        // Standalone SS activation (DPMS was On already; SS came up
        // via idle timer or ForceScreenSaver) — input wakes it.
        crate::core_loop::process_request::apply_screen_saver_transition(
            state,
            backend,
            crate::server::ScreenSaverActive::Off,
            /*forced=*/ false,
        );
    }

    // Unified device freeze (Xorg FreezeThaw switches the whole
    // device to the enqueue proc): while the keyboard device is
    // frozen, the WHOLE key event is withheld in the global pending queue.
    // The replay (`xi1_compute_freezes` → `deliver_routed_key`)
    // regenerates both the core and the XI1 form — queueing the XI1
    // form separately here would double-deliver it on thaw (XTS
    // XUngrabDevice-1: "expecting two events, got 4").
    let frozen_device = [Some(device_id), master_id]
        .into_iter()
        .flatten()
        .find(|id| {
            state
                .xi1_frozen
                .get(id)
                .is_some_and(crate::server::Xi1Freeze::frozen)
        });
    if let Some(frozen_device) = frozen_device {
        state
            .sync_pending
            .push_back(crate::server::PendingSyncEvent {
                device: frozen_device,
                event: crate::server::QueuedInputEvent::HostKeyTransition(
                    event,
                    master_transition_accepted,
                    synthetic_repeat,
                ),
            });
        return Vec::new();
    }

    // Live delivery: `xkb_announced` is still the pre-key state. A floating
    // keyboard has its own XKB state, which the core doesn't hold.
    let mods_source = if keyboard_origin_is_floating(state, event.origin) {
        crate::core_loop::xkb_layout::Xi2ModsSource::CookedOnly
    } else {
        crate::core_loop::xkb_layout::Xi2ModsSource::Master
    };
    let mods = crate::core_loop::xkb_layout::xi2_mods_for(state, event.state, mods_source);
    let mut dropped = switch_dropped;
    merge_dropped(
        &mut dropped,
        deliver_routed_key_with_master_status(
            state,
            event,
            master_transition_accepted,
            synthetic_repeat,
            mods,
        ),
    );

    // Xorg `_XkbApplyState` after the key event: libxkbcommon-x11 clients
    // track modifiers from XkbStateNotify alone (GH #59).
    crate::core_loop::xkb_layout::announce_xkb_state(
        state,
        backend,
        crate::core_loop::xkb_layout::XkbStateCause {
            keycode: event.keycode,
            event_type: if event.pressed { 2 } else { 3 },
            request: (0, 0),
        },
    );
    backend.sync_floating_keyboard_states(state);

    dropped
}

/// Publish a master source switch before KMS emits the raw-key form. Xorg
/// queues `UpdateFromMaster`'s DeviceChanged before the raw and device events.
pub fn announce_key_source_switch(
    state: &mut ServerState,
    origin: crate::core_loop::InputOrigin,
) -> Vec<ClientId> {
    let Some(source) = resolve_key_xi_source(state, origin) else {
        return Vec::new();
    };
    let (Some(sourceid), Some(master_id)) = (source.slave_deviceid, source.attached_master) else {
        return Vec::new();
    };
    crate::xinput::hotplug::announce_xi2_slave_switch(state, master_id, sourceid)
}

/// The routing+delivery tail of [`key_event_fanout_to_state`] —
/// callable without a backend so `xi1_compute_freezes` can replay
/// withheld core keys on thaw.
pub(crate) fn deliver_routed_key(state: &mut ServerState, event: HostKeyEvent) -> Vec<ClientId> {
    let mods = x11::Xi2Mods::from_effective((event.state & 0x00ff) as u8);
    deliver_routed_key_with_master_status(state, event, true, false, mods)
}

pub(crate) fn deliver_routed_key_after_transition(
    state: &mut ServerState,
    event: HostKeyEvent,
    master_transition_accepted: bool,
    synthetic_repeat: bool,
) -> Vec<ClientId> {
    let mods = x11::Xi2Mods::from_effective((event.state & 0x00ff) as u8);
    deliver_routed_key_with_master_status(
        state,
        event,
        master_transition_accepted,
        synthetic_repeat,
        mods,
    )
}

fn deliver_routed_key_with_master_status(
    state: &mut ServerState,
    event: HostKeyEvent,
    master_transition_accepted: bool,
    synthetic_repeat: bool,
    mods: x11::Xi2Mods,
) -> Vec<ClientId> {
    if !keyboard_origin_is_live(state, event.origin) {
        return Vec::new();
    }
    let (device_id, master_id) = key_origin_device(state, event.origin);
    if !master_transition_accepted
        && master_id == Some(XI2_MASTER_KEYBOARD_DEVICE_ID)
        && device_id != XI2_MASTER_KEYBOARD_DEVICE_ID
    {
        // The slave pass remains independently deliverable even when the
        // master guard rejected its copy. An exact slave grab owns this form;
        // otherwise the slave's own focus routes it.
        if let Some(grab) = state.xi2_keyboard_grabs.get(&device_id).copied() {
            let mut dropped = deliver_key_to_grab_owner(
                state,
                &event,
                grab.owner,
                grab.grab_window,
                grab.via_xi2,
                device_id,
                synthetic_repeat,
                OwnerWrite::FreshCheck,
                mods,
            );
            merge_dropped(
                &mut dropped,
                deliver_xi1_focused_key(state, &event, synthetic_repeat),
            );
            return dropped;
        }
        let xi2_forms = key_xi2_forms(state, event.origin);
        let mut dropped =
            deliver_slave_key_to_device_focus(state, &event, &xi2_forms, synthetic_repeat, mods);
        merge_dropped(
            &mut dropped,
            deliver_xi1_focused_key(state, &event, synthetic_repeat),
        );
        return dropped;
    }
    let route = key_route(state, &event);
    // A matching passive-key release may reattach its slave in key_route, so
    // resolve the event forms only after routing has updated device state.
    let xi2_forms = key_xi2_forms(state, event.origin);
    match route {
        // Core delivery has nowhere to go (focus on root, no grab) —
        // but the XI1 fanout routes by the extension keyboard's own
        // device focus (default PointerRoot → window under pointer),
        // so SelectExtensionEvent subscribers still receive DeviceKey
        // events. The XI2 slave form follows the slave's focus the same way.
        KeyRoute::Drop => {
            let mut dropped = deliver_slave_key_to_device_focus(
                state,
                &event,
                &xi2_forms,
                synthetic_repeat,
                mods,
            );
            merge_dropped(
                &mut dropped,
                deliver_xi1_focused_key(state, &event, synthetic_repeat),
            );
            dropped
        }
        KeyRoute::PassiveGrabOwner {
            owner,
            grab_window,
            freeze,
            owner_events,
            activating,
            via_xi2,
            device_id: grab_device_id,
        } => {
            // Synchronous passive key grab: hold the activating press
            // so AllowEvents(ReplayKeyboard) can replay it to the
            // focus window if the grab owner declines it. Mirrors the
            // sync passive-button-grab freeze in `pointer_fanout`.
            if freeze && event.pressed {
                let sync = state.xi1_frozen.entry(grab_device_id).or_default();
                sync.stored = Some(crate::server::QueuedInputEvent::HostKeyTransition(
                    event,
                    master_transition_accepted,
                    synthetic_repeat,
                ));
                // Xorg `ActivateGrabNoDelivery` promotes the synchronous
                // activating key to FROZEN_WITH_EVENT (dix/events.c:3917-3919),
                // matching the pointer activation path.
                if sync.state == crate::server::Xi1SyncState::FrozenNoEvent {
                    sync.state = crate::server::Xi1SyncState::FrozenWithEvent;
                }
            }
            // Xorg DeliverGrabbedEvent: with owner_events, key events
            // that would naturally land on one of the grab client's
            // windows are reported there instead of the grab window.
            // The activating press skips the walk: ActivatePassiveGrab
            // sends it to the grab window (GH #277).
            let natural = if owner_events && !activating {
                key_grabbed_natural_target(
                    state,
                    &event,
                    &xi2_forms,
                    owner,
                    via_xi2,
                    synthetic_repeat,
                )
            } else {
                None
            };
            let mut dropped = if let Some(target) = natural {
                deliver_key_to_grab_owner(
                    state,
                    &event,
                    owner,
                    target,
                    via_xi2,
                    grab_device_id,
                    synthetic_repeat,
                    OwnerWrite::Decided,
                    mods,
                )
            } else {
                deliver_key_to_grab_owner(
                    state,
                    &event,
                    owner,
                    grab_window,
                    via_xi2,
                    grab_device_id,
                    synthetic_repeat,
                    OwnerWrite::FreshCheck,
                    mods,
                )
            };
            // XI1 leg runs under grabs too — the router handles its
            // own grab/freeze semantics, including the armed
            // FreezeNextEvent / FreezeBothNextEvent trip that a key
            // event delivered through the (bridged) grab must fire
            // (XTS XAllowDeviceEvents-11/-12 SyncAll re-freeze).
            merge_dropped(
                &mut dropped,
                deliver_xi1_focused_key(state, &event, synthetic_repeat),
            );
            dropped
        }
        KeyRoute::Window(window) => {
            // Normal focus delivery: when the pointer window is a
            // descendant of the focus, the event window is the first
            // window from the pointer window up (bounded at the
            // focus) where a client selected the event — Xorg
            // DeliverFocusedEvent's pointer-walk leg. The slave form goes
            // first, through the slave's own focus; the core focus routes
            // the master and core forms.
            let mut dropped = deliver_slave_key_to_device_focus(
                state,
                &event,
                &xi2_forms,
                synthetic_repeat,
                mods,
            );
            let master_forms = [None, xi2_forms[1]];
            if master_forms[1].is_some() {
                // PointerRoot bounds the walk at the root.
                let bound = if state.core_focus.raw == 1 {
                    ROOT_WINDOW
                } else {
                    window
                };
                let (target, copies) = focused_walk_target(
                    state,
                    bound,
                    &event,
                    &master_forms,
                    master_transition_accepted,
                    master_transition_accepted,
                    synthetic_repeat,
                );
                merge_dropped(
                    &mut dropped,
                    write_key_copies(
                        state,
                        &event,
                        &master_forms,
                        target,
                        &copies,
                        synthetic_repeat,
                        mods,
                    ),
                );
            }
            merge_dropped(
                &mut dropped,
                deliver_xi1_focused_key(state, &event, synthetic_repeat),
            );
            dropped
        }
    }
}

/// Replay a frozen key (held by a synchronous passive grab) to the
/// current focus window, bypassing grab matching. Called from the
/// AllowEvents `ReplayKeyboard` / XIAllowEvents `ReplayDevice` path
/// after the grab owner declines the key. Mirrors Xorg
/// `ComputeFreezes` → `DeliverFocusedEvent` (dix/events.c:1360).
pub fn replay_frozen_key_to_focus(state: &mut ServerState, event: HostKeyEvent) -> Vec<ClientId> {
    replay_frozen_key_to_focus_after_transition(state, event, true, false)
}

pub(crate) fn replay_frozen_key_to_focus_after_transition(
    state: &mut ServerState,
    event: HostKeyEvent,
    master_transition_accepted: bool,
    synthetic_repeat: bool,
) -> Vec<ClientId> {
    if !keyboard_origin_is_live(state, event.origin) {
        return Vec::new();
    }
    let xi2_forms = key_xi2_forms(state, event.origin);
    let focus = current_focus(state);
    if focus == ResourceId(0) {
        return Vec::new();
    }
    let copies = key_copies_at(
        state,
        &event,
        &xi2_forms,
        focus,
        master_transition_accepted,
        master_transition_accepted,
        synthetic_repeat,
    );
    // A replay is encoded after `xkb_announced` may have moved on.
    let mods = x11::Xi2Mods::from_effective((event.state & 0x00ff) as u8);
    let mut dropped = write_key_copies(
        state,
        &event,
        &xi2_forms,
        focus,
        &copies,
        synthetic_repeat,
        mods,
    );
    merge_dropped(
        &mut dropped,
        deliver_xi1_focused_key(state, &event, synthetic_repeat),
    );
    dropped
}

/// The copies one key event produces at a window, with every Receive decision
/// made once. `core` and `xi2` are written unchecked by `write_key_copies`.
/// `stops` says whether the focus walk stops at this window.
struct KeyCopies {
    core: Vec<ClientId>,
    /// Per-form recipient slots, slave form before master.
    xi2: [Vec<ClientId>; 2],
    stops: bool,
}

/// One client's decision for one key event at one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClientKeyPlan {
    /// The client gets its XI2 copies (allowed, not suppressed).
    xi2_copy: bool,
    /// The client gets the core copy.
    core_copy: bool,
    /// One of the client's selections here stops the focus walk.
    stops: bool,
}

/// The slave-first XI2 forms one key event can carry. Their two fixed slots
/// are shared by every window and client plan for the event.
type KeyXi2Forms = [Option<(u16, u16)>; 2];

/// The per-selection predicate of the input routing (spec l.353–420), for one
/// client at one window: whether its selections stop the focus walk, and which
/// copies it gets. The focus walk takes the "any" over the window's clients, and
/// a foreign-selector rejection (Task 3) calls the same function for one client.
///
/// `receive` decides a copy's Receive result and is called only for a copy the
/// client would be written: a suppressed or excluded selection is never asked.
/// The XI2 forms of the client share one call. Core is asked only when not
/// shadowed by an allowed or suppressed XI2 selection.
fn client_key_plan(
    state: &ServerState,
    event: &HostKeyEvent,
    forms: &KeyXi2Forms,
    window: ResourceId,
    client: ClientId,
    include_master_form: bool,
    include_core_form: bool,
    synthetic_repeat: bool,
    receive: &dyn Fn(EventDescription) -> bool,
) -> ClientKeyPlan {
    let no_selection = ClientKeyPlan {
        xi2_copy: false,
        core_copy: false,
        stops: false,
    };
    let Some(record) = state.clients.get(&client.0) else {
        return no_selection;
    };
    let mask_bit = if event.pressed {
        KEY_PRESS_MASK
    } else {
        KEY_RELEASE_MASK
    };
    let evtype = xi2_evtype_for(event);
    let xi2_suppressed = synthetic_repeat && !event.pressed;
    let included =
        |device_id: u16| include_master_form || device_id != XI2_MASTER_KEYBOARD_DEVICE_ID;
    let selected = |device_id: u16| key_xi2_form_selected(record, window, device_id, evtype);
    let mut stops = false;

    // An XI2 selection the include flags exclude produces no copy: it stops.
    if forms
        .iter()
        .flatten()
        .any(|(device_id, _)| !included(*device_id) && selected(*device_id))
    {
        stops = true;
    }

    // Included XI2 selections: a suppressed one produces no copy and stops; an
    // allowed one produces a copy and stops; a denied one neither.
    let selects_included_xi2 = forms
        .iter()
        .flatten()
        .any(|(device_id, _)| included(*device_id) && selected(*device_id));
    let xi2_copy = if !selects_included_xi2 {
        false
    } else if xi2_suppressed {
        stops = true;
        false
    } else {
        let allowed = receive(crate::xinput::xi2_event_description(evtype));
        stops |= allowed;
        allowed
    };

    // Core: shadowed by an XI2 selection that is suppressed or allowed, excluded
    // by the include flag, or detectable-repeat suppressed => no copy, stops.
    let shadows_core = selects_included_xi2 && (xi2_suppressed || xi2_copy);
    // Only a master's event has a core form (dix/events.c:2915, `IsMaster`):
    // a slave-only event neither copies nor stops on a core selection.
    let core_selected =
        forms[1].is_some() && record.event_masks.get(&window).copied().unwrap_or(0) & mask_bit != 0;
    let detectable_suppressed = xi2_suppressed
        && state
            .xkb_clients
            .get(&client.0)
            .is_some_and(|flags| flags.wants_detectable_auto_repeat());
    let core_copy = if !core_selected {
        false
    } else if !include_core_form || shadows_core || detectable_suppressed {
        stops = true;
        false
    } else {
        let allowed = receive(EventDescription::core(if event.pressed { 2 } else { 3 }));
        stops |= allowed;
        allowed
    };

    ClientKeyPlan {
        xi2_copy,
        core_copy,
        stops,
    }
}

/// Plans the key copies at `window` (Xorg `DeliverDeviceEvents`, one window):
/// the "any" of `client_key_plan` over the window's clients, in `state.clients`
/// order. Each recipient's Receive decisions are made by its plan, once.
fn key_copies_at(
    state: &ServerState,
    event: &HostKeyEvent,
    forms: &KeyXi2Forms,
    window: ResourceId,
    include_master_form: bool,
    include_core_form: bool,
    synthetic_repeat: bool,
) -> KeyCopies {
    let subject = EventSubject::Window(window);
    let mut stops = false;
    let mut core = Vec::new();
    let mut xi2 = [Vec::new(), Vec::new()];
    for id in state.clients.keys() {
        let client = ClientId(*id);
        let plan = client_key_plan(
            state,
            event,
            forms,
            window,
            client,
            include_master_form,
            include_core_form,
            synthetic_repeat,
            &|description| receive_allows(state, client, subject, &EventBatch::new(&[description])),
        );
        stops |= plan.stops;
        if plan.core_copy {
            core.push(client);
        }
        if plan.xi2_copy
            && let Some(record) = state.clients.get(id)
        {
            for (form, targets) in forms.iter().zip(&mut xi2) {
                if let Some((device_id, _)) = form
                    && (include_master_form || *device_id != XI2_MASTER_KEYBOARD_DEVICE_ID)
                    && key_xi2_form_selected(record, window, *device_id, xi2_evtype_for(event))
                {
                    targets.push(client);
                }
            }
        }
    }
    KeyCopies { core, xi2, stops }
}

/// Writes a planned key event at `window`: the core form, then each XI2 form
/// in plan order. Unchecked: the plan holds the Receive decisions.
fn write_key_copies(
    state: &mut ServerState,
    event: &HostKeyEvent,
    forms: &KeyXi2Forms,
    window: ResourceId,
    copies: &KeyCopies,
    synthetic_repeat: bool,
    mods: x11::Xi2Mods,
) -> Vec<ClientId> {
    let fields = key_window_fields(state, event, window);
    let mut dropped = if copies.core.is_empty() {
        Vec::new()
    } else {
        fanout_event_to_clients(state, &copies.core, |buf, seq, order| {
            x11::encode_key_event(buf, order, key_event_wire(event, seq, fields));
        })
    };
    for (form, targets) in forms.iter().zip(&copies.xi2) {
        let Some((device_id, source_id)) = form else {
            continue;
        };
        if targets.is_empty() {
            continue;
        }
        let xi2_dropped = fanout_event_to_clients(state, targets, |buf, seq, order| {
            encode_key_xi2_for_device(
                buf,
                order,
                seq,
                event,
                fields,
                mods,
                *device_id,
                *source_id,
                synthetic_repeat,
            );
        });
        merge_dropped(&mut dropped, xi2_dropped);
    }
    dropped
}

/// How the grab owner's copy is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnerWrite {
    /// The natural target: `key_grabbed_natural_target` already asked Receive
    /// for this copy at this window. The write does not ask again.
    Decided,
    /// A fresh write at the grab window (owner_events false, the activating
    /// press, the fallback, the slave exact grab): Receive is asked here.
    FreshCheck,
}

/// Writes the owner's copy through `write`'s policy. The encoder is shared.
fn fanout_to_grab_owner<F>(
    state: &mut ServerState,
    owner: ClientId,
    grab_window: ResourceId,
    description: EventDescription,
    write: OwnerWrite,
    encode: F,
) -> Vec<ClientId>
where
    F: Fn(&mut Vec<u8>, SequenceNumber, ClientByteOrder),
{
    match write {
        OwnerWrite::Decided => fanout_event_to_clients(state, &[owner], encode),
        OwnerWrite::FreshCheck => fanout_event_to_clients_with_receive(
            state,
            &[owner],
            EventSubject::Window(grab_window),
            &EventBatch::new(&[description]),
            encode,
        ),
    }
}

/// Deliver a key event to the grab owner client, addressed to the
/// grab window. When a passive (or explicit) keyboard grab is active,
/// X11 delivers to the *grab owner* using the grab's event mask, not
/// to whichever clients happen to have selected key events on the
/// grab window. yserver previously delivered via window selection, so
/// a grab owner that registered the grab via `XIPassiveGrabDevice`
/// (without a matching `XISelectEvents` on the root) received nothing
/// and the key was lost.
///
/// Delivers EXACTLY ONE form, matching the grab's protocol (Xorg
/// `DeliverGrabbedEvent` consults the grab's own xi2mask — XI2 grab →
/// XI2 event, core grab → core event, never both):
/// - core grab (`via_xi2 == false`) → core KeyPress/KeyRelease only.
///   Sending XI2 XGE events to a core `GrabKey` owner NULL-derefs
///   libXi in clients that linked it without ever calling
///   XIQueryVersion (xts5 Xlib11 TCMs crash there).
/// - XI2 grab (`via_xi2 == true`) → XI2 `XI_KeyPress`/`XI_KeyRelease`
///   only. Sending the core form TOO double-delivers every keystroke
///   to a pure-XI2 client (muffin/cinnamon-shell), corrupting its key
///   state — observed as "can't type in the Cinnamon keyring dialog"
///   (x11trace: keycode delivered as both core KeyPress and XI2
///   XI_KeyPress to the same window).
fn deliver_key_to_grab_owner(
    state: &mut ServerState,
    event: &HostKeyEvent,
    owner: ClientId,
    grab_window: ResourceId,
    via_xi2: bool,
    device_id: u16,
    synthetic_repeat: bool,
    write: OwnerWrite,
    mods: x11::Xi2Mods,
) -> Vec<ClientId> {
    if grab_owner_copy_suppressed(state, event, owner, via_xi2, synthetic_repeat) {
        return Vec::new();
    }
    let fields = key_window_fields(state, event, grab_window);
    let description = grab_owner_description(event, via_xi2);
    if via_xi2 {
        let source_id =
            resolve_key_xi_source(state, event.origin).map_or(device_id, |source| source.sourceid);
        fanout_to_grab_owner(
            state,
            owner,
            grab_window,
            description,
            write,
            |buf: &mut Vec<u8>, seq: SequenceNumber, order: ClientByteOrder| {
                encode_key_xi2_for_device(
                    buf,
                    order,
                    seq,
                    event,
                    fields,
                    mods,
                    device_id,
                    source_id,
                    synthetic_repeat,
                );
            },
        )
    } else {
        fanout_to_grab_owner(
            state,
            owner,
            grab_window,
            description,
            write,
            |buf: &mut Vec<u8>, seq: SequenceNumber, order: ClientByteOrder| {
                x11::encode_key_event(buf, order, key_event_wire(event, seq, fields));
            },
        )
    }
}

/// The grab owner's copy is not written: a synthetic XI2 release, or a
/// synthetic core release to a detectable-repeat owner. The core case follows
/// Xorg's fake repeat release, which only clients without detectable
/// autorepeat get (dix/events.c:2102-2116); the XI2 case is a yserver rule.
/// The suppressed copy is never asked of Receive.
fn grab_owner_copy_suppressed(
    state: &ServerState,
    event: &HostKeyEvent,
    owner: ClientId,
    via_xi2: bool,
    synthetic_repeat: bool,
) -> bool {
    if !synthetic_repeat || event.pressed {
        return false;
    }
    via_xi2
        || state
            .xkb_clients
            .get(&owner.0)
            .is_some_and(|flags| flags.wants_detectable_auto_repeat())
}

/// The description of the owner's copy in the grab's protocol.
fn grab_owner_description(event: &HostKeyEvent, via_xi2: bool) -> EventDescription {
    if via_xi2 {
        crate::xinput::xi2_event_description(xi2_evtype_for(event))
    } else {
        EventDescription::core(if event.pressed { 2 } else { 3 })
    }
}

/// Whether the grab owner qualifies for the key at `window`: its copy in the
/// grab's protocol is suppressed, or Receive allows it. It is asked once here,
/// and the natural write reuses the answer.
fn grab_owner_qualifies(
    state: &ServerState,
    event: &HostKeyEvent,
    owner: ClientId,
    window: ResourceId,
    via_xi2: bool,
    synthetic_repeat: bool,
) -> bool {
    grab_owner_copy_suppressed(state, event, owner, via_xi2, synthetic_repeat)
        || receive_allows(
            state,
            owner,
            EventSubject::Window(window),
            &EventBatch::new(&[grab_owner_description(event, via_xi2)]),
        )
}

/// Whether a client other than `owner` rejects the grabbed walk at `window`:
/// one of its selections there stops under the per-selection predicate, with
/// both form classes included. A denied copy does not reject.
fn foreign_selection_rejects(
    state: &ServerState,
    event: &HostKeyEvent,
    forms: &KeyXi2Forms,
    owner: ClientId,
    window: ResourceId,
    synthetic_repeat: bool,
) -> bool {
    let subject = EventSubject::Window(window);
    // Every foreign client is evaluated, with no short-circuit: the set of
    // Receive calls must not depend on the iteration order of `state.clients`.
    state
        .clients
        .keys()
        .map(|id| ClientId(*id))
        .filter(|client| *client != owner)
        .map(|client| {
            client_key_plan(
                state,
                event,
                forms,
                window,
                client,
                true,
                true,
                synthetic_repeat,
                &|description| {
                    receive_allows(state, client, subject, &EventBatch::new(&[description]))
                },
            )
            .stops
        })
        .fold(false, |rejects, stops| rejects | stops)
}

fn xi2_evtype_for(event: &HostKeyEvent) -> u16 {
    if event.pressed {
        XI2_KEYPRESS_EVTYPE
    } else {
        XI2_KEYRELEASE_EVTYPE
    }
}

/// Device event copies follow Xorg's slave-first mieq pass. A detached
/// keyboard has only its slave form; attached sources also get a master copy.
fn key_xi2_forms(state: &ServerState, origin: crate::core_loop::InputOrigin) -> KeyXi2Forms {
    let Some(source) = resolve_key_xi_source(state, origin) else {
        return [None, None];
    };
    [
        source.slave_deviceid.map(|slave_id| (slave_id, slave_id)),
        source
            .attached_master
            .map(|master_id| (master_id, source.sourceid)),
    ]
}

fn key_xi2_form_selected(
    client: &crate::server::ClientState,
    window: ResourceId,
    device_id: u16,
    evtype: u16,
) -> bool {
    let devices = if device_id == XI2_MASTER_KEYBOARD_DEVICE_ID {
        [device_id, XI2_ALL_MASTER_DEVICES, XI2_ALL_DEVICES]
    } else {
        [device_id, XI2_ALL_DEVICES, u16::MAX]
    };
    let device_count = if device_id == XI2_MASTER_KEYBOARD_DEVICE_ID {
        3
    } else {
        2
    };
    xi2_mask_for_client(client, window, window, &devices[..device_count]) & (1 << evtype) != 0
}

/// The window-dependent fields of a key event reported on one window —
/// Xorg `FixUpEventFromWindow` (dix/events.c).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyWindowFields {
    window: ResourceId,
    event_x: i16,
    event_y: i16,
    child: ResourceId,
}

/// Event coordinates are the root coordinates minus the window's inside
/// origin (`pWin->drawable.x/y`). `child` is Xorg `FindChildForEvent`:
/// the child of `window` on the path to the deepest window under the
/// pointer, `None` when that window is `window` itself or is not inside
/// it. During the focus walk that is the previous window on the path,
/// which is what `DeliverDeviceEvents` passes.
fn key_window_fields(
    state: &ServerState,
    event: &HostKeyEvent,
    window: ResourceId,
) -> KeyWindowFields {
    let (ox, oy) = state.resources.window_absolute_position(window);
    let relative = |root: i16, origin: i32| {
        i16::try_from(
            i32::from(root)
                .saturating_sub(origin)
                .clamp(i32::from(i16::MIN), i32::from(i16::MAX)),
        )
        .unwrap_or_default()
    };
    let sprite = deepest_window_at_pointer(state);
    KeyWindowFields {
        window,
        event_x: relative(event.root_x, ox),
        event_y: relative(event.root_y, oy),
        child: crate::core_loop::pointer_fanout::xi2_child_toward(state, window, sprite),
    }
}

fn key_event_wire(
    event: &HostKeyEvent,
    sequence: x11::SequenceNumber,
    fields: KeyWindowFields,
) -> x11::KeyEvent {
    x11::KeyEvent {
        pressed: event.pressed,
        keycode: event.keycode,
        sequence,
        time: event.time,
        root: ROOT_WINDOW,
        event: fields.window,
        child: fields.child,
        root_x: event.root_x,
        root_y: event.root_y,
        event_x: fields.event_x,
        event_y: fields.event_y,
        state: event.state,
    }
}

fn encode_key_xi2_for_device(
    buf: &mut Vec<u8>,
    order: x11::ClientByteOrder,
    seq: x11::SequenceNumber,
    event: &HostKeyEvent,
    fields: KeyWindowFields,
    mods: x11::Xi2Mods,
    device_id: u16,
    source_id: u16,
    synthetic_repeat: bool,
) {
    x11::encode_xi2_device_event(
        buf,
        order,
        seq,
        XI2_MAJOR_OPCODE,
        xi2_evtype_for(event),
        device_id,
        event.time,
        ROOT_WINDOW,
        fields.window,
        fields.child,
        event.root_x,
        event.root_y,
        fields.event_x,
        fields.event_y,
        event.state,
        mods,
        u32::from(event.keycode),
        source_id,
        if synthetic_repeat && event.pressed {
            XI2_KEY_REPEAT_FLAG
        } else {
            0
        },
        None,
    );
}

/// One XI2 raw key event (`XI_RawKeyPress` / `XI_RawKeyRelease`): Xorg's
/// `ET_RawKeyPress` / `ET_RawKeyRelease` internal event. Keys carry no
/// valuators, so the keycode, direction and timestamp are all of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawKeyEvent {
    /// Keep the producer identity with a raw event while it is queued behind
    /// a device freeze, even when the backend's current delivery pass is
    /// master-only.
    pub origin: crate::core_loop::InputOrigin,
    pub keycode: u8,
    pub pressed: bool,
    /// Shared with the device event generated from the same input
    /// (Xorg `GetKeyboardEvents` stamps both with one `ms`).
    pub time: u32,
}

impl RawKeyEvent {
    fn evtype(self) -> u16 {
        if self.pressed {
            XI2_RAW_KEY_PRESS_EVTYPE
        } else {
            XI2_RAW_KEY_RELEASE_EVTYPE
        }
    }
}

/// Generate and deliver the XI2 raw key event for one piece of device key
/// input (libinput or XTEST — never software auto-repeat, see
/// `HostInputEvent::KeyRepeat`). Call it BEFORE the key's device-event
/// processing, including the duplicate press/release guard: Xorg builds the
/// raw event in `GetKeyboardEvents` (dix/getevents.c) and delivers it ahead
/// of the device event, and `Xi/exevents.c` only drops a duplicate down or a
/// stray up afterwards — so a release of a key that is not down still
/// produces a raw release.
///
/// `key_was_down`: the key's down state before this event. `is_modifier`:
/// the key is in the modifier map. A press of a key already down is Xorg's
/// "core repeating" case: it produces no event at all — raw included — when
/// auto-repeat is off globally or for the key, or the key is a modifier.
///
/// Delivery mirrors Xorg's two passes through `DeliverRawEvent`
/// (dix/events.c), slave first then master (mi/mieq.c). A slave form uses
/// that keyboard's ID for both deviceid and sourceid; its master copy uses
/// deviceid 3 and retains the generating sourceid. Master copies go to root
/// selectors of the master / `XIAllMasterDevices` / `XIAllDevices`, subject
/// to the keyboard grab. The master form queues behind a frozen keyboard and
/// revalidates the origin on thaw; floating keyboards produce no master form.
pub fn raw_key_event_to_state(
    state: &mut ServerState,
    event: RawKeyEvent,
    key_was_down: bool,
    is_modifier: bool,
) -> Vec<ClientId> {
    let Some(source) = resolve_key_xi_source(state, event.origin) else {
        return Vec::new();
    };
    if event.pressed
        && key_was_down
        && (is_modifier || !state.keyboard_control.key_auto_repeats(event.keycode))
    {
        return Vec::new();
    }
    // GetKeyboardEvents refuses keycodes below min_keycode.
    if event.keycode < 8 {
        return Vec::new();
    }
    let evtype = event.evtype();
    let mut dropped = Vec::new();
    if let Some(slave_id) = source.slave_deviceid {
        let slave_targets = raw_key_root_selectors(state, &[slave_id, XI2_ALL_DEVICES], evtype);
        dropped = send_raw_key(state, &slave_targets, event, slave_id, slave_id);
    }

    let Some(master_id) = source.attached_master else {
        return dropped;
    };
    let freeze_device = source.slave_deviceid.unwrap_or(master_id);
    let frozen_device = [Some(freeze_device), Some(master_id)]
        .into_iter()
        .flatten()
        .find(|device_id| {
            state
                .xi1_frozen
                .get(device_id)
                .is_some_and(crate::server::Xi1Freeze::frozen)
        });
    if let Some(device) = frozen_device {
        state
            .sync_pending
            .push_back(crate::server::PendingSyncEvent {
                device,
                event: crate::server::QueuedInputEvent::RawKey(event),
            });
    } else {
        merge_dropped(&mut dropped, deliver_raw_key_master(state, event));
    }
    dropped
}

/// The master-keyboard pass of Xorg `DeliverRawEvent`: first the keyboard
/// grab (`DeliverGrabbedEvent`), then every root selector of the master
/// keyboard, `XIAllMasterDevices` or `XIAllDevices`, filtered by
/// `FilterRawEvents`. Also the replay entry for a raw event that was queued
/// behind a frozen keyboard — the grab consulted is the one in effect when
/// the event is finally processed, as on Xorg.
pub(crate) fn deliver_raw_key_master(state: &mut ServerState, event: RawKeyEvent) -> Vec<ClientId> {
    let Some(source) = resolve_key_xi_source(state, event.origin) else {
        return Vec::new();
    };
    let Some(master_id) = source.attached_master else {
        return Vec::new();
    };
    let evtype = event.evtype();
    let bit = 1u64 << evtype;
    let master_devices = [master_id, XI2_ALL_MASTER_DEVICES, XI2_ALL_DEVICES];
    let grab = state.active_keyboard_grab;
    let mut dropped = Vec::new();

    // DeliverGrabbedEvent. A core grab gets nothing: EventToCore has no
    // core form of a raw event. For an XI2 grab, owner_events first tries
    // normal delivery (DeliverDeviceEvents) from the focus, or the sprite
    // window under PointerRoot, up to the focus; raw events can only be
    // selected on the root, so that reaches the owner only when the walk
    // gets to the root (focus PointerRoot or the root itself) and the owner
    // selected the event there. Failing that, the grab's own XI2 mask
    // decides (DeliverOneGrabbedEvent).
    if let Some(g) = grab
        && g.via_xi2
    {
        // core_focus.raw: 1 = PointerRoot.
        let focus_walk_reaches_root =
            state.core_focus.raw == 1 || state.core_focus.raw == ROOT_WINDOW.0;
        let natural = g.owner_events
            && focus_walk_reaches_root
            && state.clients.get(&g.owner.0).is_some_and(|c| {
                xi2_mask_for_client(c, ROOT_WINDOW, ROOT_WINDOW, &master_devices) & bit != 0
            });
        // One copy at most. The natural copy is checked with the root as
        // subject; a denied or absent one falls back to the grab mask's
        // copy, checked with the grab window as subject.
        let description = [crate::xinput::xi2_event_description(evtype)];
        let events = EventBatch::new(&description);
        let natural_allowed =
            natural && receive_allows(state, g.owner, EventSubject::Window(ROOT_WINDOW), &events);
        let grab_allowed = !natural_allowed
            && u64::from(g.xi2_mask) & bit != 0
            && receive_allows(state, g.owner, EventSubject::Window(g.grab_window), &events);
        if natural_allowed || grab_allowed {
            merge_dropped(
                &mut dropped,
                fanout_event_to_clients(
                    state,
                    &[g.owner],
                    raw_key_encoder(event, master_id, source.sourceid),
                ),
            );
        }
    }

    // FilterRawEvents: with the device grabbed, an XI 2.0 client gets no
    // raw event, and the grab owner is skipped when the grab window is the
    // root — "we've already delivered", although a core grab or a grab
    // mask without the raw type delivered nothing (Xorg does this too).
    let targets: Vec<ClientId> = raw_key_root_selectors(state, &master_devices, evtype)
        .into_iter()
        .filter(|cid| {
            let Some(g) = grab else {
                return true;
            };
            if state.xi2_client_versions.get(cid) == Some(&(2, 0)) {
                return false;
            }
            !(g.grab_window == ROOT_WINDOW && g.owner == *cid)
        })
        .collect();
    merge_dropped(
        &mut dropped,
        send_raw_key(state, &targets, event, master_id, source.sourceid),
    );
    dropped
}

/// Clients that selected `evtype` on the root window under any of
/// `devices` (Xorg `GetClientsForDelivery` on the root).
fn raw_key_root_selectors(state: &ServerState, devices: &[u16], evtype: u16) -> Vec<ClientId> {
    state
        .clients
        .iter()
        .filter(|(_, c)| {
            xi2_mask_for_client(c, ROOT_WINDOW, ROOT_WINDOW, devices) & (1 << evtype) != 0
        })
        .map(|(id, _)| ClientId(*id))
        .collect()
}

/// The encoder of one raw key copy with `deviceid` and `sourceid`. Keys carry
/// no valuators; the valuator mask is two zero words (Xorg `eventToRawEvent`).
fn raw_key_encoder(
    event: RawKeyEvent,
    deviceid: u16,
    sourceid: u16,
) -> impl Fn(&mut Vec<u8>, SequenceNumber, ClientByteOrder) {
    move |buf, seq, order| {
        x11::encode_xi2_raw_event(
            buf,
            order,
            seq,
            XI2_MAJOR_OPCODE,
            event.evtype(),
            deviceid,
            event.time,
            u32::from(event.keycode),
            sourceid,
            0.0,
            0.0,
            0.0,
            0.0,
        );
    }
}

/// Write one raw key event to each root selector in `targets`. Each copy is
/// checked with the root as subject; a denial drops only that copy.
fn send_raw_key(
    state: &mut ServerState,
    targets: &[ClientId],
    event: RawKeyEvent,
    deviceid: u16,
    sourceid: u16,
) -> Vec<ClientId> {
    if targets.is_empty() {
        return Vec::new();
    }
    let description = [crate::xinput::xi2_event_description(event.evtype())];
    fanout_event_to_clients_with_receive(
        state,
        targets,
        EventSubject::Window(ROOT_WINDOW),
        &EventBatch::new(&description),
        raw_key_encoder(event, deviceid, sourceid),
    )
}

fn merge_dropped(into: &mut Vec<ClientId>, more: Vec<ClientId>) {
    for cid in more {
        if !into.contains(&cid) {
            into.push(cid);
        }
    }
}

/// Where a key event should go.
enum KeyRoute {
    /// No focus and no grab — drop the event.
    Drop,
    /// A passive key grab is active — deliver only to the grab owner.
    /// `freeze` is set for a synchronous grab on the activating press,
    /// signalling that the event must be held for possible replay.
    /// `via_xi2` carries the grab's protocol so delivery can match it
    /// (XI2 key events to a core GrabKey owner NULL-deref libXi in
    /// clients that linked it without XIQueryVersion).
    PassiveGrabOwner {
        owner: ClientId,
        grab_window: ResourceId,
        freeze: bool,
        /// X11 `owner_events` — when true, try natural delivery to
        /// the grab owner first (Xorg DeliverGrabbedEvent).
        owner_events: bool,
        /// The press that just activated a passive grab. Xorg
        /// `ActivatePassiveGrab` reports it on the grab window with no
        /// `owner_events` walk; only later events take the walk.
        activating: bool,
        via_xi2: bool,
        device_id: u16,
    },
    /// Normal delivery to a window's subscribers (focus window, or an
    /// explicit-grab window).
    Window(ResourceId),
}

/// Apply X11 keyboard routing rules. May activate a passive grab or
/// auto-release one on the matching key release.
fn key_route(state: &mut ServerState, event: &HostKeyEvent) -> KeyRoute {
    let (device_id, master_id) = key_origin_device(state, event.origin);
    // Active grab in effect.
    if let Some((g, is_master_grab)) = active_keyboard_grab_for_origin(state, device_id, master_id)
    {
        let passive = matches!(g.source, ActiveKeyboardGrabSource::PassiveKey { .. });
        // Auto-release a passive-key grab on the matching key-release
        // (the release still goes to the grab owner below).
        if !event.pressed
            && let ActiveKeyboardGrabSource::PassiveKey { keycode: kc } = g.source
            && kc == event.keycode
        {
            if is_master_grab {
                state.active_keyboard_grab = None;
            } else {
                state.xi2_keyboard_grabs.remove(&device_id);
                state.reattach_xi2_slave(device_id);
            }
            if let Some(freeze) = state.xi1_frozen.get_mut(&device_id) {
                freeze.stored = None;
            }
            // Release the XI1-side holds the activation placed.
            crate::core_loop::pointer_fanout::xi1_core_grab_bridge_release(
                state, device_id, g.owner,
            );
            // Xorg DeactivateKeyboardGrab: DoFocusEvents(grab_window
            // → focus, NotifyUngrab).
            crate::core_loop::process_request::emit_core_focus_transition(
                state,
                g.grab_window.0,
                state.core_focus.raw,
                2,
            );
        }
        if passive {
            return KeyRoute::PassiveGrabOwner {
                owner: g.owner,
                grab_window: g.grab_window,
                freeze: false,
                owner_events: g.owner_events,
                activating: false,
                via_xi2: g.via_xi2,
                device_id: if is_master_grab {
                    XI2_MASTER_KEYBOARD_DEVICE_ID
                } else {
                    device_id
                },
            };
        }
        // Explicit grab (GrabKeyboard): key events go to the grabbing
        // client UNCONDITIONALLY, reported against the grab window —
        // Xorg DeliverGrabbedEvent; XGrabKeyboard implies KeyPress/
        // KeyRelease selection regardless of the owner's event masks
        // (xterm secure-keyboard, XTS AllowDeviceEvents iskfrozen
        // probes). Window delivery here silently dropped keys when
        // the grabber had no KeyPressMask on the grab window.
        return KeyRoute::PassiveGrabOwner {
            owner: g.owner,
            grab_window: g.grab_window,
            freeze: false,
            owner_events: g.owner_events,
            activating: false,
            via_xi2: g.via_xi2,
            device_id: if is_master_grab {
                XI2_MASTER_KEYBOARD_DEVICE_ID
            } else {
                device_id
            },
        };
    }

    let focus = current_focus(state);

    // Press: try to match a passive key grab, activating it. With
    // focus None the grab walk still runs from the root — WM hotkey
    // grabs on the root fire regardless of focus.
    let grab_walk_start = if focus == ResourceId(0) {
        ROOT_WINDOW
    } else {
        focus
    };
    if event.pressed
        && let Some(grab) = state
            .find_key_grab(
                grab_walk_start,
                event.keycode,
                event.state,
                device_id,
                master_id,
            )
            .cloned()
    {
        let crate::server::KeyGrab {
            owner,
            grab_window,
            pointer_mode,
            keyboard_mode,
            owner_events,
            via_xi2,
            xi2_mask,
            device_id: grabbed_device_id,
            ..
        } = grab;
        let active = ActiveKeyboardGrab {
            owner,
            grab_window,
            source: ActiveKeyboardGrabSource::PassiveKey {
                keycode: event.keycode,
            },
            owner_events,
            via_xi2,
            xi2_mask,
        };
        let device_grab =
            grabbed_device_id != 0 && grabbed_device_id != XI2_MASTER_KEYBOARD_DEVICE_ID;
        if device_grab {
            state.xi2_keyboard_grabs.insert(grabbed_device_id, active);
            let _ = state.detach_xi2_slave(grabbed_device_id);
        } else {
            state.active_keyboard_grab = Some(active);
        }
        // Xorg ActivateKeyboardGrab: DoFocusEvents(focus →
        // grab_window, NotifyGrab).
        crate::core_loop::process_request::emit_core_focus_transition(
            state,
            state.core_focus.raw,
            grab_window.0,
            1,
        );
        // Core↔XI bridge (Xorg ActivateKeyboardGrab →
        // CheckGrabForSyncs): a sync keyboard_mode freezes the
        // keyboard device's XI1 stream; a sync pointer_mode holds the
        // pointer device on this grab's behalf (XTS
        // XAllowDeviceEvents-10 freezes the pointer "twice" exactly
        // this way).
        crate::core_loop::pointer_fanout::xi1_check_grab_for_syncs(
            state,
            if device_grab {
                grabbed_device_id
            } else {
                crate::xinput::DEVICEID_MASTER_KEYBOARD
            },
            owner,
            keyboard_mode == 0,
            pointer_mode == 0,
        );
        return KeyRoute::PassiveGrabOwner {
            owner,
            grab_window,
            // keyboard_mode 0 == Synchronous → freeze for replay.
            freeze: keyboard_mode == 0,
            owner_events,
            activating: true,
            via_xi2,
            device_id: if device_grab {
                grabbed_device_id
            } else {
                XI2_MASTER_KEYBOARD_DEVICE_ID
            },
        };
    }

    // Focus None: keys are discarded (only grabs see them) — Xorg
    // DeliverFocusedEvent with focus->win == NoneWin.
    if focus == ResourceId(0) {
        return KeyRoute::Drop;
    }
    KeyRoute::Window(focus)
}

/// Resolve the current keyboard focus to a delivery window.
///
/// Reads the global `state.core_focus` (the Xorg `FocusClassRec`
/// model): None → `ResourceId(0)` (keys are discarded, grabs only);
/// PointerRoot → the deepest window under the pointer; a window xid →
/// that window.
pub(crate) fn current_focus(state: &ServerState) -> ResourceId {
    match state.core_focus.raw {
        0 => ResourceId(0),
        1 => deepest_window_at_pointer(state),
        w => ResourceId(w),
    }
}

/// XI1 DeviceKeyPress/Release delivery for the slave keyboard —
/// independent of the core key route. The natural target and the
/// selection-walk gating come from the device's own focus
/// (`xi1_focus::key_delivery_route`, the XI1 port of Xorg
/// `DeliverFocusedEvent`); grab/freeze handling inside
/// `xi1_route_device_event` is unaffected by the focus.
fn deliver_xi1_focused_key(
    state: &mut ServerState,
    event: &HostKeyEvent,
    synthetic_repeat: bool,
) -> Vec<ClientId> {
    let Some(device_id) =
        resolve_key_xi_source(state, event.origin).and_then(|source| source.slave_deviceid)
    else {
        // Nested and unpublished origins have no XI1 slave form; in
        // particular they must not be relabeled as virtual XTEST keyboard 5.
        return Vec::new();
    };
    let xi1_offset = if event.pressed {
        crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET
    } else {
        crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET
    };
    let evcode = crate::server::XI_FIRST_EVENT + xi1_offset;
    let (natural, focus_route) = crate::core_loop::xi1_focus::key_delivery_route(state, device_id);
    crate::core_loop::pointer_fanout::xi1_route_device_event(
        state,
        crate::server::Xi1QueuedEvent {
            deviceid: device_id,
            evcode,
            detail: event.keycode,
            synthetic_repeat,
            time: event.time,
            root_x: event.root_x,
            root_y: event.root_y,
            state_mask: event.state,
            natural_target: natural,
            focus_route,
            axes: None,
            replay_floor: None,
        },
        true,
        None,
        &mut crate::core_loop::fanout::ReceiveMemo::new(),
    )
}

/// The slave form of a key event, routed by the slave's own focus. Xorg runs
/// the slave event through `DeliverFocusedEvent(slave, ...)` before the master
/// copy (Xi/exevents.c:1947, dix/events.c:4258-4292), so its target follows
/// `slave->focus` (PointerRoot until XISetFocus or SetDeviceFocus moves it,
/// FollowKeyboard tracking the core focus), not the core focus.
fn deliver_slave_key_to_device_focus(
    state: &mut ServerState,
    event: &HostKeyEvent,
    forms: &KeyXi2Forms,
    synthetic_repeat: bool,
    mods: x11::Xi2Mods,
) -> Vec<ClientId> {
    use crate::core_loop::xi1_focus::{Xi1FocusTarget, device_focus, resolve_focus};
    let Some(slave) = forms[0] else {
        return Vec::new();
    };
    let focus = match resolve_focus(state, device_focus(state, slave.0).focus) {
        Xi1FocusTarget::None => return Vec::new(),
        Xi1FocusTarget::PointerRoot => ROOT_WINDOW,
        Xi1FocusTarget::Window(focus) => focus,
    };
    let slave_forms = [Some(slave), None];
    let (target, copies) = focused_walk_target(
        state,
        focus,
        event,
        &slave_forms,
        false,
        false,
        synthetic_repeat,
    );
    write_key_copies(
        state,
        event,
        &slave_forms,
        target,
        &copies,
        synthetic_repeat,
        mods,
    )
}

/// Pointer-walk leg of Xorg `DeliverFocusedEvent`: if the pointer window P is
/// the focus or a descendant of it, the walk starts at P and goes up to the
/// focus. It stops at the first window whose copies stop (`KeyCopies::stops`); otherwise the
/// focus is the target. Returns the target with its copies, so the focus is
/// checked once. Under PointerRoot the caller passes the root as `focus`, so the
/// walk is bounded at the root, not at P.
fn focused_walk_target(
    state: &ServerState,
    focus: ResourceId,
    event: &HostKeyEvent,
    forms: &KeyXi2Forms,
    include_master_form: bool,
    include_core_form: bool,
    synthetic_repeat: bool,
) -> (ResourceId, KeyCopies) {
    let p = deepest_window_at_pointer(state);
    let mut chain = vec![p];
    let mut cur = p;
    for _ in 0..256 {
        let Some(w) = state.resources.window(cur) else {
            break;
        };
        if w.parent == cur {
            break;
        }
        chain.push(w.parent);
        cur = w.parent;
    }
    let copies_at = |window: ResourceId| {
        key_copies_at(
            state,
            event,
            forms,
            window,
            include_master_form,
            include_core_form,
            synthetic_repeat,
        )
    };
    let Some(depth) = chain.iter().position(|w| *w == focus) else {
        return (focus, copies_at(focus));
    };
    let policies_installed = state.policies_installed();
    for window in &chain[..depth] {
        if !policies_installed
            && !state.clients.keys().any(|id| {
                client_key_plan(
                    state,
                    event,
                    forms,
                    *window,
                    ClientId(*id),
                    include_master_form,
                    include_core_form,
                    synthetic_repeat,
                    &|_| true,
                )
                .stops
            })
        {
            continue;
        }
        let copies = copies_at(*window);
        if copies.stops {
            return (*window, copies);
        }
    }
    (focus, copies_at(focus))
}

/// Natural-delivery probe for an `owner_events` keyboard grab, Xorg
/// `DeliverDeviceEvents` with the grab as client filter. It walks from the
/// pointer window (if inside the focus subtree) or the focus up. At each window:
/// the owner qualifies when it selects the key there and its copy in the grab's
/// protocol is allowed or suppressed, and the walk delivers there. Otherwise a
/// foreign selector whose copy stops the walk rejects it, and the grab window
/// gets the key (`None`). Otherwise the walk continues to today's stop.
/// Foreign clients are checked only when the owner does not qualify.
fn key_grabbed_natural_target(
    state: &ServerState,
    event: &HostKeyEvent,
    forms: &KeyXi2Forms,
    owner: ClientId,
    via_xi2: bool,
    synthetic_repeat: bool,
) -> Option<ResourceId> {
    let policies_installed = state.policies_installed();
    let focus = current_focus(state);
    if focus == ResourceId(0) {
        return None;
    }
    // Start at P when it sits inside the focus subtree, else at focus.
    let p = deepest_window_at_pointer(state);
    let mut chain = vec![p];
    let mut cur = p;
    for _ in 0..256 {
        let Some(w) = state.resources.window(cur) else {
            break;
        };
        if w.parent == cur {
            break;
        }
        chain.push(w.parent);
        cur = w.parent;
    }
    let start = if chain.contains(&focus) { p } else { focus };
    // DeliverDeviceEvents stops at the focus; PointerRoot walks to the root.
    let stop = if state.core_focus.raw == 1 {
        ROOT_WINDOW
    } else {
        focus
    };
    let mut cur = start;
    for _ in 0..256 {
        let selects = |client| {
            client_key_plan(
                state,
                event,
                forms,
                cur,
                client,
                true,
                true,
                synthetic_repeat,
                &|_| true,
            )
            .stops
        };
        let owner_selects = selects(owner);
        if !policies_installed {
            if owner_selects {
                return Some(cur);
            }
            if state
                .clients
                .keys()
                .any(|id| ClientId(*id) != owner && selects(ClientId(*id)))
            {
                return None;
            }
        } else {
            if owner_selects
                && grab_owner_qualifies(state, event, owner, cur, via_xi2, synthetic_repeat)
            {
                return Some(cur);
            }
            if foreign_selection_rejects(state, event, forms, owner, cur, synthetic_repeat) {
                return None;
            }
        }
        if cur == stop {
            return None;
        }
        let w = state.resources.window(cur)?;
        if w.parent == cur {
            return None;
        }
        cur = w.parent;
    }
    None
}

/// Deepest mapped window containing the cached pointer position —
/// the PointerRoot key-delivery target. Descends `direct_child_at`
/// from the root using `state.pointer_root`.
pub(crate) fn deepest_window_at_pointer(state: &ServerState) -> ResourceId {
    let (root_x, root_y) = state.pointer_root;
    let mut window = ROOT_WINDOW;
    loop {
        let (ox, oy) = state.resources.window_absolute_position(window);
        let wx = i16::try_from(i32::from(root_x).saturating_sub(ox)).unwrap_or(i16::MAX);
        let wy = i16::try_from(i32::from(root_y).saturating_sub(oy)).unwrap_or(i16::MAX);
        match state.direct_child_at(window, wx, wy) {
            Some(child) if child != window => window = child,
            _ => return window,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{
        ActiveKeyboardGrab, ActiveKeyboardGrabSource, KeyGrab, ScreenSaverActive, ServerState,
    };
    use yserver_protocol::x11::ClientId;

    use crate::server::ClientState;
    use std::{
        collections::{HashMap, HashSet, VecDeque},
        io::Read,
        os::unix::net::UnixStream,
        sync::{Arc, Mutex, atomic::AtomicU16},
    };
    use yserver_protocol::x11::ClientByteOrder;

    // Duplicated from process_request.rs::tests. If you change one,
    // change both. A shared test_fixtures module is the right home
    // long-term; tracked as a follow-up.
    fn install_client(state: &mut ServerState, id: u32) -> UnixStream {
        use crate::resources::ROOT_WINDOW;
        let (a, b) = UnixStream::pair().unwrap();
        state.clients.insert(
            id,
            ClientState {
                admission: crate::access::Admission::Internal,
                writer: Arc::new(Mutex::new(crate::transport::Transport::Unix(a))),
                byte_order: ClientByteOrder::LittleEndian,
                last_sequence: Arc::new(AtomicU16::new(0)),
                resource_id_base: 0,
                resource_id_mask: u32::MAX,
                event_masks: HashMap::new(),
                save_set: HashSet::new(),
                big_requests_enabled: false,
                xi2_masks: HashMap::new(),
                xi1_event_classes: HashSet::new(),
                xi1_window_event_classes: HashMap::new(),
                outbound: VecDeque::new(),
                outbound_fds: Default::default(),
                watching_writable: false,
                write_failed: false,
                gone: false,
                focused_window: ROOT_WINDOW,
                reader_control: None,
                is_local: true,
                fd_passing: true,
                internal: false,
                peer: crate::peer::PeerIdentity::unknown_unix(),
            },
        );
        b
    }

    fn read_all_available(peer: &mut UnixStream) -> Vec<u8> {
        peer.set_nonblocking(true).expect("set_nonblocking");
        let mut out = Vec::new();
        let mut buf = [0u8; 512];
        loop {
            match peer.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) => panic!("read failed: {err}"),
            }
        }
        peer.set_nonblocking(false).expect("unset_nonblocking");
        out
    }

    fn key_event(pressed: bool, keycode: u8) -> HostKeyEvent {
        HostKeyEvent {
            origin: crate::core_loop::InputOrigin::NestedHost,
            pressed,
            keycode,
            time: 1,
            root_x: 10,
            root_y: 20,
            event_x: 10,
            event_y: 20,
            state: 0,
        }
    }

    mod key_source_routing {
        use super::*;
        use crate::{
            core_loop::{DeviceInfo, InputOrigin, message::LibinputConfigSnapshot},
            xinput::{InputCapabilities, InputSourceId, XiFacetKind},
        };

        const KEY_PRESS: u32 = 1 << 2;
        const KEY_RELEASE: u32 = 1 << 3;
        const RAW_KEY_PRESS: u32 = 1 << 13;
        const RAW_KEY_RELEASE: u32 = 1 << 14;
        const ROUTED_MASK: u32 = KEY_PRESS | KEY_RELEASE | RAW_KEY_PRESS | RAW_KEY_RELEASE;

        /// A floating keyboard has its own XKB state (Xorg `ProcessDeviceEvent`
        /// reads the floating device's own xkbi), which the core does not hold:
        /// the master's components must not be reported even when their
        /// effective mask matches. The cooked byte is reported as base.
        #[test]
        fn floating_keyboard_xi2_key_reports_only_the_cooked_modifiers() {
            let source = InputSourceId(0xA21);
            let mut state = ServerState::new();
            let device = state.xi_register_source(&keyboard_info(source))[0];
            state
                .xi_devices
                .device_mut(device)
                .expect("registered keyboard")
                .attached_master = None;
            let origin = InputOrigin::Physical(source);
            assert!(keyboard_origin_is_floating(&state, origin));
            let mut peer = root_selector(&mut state, 1, device);
            state.core_focus.raw = ROOT_WINDOW.0;
            let mut backend = crate::backend::recording::RecordingBackend::default();
            // Master: Mod2 held, Control locked; same effective 0x14.
            backend.xkb_mods = (0x14, 0x10, 0, 0x04);
            crate::core_loop::xkb_layout::resync_xkb_announced(&mut state, &mut backend);
            let mut event = key_event_from(origin, true);
            event.state = 0x14;
            let _ = key_event_fanout_to_state(&mut state, &mut backend, event);
            let bytes = capture_read_all(&mut peer);
            assert!(bytes.len() >= 76 && bytes[0] == 35, "XI2 KeyPress");
            let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            assert_eq!([word(60), word(64), word(68), word(72)], [0x14, 0, 0, 0x14]);
        }

        pub(super) fn keyboard_info(source_id: InputSourceId) -> DeviceInfo {
            DeviceInfo {
                source_id,
                enabled: true,
                resume_key: None,
                capabilities: InputCapabilities {
                    keyboard: true,
                    pointer: false,
                    touch: false,
                },
                name: format!("keyboard {}", source_id.0),
                device_node: format!("/dev/input/event{}", source_id.0),
                sysname: format!("event{}", source_id.0),
                vendor_id: 0,
                product_id: 0,
                is_touchpad: false,
                config: LibinputConfigSnapshot::default(),
            }
        }

        fn capture_client(state: &mut ServerState, id: u32) -> crate::transport::CapturedPeer {
            let (writer, peer) = crate::transport::Transport::capture_pair();
            state.clients.insert(
                id,
                ClientState {
                    admission: crate::access::Admission::Internal,
                    writer: Arc::new(Mutex::new(writer)),
                    byte_order: ClientByteOrder::LittleEndian,
                    last_sequence: Arc::new(AtomicU16::new(0)),
                    resource_id_base: 0,
                    resource_id_mask: u32::MAX,
                    event_masks: HashMap::new(),
                    save_set: HashSet::new(),
                    big_requests_enabled: false,
                    xi2_masks: HashMap::new(),
                    xi1_event_classes: HashSet::new(),
                    xi1_window_event_classes: HashMap::new(),
                    outbound: VecDeque::new(),
                    outbound_fds: Default::default(),
                    watching_writable: false,
                    write_failed: false,
                    gone: false,
                    focused_window: ROOT_WINDOW,
                    reader_control: None,
                    is_local: true,
                    fd_passing: true,
                    internal: false,
                    peer: crate::peer::PeerIdentity::unknown_unix(),
                },
            );
            peer
        }

        fn root_selector(
            state: &mut ServerState,
            id: u32,
            device: u16,
        ) -> crate::transport::CapturedPeer {
            let peer = capture_client(state, id);
            let (index, _) = state.ensure_xi_input_client(ROOT_WINDOW, ClientId(id));
            state.xi_input_clients.get_mut(&ROOT_WINDOW).unwrap()[index]
                .xi2_masks
                .insert(device, u64::from(ROUTED_MASK));
            state.refresh_xi_client_selection_projection(ClientId(id));
            state.xi2_client_versions.insert(ClientId(id), (2, 2));
            peer
        }

        fn capture_read_all(peer: &mut crate::transport::CapturedPeer) -> Vec<u8> {
            use std::io::Read;
            let mut out = Vec::new();
            let mut buf = [0u8; 512];
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
            }
            out
        }

        fn xge_events(peer: &mut crate::transport::CapturedPeer) -> Vec<(u16, u16, u16, u32)> {
            let bytes = capture_read_all(peer);
            let read_u16 = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
            let read_u32 = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            let mut events = Vec::new();
            let mut at = 0;
            while at + 32 <= bytes.len() {
                if bytes[at] & 0x7f != 35 {
                    at += 32;
                    continue;
                }
                let evtype = read_u16(at + 8);
                let source_offset = if (13..=17).contains(&evtype) { 20 } else { 52 };
                events.push((
                    evtype,
                    read_u16(at + 10),
                    read_u16(at + source_offset),
                    read_u32(at + 16),
                ));
                at += 32 + 4 * read_u32(at + 4) as usize;
            }
            events
        }

        fn raw_event(origin: InputOrigin, pressed: bool) -> RawKeyEvent {
            RawKeyEvent {
                origin,
                keycode: 38,
                pressed,
                time: if pressed { 17 } else { 18 },
            }
        }

        fn key_event_from(origin: InputOrigin, pressed: bool) -> HostKeyEvent {
            HostKeyEvent {
                origin,
                pressed,
                keycode: 38,
                time: if pressed { 17 } else { 18 },
                root_x: 10,
                root_y: 20,
                event_x: 10,
                event_y: 20,
                state: 0,
            }
        }

        #[test]
        fn physical_keyboard_facets_keep_raw_and_device_source_ids() {
            let mut state = ServerState::new();
            let source_a = InputSourceId(0xA11);
            let source_b = InputSourceId(0xA12);
            let a_id = state.xi_register_source(&keyboard_info(source_a))[0];
            let b_id = state.xi_register_source(&keyboard_info(source_b))[0];
            assert_eq!((a_id, b_id), (6, 7));

            let mut a_peer = root_selector(&mut state, 1, a_id);
            let mut b_peer = root_selector(&mut state, 2, b_id);
            let mut master_peer = root_selector(&mut state, 3, 3);
            let mut all_peer = root_selector(&mut state, 4, 0);
            state.core_focus.raw = ROOT_WINDOW.0;

            let origin = InputOrigin::Physical(source_a);
            let _ = raw_key_event_to_state(&mut state, raw_event(origin, true), false, false);
            let mut backend = crate::backend::recording::RecordingBackend::default();
            let _ =
                key_event_fanout_to_state(&mut state, &mut backend, key_event_from(origin, true));

            assert_eq!(
                xge_events(&mut a_peer),
                vec![(13, a_id, a_id, 38), (2, a_id, a_id, 38)],
                "the source facet receives its slave raw and device forms"
            );
            assert!(
                xge_events(&mut b_peer).is_empty(),
                "another keyboard is untouched"
            );
            assert_eq!(
                xge_events(&mut master_peer),
                vec![(13, 3, a_id, 38), (2, 3, a_id, 38)],
                "master copies name the generating keyboard facet"
            );
            assert_eq!(
                xge_events(&mut all_peer),
                vec![
                    (13, a_id, a_id, 38),
                    (13, 3, a_id, 38),
                    (2, a_id, a_id, 38),
                    (2, 3, a_id, 38),
                ],
                "XIAllDevices sees slave form before the master copy"
            );

            let _ = raw_key_event_to_state(&mut state, raw_event(origin, false), true, false);
            let _ =
                key_event_fanout_to_state(&mut state, &mut backend, key_event_from(origin, false));
            assert_eq!(
                xge_events(&mut a_peer),
                vec![(14, a_id, a_id, 38), (3, a_id, a_id, 38)]
            );
            assert_eq!(
                xge_events(&mut b_peer),
                Vec::<(u16, u16, u16, u32)>::new(),
                "unrelated keyboard remains untouched"
            );
            assert_eq!(
                xge_events(&mut master_peer),
                vec![(14, 3, a_id, 38), (3, 3, a_id, 38)]
            );
            assert_eq!(
                xge_events(&mut all_peer),
                vec![
                    (14, a_id, a_id, 38),
                    (14, 3, a_id, 38),
                    (3, a_id, a_id, 38),
                    (3, 3, a_id, 38),
                ]
            );
            assert!(state.keys_down.iter().all(|byte| *byte == 0));
            assert!(state.sync_pending.is_empty());
            assert_eq!(
                state.xi_devices.facet(source_a, XiFacetKind::Keyboard),
                Some(a_id)
            );
            assert_eq!(
                state.xi_devices.facet(source_b, XiFacetKind::Keyboard),
                Some(b_id)
            );
        }

        #[test]
        fn virtual_nested_unpublished_and_removed_keyboard_sources_route_separately() {
            let mut state = ServerState::new();
            // Exhaust physical XI IDs while retaining one known source with
            // no published keyboard facet for master-only delivery.
            for n in 1..=122 {
                let _ = state.xi_register_source(&keyboard_info(InputSourceId(n)));
            }
            let unpublished = InputSourceId(123);
            assert!(
                state
                    .xi_register_source(&keyboard_info(unpublished))
                    .is_empty()
            );
            let removed_source = InputSourceId(124);
            assert!(
                state
                    .xi_register_source(&keyboard_info(removed_source))
                    .is_empty()
            );
            assert!(state.xi_unregister_source(removed_source).is_empty());

            let mut all_peer = root_selector(&mut state, 1, 0);
            state.core_focus.raw = ROOT_WINDOW.0;
            let mut backend = crate::backend::recording::RecordingBackend::default();

            let xtest = InputOrigin::XTest(5);
            let _ = raw_key_event_to_state(&mut state, raw_event(xtest, true), false, false);
            let _ =
                key_event_fanout_to_state(&mut state, &mut backend, key_event_from(xtest, true));
            assert_eq!(
                xge_events(&mut all_peer),
                vec![(13, 5, 5, 38), (13, 3, 5, 38), (2, 5, 5, 38), (2, 3, 5, 38),],
                "XTEST keeps its explicit virtual keyboard identity"
            );
            let _ = raw_key_event_to_state(&mut state, raw_event(xtest, false), true, false);
            let _ =
                key_event_fanout_to_state(&mut state, &mut backend, key_event_from(xtest, false));
            assert_eq!(
                xge_events(&mut all_peer),
                vec![(14, 5, 5, 38), (14, 3, 5, 38), (3, 5, 5, 38), (3, 3, 5, 38)]
            );

            let nested = InputOrigin::NestedHost;
            let _ = raw_key_event_to_state(&mut state, raw_event(nested, true), false, false);
            let _ =
                key_event_fanout_to_state(&mut state, &mut backend, key_event_from(nested, true));
            assert_eq!(
                xge_events(&mut all_peer),
                vec![(13, 3, 3, 38), (2, 3, 3, 38)],
                "nested input is master-only and is not attributed to XTEST"
            );
            let _ = raw_key_event_to_state(&mut state, raw_event(nested, false), true, false);
            let _ =
                key_event_fanout_to_state(&mut state, &mut backend, key_event_from(nested, false));
            assert_eq!(
                xge_events(&mut all_peer),
                vec![(14, 3, 3, 38), (3, 3, 3, 38)]
            );

            let unpublished_origin = InputOrigin::Physical(unpublished);
            let _ = raw_key_event_to_state(
                &mut state,
                raw_event(unpublished_origin, true),
                false,
                false,
            );
            let _ = key_event_fanout_to_state(
                &mut state,
                &mut backend,
                key_event_from(unpublished_origin, true),
            );
            assert_eq!(
                xge_events(&mut all_peer),
                vec![(13, 3, 3, 38), (2, 3, 3, 38)],
                "unpublished known sources retain only master forms"
            );
            let _ = raw_key_event_to_state(
                &mut state,
                raw_event(unpublished_origin, false),
                true,
                false,
            );
            let _ = key_event_fanout_to_state(
                &mut state,
                &mut backend,
                key_event_from(unpublished_origin, false),
            );
            assert_eq!(
                xge_events(&mut all_peer),
                vec![(14, 3, 3, 38), (3, 3, 3, 38)]
            );
            assert!(state.xi_unregister_source(unpublished).is_empty());

            let removed = InputOrigin::Physical(removed_source);
            let _ = raw_key_event_to_state(&mut state, raw_event(removed, true), false, false);
            let _ =
                key_event_fanout_to_state(&mut state, &mut backend, key_event_from(removed, true));
            assert!(
                xge_events(&mut all_peer).is_empty(),
                "removed source events are dropped rather than relabeled"
            );
            assert!(state.keys_down.iter().all(|byte| *byte == 0));
            assert!(state.sync_pending.is_empty());
            assert!(state.xi_devices.source(unpublished).is_none());
            assert!(
                state
                    .xi_devices
                    .facet(unpublished, XiFacetKind::Keyboard)
                    .is_none()
            );
            assert!(state.xi_devices.source(removed_source).is_none());
            assert_eq!(state.xi_devices.devices().len(), 126);
        }

        #[test]
        fn xi_slave_switch_keyboards_alternate_before_master_key_and_keep_same_source_quiet() {
            const DEVICE_CHANGED: u64 = 1 << 1;
            let mut state = ServerState::new();
            let razer = InputSourceId(0xA61);
            let hyperx = InputSourceId(0xA62);
            let razer_id = state.xi_register_source(&keyboard_info(razer))[0];
            let hyperx_id = state.xi_register_source(&keyboard_info(hyperx))[0];
            state.xi_devices.device_mut(razer_id).unwrap().name = "Razer keyboard".to_owned();
            state.xi_devices.device_mut(hyperx_id).unwrap().name = "HyperX keyboard".to_owned();
            assert_eq!((razer_id, hyperx_id), (6, 7));

            let mut peer = root_selector(&mut state, 61, 3);
            let index = state
                .xi_input_client_index(ROOT_WINDOW, ClientId(61))
                .unwrap();
            state.xi_input_clients.get_mut(&ROOT_WINDOW).unwrap()[index]
                .xi2_masks
                .insert(3, u64::from(ROUTED_MASK) | DEVICE_CHANGED);
            state.refresh_xi_client_selection_projection(ClientId(61));
            let mut backend = crate::backend::recording::RecordingBackend::new();

            let parse = |bytes: &[u8]| {
                let mut events = Vec::new();
                let mut offset = 0;
                while offset + 32 <= bytes.len() {
                    let event_type = u16::from_le_bytes([bytes[offset + 8], bytes[offset + 9]]);
                    let device_id = u16::from_le_bytes([bytes[offset + 10], bytes[offset + 11]]);
                    let source_offset = if event_type == 1 { 18 } else { 52 };
                    let source_id = u16::from_le_bytes([
                        bytes[offset + source_offset],
                        bytes[offset + source_offset + 1],
                    ]);
                    if event_type == 1 {
                        let num_classes =
                            u16::from_le_bytes([bytes[offset + 16], bytes[offset + 17]]);
                        assert_eq!(num_classes, 1, "keyboard switch carries KeyClass");
                        assert_eq!(
                            u16::from_le_bytes([bytes[offset + 32], bytes[offset + 33]]),
                            0,
                            "class is KeyClass"
                        );
                        assert_eq!(
                            u16::from_le_bytes([bytes[offset + 36], bytes[offset + 37]]),
                            source_id,
                            "KeyClass belongs to the new keyboard source"
                        );
                        assert_eq!(bytes[offset + 20], 1, "XI2.h XISlaveSwitch");
                    }
                    events.push((event_type, device_id, source_id));
                    let units =
                        u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
                    offset += 32 + units as usize * 4;
                }
                assert_eq!(offset, bytes.len(), "complete XI2 event stream");
                events
            };

            let input = |source, keycode, pressed| {
                let mut event = key_event_from(InputOrigin::Physical(source), pressed);
                event.keycode = keycode;
                event
            };
            let send = |state: &mut ServerState,
                        backend: &mut crate::backend::recording::RecordingBackend,
                        peer: &mut crate::transport::CapturedPeer,
                        source,
                        keycode,
                        pressed| {
                let _dropped =
                    key_event_fanout_to_state(state, backend, input(source, keycode, pressed));
                parse(&capture_read_all(peer))
            };

            assert_eq!(
                send(&mut state, &mut backend, &mut peer, razer, 38, true),
                vec![(1, 3, razer_id), (2, 3, razer_id)]
            );
            assert_eq!(
                send(&mut state, &mut backend, &mut peer, razer, 39, true),
                vec![(2, 3, razer_id)],
                "continuing on the same keyboard emits no switch"
            );
            assert_eq!(
                send(&mut state, &mut backend, &mut peer, hyperx, 40, true),
                vec![(1, 3, hyperx_id), (2, 3, hyperx_id)]
            );
            assert_eq!(
                send(&mut state, &mut backend, &mut peer, hyperx, 41, true),
                vec![(2, 3, hyperx_id)],
                "continuing on HyperX emits no switch"
            );

            for (source, keycode) in [(razer, 38), (razer, 39), (hyperx, 40), (hyperx, 41)] {
                let _ = send(&mut state, &mut backend, &mut peer, source, keycode, false);
            }
            assert_eq!(state.xi_last_slave(3), Some(hyperx_id));
            assert!(state.keys_down.iter().all(|byte| *byte == 0));
            assert!(
                state
                    .key_down_by_device
                    .values()
                    .all(std::collections::HashMap::is_empty)
            );
            assert!(state.sync_pending.is_empty());
            assert_eq!(state.xi_devices.devices().len(), 6);
            assert!(state.xi_devices.device(razer_id).unwrap().enabled);
            assert!(state.xi_devices.device(hyperx_id).unwrap().enabled);
            assert_eq!(
                state.xi_devices.source(razer).unwrap().name,
                "keyboard 2657"
            );
            assert_eq!(
                state.xi_devices.source(hyperx).unwrap().name,
                "keyboard 2658"
            );
        }
    }

    /// Install a client whose core+XI2 selection on `window` is
    /// `core_mask` / `xi2_mask`. Returns the peer socket for reading
    /// what the server delivered.
    fn install_kf(
        state: &mut ServerState,
        id: u32,
        window: ResourceId,
        core_mask: u32,
        xi2_mask: u64,
    ) -> UnixStream {
        let (server_side, peer) = UnixStream::pair().unwrap();
        let client = ClientState {
            admission: crate::access::Admission::Internal,
            writer: Arc::new(Mutex::new(crate::transport::Transport::Unix(server_side))),
            byte_order: ClientByteOrder::LittleEndian,
            last_sequence: Arc::new(AtomicU16::new(0)),
            resource_id_base: 0,
            resource_id_mask: 0,
            event_masks: HashMap::from([(window, core_mask)]),
            save_set: HashSet::new(),
            big_requests_enabled: false,
            xi2_masks: HashMap::new(),
            xi1_event_classes: HashSet::new(),
            xi1_window_event_classes: HashMap::new(),
            outbound: VecDeque::new(),
            outbound_fds: Default::default(),
            watching_writable: false,
            write_failed: false,
            gone: false,
            focused_window: ROOT_WINDOW,
            reader_control: None,
            is_local: true,
            fd_passing: true,
            internal: false,
            peer: crate::peer::PeerIdentity::unknown_unix(),
        };
        state.clients.insert(id, client);
        let (index, _) = state.ensure_xi_input_client(window, ClientId(id));
        state.xi_input_clients.get_mut(&window).unwrap()[index]
            .xi2_masks
            .insert(3, xi2_mask);
        state.refresh_xi_client_selection_projection(ClientId(id));
        peer
    }

    fn received_bytes(peer: &mut UnixStream) -> usize {
        peer.set_nonblocking(true).unwrap();
        let mut buf = [0u8; 512];
        peer.read(&mut buf).unwrap_or(0)
    }

    /// A synchronous passive key grab routes the activating press to
    /// the grab *owner* (even though the owner has no per-window key
    /// selection, only the grab), and freezes the event for replay.
    /// This is the dead-`p`-in-wezterm fix: previously the press was
    /// delivered via window selection on the grab window, so a grab
    /// Key family: a focus-window key subscriber over `OUTBOUND_CAP` is
    /// flagged for the core loop to disconnect, and the reading subscriber
    /// still gets the press.
    #[test]
    fn overflowing_key_subscriber_is_flagged_for_disconnect() {
        const WIN: u32 = 0x0020_0001;
        let mut state = ServerState::new();
        let _slow = install_kf(&mut state, 8, ResourceId(WIN), KEY_PRESS_MASK, 0);
        let mut fast = install_kf(&mut state, 9, ResourceId(WIN), KEY_PRESS_MASK, 0);
        let mut backend = crate::backend::recording::RecordingBackend::default();
        state.core_focus.raw = WIN;
        crate::core_loop::client_io::saturate_for_test(state.clients.get_mut(&8).unwrap());
        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 38));
        assert_eq!(
            crate::core_loop::client_io::failed_writers(&state.clients),
            [ClientId(8)]
        );
        fast.set_nonblocking(true).unwrap();
        let mut buf = [0u8; 64];
        assert!(fast.read(&mut buf).unwrap_or(0) >= 32);
        assert_eq!(buf[0] & 0x7f, 2, "KeyPress");
    }

    /// Regression: an unmodified keypress (cooked `state == 0`) must
    /// be delivered with `state == 0` — the fanout must NOT OR in any
    /// server-tracked modifier state. Pre-fix, a stale modifier
    /// tracker (`core_mod_state`, drifted from xkb by a release that
    /// bypassed the cook path on VT-switch) clobbered every plain key
    /// with ControlMask → "stuck Ctrl, can't type in wezterm".
    #[test]
    fn unmodified_key_delivered_with_clean_state() {
        const WIN: u32 = 0x0020_0001;
        let mut state = ServerState::new();
        let mut peer = install_kf(&mut state, 9, ResourceId(WIN), KEY_PRESS_MASK, 0);
        let mut backend = crate::backend::recording::RecordingBackend::default();
        state.core_focus.raw = WIN;
        // A modifier-map row mapping keycode 37 → Control, plus 37
        // held: a re-introduced "reconstruct modifier state from
        // keys_down × modmap and stamp it" path would compute
        // ControlMask and clobber the unmodified 'a' below. The
        // contract is that the fanout trusts the cooked `event.state`
        // (here 0) and stamps nothing.
        state.modifier_mapping_override = Some((1, vec![0, 0, 37, 0, 0, 0, 0, 0]));
        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 37));
        let _ = received_bytes(&mut peer);

        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 38));

        peer.set_nonblocking(true).unwrap();
        let mut buf = [0u8; 64];
        let n = peer.read(&mut buf).unwrap_or(0);
        assert!(n >= 32, "expected a KeyPress event, got {n} bytes");
        assert_eq!(buf[0] & 0x7f, 2, "must be a KeyPress");
        let delivered_state = u16::from_le_bytes([buf[28], buf[29]]);
        assert_eq!(
            delivered_state, 0,
            "unmodified keypress must carry state 0, not the stale tracker's ControlMask",
        );
    }

    /// owner that registered via XIPassiveGrabDevice received nothing.
    #[test]
    fn sync_passive_key_grab_delivers_to_owner_and_freezes() {
        let mut state = ServerState::new();
        // Grab owner selects NOTHING (mask 0) — only the grab matters.
        let mut owner = install_kf(&mut state, 7, ROOT_WINDOW, 0, 0);
        let mut backend = crate::backend::recording::RecordingBackend::default();
        state.key_grabs.push(KeyGrab {
            device_id: 0,
            owner: ClientId(7),
            grab_window: ROOT_WINDOW,
            keycode: 33,
            modifiers: 0,
            owner_events: false,
            pointer_mode: 1,
            keyboard_mode: 0, // synchronous → freeze
            via_xi2: true,
            xi2_mask: 0,
        });

        let dropped = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));
        assert!(dropped.is_empty());
        assert!(
            matches!(
                state.active_keyboard_grab,
                Some(ActiveKeyboardGrab {
                    owner: ClientId(7),
                    source: ActiveKeyboardGrabSource::PassiveKey { keycode: 33 },
                    ..
                })
            ),
            "passive grab must activate, owned by client 7"
        );
        assert!(
            state
                .xi1_frozen
                .get(&crate::xinput::DEVICEID_MASTER_KEYBOARD)
                .and_then(|f| f.stored.as_ref())
                .is_some(),
            "synchronous grab must freeze the press for replay"
        );
        assert!(
            received_bytes(&mut owner) > 0,
            "grab owner must receive the key press despite no window selection"
        );
    }

    /// `replay_frozen_key_to_focus` re-delivers the held key to the
    /// focused window's subscribers, bypassing the grab — the path
    /// AllowEvents(ReplayKeyboard) drives so the focused app (wezterm)
    /// finally sees the key the WM declined.
    #[test]
    fn replay_frozen_key_reaches_focus_window() {
        const FOCUS_WIN: u32 = 0x0020_0007;
        let mut state = ServerState::new();
        // Focused client selects core KeyPress on its window.
        let mut focus_peer = install_kf(&mut state, 9, ResourceId(FOCUS_WIN), KEY_PRESS_MASK, 0);
        state.clients.get_mut(&9).unwrap().focused_window = ResourceId(FOCUS_WIN);
        state.core_focus.raw = FOCUS_WIN;

        let _ = replay_frozen_key_to_focus(&mut state, key_event(true, 33));
        assert!(
            received_bytes(&mut focus_peer) > 0,
            "replayed key must reach the focused window's subscriber"
        );
    }

    /// Asynchronous passive key grab (keyboard_mode=1) does NOT freeze:
    /// the owner gets the press but there's nothing to replay.
    #[test]
    fn async_passive_key_grab_does_not_freeze() {
        let mut state = ServerState::new();
        let _owner = install_kf(&mut state, 7, ROOT_WINDOW, 0, 0);
        let mut backend = crate::backend::recording::RecordingBackend::default();
        state.key_grabs.push(KeyGrab {
            device_id: 0,
            owner: ClientId(7),
            grab_window: ROOT_WINDOW,
            keycode: 33,
            modifiers: 0,
            owner_events: false,
            pointer_mode: 1,
            keyboard_mode: 1, // asynchronous → no freeze
            via_xi2: true,
            xi2_mask: 0,
        });
        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));
        assert!(state.active_keyboard_grab.is_some());
        assert!(
            state
                .xi1_frozen
                .get(&crate::xinput::DEVICEID_XTEST_KEYBOARD)
                .and_then(|f| f.stored.as_ref())
                .is_none(),
            "async grab must not freeze"
        );
    }

    /// GH #59: a key event that changes the effective modifier state must
    /// emit a full XkbStateNotify (xkbType=2) carrying the real mods to
    /// clients that selected XKB StateNotify. libxkbcommon-x11 clients
    /// (kitty/GLFW) sync their modifier state from these events, not from
    /// key events — so the *clear* on modifier release is what lets a
    /// client that seeded a held modifier from XkbGetState recover.
    /// XI2 key events carry the master keyboard's XKB state from BEFORE
    /// the key (`event_set_state` reads `prev_state` for key events,
    /// dix/inpututils.c:792-796). NumLock locked: pressing Control_L reports
    /// base 0; the next key, with Control held, reports base=Control,
    /// locked=Mod2, effective=both; releasing Control_L still has it down.
    #[test]
    fn xi2_key_events_carry_the_pre_key_xkb_modifier_components() {
        const WIN: u32 = 0x0020_0001;
        const CONTROL: u32 = 0x04;
        const MOD2: u32 = 0x10;
        let mut state = ServerState::new();
        let mut peer = install_kf(&mut state, 9, ResourceId(WIN), 0, (1 << 2) | (1 << 3));
        let mut backend = crate::backend::recording::RecordingBackend::default();
        state.core_focus.raw = WIN;
        backend.xkb_mods = (0x10, 0, 0, 0x10);
        crate::core_loop::xkb_layout::resync_xkb_announced(&mut state, &mut backend);

        // The backend cooks each key (pre-key `state`, post-key XKB state)
        // before the fanout, as KMS does.
        let mut keys = Vec::new();
        for (pressed, keycode, pre_state, post) in [
            (true, 37, 0x10, (0x14, 0x04, 0, 0x10)),
            (true, 38, 0x14, (0x14, 0x04, 0, 0x10)),
            (false, 37, 0x14, (0x10, 0, 0, 0x10)),
        ] {
            backend.xkb_mods = post;
            let mut event = key_event(pressed, keycode);
            event.state = pre_state;
            let _ = key_event_fanout_to_state(&mut state, &mut backend, event);
            let bytes = read_all_available(&mut peer);
            assert!(bytes.len() >= 76 && bytes[0] == 35, "XI2 key {keycode}");
            let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            keys.push([word(60), word(64), word(68), word(72)]);
        }
        assert_eq!(
            keys,
            [
                [0, 0, MOD2, MOD2],
                [CONTROL, 0, MOD2, CONTROL | MOD2],
                [CONTROL, 0, MOD2, CONTROL | MOD2],
            ],
            "mods (base, latched, locked, effective) per key"
        );
    }

    /// A replayed key (thaw playback) is encoded after `xkb_announced` may
    /// have moved on, so even a snapshot that adds up to the cooked byte is
    /// not trusted: the byte is reported as base, as before.
    #[test]
    fn replayed_xi2_key_reports_only_the_cooked_modifiers() {
        const WIN: u32 = 0x0020_0001;
        let mut state = ServerState::new();
        let mut peer = install_kf(&mut state, 9, ResourceId(WIN), 0, 1 << 2);
        let mut backend = crate::backend::recording::RecordingBackend::default();
        state.core_focus.raw = WIN;
        backend.xkb_mods = (0x14, 0x04, 0, 0x10);
        crate::core_loop::xkb_layout::resync_xkb_announced(&mut state, &mut backend);
        let mut event = key_event(true, 38);
        event.state = 0x14;
        let _ = deliver_routed_key(&mut state, event);
        let bytes = read_all_available(&mut peer);
        assert!(bytes.len() >= 76 && bytes[0] == 35, "XI2 KeyPress");
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!([word(60), word(64), word(68), word(72)], [0x14, 0, 0, 0x14]);
    }

    #[test]
    fn modifier_change_emits_xkb_state_notify_with_real_mods() {
        let mut state = ServerState::new();
        let mut backend = crate::backend::recording::RecordingBackend::new();
        // Client selected XKB StateNotify (bit 0x0004) on the core keyboard.
        let mut peer = install_kf(&mut state, 5, ROOT_WINDOW, 0, 0);
        crate::core_loop::xkb_select::xkb_select_events(&mut state, 5, 0, 0x0004);

        // Super held → effective Mod4 (0x40). Announced on the next key.
        backend.xkb_mods = (0x40, 0x40, 0, 0);
        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 133));
        let bytes = read_all_available(&mut peer);
        assert!(
            bytes.len() >= 32,
            "expected an XkbStateNotify, got {}",
            bytes.len()
        );
        assert_eq!(bytes[1], 2, "xkbType = XkbStateNotify");
        assert_eq!(bytes[9], 0x40, "mods @9 = effective Mod4");
        assert_eq!(state.xkb_announced.1.0, 0x40);

        // Modifier released → effective mods 0. The CLEAR must be announced
        // (this is what unsticks a seeded modifier in kitty).
        backend.xkb_mods = (0, 0, 0, 0);
        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(false, 133));
        let bytes2 = read_all_available(&mut peer);
        assert!(
            bytes2.len() >= 32,
            "expected XkbStateNotify(mods=0), got {}",
            bytes2.len()
        );
        assert_eq!(bytes2[1], 2, "xkbType = XkbStateNotify");
        assert_eq!(bytes2[9], 0x00, "mods @9 cleared to 0 on modifier release");
        assert_eq!(state.xkb_announced.1.0, 0);
    }

    #[test]
    fn dropped_when_focus_is_root_and_no_grabs() {
        // No clients = no focus = nothing to fan out. Just verify the
        // helper returns an empty drop list cleanly.
        let mut state = ServerState::new();
        let mut backend = crate::backend::recording::RecordingBackend::default();
        let dropped = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 38));
        assert!(dropped.is_empty());
    }

    #[test]
    fn passive_key_grab_activates_on_press_and_clears_on_release() {
        let mut state = ServerState::new();
        // No focus is set on any client — find_key_grab walks up from
        // focus. Setting the grab on ROOT exercises the matching path.
        let grab_owner = ClientId(7);
        let mut backend = crate::backend::recording::RecordingBackend::default();
        state.key_grabs.push(KeyGrab {
            device_id: 0,
            owner: grab_owner,
            grab_window: ROOT_WINDOW,
            keycode: 38,
            modifiers: 0,
            owner_events: false,
            pointer_mode: 1,
            keyboard_mode: 1,
            via_xi2: false,
            xi2_mask: 0,
        });
        // Press: activates passive grab.
        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 38));
        match state.active_keyboard_grab {
            Some(ActiveKeyboardGrab {
                owner,
                grab_window,
                source: ActiveKeyboardGrabSource::PassiveKey { keycode },
                ..
            }) => {
                assert_eq!(owner, grab_owner);
                assert_eq!(grab_window, ROOT_WINDOW);
                assert_eq!(keycode, 38);
            }
            other => panic!("expected PassiveKey grab, got {other:?}"),
        }
        // Release with matching keycode clears the grab.
        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(false, 38));
        assert!(state.active_keyboard_grab.is_none());
    }

    #[test]
    fn explicit_grab_persists_across_release() {
        let mut state = ServerState::new();
        let mut backend = crate::backend::recording::RecordingBackend::default();
        state.active_keyboard_grab = Some(ActiveKeyboardGrab {
            owner: ClientId(3),
            grab_window: ResourceId(0x100),
            source: ActiveKeyboardGrabSource::Explicit,
            owner_events: false,
            via_xi2: false,
            xi2_mask: 0,
        });
        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(false, 38));
        // Explicit grab is NOT cleared by a key release (only passive
        // grabs auto-clear). Persists until UngrabKeyboard.
        assert!(matches!(
            state.active_keyboard_grab,
            Some(ActiveKeyboardGrab {
                source: ActiveKeyboardGrabSource::Explicit,
                ..
            })
        ));
    }

    #[test]
    fn key_event_resets_dpms_last_activity() {
        use std::time::{Duration, Instant};
        let mut state = ServerState::new();
        state.dpms.kms_capable = true;
        state.dpms.enabled = true;
        state.dpms.last_activity = Instant::now() - Duration::from_secs(10);
        let stale = state.dpms.last_activity;
        let mut backend = crate::backend::recording::RecordingBackend::default();

        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));

        let elapsed = state.dpms.last_activity.duration_since(stale);
        assert!(
            elapsed > Duration::from_secs(9),
            "last_activity should be ≈now, not stale"
        );
    }

    #[test]
    fn key_event_during_off_wakes_via_set_dpms_power_on() {
        let mut state = ServerState::new();
        state.dpms.kms_capable = true;
        state.dpms.enabled = true;
        state.dpms.power_level = 3; // Off
        let mut backend = crate::backend::recording::RecordingBackend::default();

        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));

        let calls = backend.calls.lock().unwrap().clone();
        assert!(
            calls
                .iter()
                .any(|c| matches!(c, crate::backend::recording::RecordedCall::SetDpmsPower(0))),
            "wake must call set_dpms_power(0); got {calls:?}"
        );
        assert_eq!(
            state.dpms.power_level, 0,
            "in-memory level should be On after wake"
        );
    }

    #[test]
    fn key_event_during_off_with_backend_error_still_advances_state() {
        let mut state = ServerState::new();
        state.dpms.kms_capable = true;
        state.dpms.enabled = true;
        state.dpms.power_level = 3;
        let mut backend = crate::backend::recording::RecordingBackend::default();
        backend.dpms_set_returns_err = true;

        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));

        assert_eq!(
            state.dpms.power_level, 0,
            "state must advance on backend error"
        );
    }

    #[test]
    fn key_event_during_screen_saver_on_flips_off_via_independent_path() {
        // Pre-state: DPMS On (so the existing DPMS-wake prologue
        // doesn't fire), SS On (activated standalone via idle timer
        // or ForceScreenSaver). Input must flip SS Off with forced=0.
        let mut state = ServerState::new();
        state.dpms.kms_capable = true;
        state.dpms.enabled = true;
        // dpms.power_level already 0 from new()
        state.screensaver.active = ScreenSaverActive::On;
        state.screensaver.selected_by.insert(ClientId(1), 0x01);
        let mut backend = crate::backend::recording::RecordingBackend::default();

        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));

        assert_eq!(state.screensaver.active, ScreenSaverActive::Off);
        assert!(!state.screensaver.forced, "input-driven Off is non-forced");
    }

    #[test]
    fn key_event_updates_global_and_per_device_vck_last_activity() {
        use std::time::Duration;
        let mut state = ServerState::new();
        state.dpms.last_activity = std::time::Instant::now() - Duration::from_secs(30);
        let stale = state.dpms.last_activity;
        let mut backend = crate::backend::recording::RecordingBackend::default();

        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));

        assert!(
            state.dpms.last_activity > stale,
            "global last_activity advanced"
        );
        let vck = state
            .per_device_last_activity
            .get(&3)
            .copied()
            .expect("VCK per-device entry inserted");
        assert!(vck > stale, "VCK per-device last_activity advanced");
    }

    #[test]
    fn key_event_fires_neg_transition_alarm_when_prior_idle_crosses_threshold() {
        use std::time::Duration;
        use yserver_protocol::x11::sync as x11sync;
        let mut state = ServerState::new();
        // User idle for 90s, NegativeTransition alarm at 60s.
        state.dpms.last_activity = std::time::Instant::now() - Duration::from_secs(90);
        state
            .per_device_last_activity
            .insert(3, std::time::Instant::now() - Duration::from_secs(90));
        let alarm_id = 0x2000;
        state.sync_alarms.insert(
            alarm_id,
            crate::server::SyncAlarm {
                owner: ClientId(1),
                counter: x11sync::IDLETIME_COUNTER,
                wait_value: 60_000,
                delta: 0,
                test_type: x11sync::TEST_NEGATIVE_TRANSITION,
                events: false,
                state: x11sync::ALARM_STATE_ACTIVE,
                event_clients: Vec::new(),
                value_type: 0,
                raw_wait: 60_000,
                check_type: x11sync::TEST_NEGATIVE_TRANSITION,
            },
        );
        let mut backend = crate::backend::recording::RecordingBackend::default();

        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));

        // Alarm stays Active (Transition + delta=0 — Task 2 fix); cache reflects post-wake idle=0.
        assert_eq!(
            state.sync_alarms[&alarm_id].state,
            x11sync::ALARM_STATE_ACTIVE
        );
        assert_eq!(
            state
                .idletime_last_evaluated
                .get(&x11sync::IDLETIME_COUNTER)
                .copied(),
            Some(0),
            "post-wake last_evaluated should be 0"
        );
    }

    #[test]
    fn key_event_fires_neg_transition_alarm_on_per_device_idletime_vck() {
        // Regression for the per-device fallback bug: a NegativeTransition
        // alarm on IDLETIME_DEVICE_VCK must fire on the very first input
        // even if `per_device_last_activity[3]` has no entry yet.
        // Without the fallback-to-global fix in the prologue, the computed
        // prior_device would be 0 and the trigger `old > wait && new <= wait`
        // would not hold — no AlarmNotify would reach the wire.
        //
        // PRIMARY assertion is AlarmNotify (type=84) on the client's
        // outbound stream; cache + state are secondary checks.
        use std::time::Duration;
        use yserver_protocol::x11::sync as x11sync;
        let mut state = ServerState::new();
        let mut peer = install_client(&mut state, 1);
        state.dpms.last_activity = std::time::Instant::now() - Duration::from_secs(90);
        assert!(
            !state.per_device_last_activity.contains_key(&3),
            "test precondition: no per-device entry"
        );

        let alarm_id = 0x3000;
        state.sync_alarms.insert(
            alarm_id,
            crate::server::SyncAlarm {
                owner: ClientId(1),
                counter: x11sync::IDLETIME_DEVICE_VCK,
                wait_value: 60_000,
                delta: 0,
                test_type: x11sync::TEST_NEGATIVE_TRANSITION,
                events: true, // load-bearing
                state: x11sync::ALARM_STATE_ACTIVE,
                event_clients: Vec::new(),
                value_type: 0,
                raw_wait: 60_000,
                check_type: x11sync::TEST_NEGATIVE_TRANSITION,
            },
        );
        let mut backend = crate::backend::recording::RecordingBackend::default();

        let _ = key_event_fanout_to_state(&mut state, &mut backend, key_event(true, 33));

        // PRIMARY: AlarmNotify event type 84.
        let bytes = read_all_available(&mut peer);
        // AlarmNotify is a 32-byte sequential event; type byte at offset 0.
        assert!(
            bytes.len() >= 32,
            "expected AlarmNotify event (32B); got {} bytes",
            bytes.len()
        );
        assert_eq!(
            bytes[0], 84,
            "AlarmNotify event type (SYNC_FIRST_EVENT + 1)"
        );
        assert_eq!(bytes[1], 1, "AlarmNotify kind = AlarmNotify (1)");
        assert_eq!(
            state.sync_alarms[&alarm_id].state,
            x11sync::ALARM_STATE_ACTIVE
        );
        assert_eq!(
            state
                .idletime_last_evaluated
                .get(&x11sync::IDLETIME_DEVICE_VCK)
                .copied(),
            Some(0)
        );
    }

    /// XI2 raw key events (issue #173). Expected bytes and delivery sets
    /// are Xorg captures: Xvfb (xorg-server 21.1) driven by
    /// `tools/vng-scenarios/xi2-raw-keys-probe.c` over XTEST, several
    /// clients per run so every recipient's stream is visible, e.g.
    ///   probe mon:m22:2:1 mon:a22:2:0 mon:m20:0:1 mon:a20:0:0 \
    ///         grabkbd:async p38 r38 ungrabkbd
    /// Xvfb device ids match yserver's for this path: 3 = master keyboard,
    /// 5 = the slave the key came from (Xvfb's XTEST keyboard; yserver's
    /// one slave keyboard).
    mod raw_keys {
        use super::*;
        use crate::host_x11::HostXidMap;

        const RAW_PRESS: u16 = 13;
        const RAW_RELEASE: u16 = 14;
        const RAW_KEY_MASK: u32 = (1 << 13) | (1 << 14);
        const CHILD: ResourceId = ResourceId(0x0040_0001);

        /// One XI_RawKeyPress/Release exactly as Xorg wrote it — a captured
        /// wire image (sequence and time blanked in the capture, filled in
        /// here; Xvfb's XI opcode 0x83 replaced by yserver's 137):
        ///   2383.... 02000000 0d000300 ........ 26000000 05000200
        ///   00000000 00000000 00000000 00000000
        /// i.e. 40 bytes, length 2, sourceid 5, valuators_len 2, flags 0,
        /// and an all-zero two-word valuator mask with no axis values.
        fn xorg_raw_key(evtype: u16, deviceid: u16, keycode: u8, time: u32) -> Vec<u8> {
            let t = time.to_le_bytes();
            vec![
                0x23,
                137,
                0x00,
                0x00,
                0x02,
                0x00,
                0x00,
                0x00, //
                evtype as u8,
                0x00,
                deviceid as u8,
                0x00,
                t[0],
                t[1],
                t[2],
                t[3], //
                keycode,
                0x00,
                0x00,
                0x00,
                0x05,
                0x00,
                0x02,
                0x00, //
                0x00,
                0x00,
                0x00,
                0x00,
                0x00,
                0x00,
                0x00,
                0x00, //
                0x00,
                0x00,
                0x00,
                0x00,
                0x00,
                0x00,
                0x00,
                0x00,
            ]
        }

        /// A client selecting `mask` on the root under each of `devices`,
        /// having announced `xi_version` (None: never called XIQueryVersion).
        fn install_root_selector(
            state: &mut ServerState,
            id: u32,
            devices: &[u16],
            mask: u32,
            xi_version: Option<(u16, u16)>,
        ) -> UnixStream {
            let peer = install_kf(state, id, ROOT_WINDOW, 0, 0);
            let index = state
                .xi_input_client_index(ROOT_WINDOW, ClientId(id))
                .unwrap();
            let entry = &mut state.xi_input_clients.get_mut(&ROOT_WINDOW).unwrap()[index];
            entry.xi2_masks.clear();
            for d in devices {
                entry.xi2_masks.insert(*d, u64::from(mask));
            }
            state.refresh_xi_client_selection_projection(ClientId(id));
            if let Some(v) = xi_version {
                state.xi2_client_versions.insert(ClientId(id), v);
            }
            peer
        }

        /// Every XI2 raw event in what `peer` received, whole.
        fn raw_events(peer: &mut UnixStream) -> Vec<Vec<u8>> {
            let bytes = read_all_available(peer);
            let mut out = Vec::new();
            let mut i = 0;
            while i + 32 <= bytes.len() {
                let len = if bytes[i] & 0x7f == 35 {
                    32 + 4 * u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap()) as usize
                } else {
                    32
                };
                let ev = bytes[i..i + len].to_vec();
                if ev[0] == 35 && matches!(u16::from_le_bytes([ev[8], ev[9]]), 13 | 14) {
                    out.push(ev);
                }
                i += len;
            }
            out
        }

        fn raw(keycode: u8, pressed: bool, time: u32) -> RawKeyEvent {
            RawKeyEvent {
                // These Xvfb captures are driven through XTEST; keep the
                // virtual keyboard's explicit source identity in the fixture.
                origin: crate::core_loop::InputOrigin::XTest(5),
                keycode,
                pressed,
                time,
            }
        }

        fn press_release(state: &mut ServerState, keycode: u8) {
            let _ = raw_key_event_to_state(state, raw(keycode, true, 100), false, false);
            let _ = raw_key_event_to_state(state, raw(keycode, false, 101), true, false);
        }

        fn keyboard_grab(
            owner: u32,
            window: ResourceId,
            via_xi2: bool,
            owner_events: bool,
            xi2_mask: u32,
        ) -> ActiveKeyboardGrab {
            ActiveKeyboardGrab {
                owner: ClientId(owner),
                grab_window: window,
                source: ActiveKeyboardGrabSource::Explicit,
                owner_events,
                via_xi2,
                xi2_mask,
            }
        }

        /// No grab. Capture: XIAllMasterDevices and the master keyboard get
        /// the master form; XIAllDevices gets the slave form THEN the master
        /// form (slave processed first, mi/mieq.c); a slave selector gets
        /// the slave form; an XI 2.0 client is not filtered without a grab.
        #[test]
        fn raw_key_forms_per_selection_match_xorg() {
            let mut state = ServerState::new();
            let mut all_master =
                install_root_selector(&mut state, 1, &[1], RAW_KEY_MASK, Some((2, 2)));
            let mut all = install_root_selector(&mut state, 2, &[0], RAW_KEY_MASK, Some((2, 2)));
            let mut vck = install_root_selector(&mut state, 3, &[3], RAW_KEY_MASK, Some((2, 2)));
            let mut slave = install_root_selector(&mut state, 4, &[5], RAW_KEY_MASK, Some((2, 2)));
            let mut xi20 = install_root_selector(&mut state, 5, &[1], RAW_KEY_MASK, Some((2, 0)));
            // A client selecting only RawKeyRelease gets only releases.
            let mut release_only = install_root_selector(&mut state, 6, &[1], 1 << 14, None);

            press_release(&mut state, 38);

            let master = vec![
                xorg_raw_key(RAW_PRESS, 3, 38, 100),
                xorg_raw_key(RAW_RELEASE, 3, 38, 101),
            ];
            assert_eq!(raw_events(&mut all_master), master);
            assert_eq!(raw_events(&mut vck), master);
            assert_eq!(raw_events(&mut xi20), master);
            assert_eq!(
                raw_events(&mut all),
                vec![
                    xorg_raw_key(RAW_PRESS, 5, 38, 100),
                    xorg_raw_key(RAW_PRESS, 3, 38, 100),
                    xorg_raw_key(RAW_RELEASE, 5, 38, 101),
                    xorg_raw_key(RAW_RELEASE, 3, 38, 101),
                ]
            );
            assert_eq!(
                raw_events(&mut slave),
                vec![
                    xorg_raw_key(RAW_PRESS, 5, 38, 100),
                    xorg_raw_key(RAW_RELEASE, 5, 38, 101)
                ]
            );
            assert_eq!(
                raw_events(&mut release_only),
                vec![xorg_raw_key(RAW_RELEASE, 3, 38, 101)]
            );
        }

        /// Xorg GetKeyboardEvents: a press of a key already down yields a
        /// raw press for an auto-repeating non-modifier (capture: `p38 p38`
        /// → two raw presses) and nothing for a modifier (`p50 p50` → one)
        /// or with auto-repeat off (dix/getevents.c "Handle core repeating").
        /// A release of a key that is not down still yields a raw release
        /// (capture: a lone `r38` → RawKeyRelease).
        #[test]
        fn raw_key_press_while_down_follows_get_keyboard_events() {
            let mut state = ServerState::new();
            let mut peer = install_root_selector(&mut state, 1, &[1], RAW_KEY_MASK, None);

            let _ = raw_key_event_to_state(&mut state, raw(38, true, 7), true, false);
            assert_eq!(
                raw_events(&mut peer),
                vec![xorg_raw_key(RAW_PRESS, 3, 38, 7)]
            );

            let _ = raw_key_event_to_state(&mut state, raw(50, true, 8), true, true);
            assert!(
                raw_events(&mut peer).is_empty(),
                "modifier press while down: no raw event"
            );

            let _ = raw_key_event_to_state(&mut state, raw(38, false, 9), false, false);
            assert_eq!(
                raw_events(&mut peer),
                vec![xorg_raw_key(RAW_RELEASE, 3, 38, 9)]
            );

            state.keyboard_control.auto_repeats[38 >> 3] &= !(1 << (38 & 7));
            let _ = raw_key_event_to_state(&mut state, raw(38, true, 10), true, false);
            assert!(
                raw_events(&mut peer).is_empty(),
                "per-key auto-repeat off: no raw event"
            );
            let _ = raw_key_event_to_state(&mut state, raw(38, true, 11), false, false);
            assert_eq!(
                raw_events(&mut peer).len(),
                1,
                "a first press still yields one"
            );

            state.keyboard_control.auto_repeats[38 >> 3] |= 1 << (38 & 7);
            state.keyboard_control.global_auto_repeat = false;
            let _ = raw_key_event_to_state(&mut state, raw(38, true, 12), true, false);
            assert!(
                raw_events(&mut peer).is_empty(),
                "global auto-repeat off: no raw event"
            );
        }

        /// Core GrabKeyboard(root), async. Capture G1 + C1: the XI 2.0
        /// XIAllMasterDevices client loses the master form, the XI 2.0
        /// XIAllDevices client keeps only the slave form (the slave is not
        /// grabbed), XI 2.2 clients and a client that never queried the
        /// version are unaffected, and the grabbing client — although it
        /// selected raw keys on the root — gets nothing: a core grab has no
        /// raw form, and FilterRawEvents skips the owner of a root grab.
        #[test]
        fn raw_key_under_core_grab_matches_xorg() {
            let mut state = ServerState::new();
            let mut owner = install_root_selector(&mut state, 1, &[1], RAW_KEY_MASK, Some((2, 2)));
            let mut m22 = install_root_selector(&mut state, 2, &[1], RAW_KEY_MASK, Some((2, 2)));
            let mut a22 = install_root_selector(&mut state, 3, &[0], RAW_KEY_MASK, Some((2, 2)));
            let mut m20 = install_root_selector(&mut state, 4, &[1], RAW_KEY_MASK, Some((2, 0)));
            let mut a20 = install_root_selector(&mut state, 5, &[0], RAW_KEY_MASK, Some((2, 0)));
            let mut never = install_root_selector(&mut state, 6, &[1], RAW_KEY_MASK, None);
            state.active_keyboard_grab = Some(keyboard_grab(1, ROOT_WINDOW, false, false, 0));

            let _ = raw_key_event_to_state(&mut state, raw(38, true, 5), false, false);

            let master = vec![xorg_raw_key(RAW_PRESS, 3, 38, 5)];
            let slave = vec![xorg_raw_key(RAW_PRESS, 5, 38, 5)];
            assert!(raw_events(&mut owner).is_empty());
            assert_eq!(raw_events(&mut m22), master);
            assert_eq!(
                raw_events(&mut a22),
                [slave.clone(), master.clone()].concat()
            );
            assert!(raw_events(&mut m20).is_empty());
            assert_eq!(raw_events(&mut a20), slave);
            assert_eq!(raw_events(&mut never), master);
        }

        /// XIGrabDevice(master keyboard) async. Captures G2/G3/G3b/O1-O4:
        /// how many master-form raw presses the grabbing client receives,
        /// by grab window, owner_events, whether the grab mask selects raw
        /// keys, and whether the owner also selected raw keys on the root.
        /// Bystanders are unaffected (XI 2.2) in every case.
        #[test]
        fn raw_key_under_xi2_grab_matches_xorg() {
            // (grab window, owner_events, grab mask has raw, owner selects on root, owner copies)
            let cases = [
                (ROOT_WINDOW, false, true, true, 1), // G2: via grab; root copy skipped
                (ROOT_WINDOW, false, true, false, 1), // G3b: via grab only
                (CHILD, false, true, true, 2),       // G3: via grab + root copy
                (CHILD, true, false, true, 2),       // O1: owner_events + root copy
                (CHILD, false, false, true, 1),      // O2: root copy only
                (ROOT_WINDOW, true, false, true, 1), // O3: owner_events; root copy skipped
                (ROOT_WINDOW, false, false, true, 0), // O4: none at all
            ];
            for (i, (window, owner_events, mask_has_raw, owner_selects, expect)) in
                cases.into_iter().enumerate()
            {
                let mut state = ServerState::new();
                // Xvfb's default focus: PointerRoot.
                state.core_focus.raw = 1;
                let mut owner = install_root_selector(
                    &mut state,
                    1,
                    &[1],
                    if owner_selects { RAW_KEY_MASK } else { 0 },
                    Some((2, 2)),
                );
                let mut bystander =
                    install_root_selector(&mut state, 2, &[1], RAW_KEY_MASK, Some((2, 2)));
                let grab_mask = (1 << 2) | (1 << 3) | if mask_has_raw { RAW_KEY_MASK } else { 0 };
                state.active_keyboard_grab =
                    Some(keyboard_grab(1, window, true, owner_events, grab_mask));

                let _ = raw_key_event_to_state(&mut state, raw(38, true, 5), false, false);

                assert_eq!(
                    raw_events(&mut owner),
                    vec![xorg_raw_key(RAW_PRESS, 3, 38, 5); expect],
                    "case {i}"
                );
                assert_eq!(
                    raw_events(&mut bystander),
                    vec![xorg_raw_key(RAW_PRESS, 3, 38, 5)],
                    "case {i}"
                );
            }
        }

        /// owner_events delivery walks from the focus; raw keys are only
        /// selectable on the root, so with focus on a window it never gets
        /// there and the grab mask alone decides (dix/events.c
        /// DeliverGrabbedEvent → DeliverDeviceEvents(focus, .., stopAt=focus)).
        #[test]
        fn raw_key_owner_events_needs_focus_walk_to_reach_root() {
            let mut state = ServerState::new();
            state.core_focus.raw = CHILD.0;
            let mut owner = install_root_selector(&mut state, 1, &[1], RAW_KEY_MASK, Some((2, 2)));
            state.active_keyboard_grab = Some(keyboard_grab(1, ROOT_WINDOW, true, true, 1 << 2));

            let _ = raw_key_event_to_state(&mut state, raw(38, true, 5), false, false);

            assert!(raw_events(&mut owner).is_empty());
        }

        /// Core GrabKeyboard(root) with keyboard_mode Sync, then
        /// AllowEvents(AsyncKeyboard). Capture G4: while frozen only the
        /// slave form is delivered; the master forms are held in input
        /// order and delivered on thaw, filtered by the grab still in
        /// effect then (the XI 2.0 client gets none).
        #[test]
        fn raw_key_master_form_waits_for_thaw() {
            let mut state = ServerState::new();
            let mut backend = crate::backend::recording::RecordingBackend::default();
            let mut m22 = install_root_selector(&mut state, 2, &[1], RAW_KEY_MASK, Some((2, 2)));
            let mut a22 = install_root_selector(&mut state, 3, &[0], RAW_KEY_MASK, Some((2, 2)));
            let mut m20 = install_root_selector(&mut state, 4, &[1], RAW_KEY_MASK, Some((2, 0)));
            state.active_keyboard_grab = Some(keyboard_grab(1, ROOT_WINDOW, false, false, 0));
            state
                .xi1_frozen
                .entry(crate::xinput::DEVICEID_XTEST_KEYBOARD)
                .or_default()
                .state = crate::server::Xi1SyncState::FrozenNoEvent;

            press_release(&mut state, 38);

            assert!(
                raw_events(&mut m22).is_empty(),
                "master form held while frozen"
            );
            assert!(raw_events(&mut m20).is_empty());
            assert_eq!(
                raw_events(&mut a22),
                vec![
                    xorg_raw_key(RAW_PRESS, 5, 38, 100),
                    xorg_raw_key(RAW_RELEASE, 5, 38, 101)
                ],
                "slave form is not frozen"
            );

            crate::core_loop::pointer_fanout::xi1_thaw_device(
                &mut state,
                &mut backend,
                &HostXidMap::new(),
                crate::xinput::DEVICEID_XTEST_KEYBOARD,
            );

            let master = vec![
                xorg_raw_key(RAW_PRESS, 3, 38, 100),
                xorg_raw_key(RAW_RELEASE, 3, 38, 101),
            ];
            assert_eq!(raw_events(&mut m22), master);
            assert_eq!(raw_events(&mut a22), master);
            assert!(
                raw_events(&mut m20).is_empty(),
                "grab still active at thaw: XI 2.0 filtered"
            );
        }

        /// Capture G5 (passive sync GrabKey, AllowEvents(ReplayKeyboard)):
        /// the release queued behind the freeze is processed after the
        /// replay released the grab, so its master form also reaches the
        /// XI 2.0 client — the grab consulted is the one at processing time.
        #[test]
        fn raw_key_queued_master_form_sees_grab_at_processing_time() {
            let mut state = ServerState::new();
            let mut backend = crate::backend::recording::RecordingBackend::default();
            let mut m20 = install_root_selector(&mut state, 4, &[1], RAW_KEY_MASK, Some((2, 0)));
            state.active_keyboard_grab = Some(ActiveKeyboardGrab {
                source: ActiveKeyboardGrabSource::PassiveKey { keycode: 38 },
                ..keyboard_grab(1, ROOT_WINDOW, false, false, 0)
            });
            state
                .xi1_frozen
                .entry(crate::xinput::DEVICEID_XTEST_KEYBOARD)
                .or_default()
                .state = crate::server::Xi1SyncState::FrozenWithEvent;
            let _ = raw_key_event_to_state(&mut state, raw(38, false, 101), true, false);
            assert!(raw_events(&mut m20).is_empty());

            state.active_keyboard_grab = None;
            crate::core_loop::pointer_fanout::xi1_thaw_device(
                &mut state,
                &mut backend,
                &HostXidMap::new(),
                crate::xinput::DEVICEID_XTEST_KEYBOARD,
            );

            assert_eq!(
                raw_events(&mut m20),
                vec![xorg_raw_key(RAW_RELEASE, 3, 38, 101)]
            );
        }

        /// The activating press of a passive grab is replayed (ReplayKeyboard)
        /// without regenerating its raw event: raw describes the physical
        /// input and went out before the grab activated (capture G5: one
        /// RawKeyPress per client in total).
        #[test]
        fn replayed_key_does_not_repeat_raw_event() {
            let mut state = ServerState::new();
            let mut m22 = install_root_selector(&mut state, 2, &[1], RAW_KEY_MASK, Some((2, 2)));
            state.core_focus.raw = 1;

            let _ = replay_frozen_key_to_focus(&mut state, key_event(true, 38));

            assert!(raw_events(&mut m22).is_empty());
        }
    }

    /// Event-window fields of key events — Xorg `FixUpEventFromWindow`,
    /// `DeliverFocusedEvent`, `DeliverDeviceEvents`, `FindChildForEvent`
    /// (dix/events.c). Tree (root coordinates of each INSIDE origin =
    /// parent inside origin + x + border_width):
    ///
    /// - `FRAME` child of root at (100, 50), border 2 → inside (102, 52)
    /// - `XEV` child of `FRAME` at (5, 20), border 1 → inside (108, 73)
    /// - `INNER` child of `XEV` at (10, 10), border 4 → inside (122, 87);
    ///   outer box in root coordinates x 118..176, y 83..141
    ///
    /// The pointer at root (130, 100) is inside `INNER`, so the sprite
    /// window is `INNER`.
    mod event_window_fields {
        use super::*;
        use yserver_protocol::x11::CreateWindowRequest;

        const FRAME: ResourceId = ResourceId(0x0040_0001);
        const XEV: ResourceId = ResourceId(0x0020_0001);
        const INNER: ResourceId = ResourceId(0x0020_0002);
        const IN_INNER: (i16, i16) = (130, 100);
        /// Outside `FRAME` (outer x 100..404, y 50..354).
        const OUTSIDE: (i16, i16) = (450, 380);
        const XI2_KEY_PRESS_BIT: u64 = 1 << 2;

        pub(super) fn window(
            state: &mut ServerState,
            id: ResourceId,
            parent: ResourceId,
            geom: (i16, i16, u16, u16, u16),
        ) {
            let (x, y, width, height, border_width) = geom;
            state.resources.create_window(
                ClientId(1),
                CreateWindowRequest {
                    depth: 24,
                    window: id,
                    parent,
                    x,
                    y,
                    width,
                    height,
                    border_width,
                    class: 1,
                    visual: crate::resources::ROOT_VISUAL,
                    ..Default::default()
                },
            );
            let _ = state.resources.map_window(id);
        }

        fn tree(pointer: (i16, i16)) -> ServerState {
            let mut state = ServerState::new();
            window(&mut state, FRAME, ROOT_WINDOW, (100, 50, 300, 300, 2));
            window(&mut state, XEV, FRAME, (5, 20, 250, 250, 1));
            window(&mut state, INNER, XEV, (10, 10, 50, 50, 4));
            state.pointer_root = pointer;
            state
        }

        fn press_at(pointer: (i16, i16)) -> HostKeyEvent {
            HostKeyEvent {
                root_x: pointer.0,
                root_y: pointer.1,
                // Producers fill these with garbage-in-practice; the
                // fanout must not copy them.
                event_x: pointer.0,
                event_y: pointer.1,
                ..key_event(true, 38)
            }
        }

        fn deliver(state: &mut ServerState, pointer: (i16, i16)) {
            let mut backend = crate::backend::recording::RecordingBackend::default();
            let _ = key_event_fanout_to_state(state, &mut backend, press_at(pointer));
        }

        fn read_all(peer: &mut UnixStream) -> Vec<u8> {
            read_all_available(peer)
        }

        /// (event, child, root_x, root_y, event_x, event_y) of the one core
        /// KeyPress the peer received.
        fn core_fields(peer: &mut UnixStream) -> (u32, u32, i16, i16, i16, i16) {
            let b = read_all(peer);
            assert_eq!(b.len(), 32, "exactly one core event: {b:?}");
            assert_eq!(b[0], 2, "KeyPress");
            let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
            let i16_at = |at: usize| i16::from_le_bytes([b[at], b[at + 1]]);
            (
                u32_at(12),
                u32_at(16),
                i16_at(20),
                i16_at(22),
                i16_at(24),
                i16_at(26),
            )
        }

        /// Focus PointerRoot, sprite in the non-selecting `INNER`: the walk
        /// propagates to `XEV` (`DeliverDeviceEvents` with no stopAt), and
        /// the child is the previous window on the path.
        /// event = (130 - 108, 100 - 73) = (22, 27), child = `INNER`.
        #[test]
        fn pointer_root_focus_propagates_to_selecting_ancestor() {
            let mut state = tree(IN_INNER);
            let mut xev = install_kf(&mut state, 9, XEV, KEY_PRESS_MASK, 0);
            state.core_focus.raw = 1;
            deliver(&mut state, IN_INNER);
            assert_eq!(core_fields(&mut xev), (XEV.0, INNER.0, 130, 100, 22, 27));
        }

        /// Focus explicitly `XEV`, sprite in `INNER`: `XEV` is an ancestor of
        /// the sprite, so the walk runs from `INNER` up to the focus.
        /// event = (130 - 108, 100 - 73) = (22, 27), child = `INNER`.
        #[test]
        fn window_focus_propagates_from_sprite_in_child() {
            let mut state = tree(IN_INNER);
            let mut xev = install_kf(&mut state, 9, XEV, KEY_PRESS_MASK, 0);
            state.core_focus.raw = XEV.0;
            deliver(&mut state, IN_INNER);
            assert_eq!(core_fields(&mut xev), (XEV.0, INNER.0, 130, 100, 22, 27));
        }

        /// The walk under PointerRoot reaches two levels up: only `FRAME`
        /// selects. event = (130 - 102, 100 - 52) = (28, 48), child = `XEV`.
        #[test]
        fn pointer_root_focus_propagates_two_levels() {
            let mut state = tree(IN_INNER);
            let mut frame = install_kf(&mut state, 9, FRAME, KEY_PRESS_MASK, 0);
            state.core_focus.raw = 1;
            deliver(&mut state, IN_INNER);
            assert_eq!(core_fields(&mut frame), (FRAME.0, XEV.0, 130, 100, 28, 48));
        }

        /// Sprite outside the focus subtree: delivered to the focus itself,
        /// `FixUpEventFromWindow(focus, None)`.
        /// event = (450 - 108, 380 - 73) = (342, 307), child = None.
        #[test]
        fn sprite_outside_focus_reports_relative_to_focus_without_child() {
            let mut state = tree(OUTSIDE);
            let mut xev = install_kf(&mut state, 9, XEV, KEY_PRESS_MASK, 0);
            state.core_focus.raw = XEV.0;
            deliver(&mut state, OUTSIDE);
            assert_eq!(core_fields(&mut xev), (XEV.0, 0, 450, 380, 342, 307));
        }

        /// Sprite window is the event window: child None, coordinates
        /// relative to `INNER`'s inside origin: (130 - 122, 100 - 87) = (8, 13).
        #[test]
        fn sprite_window_itself_has_no_child() {
            let mut state = tree(IN_INNER);
            let mut inner = install_kf(&mut state, 9, INNER, KEY_PRESS_MASK, 0);
            state.core_focus.raw = 1;
            deliver(&mut state, IN_INNER);
            assert_eq!(core_fields(&mut inner), (INNER.0, 0, 130, 100, 8, 13));
        }

        fn explicit_grab(
            state: &mut ServerState,
            owner: u32,
            window: ResourceId,
            owner_events: bool,
        ) {
            state.active_keyboard_grab = Some(ActiveKeyboardGrab {
                owner: ClientId(owner),
                grab_window: window,
                source: ActiveKeyboardGrabSource::Explicit,
                owner_events,
                via_xi2: false,
                xi2_mask: 0,
            });
        }

        /// Grabbed delivery: `FixUpEventFromWindow(grab->window, None, TRUE)`
        /// → child = `FindChildForEvent`: from `INNER` up, the window whose
        /// parent is `FRAME` is `XEV`. event = (28, 48).
        #[test]
        fn grab_reports_relative_to_grab_window_with_found_child() {
            let mut state = tree(IN_INNER);
            let mut owner = install_kf(&mut state, 7, ROOT_WINDOW, 0, 0);
            state.core_focus.raw = XEV.0;
            explicit_grab(&mut state, 7, FRAME, false);
            deliver(&mut state, IN_INNER);
            assert_eq!(core_fields(&mut owner), (FRAME.0, XEV.0, 130, 100, 28, 48));
        }

        /// Grab on the root: event = root coordinates, child = `FRAME`.
        #[test]
        fn root_grab_child_is_top_level_on_sprite_path() {
            let mut state = tree(IN_INNER);
            let mut owner = install_kf(&mut state, 7, ROOT_WINDOW, 0, 0);
            state.core_focus.raw = XEV.0;
            explicit_grab(&mut state, 7, ROOT_WINDOW, false);
            deliver(&mut state, IN_INNER);
            assert_eq!(
                core_fields(&mut owner),
                (ROOT_WINDOW.0, FRAME.0, 130, 100, 130, 100)
            );
        }

        /// Grab window not on the sprite path: `FindChildForEvent` walks to
        /// the root without meeting it → child None.
        /// event = (450 - 102, 380 - 52) = (348, 328).
        #[test]
        fn grab_window_off_sprite_path_has_no_child() {
            let mut state = tree(OUTSIDE);
            let mut owner = install_kf(&mut state, 7, ROOT_WINDOW, 0, 0);
            state.core_focus.raw = XEV.0;
            explicit_grab(&mut state, 7, FRAME, false);
            deliver(&mut state, OUTSIDE);
            assert_eq!(core_fields(&mut owner), (FRAME.0, 0, 450, 380, 348, 328));
        }

        /// owner_events grab: `DeliverGrabbedEvent` runs
        /// `DeliverDeviceEvents(sprite, stopAt = focus)`. Nobody selects on
        /// `INNER` or the focus `XEV`, so the walk stops at `XEV` without
        /// reaching the owner's selection on `FRAME`, and the event goes to
        /// the grab window (root): event = (130, 100), child = `FRAME`.
        #[test]
        fn owner_events_grab_walk_stops_at_focus() {
            let mut state = tree(IN_INNER);
            let mut owner = install_kf(&mut state, 7, FRAME, KEY_PRESS_MASK, 0);
            state.core_focus.raw = XEV.0;
            explicit_grab(&mut state, 7, ROOT_WINDOW, true);
            deliver(&mut state, IN_INNER);
            assert_eq!(
                core_fields(&mut owner),
                (ROOT_WINDOW.0, FRAME.0, 130, 100, 130, 100)
            );
        }

        /// owner_events grab whose owner selects on the focus: natural
        /// delivery on `XEV` from the walk, child `INNER`, event (22, 27).
        #[test]
        fn owner_events_grab_natural_delivery_carries_walk_child() {
            let mut state = tree(IN_INNER);
            let mut owner = install_kf(&mut state, 7, XEV, KEY_PRESS_MASK, 0);
            state.core_focus.raw = XEV.0;
            explicit_grab(&mut state, 7, ROOT_WINDOW, true);
            deliver(&mut state, IN_INNER);
            assert_eq!(core_fields(&mut owner), (XEV.0, INNER.0, 130, 100, 22, 27));
        }

        /// XI2 `XI_KeyPress` on the focus `XEV`, sprite in `INNER`:
        /// `FixUpXI2DeviceEventFromWindow` in FP16.16 — root (130, 100),
        /// event (22, 27), child `INNER`.
        #[test]
        fn xi2_key_event_fields_are_window_relative() {
            let mut state = tree(IN_INNER);
            let mut xev = install_kf(&mut state, 9, XEV, KEY_PRESS_MASK, XI2_KEY_PRESS_BIT);
            state.core_focus.raw = XEV.0;
            deliver(&mut state, IN_INNER);
            let b = read_all(&mut xev);
            assert_eq!(b[0], 35, "GenericEvent (XI2 shadows core): {b:?}");
            let u16_at = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
            let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
            let i32_at = |at: usize| i32::from_le_bytes(b[at..at + 4].try_into().unwrap());
            assert_eq!(u16_at(8), XI2_KEYPRESS_EVTYPE);
            assert_eq!(
                (u32_at(20), u32_at(24), u32_at(28)),
                (ROOT_WINDOW.0, XEV.0, INNER.0)
            );
            assert_eq!(
                (i32_at(32), i32_at(36), i32_at(40), i32_at(44)),
                (130 << 16, 100 << 16, 22 << 16, 27 << 16)
            );
        }

        /// XI1 `DeviceKeyPress` from a physical keyboard slave, device focus
        /// PointerRoot (the default), selected on `XEV`: the XI1 walk from
        /// the sprite reaches `XEV`; `FixUpEventFromWindow` fills the same
        /// fields as the core form — child `INNER`, event (22, 27).
        #[test]
        fn xi1_device_key_event_fields_are_window_relative() {
            use crate::{core_loop::InputOrigin, xinput::InputSourceId};
            let mut state = tree(IN_INNER);
            let source = InputSourceId(0xA11);
            let device =
                state.xi_register_source(&super::key_source_routing::keyboard_info(source))[0];
            let evcode = crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET;
            let mut xev = install_kf(&mut state, 9, XEV, 0, 0);
            let (entry_index, _) = state.ensure_xi_input_client(XEV, ClientId(9));
            state.xi_input_clients.get_mut(&XEV).unwrap()[entry_index]
                .xi1_masks
                .entry(device)
                .or_default()
                .insert((u32::from(device) << 8) | u32::from(evcode));
            *state
                .xi1_window_input_events
                .entry(XEV)
                .or_default()
                .entry(device)
                .or_default() |= 1 << crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET;
            state.refresh_xi_client_selection_projection(ClientId(9));
            state.core_focus.raw = 1;
            let mut backend = crate::backend::recording::RecordingBackend::default();
            let event = HostKeyEvent {
                origin: InputOrigin::Physical(source),
                ..press_at(IN_INNER)
            };
            let _ = key_event_fanout_to_state(&mut state, &mut backend, event);
            let b = read_all(&mut xev);
            let ev = b
                .chunks(32)
                .find(|e| e[0] == evcode)
                .unwrap_or_else(|| panic!("no DeviceKeyPress in {b:?}"));
            let u32_at = |at: usize| u32::from_le_bytes(ev[at..at + 4].try_into().unwrap());
            let i16_at = |at: usize| i16::from_le_bytes([ev[at], ev[at + 1]]);
            assert_eq!(
                (
                    u32_at(12),
                    u32_at(16),
                    i16_at(20),
                    i16_at(22),
                    i16_at(24),
                    i16_at(26)
                ),
                (XEV.0, INNER.0, 130, 100, 22, 27)
            );
            assert_eq!(ev[31], u8::try_from(device).unwrap());
        }
    }

    /// GH #277: where a passive key grab's ACTIVATING event is reported.
    /// Xorg `ActivatePassiveGrab` (dix/events.c) delivers it straight to
    /// the grab owner with `FixUpEventFromWindow(grab->window, …)` — no
    /// `owner_events` walk; only later events go through
    /// `DeliverGrabbedEvent`'s walk. Expected values are the Xorg run of
    /// `tools/vng-scenarios/key-grab-activation` (probe variants V1–V6).
    ///
    /// Tree: `T` (100,100 400x300) on the root, its child `B` (0,250
    /// 400x50), `W2` (600,100 100x100). The pointer at root (300,375) is
    /// over `B`. Client 7 grabs Mod4+`KEY_2` on the root, owner_events=1.
    mod passive_grab_activation {
        use super::{event_window_fields::window, *};

        const T: ResourceId = ResourceId(0x0020_0001);
        const B: ResourceId = ResourceId(0x0020_0002);
        const W2: ResourceId = ResourceId(0x0020_0003);
        const OVER_B: (i16, i16) = (300, 375);
        const MOD4: u16 = 0x40;
        const KEY_2: u8 = 11;
        const KEY_3: u8 = 12;
        const OWNER: u32 = 7;
        const OTHER: u32 = 8;

        /// Build the probe tree with the grab installed; `B` is selected by
        /// `OTHER` when `other_owns_b`, else by the grab owner.
        fn setup(focus: u32, other_owns_b: bool) -> (ServerState, UnixStream, UnixStream) {
            let mut state = ServerState::new();
            window(&mut state, T, ROOT_WINDOW, (100, 100, 400, 300, 0));
            window(&mut state, B, T, (0, 250, 400, 50, 0));
            window(&mut state, W2, ROOT_WINDOW, (600, 100, 100, 100, 0));
            state.pointer_root = OVER_B;
            let keys = KEY_PRESS_MASK | KEY_RELEASE_MASK;
            let owner = install_kf(&mut state, OWNER, ROOT_WINDOW, keys, 0);
            let other = install_kf(&mut state, OTHER, B, if other_owns_b { keys } else { 0 }, 0);
            let masks = &mut state.clients.get_mut(&OWNER).unwrap().event_masks;
            masks.insert(T, keys);
            masks.insert(W2, keys);
            if !other_owns_b {
                masks.insert(B, keys);
            }
            state.core_focus.raw = focus;
            state.key_grabs.push(KeyGrab {
                device_id: 0,
                owner: ClientId(OWNER),
                grab_window: ROOT_WINDOW,
                keycode: KEY_2,
                modifiers: MOD4,
                owner_events: true,
                pointer_mode: 1,
                keyboard_mode: 1,
                via_xi2: false,
                xi2_mask: 0,
            });
            (state, owner, other)
        }

        fn press(state: &mut ServerState, keycode: u8) {
            let mut backend = crate::backend::recording::RecordingBackend::default();
            let event = HostKeyEvent {
                root_x: OVER_B.0,
                root_y: OVER_B.1,
                state: MOD4,
                ..key_event(true, keycode)
            };
            let _ = key_event_fanout_to_state(state, &mut backend, event);
        }

        /// (event, child, event_x, event_y) of every core KeyPress received.
        fn presses(peer: &mut UnixStream) -> Vec<(u32, u32, i16, i16)> {
            read_all_available(peer)
                .chunks(32)
                .filter(|e| e[0] & 0x7f == 2)
                .map(|e| {
                    let u32_at = |at: usize| u32::from_le_bytes(e[at..at + 4].try_into().unwrap());
                    let i16_at = |at: usize| i16::from_le_bytes([e[at], e[at + 1]]);
                    (u32_at(12), u32_at(16), i16_at(24), i16_at(26))
                })
                .collect()
        }

        /// The activating press as Xorg reports it: event = root,
        /// child = `T`, root coordinates.
        const ACTIVATING: (u32, u32, i16, i16) = (ROOT_WINDOW.0, T.0, 300, 375);

        /// Run activate (`KEY_2`) then a second press (`KEY_3`) under the
        /// active grab; return what the owner got for each.
        fn run(state: &mut ServerState, owner: &mut UnixStream) -> Vec<(u32, u32, i16, i16)> {
            press(state, KEY_2);
            let mut got = presses(owner);
            assert!(
                state.active_keyboard_grab.is_some(),
                "the press must activate the grab"
            );
            press(state, KEY_3);
            got.extend(presses(owner));
            got
        }

        /// V1: PointerRoot. Activation on the grab window; the next press
        /// takes the owner_events walk to `B`.
        #[test]
        fn v1_pointer_root_activation_reports_on_grab_window() {
            let (mut state, mut owner, _) = setup(1, false);
            assert_eq!(run(&mut state, &mut owner), [ACTIVATING, (B.0, 0, 200, 25)]);
        }

        /// V3: focus `T`, same deliveries as V1.
        #[test]
        fn v3_focus_t_activation_reports_on_grab_window() {
            let (mut state, mut owner, _) = setup(T.0, false);
            assert_eq!(run(&mut state, &mut owner), [ACTIVATING, (B.0, 0, 200, 25)]);
        }

        /// V4: focus `W2` (sprite outside it). Activation on the root; the
        /// next press walks from the focus and lands on `W2`.
        #[test]
        fn v4_focus_w2_activation_reports_on_grab_window() {
            let (mut state, mut owner, _) = setup(W2.0, false);
            assert_eq!(
                run(&mut state, &mut owner),
                [ACTIVATING, (W2.0, 0, -300, 275)]
            );
        }

        /// V6: `B` selected only by another client. The walk's first
        /// selecting window is not the owner's, so the next press also
        /// falls back to the grab window; the other client gets nothing.
        #[test]
        fn v6_other_client_on_b_gets_nothing() {
            let (mut state, mut owner, mut other) = setup(1, true);
            assert_eq!(run(&mut state, &mut owner), [ACTIVATING, ACTIVATING]);
            assert_eq!(presses(&mut other), []);
        }

        /// XI2 variants V7/V8: the owner selects `XI_KeyPress` /
        /// `XI_KeyRelease` (XIAllMasterDevices) on root, `T`, `B` and `W2`,
        /// no core masks, and holds an XI2 passive grab. Xorg
        /// `DeliverDeviceEvents` stops at the first window where any form
        /// is deliverable (`EventIsDeliverable` checks the XI2 masks), so
        /// the XI2 selection on `B` counts for both the focus walk and the
        /// owner_events walk.
        fn setup_xi2(owner_events: bool) -> (ServerState, UnixStream) {
            let mut state = ServerState::new();
            window(&mut state, T, ROOT_WINDOW, (100, 100, 400, 300, 0));
            window(&mut state, B, T, (0, 250, 400, 50, 0));
            window(&mut state, W2, ROOT_WINDOW, (600, 100, 100, 100, 0));
            state.pointer_root = OVER_B;
            let xi2_keys = (1u64 << XI2_KEYPRESS_EVTYPE) | (1u64 << XI2_KEYRELEASE_EVTYPE);
            let owner = install_kf(&mut state, OWNER, ROOT_WINDOW, 0, 0);
            for w in [ROOT_WINDOW, T, B, W2] {
                let (index, _) = state.ensure_xi_input_client(w, ClientId(OWNER));
                let masks = &mut state.xi_input_clients.get_mut(&w).unwrap()[index].xi2_masks;
                masks.clear();
                masks.insert(XI2_ALL_MASTER_DEVICES, xi2_keys);
            }
            state.refresh_xi_client_selection_projection(ClientId(OWNER));
            state.core_focus.raw = 1;
            state.key_grabs.push(KeyGrab {
                device_id: XI2_MASTER_KEYBOARD_DEVICE_ID,
                owner: ClientId(OWNER),
                grab_window: ROOT_WINDOW,
                keycode: KEY_2,
                modifiers: MOD4,
                owner_events,
                pointer_mode: 1,
                keyboard_mode: 1,
                via_xi2: true,
                xi2_mask: u32::try_from(xi2_keys).unwrap(),
            });
            (state, owner)
        }

        /// (evtype, event, child, event_x, event_y) of every XI2 key event.
        fn xi2_keys(peer: &mut UnixStream) -> Vec<(u16, u32, u32, i32, i32)> {
            let b = read_all_available(peer);
            let mut out = Vec::new();
            let mut off = 0;
            while off + 32 <= b.len() {
                let e = &b[off..];
                let len = u32::from_le_bytes(e[4..8].try_into().unwrap()) as usize;
                if e[0] == 35 {
                    let u32_at = |at: usize| u32::from_le_bytes(e[at..at + 4].try_into().unwrap());
                    let i32_at = |at: usize| i32::from_le_bytes(e[at..at + 4].try_into().unwrap());
                    out.push((
                        u16::from_le_bytes([e[8], e[9]]),
                        u32_at(24),
                        u32_at(28),
                        i32_at(40) >> 16,
                        i32_at(44) >> 16,
                    ));
                }
                off += 32 + len * 4;
            }
            out
        }

        fn press_plain(state: &mut ServerState, keycode: u8, mods: u16) {
            let mut backend = crate::backend::recording::RecordingBackend::default();
            let event = HostKeyEvent {
                root_x: OVER_B.0,
                root_y: OVER_B.1,
                state: mods,
                ..key_event(true, keycode)
            };
            let _ = key_event_fanout_to_state(state, &mut backend, event);
        }

        const SUPER: u8 = 133;
        const XI_PRESS: u16 = XI2_KEYPRESS_EVTYPE;

        /// V7 (owner_events=1): Super → `B`; activating `2` → root/`T`;
        /// `3` under the grab → `B`.
        #[test]
        fn v7_xi2_owner_events_walk_uses_xi2_selections() {
            let (mut state, mut owner) = setup_xi2(true);
            press_plain(&mut state, SUPER, 0);
            press_plain(&mut state, KEY_2, MOD4);
            press_plain(&mut state, KEY_3, MOD4);
            assert_eq!(
                xi2_keys(&mut owner),
                [
                    (XI_PRESS, B.0, 0, 200, 25),
                    (XI_PRESS, ROOT_WINDOW.0, T.0, 300, 375),
                    (XI_PRESS, B.0, 0, 200, 25),
                ]
            );
        }

        /// V8 (owner_events=0): Super → `B`; activating `2` and `3`
        /// under the grab → root/`T`.
        #[test]
        fn v8_xi2_no_owner_events_reports_on_grab_window() {
            let (mut state, mut owner) = setup_xi2(false);
            press_plain(&mut state, SUPER, 0);
            press_plain(&mut state, KEY_2, MOD4);
            press_plain(&mut state, KEY_3, MOD4);
            assert_eq!(
                xi2_keys(&mut owner),
                [
                    (XI_PRESS, B.0, 0, 200, 25),
                    (XI_PRESS, ROOT_WINDOW.0, T.0, 300, 375),
                    (XI_PRESS, ROOT_WINDOW.0, T.0, 300, 375),
                ]
            );
        }
    }

    /// A slave keyboard's own focus routes its XI2 key form; the core focus
    /// routes the master and core forms. Expected deliveries were measured on
    /// Xvfb 21.1.26 with XTestFakeKeyEvent (XTEST keyboard 5): client S
    /// selects slave 5, M selects XIAllMasterDevices, C selects core KeyPress.
    /// `WIN` (0,0 100x100) holds `CHILD` (10,10 50x50).
    mod slave_focus {
        use super::{event_window_fields::window, *};
        use crate::core_loop::xi1_focus::{
            FOCUS_FOLLOW_KEYBOARD, FOCUS_NONE, FOCUS_POINTER_ROOT, REVERT_TO_NONE, set_device_focus,
        };

        const WIN: ResourceId = ResourceId(0x0020_0001);
        const CHILD: ResourceId = ResourceId(0x0020_0002);
        const SLAVE: u16 = 5;
        const OUTSIDE: (i16, i16) = (500, 500);
        const IN_CHILD: (i16, i16) = (30, 30);
        const XI2_KEY_PRESS_BIT: u64 = 1 << 2;

        fn tree(pointer: (i16, i16)) -> ServerState {
            let mut state = ServerState::new();
            window(&mut state, WIN, ROOT_WINDOW, (0, 0, 100, 100, 0));
            window(&mut state, CHILD, WIN, (10, 10, 50, 50, 0));
            state.pointer_root = pointer;
            state
        }

        /// A client selecting core `core_mask` and, for `xi2_device`, XI2
        /// KeyPress on `window`.
        fn client(
            state: &mut ServerState,
            id: u32,
            window: ResourceId,
            core_mask: u32,
            xi2_device: Option<u16>,
        ) -> UnixStream {
            let peer = install_kf(state, id, window, core_mask, 0);
            if let Some(device) = xi2_device {
                let (index, _) = state.ensure_xi_input_client(window, ClientId(id));
                state.xi_input_clients.get_mut(&window).unwrap()[index]
                    .xi2_masks
                    .insert(device, XI2_KEY_PRESS_BIT);
                state.refresh_xi_client_selection_projection(ClientId(id));
            }
            peer
        }

        fn set_core_focus(state: &mut ServerState, raw: u32) {
            state.core_focus.raw = raw;
        }

        fn press_and_release(state: &mut ServerState) {
            let pointer = state.pointer_root;
            let mut backend = crate::backend::recording::RecordingBackend::default();
            for pressed in [true, false] {
                let event = HostKeyEvent {
                    origin: crate::core_loop::InputOrigin::XTest(SLAVE),
                    root_x: pointer.0,
                    root_y: pointer.1,
                    ..key_event(pressed, 38)
                };
                let _ = key_event_fanout_to_state(state, &mut backend, event);
            }
        }

        /// (type, deviceid, event, child) of each KeyPress received; core
        /// events report deviceid 0.
        fn presses(peer: &mut UnixStream) -> Vec<(u8, u16, u32, u32)> {
            let b = read_all_available(peer);
            let u16_at = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
            let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
            let mut out = Vec::new();
            let mut at = 0;
            while at + 32 <= b.len() {
                match b[at] & 0x7f {
                    35 => {
                        if u16_at(at + 8) == 2 {
                            out.push((35, u16_at(at + 10), u32_at(at + 24), u32_at(at + 28)));
                        }
                        at += 32 + 4 * u32_at(at + 4) as usize;
                    }
                    2 => {
                        out.push((2, 0, u32_at(at + 12), u32_at(at + 16)));
                        at += 32;
                    }
                    _ => at += 32,
                }
            }
            out
        }

        /// Probe A then B: the slave form waits for the slave's focus; the
        /// core focus moves only the master form.
        #[test]
        fn slave_form_follows_the_slave_focus_not_the_core_focus() {
            let mut state = tree(OUTSIDE);
            let mut s = client(&mut state, 1, WIN, 0, Some(SLAVE));
            let mut m = client(&mut state, 2, WIN, 0, Some(XI2_ALL_MASTER_DEVICES));
            set_core_focus(&mut state, WIN.0);
            press_and_release(&mut state);
            assert_eq!(presses(&mut s), vec![]);
            assert_eq!(presses(&mut m), vec![(35, 3, WIN.0, 0)]);

            set_core_focus(&mut state, FOCUS_POINTER_ROOT);
            set_device_focus(&mut state, SLAVE, WIN.0, REVERT_TO_NONE, 1);
            press_and_release(&mut state);
            assert_eq!(presses(&mut s), vec![(35, SLAVE, WIN.0, 0)]);
            assert_eq!(presses(&mut m), vec![]);
        }

        /// Probe B2 and D: core focus None still delivers the slave form; a
        /// slave focus None drops only the slave form.
        #[test]
        fn focus_none_drops_only_its_own_form() {
            let mut state = tree(OUTSIDE);
            let mut s = client(&mut state, 1, WIN, 0, Some(SLAVE));
            let mut m = client(&mut state, 2, WIN, 0, Some(XI2_ALL_MASTER_DEVICES));
            set_core_focus(&mut state, FOCUS_NONE);
            set_device_focus(&mut state, SLAVE, WIN.0, REVERT_TO_NONE, 1);
            press_and_release(&mut state);
            assert_eq!(presses(&mut s), vec![(35, SLAVE, WIN.0, 0)]);
            assert_eq!(presses(&mut m), vec![]);

            set_core_focus(&mut state, WIN.0);
            set_device_focus(&mut state, SLAVE, FOCUS_NONE, REVERT_TO_NONE, 2);
            press_and_release(&mut state);
            assert_eq!(presses(&mut s), vec![]);
            assert_eq!(presses(&mut m), vec![(35, 3, WIN.0, 0)]);
        }

        /// Probe E and F: with the pointer in `CHILD`, the slave walk stops
        /// at the slave selection on `CHILD` and the master walk goes on to
        /// the core selection on `WIN`, for a window and a FollowKeyboard
        /// slave focus alike.
        #[test]
        fn slave_and_master_walks_stop_independently() {
            for slave_focus in [WIN.0, FOCUS_FOLLOW_KEYBOARD] {
                let mut state = tree(IN_CHILD);
                let mut s = client(&mut state, 1, CHILD, 0, Some(SLAVE));
                let mut c = client(&mut state, 3, WIN, KEY_PRESS_MASK, None);
                set_core_focus(&mut state, WIN.0);
                set_device_focus(&mut state, SLAVE, slave_focus, REVERT_TO_NONE, 1);
                press_and_release(&mut state);
                assert_eq!(presses(&mut s), vec![(35, SLAVE, CHILD.0, 0)]);
                assert_eq!(presses(&mut c), vec![(2, 0, WIN.0, CHILD.0)]);
            }
        }
    }
}
