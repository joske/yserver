use crate::{
    access::{
        AccessMode, Decision, EventBatch, EventDescription, RequestOpcodes, ResourceKind,
        ResourceTarget,
    },
    backend::Backend,
    core_loop::{
        fanout::fanout_event_to_clients_with_receive,
        key_fanout::replay_frozen_key_to_focus,
        pointer_fanout::{PointerReplay, replay_frozen_pointer_event_to_state},
        process_request::{
            RequestOutcome, XI2_MAJOR_OPCODE, emit_x11_error,
            focus_pointer::emit_core_focus_transition, write_to_client,
        },
    },
    resources::ROOT_WINDOW,
    server::ServerState,
};
use log::debug;
use std::io;
use yserver_protocol::{
    x11,
    x11::{ClientId, RequestHeader, ResourceId, SequenceNumber},
};

pub(in crate::core_loop::process_request) fn grab_access_mode(
    any_sync: bool,
    force: bool,
) -> AccessMode {
    let mut mode = AccessMode::GRAB;
    if any_sync {
        mode = mode | AccessMode::FREEZE;
    }
    if force {
        mode = mode | AccessMode::FORCE;
    }
    mode
}

pub(super) fn handle_allow_events(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    // Core AllowEvents modes (X11 spec):
    //   0 AsyncPointer  1 SyncPointer   2 ReplayPointer
    //   3 AsyncKeyboard 4 SyncKeyboard  5 ReplayKeyboard
    //   6 AsyncBoth     7 SyncBoth
    let mode = header.data;
    if mode > 7 {
        return emit_x11_error(
            state,
            client_id,
            sequence,
            x11::error::BAD_VALUE,
            u32::from(mode),
            35,
        );
    }
    let time = body
        .get(0..4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    apply_allow_events(state, backend, client_id, sequence, mode, time)
}

/// One `AllowSome` state transition shared by core and XI2 AllowEvents.
#[derive(Debug, Clone, Copy)]
enum AllowSomeState {
    Thawed,
    FreezeNextEvent,
    ThawedBoth,
    FreezeBothNextEvent,
    ThawOthers,
    NotGrabbed,
}

/// Returns the timestamp represented by an active grab owned by the
/// requester, so AllowSome's bound never includes a foreign grab.
fn allow_some_device_grab_time(
    state: &ServerState,
    client_id: ClientId,
    device_id: u16,
) -> Option<u32> {
    use crate::xinput::XiDeviceRole;

    match state.xi_devices.role(device_id) {
        Some(XiDeviceRole::MasterPointer) => state
            .active_pointer_grab
            .filter(|grab| grab.owner == client_id)
            .map(|grab| grab.time),
        Some(XiDeviceRole::MasterKeyboard) => state
            .active_keyboard_grab
            .filter(|grab| grab.owner == client_id)
            .map(|_| state.last_keyboard_grab_time),
        Some(XiDeviceRole::SlavePointer) => state
            .xi2_pointer_grabs
            .get(&device_id)
            .filter(|grab| grab.owner == client_id)
            .map(|grab| grab.time),
        // Active keyboard and XI1 grab records do not retain grabTime. Do
        // not substitute their process-global last-grab timestamp: another
        // client's grab on a different device may have updated it.
        Some(XiDeviceRole::SlaveKeyboard) | None => None,
    }
}

/// Apply Xorg `AllowSome` admission and state transitions for one requested
/// device (`dix/events.c:1825-1926`). Returns the grabbed devices whose
/// transition permits stored-event cleanup and queued playback by the adapter.
fn apply_allow_some(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    device_id: u16,
    new_state: AllowSomeState,
    time: u32,
) -> Option<Vec<u16>> {
    use crate::{
        server::Xi1SyncState,
        xinput::{DEVICEID_MASTER_KEYBOARD, DEVICEID_MASTER_POINTER},
    };

    let has_client_grab = |device: u16| {
        state
            .xi1_active_grabs
            .get(&device)
            .is_some_and(|grab| grab.owner == client_id)
            || state
                .xi2_pointer_grabs
                .get(&device)
                .is_some_and(|grab| grab.owner == client_id)
            || state
                .xi2_keyboard_grabs
                .get(&device)
                .is_some_and(|grab| grab.owner == client_id)
            || (device == DEVICEID_MASTER_POINTER
                && state
                    .active_pointer_grab
                    .is_some_and(|grab| grab.owner == client_id))
            || (device == DEVICEID_MASTER_KEYBOARD
                && state
                    .active_keyboard_grab
                    .is_some_and(|grab| grab.owner == client_id))
    };
    let grabbed_devices: Vec<u16> = state
        .xi_devices
        .devices()
        .iter()
        .map(|device| device.id)
        .filter(|device| has_client_grab(*device))
        .collect();
    let mut grab_time = allow_some_device_grab_time(state, client_id, device_id);
    for other_id in grabbed_devices
        .iter()
        .copied()
        .filter(|id| *id != device_id)
    {
        if let Some(other_grab_time) = allow_some_device_grab_time(state, client_id, other_id) {
            grab_time = match grab_time {
                None => Some(other_grab_time),
                Some(current)
                    if crate::core_loop::xi1_focus::time_after(other_grab_time, current) =>
                {
                    Some(other_grab_time)
                }
                bound => bound,
            };
        }
    }
    let mut now = state.timestamp_now().max(state.xi1_last_input_time);
    if let Some(bound) = grab_time
        && crate::core_loop::xi1_focus::time_after(bound, now)
    {
        now = bound;
    }
    if time != 0
        && (crate::core_loop::xi1_focus::time_after(time, now)
            || grab_time.is_some_and(|bound| crate::core_loop::xi1_focus::time_after(bound, time)))
    {
        debug!(
            "client {} #{} AllowSome ignored (time {time} outside [{grab_time:?}, {now}])",
            client_id.0, sequence.0
        );
        return None;
    }

    let this_grabbed = crate::core_loop::pointer_fanout::xi1_device_grab_owner(state, device_id)
        == Some(client_id);
    let this_sync = state
        .xi1_frozen
        .get(&device_id)
        .map_or(Xi1SyncState::Thawed, |freeze| freeze.state);
    let this_synced = state
        .xi1_frozen
        .get(&device_id)
        .and_then(|freeze| freeze.other)
        == Some(client_id);
    if !((this_grabbed && this_sync >= Xi1SyncState::FrozenNoEvent) || this_synced) {
        debug!(
            "client {} #{} AllowSome no-op (device={device_id} grabbed={this_grabbed} state={this_sync:?} synced={this_synced})",
            client_id.0, sequence.0
        );
        return None;
    }

    let others_frozen = grabbed_devices.iter().any(|other_id| {
        *other_id != device_id
            && state
                .xi1_frozen
                .get(other_id)
                .is_some_and(|freeze| freeze.state >= Xi1SyncState::FrozenNoEvent)
    });

    let mut affected = Vec::new();
    let mut all_devices: Vec<u16> = state
        .xi_devices
        .devices()
        .iter()
        .map(|device| device.id)
        .collect();
    for frozen_id in state.xi1_frozen.keys().copied() {
        if !all_devices.contains(&frozen_id) {
            all_devices.push(frozen_id);
        }
    }

    match new_state {
        AllowSomeState::Thawed => {
            if this_grabbed {
                state.xi1_frozen.entry(device_id).or_default().state = Xi1SyncState::Thawed;
                affected.push(device_id);
            }
            if this_synced {
                state.xi1_frozen.entry(device_id).or_default().other = None;
            }
        }
        AllowSomeState::FreezeNextEvent => {
            if !this_grabbed {
                return None;
            }
            let freeze = state.xi1_frozen.entry(device_id).or_default();
            freeze.state = Xi1SyncState::FreezeNextEvent;
            if this_synced {
                freeze.other = None;
            }
            affected.push(device_id);
        }
        AllowSomeState::ThawedBoth | AllowSomeState::FreezeBothNextEvent => {
            if !others_frozen {
                return None;
            }
            let next_state = if matches!(new_state, AllowSomeState::ThawedBoth) {
                Xi1SyncState::Thawed
            } else {
                Xi1SyncState::FreezeBothNextEvent
            };
            for affected_id in &grabbed_devices {
                state.xi1_frozen.entry(*affected_id).or_default().state = next_state;
                affected.push(*affected_id);
            }
            for other_id in &all_devices {
                if let Some(freeze) = state.xi1_frozen.get_mut(other_id)
                    && freeze.other == Some(client_id)
                {
                    freeze.other = None;
                }
            }
        }
        AllowSomeState::ThawOthers => {
            if !others_frozen {
                return None;
            }
            for affected_id in &grabbed_devices {
                if *affected_id == device_id {
                    continue;
                }
                state.xi1_frozen.entry(*affected_id).or_default().state = Xi1SyncState::Thawed;
                affected.push(*affected_id);
            }
            for other_id in &all_devices {
                if *other_id == device_id {
                    continue;
                }
                if let Some(freeze) = state.xi1_frozen.get_mut(other_id)
                    && freeze.other == Some(client_id)
                {
                    freeze.other = None;
                }
            }
        }
        AllowSomeState::NotGrabbed => {
            if !this_grabbed || this_sync != Xi1SyncState::FrozenWithEvent {
                return None;
            }
            state.xi1_frozen.entry(device_id).or_default().state = Xi1SyncState::Thawed;
            if this_synced {
                state.xi1_frozen.entry(device_id).or_default().other = None;
            }
            affected.push(device_id);
        }
    }

    Some(affected)
}

/// Map an XI2 per-device mode to the equivalent core wrapper mode. Paired
/// modes retain the requested master as `thisDev` and are handled directly
/// as `AllowSomeState` by the XI2 adapter. Touch modes and unknown modes are
/// unsupported → `None` (no-op).
/// XI2 mode constants per `X11/extensions/XI2.h`: AsyncDevice=0,
/// SyncDevice=1, ReplayDevice=2, AsyncPairedDevice=3, AsyncPair=4,
/// SyncPair=5.
pub(super) fn xi2_allow_mode_to_core(xi2_mode: u8, kbd: bool) -> Option<u8> {
    // Core modes: 0 AsyncPointer 1 SyncPointer 2 ReplayPointer
    //             3 AsyncKeyboard 4 SyncKeyboard 5 ReplayKeyboard
    //             6 AsyncBoth 7 SyncBoth
    Some(match xi2_mode {
        0 => u8::from(kbd) * 3,     // XIAsyncDevice  → Async{Pointer,Keyboard}
        1 => 1 + u8::from(kbd) * 3, // XISyncDevice   → Sync{Pointer,Keyboard}
        2 => 2 + u8::from(kbd) * 3, // XIReplayDevice → Replay{Pointer,Keyboard}
        3..=5 => return None,       // paired modes retain the requested device
        _ => return None,           // XIAcceptTouch / XIRejectTouch / unknown
    })
}

/// XI2 AllowEvents on a slave uses that exact device's `AllowSome` state.
pub(super) fn apply_xi2_allow_events_for_slave(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    device_id: u16,
    xi_mode: u8,
    time: u32,
) -> io::Result<RequestOutcome> {
    use crate::server::Xi1SyncState;

    let new_state = match xi_mode {
        0 => AllowSomeState::Thawed,
        1 => AllowSomeState::FreezeNextEvent,
        2 => AllowSomeState::NotGrabbed,
        _ => return Ok(RequestOutcome::Handled),
    };
    let Some(affected_devices) =
        apply_allow_some(state, client_id, sequence, device_id, new_state, time)
    else {
        return Ok(RequestOutcome::Handled);
    };

    if xi_mode == 2 {
        let stored = state
            .xi1_frozen
            .get_mut(&device_id)
            .and_then(|freeze| freeze.stored.take());
        state.xi1_frozen.entry(device_id).or_default().state = Xi1SyncState::Thawed;
        if let Some(crate::server::QueuedInputEvent::HostPointer(event)) = stored {
            // Capture the frozen device and its grab window before removing
            // the passive grab; replay uses both to select the Xorg pass and
            // the strict-below replay floor.
            let replay = state
                .xi2_pointer_grabs
                .get(&device_id)
                .filter(|grab| grab.owner == client_id)
                .map(|grab| PointerReplay {
                    device: device_id,
                    grab_window: grab.grab_window,
                })
                .or_else(|| {
                    state
                        .xi1_active_grabs
                        .get(&device_id)
                        .map(|grab| PointerReplay {
                            device: device_id,
                            grab_window: grab.grab_window,
                        })
                })
                .or_else(|| {
                    state
                        .active_pointer_grab
                        .filter(|grab| grab.owner == client_id)
                        .map(|grab| PointerReplay {
                            device: device_id,
                            grab_window: grab.grab_window,
                        })
                })
                .expect("a frozen pointer event retains its slave grab window");
            if let Some(grab) = state.xi2_pointer_grabs.get(&device_id)
                && grab.owner == client_id
            {
                state.xi2_pointer_grabs.remove(&device_id);
                state.reattach_xi2_slave(device_id);
            }
            let xid_map = backend.xid_map().clone();
            let _dropped =
                replay_frozen_pointer_event_to_state(state, backend, &xid_map, event, replay);
        } else if let Some(crate::server::QueuedInputEvent::HostKeyTransition(
            event,
            master_transition_accepted,
            synthetic_repeat,
        )) = stored
        {
            if state
                .xi2_keyboard_grabs
                .get(&device_id)
                .is_some_and(|grab| grab.owner == client_id)
            {
                state.xi2_keyboard_grabs.remove(&device_id);
                state.reattach_xi2_slave(device_id);
            }
            let _dropped =
                crate::core_loop::key_fanout::replay_frozen_key_to_focus_after_transition(
                    state,
                    event,
                    master_transition_accepted,
                    synthetic_repeat,
                );
        } else if let Some(crate::server::QueuedInputEvent::HostKey(event)) = stored {
            if state
                .xi2_keyboard_grabs
                .get(&device_id)
                .is_some_and(|grab| grab.owner == client_id)
            {
                state.xi2_keyboard_grabs.remove(&device_id);
                state.reattach_xi2_slave(device_id);
            }
            let _dropped = crate::core_loop::key_fanout::replay_frozen_key_to_focus(state, event);
        }
    } else {
        for id in affected_devices {
            if crate::core_loop::pointer_fanout::xi1_device_grab_owner(state, id) == Some(client_id)
                && let Some(freeze) = state.xi1_frozen.get_mut(&id)
            {
                freeze.stored = None;
            }
        }
    }
    let xid_map = backend.xid_map().clone();
    crate::core_loop::pointer_fanout::xi1_compute_freezes(state, backend, &xid_map);
    debug!(
        "client {} #{} XIAllowEvents slave device={} mode={}",
        client_id.0, sequence.0, device_id, xi_mode
    );
    Ok(RequestOutcome::Handled)
}

/// Apply XI2 paired modes to the requested master, preserving `AllowSome`'s
/// master-device admission and draining playback only after a real transition.
pub(super) fn apply_xi2_allow_events_for_master_paired(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    device_id: u16,
    xi_mode: u8,
    time: u32,
) -> io::Result<RequestOutcome> {
    let new_state = match xi_mode {
        3 => AllowSomeState::ThawOthers,
        4 => AllowSomeState::ThawedBoth,
        5 => AllowSomeState::FreezeBothNextEvent,
        _ => return Ok(RequestOutcome::Handled),
    };
    let Some(affected_devices) =
        apply_allow_some(state, client_id, sequence, device_id, new_state, time)
    else {
        return Ok(RequestOutcome::Handled);
    };
    for id in affected_devices {
        if crate::core_loop::pointer_fanout::xi1_device_grab_owner(state, id) == Some(client_id)
            && let Some(freeze) = state.xi1_frozen.get_mut(&id)
        {
            freeze.stored = None;
        }
    }
    let xid_map = backend.xid_map().clone();
    crate::core_loop::pointer_fanout::xi1_compute_freezes(state, backend, &xid_map);
    debug!(
        "client {} #{} XIAllowEvents paired master device={} mode={}",
        client_id.0, sequence.0, device_id, xi_mode
    );
    Ok(RequestOutcome::Handled)
}

/// Run core AllowEvents through the shared Xorg `AllowSome` transition
/// (`dix/events.c:1825`), then apply the existing master-device replay and
/// queued-playback handling for transitions that the routine admitted.
pub(super) fn apply_allow_events(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    mode: u8,
    time: u32,
) -> io::Result<RequestOutcome> {
    debug!(
        "client {} #{} AllowEvents mode={} frozen_pointer={} frozen_keyboard={}",
        client_id.0,
        sequence.0,
        mode,
        state
            .xi1_frozen
            .get(&crate::xinput::DEVICEID_MASTER_POINTER)
            .is_some_and(|f| f.stored.is_some()),
        state
            .xi1_frozen
            .get(&crate::xinput::DEVICEID_MASTER_KEYBOARD)
            .is_some_and(|f| f.stored.is_some()),
    );

    let dev_ptr = crate::xinput::DEVICEID_MASTER_POINTER;
    let dev_kbd = crate::xinput::DEVICEID_MASTER_KEYBOARD;
    let dev_this = if matches!(mode, 0..=2) {
        dev_ptr
    } else {
        dev_kbd
    };
    let grab_owner_of = |state: &ServerState, dev: u16| -> Option<ClientId> {
        crate::core_loop::pointer_fanout::xi1_device_grab_owner(state, dev)
    };
    let new_state = match mode {
        0 | 3 => AllowSomeState::Thawed,
        1 | 4 => AllowSomeState::FreezeNextEvent,
        2 | 5 => AllowSomeState::NotGrabbed,
        6 => AllowSomeState::ThawedBoth,
        7 => AllowSomeState::FreezeBothNextEvent,
        _ => return Ok(RequestOutcome::Handled),
    };
    let Some(affected_devices) =
        apply_allow_some(state, client_id, sequence, dev_this, new_state, time)
    else {
        return Ok(RequestOutcome::Handled);
    };
    let pointer_replay = mode == 2;
    let keyboard_replay = mode == 5;
    // Both transitions also affect XI1/XI2 slave grabs. Drop their stored
    // event slots only when this client's grab was among the admitted changes;
    // the master pointer/keyboard slots are handled below for Replay support.
    for affected_id in affected_devices {
        if affected_id != dev_ptr
            && affected_id != dev_kbd
            && grab_owner_of(state, affected_id) == Some(client_id)
            && let Some(freeze) = state.xi1_frozen.get_mut(&affected_id)
        {
            freeze.stored = None;
        }
    }

    // Withheld pointer events. The activating press of a sync passive
    // grab was already delivered to the grab owner — only Replay
    // re-delivers it (to the natural target, grab bypassed); the
    // async/sync releases just drop it. The QUEUE (events that arrived
    // during the freeze, delivered to nobody) plays through the normal
    // pipeline on every pointer-side release — Xorg
    // PlayReleasedEvents; with the grab still active they route to
    // the grab owner.
    let pointer_side = matches!(mode, 0 | 1 | 2 | 6 | 7);
    let pointer_grabbed = grab_owner_of(state, dev_ptr) == Some(client_id);
    let frozen_pointer = if pointer_side && pointer_grabbed {
        state
            .xi1_frozen
            .get_mut(&dev_ptr)
            .and_then(|f| f.stored.take())
    } else {
        None
    };
    // NOT_GRABBED (Replay) deactivates a frozen-with-event grab on
    // this device — passive AND explicit (Xorg dix/events.c:1898 calls
    // DeactivateGrab regardless of grab kind). Async/Sync keep the
    // grab until the natural button release. Without the explicit
    // branch a GrabPointer(GrabModeSync) replays the frozen event but
    // stays active → user-visible stuck grab.
    let pointer_has_event = frozen_pointer.is_some();
    let replay_context = (pointer_replay && pointer_has_event)
        .then(|| {
            state
                .active_pointer_grab
                .filter(|grab| grab.passive || grab.owner == client_id)
                .map(|grab| PointerReplay {
                    device: dev_ptr,
                    grab_window: grab.grab_window,
                })
                .or_else(|| {
                    state
                        .xi1_active_grabs
                        .get(&dev_ptr)
                        .map(|grab| PointerReplay {
                            device: dev_ptr,
                            grab_window: grab.grab_window,
                        })
                })
        })
        .flatten();
    if pointer_replay && state.active_pointer_grab.is_some_and(|grab| grab.passive) {
        // Xorg `DeactivatePointerGrab` → `DoEnterLeaveEvents(grab
        // window → sprite, NotifyUngrab)` (dix/events.c:1711): mirror
        // the activation chain emitted in pointer_fanout so the client's
        // crossing state rebalances. The subsequent replay (below)
        // re-delivers the press to the natural target, matching Xorg's
        // ungrab-crossings-then-replayed-press order. Shared with the XI1
        // ReplayThisDevice path.
        deactivate_passive_pointer_grab_crossings(state);
    } else if pointer_replay
        && pointer_has_event
        && state
            .active_pointer_grab
            .is_some_and(|g| g.owner == client_id)
    {
        deactivate_core_pointer_grab(state, backend, client_id);
    }

    let keyboard_side = matches!(mode, 3..=7);
    let keyboard_grabbed = grab_owner_of(state, dev_kbd) == Some(client_id);
    let frozen_keyboard = if keyboard_side && keyboard_grabbed {
        state
            .xi1_frozen
            .get_mut(&dev_kbd)
            .and_then(|f| f.stored.take())
    } else {
        None
    };
    // The activating core key was already delivered to the grab owner. Its
    // parallel XI1 form can be pending from the device enqueue path; Sync
    // must not replay it and consume the allowance intended for the next
    // physical key event.
    if mode == 4
        && let Some(
            crate::server::QueuedInputEvent::HostKey(event)
            | crate::server::QueuedInputEvent::HostKeyTransition(event, _, _),
        ) = frozen_keyboard.as_ref()
    {
        let press_evcode =
            crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET;
        if let Some(index) = state.sync_pending.iter().position(|pending| {
            pending.device == dev_kbd
                && matches!(&pending.event, crate::server::QueuedInputEvent::Xi1Routed(q)
                    if q.evcode == press_evcode && q.detail == event.keycode && q.time == event.time)
        }) {
            state.sync_pending.remove(index);
        }
    }
    // GH #59: a synchronous passive key grab's activating press is
    // recorded in BOTH the unified activating slot (`Xi1Freeze::stored`,
    // taken above) AND the XI1 pending queue. Xorg's ComputeFreezes replays the stored
    // activating event only for Replay*, never for Sync*
    // (dix/events.c:1320-1370). On SyncKeyboard, drop that duplicate
    // queued XI1 DeviceKeyPress so the closing `xi1_compute_freezes`
    // doesn't replay the grab's own already-delivered press — that
    // replay would trip FreezeNextEvent → FrozenWithEvent, consuming the
    // SyncKeyboard allowance meant for the next *physical* event and
    // withholding the terminating release (sxhkd's dead keyboard).
    if keyboard_replay
        && state
            .active_keyboard_grab
            .is_some_and(|g| g.owner == client_id)
    {
        let is_passive = matches!(
            state.active_keyboard_grab.map(|g| g.source),
            Some(crate::server::ActiveKeyboardGrabSource::PassiveKey { .. })
        );
        let kbd_has_event = frozen_keyboard.is_some()
            || state
                .sync_pending
                .iter()
                .any(|pending| pending.device == dev_kbd);
        if is_passive {
            state.active_keyboard_grab = None;
        } else if kbd_has_event {
            // Explicit GrabKeyboard(GrabModeSync): deactivate on replay
            // too (Xorg NOT_GRABBED → DeactivateGrab), emitting the
            // FocusOut(NotifyUngrab) chain. Else the grab stays stuck.
            deactivate_core_keyboard_grab(state, client_id);
        }
    }

    if pointer_replay
        && let Some(crate::server::QueuedInputEvent::HostPointer(event)) = frozen_pointer
    {
        // Snapshot the xid_map so we can release the immutable
        // borrow on `backend` before pointer_event_fanout_to_state
        // mutates `state`. The map is small (a few hundred entries)
        // and AllowEvents-replay is rare, so the clone is cheap
        // compared to the wire writes the fanout produces.
        let xid_map = backend.xid_map().clone();
        // Deliver core and XI2 device events to the natural target on
        // replay, but do not regenerate XI_RawButtonPress: raw events
        // describe physical input and were delivered before the grab froze.
        // The XI2 freeze-filter at pointer_fanout.rs:309-316 (cinnamon
        // aea9b0f) restricts XI2 press to the grab owner ONLY
        // during sync-passive-grab freeze; the natural target
        // never received XI2 during the freeze. Trace evidence
        // from MATE on silence (2026-05-28): marco activates
        // passive grab on the panel, AllowEvents fires, mate-panel
        // (only XI2 mask, no core mask) saw the queued release
        // but no press → menu clicks dead.
        let replay = replay_context.expect("a core frozen pointer event retains its grab window");
        let _dropped =
            replay_frozen_pointer_event_to_state(state, backend, &xid_map, event, replay);
    }
    if keyboard_replay
        && let Some(crate::server::QueuedInputEvent::HostKeyTransition(
            event,
            master_transition_accepted,
            synthetic_repeat,
        )) = frozen_keyboard
    {
        let _dropped = crate::core_loop::key_fanout::replay_frozen_key_to_focus_after_transition(
            state,
            event,
            master_transition_accepted,
            synthetic_repeat,
        );
    } else if keyboard_replay
        && let Some(crate::server::QueuedInputEvent::HostKey(event)) = frozen_keyboard
    {
        let _dropped = replay_frozen_key_to_focus(state, event);
    }
    // ComputeFreezes: replay the per-device XI1 queues + withheld
    // core keys now that the sync states changed (Xorg has ONE
    // AllowSome for both protocols).
    let xid_map = backend.xid_map().clone();
    crate::core_loop::pointer_fanout::xi1_compute_freezes(state, backend, &xid_map);
    Ok(RequestOutcome::Handled)
}

/// Core pointer-grab event mask: ButtonPress..KeymapState — X.h
/// `PointerGrabMask`. Requests selecting bits outside this set get
/// `BadValue` (Xorg `ProcGrabPointer` / `ProcGrabButton` /
/// `ProcChangeActivePointerGrab`).
const POINTER_GRAB_MASK: u32 = 0x7FFC;
/// X.h `AnyModifier` — wire encoding 1<<15.
const ANY_MODIFIER: u16 = 0x8000;
/// X.h `AllModifiersMask` — Shift..Mod5, the 8 real modifier bits.
/// `modifiers` values outside this (other than `AnyModifier`) get
/// `BadValue` (Xorg `CheckGrabValues`).
const ALL_MODIFIERS_MASK: u16 = 0x00FF;

pub(super) fn handle_grab_pointer(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    let mut status: u8 = 0;
    // Logged with the grab result so an input trace shows whether the
    // client asked for pointer confinement at all — SDL's relative-mouse
    // mode passes its own window as confine_to (#99).
    let mut logged_grab_window = ResourceId(0);
    let mut logged_confine_to = ResourceId(0);
    if body.len() >= 20 {
        // GrabPointer wire shape: header opcode/data/length, then
        // window(4) event-mask(2) pointer-mode(1) keyboard-mode(1)
        // confine-to(4) cursor(4) time(4). The `owner_events` BOOL
        // lives in the request header's `data` byte (header.data),
        // not in the body.
        let owner_events = header.data != 0;
        let grab_window = ResourceId(u32::from_le_bytes([body[0], body[1], body[2], body[3]]));
        let event_mask = u16::from_le_bytes([body[4], body[5]]);
        let confine_to = ResourceId(u32::from_le_bytes([body[8], body[9], body[10], body[11]]));
        let cursor = ResourceId(u32::from_le_bytes([body[12], body[13], body[14], body[15]]));
        let time = u32::from_le_bytes([body[16], body[17], body[18], body[19]]);
        logged_grab_window = grab_window;
        logged_confine_to = confine_to;
        // Validation, in Xorg's order (ProcGrabPointer → GrabDevice):
        // eventMask → confine_to lookup → keyboard/pointer mode →
        // owner_events → grab_window lookup → cursor lookup.
        if u32::from(event_mask) & !POINTER_GRAB_MASK != 0 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(event_mask),
                26,
            );
        }
        if confine_to.0 != 0 && state.resources.window(confine_to).is_none() {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_WINDOW,
                confine_to.0,
                26,
            );
        }
        if confine_to.0 != 0
            && let Err((code, bad_value)) = super::validate_resource_access(
                state,
                client_id,
                ResourceTarget {
                    owner: None,
                    id: confine_to,
                    kind: ResourceKind::Window,
                    creation: None,
                },
                AccessMode::SET_ATTR,
                RequestOpcodes::for_request(header),
            )
        {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 26);
        }
        if body[7] > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(body[7]),
                26,
            );
        }
        if body[6] > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(body[6]),
                26,
            );
        }
        if header.data > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(header.data),
                26,
            );
        }
        if state.resources.window(grab_window).is_none() {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_WINDOW,
                grab_window.0,
                26,
            );
        }
        if let Err((code, bad_value)) = super::validate_resource_access(
            state,
            client_id,
            ResourceTarget {
                owner: None,
                id: grab_window,
                kind: ResourceKind::Window,
                creation: None,
            },
            AccessMode::SET_ATTR,
            RequestOpcodes::for_request(header),
        ) {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 26);
        }
        if cursor.0 != 0 && !state.resources.cursor_exists(cursor) {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_CURSOR,
                cursor.0,
                26,
            );
        }
        if cursor.0 != 0
            && let Err((code, bad_value)) = super::validate_resource_access(
                state,
                client_id,
                ResourceTarget {
                    owner: None,
                    id: cursor,
                    kind: ResourceKind::Cursor,
                    creation: None,
                },
                AccessMode::USE,
                RequestOpcodes::for_request(header),
            )
        {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 26);
        }
        // Xorg dix/events.c:5283 checks after cursor access and before GrabSuccess.
        let access_request = RequestOpcodes::for_request(header);
        if let Decision::Deny(error) = state.check_device(
            client_id,
            crate::xinput::DEVICEID_MASTER_POINTER,
            grab_access_mode(body[6] == 0 || body[7] == 0, cursor.0 != 0),
            Some(access_request),
        ) {
            return crate::core_loop::process_request::emit_device_access_denial(
                state,
                client_id,
                sequence,
                access_request,
                error,
            );
        }
        // Grab status, in Xorg GrabDevice's check order (X.h values:
        // GrabSuccess 0, AlreadyGrabbed 1, GrabInvalidTime 2,
        // GrabNotViewable 3, GrabFrozen 4). Failure leaves all grab
        // state untouched.
        let now = state
            .timestamp_now()
            .max(state.xi1_last_input_time)
            .max(state.last_pointer_grab_time);
        let viewable = state
            .resources
            .window(grab_window)
            .is_some_and(|w| w.map_state == crate::resources::MapState::Viewable);
        let confine_viewable = confine_to.0 == 0
            || state
                .resources
                .window(confine_to)
                .is_some_and(|w| w.map_state == crate::resources::MapState::Viewable);
        // Xorg `GrabDevice` (dix/events.c:5289): a grab of another type
        // (here XI2), even the client's own, is AlreadyGrabbed too.
        let grabbed_by_other = state
            .active_pointer_grab
            .is_some_and(|grab| grab.owner != client_id || grab.via_xi2);
        // Frozen on behalf of another client's grab on the paired
        // device (Xorg: sync.frozen && sync.other && !SameClient).
        let frozen_by_other = state
            .xi1_frozen
            .get(&crate::xinput::DEVICEID_MASTER_POINTER)
            .is_some_and(|f| f.frozen() && f.other.is_some_and(|c| c != client_id));
        if grabbed_by_other {
            status = 1; // AlreadyGrabbed
        } else if !viewable || !confine_viewable {
            status = 3; // GrabNotViewable
        } else if time != 0
            && (crate::core_loop::xi1_focus::time_after(state.last_pointer_grab_time, time)
                || crate::core_loop::xi1_focus::time_after(time, now))
        {
            status = 2; // GrabInvalidTime
        } else if frozen_by_other {
            status = 4; // GrabFrozen
        } else {
            let prev_grab = state.active_pointer_grab.filter(|g| g.owner == client_id);
            state.set_pointer_grab(crate::server::ActivePointerGrab {
                owner: client_id,
                grab_window,
                event_mask,
                cursor,
                time: if time == 0 { now } else { time },
                owner_events,
                via_xi2: false,
                implicit: false,
                passive: false,
                xi2_mask: 0,
            });
            state.last_pointer_grab_time = if time == 0 { now } else { time };
            // Core↔XI bridge (Xorg has ONE deviceGrab per device): a core
            // sync grab freezes the device's XI1 event stream too — XTS
            // XAllowDeviceEvents-3 freezes via XGrabPointer(GrabModeSync)
            // and thaws via XAllowDeviceEvents. body[6]=pointer_mode,
            // body[7]=keyboard_mode (0 = GrabModeSync).
            crate::core_loop::pointer_fanout::xi1_check_grab_for_syncs(
                state,
                crate::xinput::DEVICEID_MASTER_POINTER,
                client_id,
                body[6] == 0,
                body[7] == 0,
            );
            // Xorg ActivatePointerGrab: DoEnterLeaveEvents(oldWin →
            // grab window, NotifyGrab), where oldWin is the prior
            // grab's window when re-grabbing, else the pointer window.
            // marco's title-bar popup and GTK3 menus key off these. A
            // re-grab's chain goes through the replaced grab.
            let from_win = prev_grab.map_or_else(
                || crate::core_loop::key_fanout::deepest_window_at_pointer(state),
                |g| g.grab_window,
            );
            emit_pointer_grab_chain_under(state, from_win, grab_window, 1, prev_grab);
            // ConfineCursorToWindow: record the confinement and pull
            // the pointer inside the confine window if it is outside.
            state.pointer_confine_to = confine_to;
            confine_pointer_now(state, backend);
            // Xorg ActivatePointerGrab installs the grab's cursor on the
            // displayed sprite for the grab's duration (ImageMagick
            // `import` grabs with a crosshair — #90). `cursor == None`
            // (xid 0) means "no override"; per-window cursors show
            // through. A re-grab by the same client with a new cursor
            // replaces the override here. Resolved to a host cursor
            // handle the same way XIChangeCursor does.
            if cursor.0 == 0 {
                let _ = backend.set_grab_cursor(None, None);
            } else if let Some(host) = state.resources.cursor_host_xid(cursor) {
                let _ = backend.set_grab_cursor(None, Some(host));
            }
        }
    }
    debug!(
        "client {} #{} GrabPointer status={status} window={:#x} confine_to={:#x}",
        client_id.0, sequence.0, logged_grab_window.0, logged_confine_to.0
    );
    let Some(client) = state.clients.get_mut(&client_id.0) else {
        return Ok(RequestOutcome::Handled);
    };
    let byte_order = client.byte_order;
    let mut buf: Vec<u8> = Vec::with_capacity(32);
    x11::write_grab_reply(&mut buf, byte_order, sequence, status)?;
    Ok(write_to_client(client, client_id, &buf))
}

pub(super) fn handle_ungrab_pointer(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    // Xorg ProcUngrabPointer: deactivate only when the request time is
    // neither LATER than the current time nor EARLIER than the
    // last-grab time, AND the active grab belongs to this client.
    let time = body
        .get(0..4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let now = state
        .timestamp_now()
        .max(state.xi1_last_input_time)
        .max(state.last_pointer_grab_time);
    if time != 0
        && (crate::core_loop::xi1_focus::time_after(time, now)
            || crate::core_loop::xi1_focus::time_after(state.last_pointer_grab_time, time))
    {
        debug!(
            "client {} #{} UngrabPointer ignored (time {time} outside [{}, {now}])",
            client_id.0, sequence.0, state.last_pointer_grab_time
        );
        return Ok(RequestOutcome::Handled);
    }
    let held_by_client = state
        .active_pointer_grab
        .is_some_and(|grab| grab.owner == client_id);
    if !held_by_client {
        debug!(
            "client {} #{} UngrabPointer ignored (no grab held by client)",
            client_id.0, sequence.0
        );
        return Ok(RequestOutcome::Handled);
    }
    deactivate_core_pointer_grab(state, backend, client_id);
    // Xorg `DeactivatePointerGrab` ends in `ComputeFreezes`
    // (`../xserver/dix/events.c:1721`): input queued behind the dying
    // grab's freeze is processed now, not at the next unrelated thaw.
    let xid_map = backend.xid_map().clone();
    crate::core_loop::pointer_fanout::xi1_compute_freezes(state, backend, &xid_map);
    debug!("client {} #{} UngrabPointer", client_id.0, sequence.0);
    Ok(RequestOutcome::Handled)
}

/// Tear down the active core pointer grab held by `client_id` —
/// shared by UngrabPointer and the unmap/destroy deactivation path
/// (Xorg `DeactivateGrab` reached from `DeleteWindowFromAnyEvents`).
/// Passive-grab NOT_GRABBED (Replay) teardown: clear the active passive
/// pointer grab and emit the `NotifyUngrab` crossing chain (grab window
/// → sprite), mirroring the activation chain from pointer_fanout. Does
/// NOT release any core↔XI grab bridge — the Replay path deliberately
/// omits `xi1_core_grab_bridge_release` (Xorg re-checks device grabs on
/// the replayed event). Shared by `apply_allow_events` and the XI1
/// ReplayThisDevice path.
pub(super) fn deactivate_passive_pointer_grab_crossings(state: &mut ServerState) {
    let prev_grab = state.active_pointer_grab.filter(|grab| grab.passive);
    let prev_grab_window = prev_grab.map(|grab| grab.grab_window);
    state.clear_pointer_grab();
    state.pointer_confine_to = ResourceId(0);
    // Xorg DeactivatePointerGrab clears every `sync.other` held on the
    // dying grab's behalf: a keyboard frozen by the button grab's sync
    // keyboard mode thaws with it, or it stays frozen with no grab left
    // to AllowEvents it.
    // A core passive grab freezes the master pointer and holds its
    // paired master keyboard (`xi1_check_grab_for_syncs`).
    if let Some(grab) = prev_grab
        && let Some(paired) = crate::core_loop::pointer_fanout::xi1_other_input_device(
            state,
            crate::xinput::DEVICEID_MASTER_POINTER,
        )
        && let Some(kbd) = state.xi1_frozen.get_mut(&paired)
        && kbd.other == Some(grab.owner)
    {
        kbd.other = None;
    }
    if let Some(prev) = prev_grab_window {
        let to_win = crate::core_loop::key_fanout::deepest_window_at_pointer(state);
        emit_core_pointer_grab_chain(state, prev, to_win, 2); // NotifyUngrab
    }
}

pub(super) fn deactivate_core_pointer_grab(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
) {
    state.pointer_confine_to = ResourceId(0);
    let prev_grab_window = state
        .active_pointer_grab
        .filter(|g| g.owner == client_id)
        .map(|g| g.grab_window);
    state.clear_pointer_grab();
    state
        .xi1_frozen
        .entry(crate::xinput::DEVICEID_MASTER_POINTER)
        .or_default()
        .stored = None;
    // Xorg DeactivatePointerGrab reverts the sprite from the grab
    // cursor back to the per-window/default cursor. Clearing an
    // override that was never set is a cheap no-op.
    let _ = backend.set_grab_cursor(None, None);
    // Core↔XI bridge: release any XI1-side hold the core grab placed.
    crate::core_loop::pointer_fanout::xi1_core_grab_bridge_release(
        state,
        crate::xinput::DEVICEID_MASTER_POINTER,
        client_id,
    );
    if let Some(prev) = prev_grab_window {
        // Xorg DeactivatePointerGrab: DoEnterLeaveEvents(grab window
        // → pointer window, NotifyUngrab).
        let to_win = crate::core_loop::key_fanout::deepest_window_at_pointer(state);
        emit_core_pointer_grab_chain(state, prev, to_win, 2);
    }
}

/// Pull the pointer inside the current confinement rectangle when it
/// sits outside — Xorg `ConfineCursorToWindow` → `CheckPhysLimits`
/// (the warp generates motion/crossing events through the normal
/// input path). Used at grab activation and when the confine window
/// moves/resizes.
pub(crate) fn confine_pointer_now(state: &mut ServerState, backend: &mut dyn Backend) {
    let win = state.pointer_confine_to;
    if win.0 == 0 {
        return;
    }
    let Some(w) = state.resources.window(win) else {
        return;
    };
    if w.map_state != crate::resources::MapState::Viewable {
        return;
    }
    let (x0, y0) = state.resources.window_absolute_position(win);
    let (x1, y1) = (x0 + i32::from(w.width), y0 + i32::from(w.height));
    let (px, py) = state.pointer_root;
    let cx = i32::from(px).clamp(x0, (x1 - 1).max(x0));
    let cy = i32::from(py).clamp(y0, (y1 - 1).max(y0));
    if cx != i32::from(px) || cy != i32::from(py) {
        debug!(
            "confine_pointer_now: warping ({px},{py}) -> ({cx},{cy}) inside 0x{:x}",
            win.0
        );
        backend.warp_pointer_root(state, cx, cy);
    }
}

/// Full Enter/Leave chain for pointer-grab activation/deactivation —
/// Xorg `ActivatePointerGrab`/`DeactivatePointerGrab` →
/// `DoEnterLeaveEvents(sprite.win ↔ grab window, NotifyGrab/Ungrab)`, with
/// no grab installed: core events to the window's selectors, then the same
/// chain in XI2 form (`DeviceEnterLeaveEvents`) from the master pointer.
pub(crate) fn emit_core_pointer_grab_chain(
    state: &mut ServerState,
    from_win: ResourceId,
    to_win: ResourceId,
    mode: u8,
) {
    emit_pointer_grab_chain_under(state, from_win, to_win, mode, None);
}

/// [`emit_core_pointer_grab_chain`] while `old_grab` is still installed.
/// A re-grab runs `DoEnterLeaveEvents` before replacing the grab
/// (`dix/events.c:1634-1640`), so `CoreEnterLeaveEvent` and
/// `DeviceEnterLeaveEvent` (`dix/events.c:4748-4753,4866-4877`) deliver
/// only to the old grab's client, through the old grab's masks.
pub(crate) fn emit_pointer_grab_chain_under(
    state: &mut ServerState,
    from_win: ResourceId,
    to_win: ResourceId,
    mode: u8,
    old_grab: Option<crate::server::ActivePointerGrab>,
) {
    if from_win == to_win {
        return;
    }
    let chain = crate::crossings::normal_mode_crossings(state, from_win, to_win);
    let (root_x, root_y) = state.pointer_root;
    let server_time = state.timestamp_now();
    for e in &chain {
        let (mask, enter) = match e.kind {
            crate::crossings::CrossingKind::Enter => (0x10u32, true),
            crate::crossings::CrossingKind::Leave => (0x20u32, false),
        };
        let targets = crate::core_loop::pointer_fanout::core_crossing_targets_under(
            state, e.window, mask, old_grab,
        );
        if targets.is_empty() {
            continue;
        }
        let event_type = if enter { 7 } else { 8 };
        let description = EventDescription::core(event_type);
        let events = EventBatch::new(std::slice::from_ref(&description));
        let (ox, oy) = state.resources.window_absolute_position(e.window);
        let event_x = i16::try_from(i32::from(root_x) - ox).unwrap_or(i16::MAX);
        let event_y = i16::try_from(i32::from(root_y) - oy).unwrap_or(i16::MAX);
        let focus = state.crossing_has_focus(e.window);
        let _dropped = fanout_event_to_clients_with_receive(
            state,
            &targets,
            crate::access::EventSubject::Window(e.window),
            &events,
            |buf, seq, order| {
                let crossing = yserver_protocol::x11::CrossingEvent {
                    sequence: seq,
                    time: server_time,
                    root: ROOT_WINDOW,
                    event: e.window,
                    child: e.child,
                    root_x,
                    root_y,
                    event_x,
                    event_y,
                    state: 0,
                    detail: e.detail,
                    mode,
                    focus,
                };
                if enter {
                    x11::encode_enter_notify_event(buf, order, crossing);
                } else {
                    x11::encode_leave_notify_event(buf, order, crossing);
                }
            },
        );
    }
    emit_xi2_pointer_grab_chain(
        state,
        &chain,
        crate::xinput::DEVICEID_MASTER_POINTER,
        mode,
        old_grab,
        (root_x, root_y),
        true, // the master pointer pairs with the master keyboard
    );
}

/// The XI2 half of a pointer-grab chain for `deviceid` — Xorg
/// `DeviceEnterLeaveEvents` (`dix/enterleave.c:556-593`), deviceid and
/// sourceid both the grabbed device. `old_grab` is that device's grab still
/// installed while the chain runs (a re-grab), else `None`. A slave gets no
/// core events: `CoreEnterLeaveEvents` returns for non-masters
/// (`dix/enterleave.c:540-541`).
pub(crate) fn emit_xi2_pointer_grab_chain(
    state: &mut ServerState,
    chain: &[crate::crossings::CrossingEvent],
    deviceid: u16,
    mode: u8,
    old_grab: Option<crate::server::ActivePointerGrab>,
    (root_x, root_y): (i16, i16),
    paired_keyboard: bool,
) {
    let server_time = state.timestamp_now();
    for e in chain {
        let evtype: u16 = match e.kind {
            crate::crossings::CrossingKind::Enter => 7,
            crate::crossings::CrossingKind::Leave => 8,
        };
        let targets = crate::core_loop::pointer_fanout::xi2_grab_chain_targets(
            state, e.window, evtype, deviceid, old_grab,
        );
        if targets.is_empty() {
            continue;
        }
        let (ox, oy) = state.resources.window_absolute_position(e.window);
        let event_x = i16::try_from(i32::from(root_x) - ox).unwrap_or(i16::MAX);
        let event_y = i16::try_from(i32::from(root_y) - oy).unwrap_or(i16::MAX);
        // A floating device has no paired keyboard: zero mods and no focus
        // (Xorg `DeviceEnterLeaveEvent`, `dix/events.c:4846-4859`).
        let (mods, focus) = if paired_keyboard {
            (
                crate::core_loop::xkb_layout::xi2_mods_now(state),
                state.crossing_has_focus(e.window),
            )
        } else {
            (x11::Xi2Mods::default(), false)
        };
        let description = crate::xinput::xi2_event_description(evtype);
        let events = EventBatch::new(std::slice::from_ref(&description));
        let _dropped = fanout_event_to_clients_with_receive(
            state,
            &targets,
            crate::access::EventSubject::Window(e.window),
            &events,
            |buf, seq, order| {
                x11::encode_xi2_crossing_event(
                    buf,
                    order,
                    seq,
                    XI2_MAJOR_OPCODE,
                    evtype,
                    deviceid,
                    server_time,
                    ROOT_WINDOW,
                    e.window,
                    root_x,
                    root_y,
                    event_x,
                    event_y,
                    mods,
                    mode,
                    e.detail,
                    deviceid,
                    focus,
                );
            },
        );
    }
}

pub(super) fn handle_grab_button(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    if body.len() >= 20 {
        let button = body[16];
        let grab_window = ResourceId(u32::from_le_bytes([body[0], body[1], body[2], body[3]]));
        let event_mask = u32::from(u16::from_le_bytes([body[4], body[5]]));
        let pointer_mode = body[6];
        let keyboard_mode = body[7];
        let confine_to = ResourceId(u32::from_le_bytes([body[8], body[9], body[10], body[11]]));
        let cursor = ResourceId(u32::from_le_bytes([body[12], body[13], body[14], body[15]]));
        let owner_events = header.data != 0;
        let modifiers = u16::from_le_bytes([body[18], body[19]]);
        // Validation, in Xorg's ProcGrabButton order: pointer_mode →
        // keyboard_mode → modifiers → owner_events → event_mask →
        // grab_window → confine_to → cursor → conflicting-grab
        // BadAccess (AddPassiveGrabToList).
        if pointer_mode > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(pointer_mode),
                28,
            );
        }
        if keyboard_mode > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(keyboard_mode),
                28,
            );
        }
        if modifiers != ANY_MODIFIER && modifiers & !ALL_MODIFIERS_MASK != 0 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(modifiers),
                28,
            );
        }
        if header.data > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(header.data),
                28,
            );
        }
        if event_mask & !POINTER_GRAB_MASK != 0 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                event_mask,
                28,
            );
        }
        if state.resources.window(grab_window).is_none() {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_WINDOW,
                grab_window.0,
                28,
            );
        }
        if let Err((code, bad_value)) = super::validate_resource_access(
            state,
            client_id,
            ResourceTarget {
                owner: None,
                id: grab_window,
                kind: ResourceKind::Window,
                creation: None,
            },
            AccessMode::SET_ATTR,
            RequestOpcodes::for_request(header),
        ) {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 28);
        }
        if confine_to.0 != 0 && state.resources.window(confine_to).is_none() {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_WINDOW,
                confine_to.0,
                28,
            );
        }
        if confine_to.0 != 0
            && let Err((code, bad_value)) = super::validate_resource_access(
                state,
                client_id,
                ResourceTarget {
                    owner: None,
                    id: confine_to,
                    kind: ResourceKind::Window,
                    creation: None,
                },
                AccessMode::SET_ATTR,
                RequestOpcodes::for_request(header),
            )
        {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 28);
        }
        if cursor.0 != 0 && !state.resources.cursor_exists(cursor) {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_CURSOR,
                cursor.0,
                28,
            );
        }
        if cursor.0 != 0
            && let Err((code, bad_value)) = super::validate_resource_access(
                state,
                client_id,
                ResourceTarget {
                    owner: None,
                    id: cursor,
                    kind: ResourceKind::Cursor,
                    creation: None,
                },
                AccessMode::USE,
                RequestOpcodes::for_request(header),
            )
        {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 28);
        }
        // A passive grab that would override another client's grab on
        // the same window is a BadAccess (Xorg GrabMatchesSecond via
        // AddPassiveGrabToList): button details overlap when either
        // side is AnyButton(0) or they are equal; modifiers likewise
        // with AnyModifier. Core grabs only conflict with core grabs
        // (grabtype mismatch never matches).
        let conflicts = state.button_grabs.iter().any(|g| {
            g.grab_window == grab_window
                && g.owner != client_id
                && !g.via_xi2
                && (g.button == button || g.button == 0 || button == 0)
                && (g.modifiers == modifiers
                    || g.modifiers == ANY_MODIFIER
                    || modifiers == ANY_MODIFIER)
        });
        if conflicts {
            return emit_x11_error(state, client_id, sequence, x11::error::BAD_ACCESS, 0, 28);
        }
        // Xorg dix/grabs.c:547 checks after foreign conflicts and before replacing a passive grab.
        let access_request = RequestOpcodes::for_request(header);
        if let Decision::Deny(error) = state.check_device(
            client_id,
            crate::xinput::DEVICEID_MASTER_POINTER,
            grab_access_mode(pointer_mode == 0 || keyboard_mode == 0, false),
            Some(access_request),
        ) {
            return crate::core_loop::process_request::emit_device_access_denial(
                state,
                client_id,
                sequence,
                access_request,
                error,
            );
        }
        state.button_grabs.retain(|g| {
            !(g.owner == client_id
                && !g.via_xi2
                && g.grab_window == grab_window
                && g.button == button
                && g.modifiers == modifiers)
        });
        state.button_grabs.push(crate::server::PassiveButtonGrab {
            device_id: 0,
            owner: client_id,
            grab_window,
            button,
            modifiers,
            owner_events,
            event_mask,
            pointer_mode,
            keyboard_mode,
            confine_to,
            via_xi2: false,
        });
        debug!(
            "client {} GrabButton window=0x{:x} button={} modifiers=0x{:x}",
            client_id.0, grab_window.0, button, modifiers
        );
    }
    debug!("client {} #{} GrabButton", client_id.0, sequence.0);
    Ok(RequestOutcome::Handled)
}

pub(super) fn handle_ungrab_button(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    if body.len() >= 6 {
        let button = header.data;
        let grab_window = ResourceId(u32::from_le_bytes([body[0], body[1], body[2], body[3]]));
        let modifiers = u16::from_le_bytes([body[4], body[5]]);
        // Xorg ProcUngrabButton: modifiers BadValue → window BadWindow.
        if modifiers != ANY_MODIFIER && modifiers & !ALL_MODIFIERS_MASK != 0 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(modifiers),
                29,
            );
        }
        if state.resources.window(grab_window).is_none() {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_WINDOW,
                grab_window.0,
                29,
            );
        }
        if let Err((code, bad_value)) = super::validate_resource_access(
            state,
            client_id,
            ResourceTarget {
                owner: None,
                id: grab_window,
                kind: ResourceKind::Window,
                creation: None,
            },
            AccessMode::READ,
            RequestOpcodes::for_request(header),
        ) {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 29);
        }
        state.button_grabs.retain(|g| {
            !(g.owner == client_id
                && !g.via_xi2
                && g.grab_window == grab_window
                && (g.button == button || button == 0)
                && (g.modifiers == modifiers || modifiers == 0x8000))
        });
        debug!(
            "client {} UngrabButton window=0x{:x} button={} modifiers=0x{:x}",
            client_id.0, grab_window.0, button, modifiers
        );
    }
    debug!("client {} #{} UngrabButton", client_id.0, sequence.0);
    Ok(RequestOutcome::Handled)
}

pub(super) fn handle_change_active_pointer_grab(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    access_request: RequestOpcodes,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    if body.len() >= 12 {
        let cursor = ResourceId(u32::from_le_bytes([body[0], body[1], body[2], body[3]]));
        let time = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
        let event_mask = u16::from_le_bytes([body[8], body[9]]);
        // Xorg ProcChangeActivePointerGrab: eventMask BadValue →
        // cursor BadCursor; both fire even when no grab is active.
        if u32::from(event_mask) & !POINTER_GRAB_MASK != 0 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(event_mask),
                30,
            );
        }
        if cursor.0 != 0 && !state.resources.cursor_exists(cursor) {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_CURSOR,
                cursor.0,
                30,
            );
        }
        if cursor.0 != 0
            && let Err((code, bad_value)) = super::validate_resource_access(
                state,
                client_id,
                ResourceTarget {
                    owner: None,
                    id: cursor,
                    kind: ResourceKind::Cursor,
                    creation: None,
                },
                AccessMode::USE,
                access_request,
            )
        {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 30);
        }
        // Xorg ProcChangeActivePointerGrab: no-op when the request
        // time is LATER than current or EARLIER than the grab time.
        let now = state
            .timestamp_now()
            .max(state.xi1_last_input_time)
            .max(state.last_pointer_grab_time);
        let time_ok = time == 0
            || (!crate::core_loop::xi1_focus::time_after(state.last_pointer_grab_time, time)
                && !crate::core_loop::xi1_focus::time_after(time, now));
        if time_ok
            && let Some(g) = state.active_pointer_grab.as_mut()
            && g.owner == client_id
        {
            g.event_mask = event_mask;
            g.cursor = cursor;
        }
    }
    debug!(
        "client {} #{} ChangeActivePointerGrab",
        client_id.0, sequence.0
    );
    Ok(RequestOutcome::Handled)
}

pub(super) fn handle_grab_keyboard(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    let mut status: u8 = 0;
    if body.len() >= 12 {
        let grab_window = ResourceId(u32::from_le_bytes([body[0], body[1], body[2], body[3]]));
        // Validation per Xorg GrabDevice: keyboard_mode (body[9]) →
        // pointer_mode (body[8]) → owner_events (header data byte) →
        // grab_window lookup.
        if body[9] > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(body[9]),
                31,
            );
        }
        if body[8] > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(body[8]),
                31,
            );
        }
        if header.data > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(header.data),
                31,
            );
        }
        if state.resources.window(grab_window).is_none() {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_WINDOW,
                grab_window.0,
                31,
            );
        }
        if let Err((code, bad_value)) = super::validate_resource_access(
            state,
            client_id,
            ResourceTarget {
                owner: None,
                id: grab_window,
                kind: ResourceKind::Window,
                creation: None,
            },
            AccessMode::SET_ATTR,
            RequestOpcodes::for_request(header),
        ) {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 31);
        }
        // Xorg dix/events.c:5283 checks after validation and before GrabSuccess.
        let access_request = RequestOpcodes::for_request(header);
        if let Decision::Deny(error) = state.check_device(
            client_id,
            crate::xinput::DEVICEID_MASTER_KEYBOARD,
            grab_access_mode(body[8] == 0 || body[9] == 0, false),
            Some(access_request),
        ) {
            return crate::core_loop::process_request::emit_device_access_denial(
                state,
                client_id,
                sequence,
                access_request,
                error,
            );
        }
        // Grab status, mirroring handle_grab_pointer (Xorg GrabDevice
        // check order). Failure leaves all grab state untouched.
        let time = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
        let now = state
            .timestamp_now()
            .max(state.xi1_last_input_time)
            .max(state.last_keyboard_grab_time);
        let viewable = state
            .resources
            .window(grab_window)
            .is_some_and(|w| w.map_state == crate::resources::MapState::Viewable);
        // Xorg `GrabDevice` (dix/events.c:5289): a grab of another type
        // (here XI2), even the client's own, is AlreadyGrabbed too.
        let grabbed_by_other = state
            .active_keyboard_grab
            .is_some_and(|g| g.owner != client_id || g.via_xi2);
        let frozen_by_other = state
            .xi1_frozen
            .get(&crate::xinput::DEVICEID_MASTER_KEYBOARD)
            .is_some_and(|f| f.frozen() && f.other.is_some_and(|c| c != client_id));
        if grabbed_by_other {
            status = 1; // AlreadyGrabbed
        } else if !viewable {
            status = 3; // GrabNotViewable
        } else if time != 0
            && (crate::core_loop::xi1_focus::time_after(state.last_keyboard_grab_time, time)
                || crate::core_loop::xi1_focus::time_after(time, now))
        {
            status = 2; // GrabInvalidTime
        } else if frozen_by_other {
            status = 4; // GrabFrozen
        } else {
            let prev_grab_window = state
                .active_keyboard_grab
                .filter(|g| g.owner == client_id)
                .map(|g| g.grab_window);
            state.active_keyboard_grab = Some(crate::server::ActiveKeyboardGrab {
                owner: client_id,
                grab_window,
                source: crate::server::ActiveKeyboardGrabSource::Explicit,
                owner_events: header.data != 0,
                via_xi2: false,
                xi2_mask: 0,
            });
            state.last_keyboard_grab_time = if time == 0 { now } else { time };
            // Core↔XI bridge — see handle_grab_pointer. GrabKeyboard wire:
            // window(4) time(4) pointer_mode(1) keyboard_mode(1); this
            // device = keyboard, other = pointer.
            crate::core_loop::pointer_fanout::xi1_check_grab_for_syncs(
                state,
                crate::xinput::DEVICEID_MASTER_KEYBOARD,
                client_id,
                body[9] == 0,
                body[8] == 0,
            );
            // Xorg ActivateKeyboardGrab: DoFocusEvents(oldWin →
            // grab_window, NotifyGrab), where oldWin is the prior
            // grab's window if one was active, else the focus; nothing
            // when the grab is replaced on the same window or the focus
            // is None, a null oldWin (`dix/events.c:1749-1763`).
            let from_raw = prev_grab_window.map_or(state.core_focus.raw, |w| w.0);
            if prev_grab_window != Some(grab_window) && from_raw != 0 {
                emit_core_focus_transition(state, from_raw, grab_window.0, 1);
            }
        }
    }
    debug!(
        "client {} #{} GrabKeyboard status={status}",
        client_id.0, sequence.0
    );
    let Some(client) = state.clients.get_mut(&client_id.0) else {
        return Ok(RequestOutcome::Handled);
    };
    let byte_order = client.byte_order;
    let mut buf: Vec<u8> = Vec::with_capacity(32);
    x11::write_grab_reply(&mut buf, byte_order, sequence, status)?;
    Ok(write_to_client(client, client_id, &buf))
}

pub(super) fn handle_ungrab_keyboard(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    // Time validation — see handle_ungrab_pointer (Xorg
    // ProcUngrabKeyboard has the identical CompareTimeStamps gate).
    let time = body
        .get(0..4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let now = state
        .timestamp_now()
        .max(state.xi1_last_input_time)
        .max(state.last_keyboard_grab_time);
    if time != 0
        && (crate::core_loop::xi1_focus::time_after(time, now)
            || crate::core_loop::xi1_focus::time_after(state.last_keyboard_grab_time, time))
    {
        debug!(
            "client {} #{} UngrabKeyboard ignored (time {time} outside [{}, {now}])",
            client_id.0, sequence.0, state.last_keyboard_grab_time
        );
        return Ok(RequestOutcome::Handled);
    }
    deactivate_core_keyboard_grab(state, client_id);
    // `DeactivateKeyboardGrab` ends in `ComputeFreezes` too
    // (`../xserver/dix/events.c`): a pointer held on this grab's behalf
    // thaws and its queued input is processed now.
    let xid_map = backend.xid_map().clone();
    crate::core_loop::pointer_fanout::xi1_compute_freezes(state, backend, &xid_map);
    debug!("client {} #{} UngrabKeyboard", client_id.0, sequence.0);
    Ok(RequestOutcome::Handled)
}

/// Tear down the active core keyboard grab held by `client_id` —
/// shared by UngrabKeyboard and the unmap/destroy deactivation path
/// (see [`deactivate_core_pointer_grab`]).
pub(super) fn deactivate_core_keyboard_grab(state: &mut ServerState, client_id: ClientId) {
    let prev_grab_window = state
        .active_keyboard_grab
        .filter(|g| g.owner == client_id)
        .map(|g| g.grab_window);
    if state
        .active_keyboard_grab
        .is_some_and(|g| g.owner == client_id)
    {
        state.active_keyboard_grab = None;
        state
            .xi1_frozen
            .entry(crate::xinput::DEVICEID_MASTER_KEYBOARD)
            .or_default()
            .stored = None;
        // Core↔XI bridge: release any XI1-side hold the grab placed.
        crate::core_loop::pointer_fanout::xi1_core_grab_bridge_release(
            state,
            crate::xinput::DEVICEID_MASTER_KEYBOARD,
            client_id,
        );
    }
    if let Some(prev) = prev_grab_window {
        // Xorg DeactivateKeyboardGrab: DoFocusEvents(grab_window →
        // focus, NotifyUngrab).
        emit_core_focus_transition(state, prev.0, state.core_focus.raw, 2);
    }
}

/// Xorg `ReleaseActiveGrabs` (`dix/events.c:1995-2012`), from `CloseDownClient`
/// (`dix/dispatch.c:3496`): every device whose active grab is `client_id`'s
/// is deactivated as an explicit ungrab would, in device-list order (master
/// pointer, master keyboard, then the rest by id), so the survivors get the
/// `NotifyUngrab` crossings and focus events. Returns whether an XI 1.x
/// device grab was among them.
pub(crate) fn release_active_grabs(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
) -> bool {
    use crate::xinput::{DEVICEID_MASTER_KEYBOARD, DEVICEID_MASTER_POINTER};
    if state
        .active_pointer_grab
        .is_some_and(|g| g.owner == client_id)
    {
        deactivate_core_pointer_grab(state, backend, client_id);
    }
    if state
        .active_keyboard_grab
        .is_some_and(|g| g.owner == client_id)
    {
        deactivate_core_keyboard_grab(state, client_id);
    }
    let owned = |dev: &u16, owner: ClientId| (owner == client_id).then_some(*dev);
    let mut devices: Vec<u16> = (state.xi2_pointer_grabs.iter())
        .filter_map(|(dev, g)| owned(dev, g.owner))
        .chain((state.xi2_keyboard_grabs.iter()).filter_map(|(dev, g)| owned(dev, g.owner)))
        .chain((state.xi1_active_grabs.iter()).filter_map(|(dev, g)| owned(dev, g.owner)))
        .collect();
    devices.sort_unstable_by_key(|&dev| match dev {
        DEVICEID_MASTER_POINTER => (0, dev),
        DEVICEID_MASTER_KEYBOARD => (1, dev),
        _ => (2, dev),
    });
    devices.dedup();
    let mut released_xi1 = false;
    for dev in devices {
        if state.xi2_pointer_grabs.contains_key(&dev) {
            super::xi::deactivate_xi2_device_grab(
                state, backend, None, client_id, dev, false, false,
            );
        }
        if state.xi2_keyboard_grabs.contains_key(&dev) {
            super::xi::deactivate_xi2_device_grab(
                state, backend, None, client_id, dev, true, false,
            );
        }
        if state.xi1_active_grabs.contains_key(&dev) {
            // As UngrabDevice does.
            crate::core_loop::pointer_fanout::xi1_deactivate_device_grab(state, dev);
            released_xi1 = true;
        }
    }
    released_xi1
}

/// Xorg `DeleteWindowFromAnyEvents` grab leg: an active core grab
/// whose grab window stopped being viewable (unmap of it or an
/// ancestor, or destroy) deactivates. Call after the map-state /
/// resource changes have landed.
pub(super) fn release_core_grabs_for_unviewable(
    state: &mut ServerState,
    backend: &mut dyn Backend,
) {
    let viewable = |state: &ServerState, w: ResourceId| {
        state
            .resources
            .window(w)
            .is_some_and(|win| win.map_state == crate::resources::MapState::Viewable)
    };
    if let Some(grab) = state.active_pointer_grab
        && (!viewable(state, grab.grab_window)
            || (state.pointer_confine_to.0 != 0 && !viewable(state, state.pointer_confine_to)))
    {
        deactivate_core_pointer_grab(state, backend, grab.owner);
    }
    if let Some(g) = state.active_keyboard_grab
        && !viewable(state, g.grab_window)
    {
        deactivate_core_keyboard_grab(state, g.owner);
    }

    let mut xi2_pointer_grabs: Vec<(u16, ClientId, bool)> = state
        .xi2_pointer_grabs
        .iter()
        .filter(|(_, grab)| !viewable(state, grab.grab_window))
        .map(|(&device, grab)| (device, grab.owner, grab.implicit))
        .collect();
    xi2_pointer_grabs.sort_unstable_by_key(|(device, _, _)| *device);
    let mut released_non_implicit_slave_grab = false;
    for (device, owner, implicit) in xi2_pointer_grabs {
        if implicit {
            state.remove_implicit_xi2_pointer_grab(device);
        } else {
            released_non_implicit_slave_grab = true;
            super::xi::deactivate_xi2_device_grab(
                state, backend, None, owner, device, false, false,
            );
        }
    }
    if released_non_implicit_slave_grab {
        // Xorg DeactivatePointerGrab calls ComputeFreezes after
        // ReattachToOldMaster (`../xserver/dix/events.c:1718-1721`),
        // which plays newly released input
        // (`../xserver/dix/events.c:1366-1369`). Run it once after this
        // unmap has torn down all of its non-implicit slave grabs.
        let xid_map = backend.xid_map().clone();
        crate::core_loop::pointer_fanout::xi1_compute_freezes(state, backend, &xid_map);
    }
}

pub(super) fn handle_grab_key(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    if let Some(req) = x11::parse_grab_key(body, header.data != 0) {
        let grab_window = ResourceId(req.grab_window);
        // Validation per Xorg ProcGrabKey: CheckGrabValues (modes,
        // owner_events, modifiers) → keycode range → grab_window
        // lookup → conflicting-grab BadAccess.
        if req.keyboard_mode > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(req.keyboard_mode),
                33,
            );
        }
        if req.pointer_mode > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(req.pointer_mode),
                33,
            );
        }
        if header.data > 1 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(header.data),
                33,
            );
        }
        if req.modifiers != ANY_MODIFIER && req.modifiers & !ALL_MODIFIERS_MASK != 0 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(req.modifiers),
                33,
            );
        }
        // Keycode must be within the advertised [min_keycode,
        // max_keycode] range (8..=255 — the setup reply's values) or
        // AnyKey(0).
        if req.keycode != 0 && req.keycode < 8 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(req.keycode),
                33,
            );
        }
        if state.resources.window(grab_window).is_none() {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_WINDOW,
                grab_window.0,
                33,
            );
        }
        if let Err((code, bad_value)) = super::validate_resource_access(
            state,
            client_id,
            ResourceTarget {
                owner: None,
                id: grab_window,
                kind: ResourceKind::Window,
                creation: None,
            },
            AccessMode::SET_ATTR,
            RequestOpcodes::for_request(header),
        ) {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 33);
        }
        // BadAccess when another client already holds an overlapping
        // passive key grab on this window — see the GrabButton
        // conflict check for the overlap rule.
        let conflicts = state.key_grabs.iter().any(|g| {
            g.grab_window == grab_window
                && g.owner != client_id
                && !g.via_xi2
                && (g.keycode == req.keycode || g.keycode == 0 || req.keycode == 0)
                && (g.modifiers == req.modifiers
                    || g.modifiers == ANY_MODIFIER
                    || req.modifiers == ANY_MODIFIER)
        });
        if conflicts {
            return emit_x11_error(state, client_id, sequence, x11::error::BAD_ACCESS, 0, 33);
        }
        // Xorg dix/grabs.c:547 checks after foreign conflicts and before replacing a passive grab.
        let access_request = RequestOpcodes::for_request(header);
        if let Decision::Deny(error) = state.check_device(
            client_id,
            crate::xinput::DEVICEID_MASTER_KEYBOARD,
            grab_access_mode(req.pointer_mode == 0 || req.keyboard_mode == 0, false),
            Some(access_request),
        ) {
            return crate::core_loop::process_request::emit_device_access_denial(
                state,
                client_id,
                sequence,
                access_request,
                error,
            );
        }
        state.key_grabs.retain(|g| {
            !(g.owner == client_id
                && g.grab_window == grab_window
                && g.keycode == req.keycode
                && g.modifiers == req.modifiers)
        });
        state.key_grabs.push(crate::server::KeyGrab {
            device_id: 0,
            owner: client_id,
            grab_window,
            keycode: req.keycode,
            modifiers: req.modifiers,
            owner_events: req.owner_events,
            pointer_mode: req.pointer_mode,
            keyboard_mode: req.keyboard_mode,
            via_xi2: false,
            xi2_mask: 0,
        });
        debug!(
            "client {} GrabKey window=0x{:x} keycode={} modifiers=0x{:x}",
            client_id.0, req.grab_window, req.keycode, req.modifiers
        );
    }
    debug!("client {} #{} GrabKey", client_id.0, sequence.0);
    Ok(RequestOutcome::Handled)
}

pub(super) fn handle_ungrab_key(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
) -> io::Result<RequestOutcome> {
    if let Some(req) = x11::parse_ungrab_key(body, header.data) {
        let grab_window = ResourceId(req.grab_window);
        // Xorg ProcUngrabKey: window lookup → keycode range →
        // modifiers BadValue.
        if state.resources.window(grab_window).is_none() {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_WINDOW,
                grab_window.0,
                34,
            );
        }
        if let Err((code, bad_value)) = super::validate_resource_access(
            state,
            client_id,
            ResourceTarget {
                owner: None,
                id: grab_window,
                kind: ResourceKind::Window,
                creation: None,
            },
            AccessMode::GET_ATTR,
            RequestOpcodes::for_request(header),
        ) {
            return emit_x11_error(state, client_id, sequence, code, bad_value, 34);
        }
        if req.keycode != 0 && req.keycode < 8 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(req.keycode),
                34,
            );
        }
        if req.modifiers != ANY_MODIFIER && req.modifiers & !ALL_MODIFIERS_MASK != 0 {
            return emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_VALUE,
                u32::from(req.modifiers),
                34,
            );
        }
        state.key_grabs.retain(|g| {
            !(g.owner == client_id
                && g.grab_window == grab_window
                && (g.keycode == req.keycode || req.keycode == 0)
                && (g.modifiers == req.modifiers || req.modifiers == 0x8000))
        });
    }
    debug!("client {} #{} UngrabKey", client_id.0, sequence.0);
    Ok(RequestOutcome::Handled)
}
