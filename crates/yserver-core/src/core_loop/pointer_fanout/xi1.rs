//! The XI1 device-event router: selection walks, passive and device grabs,
//! and the per-device freeze state that sync grabs and AllowDeviceEvents drive.

use super::{
    ClientId, EventBatch, EventSubject, HostXidMap, PointerEventKind, ROOT_WINDOW, ReceiveMemo,
    ResourceId, ServerState, Xi1SelectionFilter, Xi2PointerForm, clamp_grab_coord,
    fanout_event_to_clients, grab_window_allows_batch, merge_dropped,
    play_queued_master_pointer_event, pointer_event_fanout_to_state, xi1_batch,
    xi1_device_mask_on_window, xi1_event_mask_bit, xi1_selection_filter_for_slave_grab,
    xi1_window_selectors, xi1_window_selectors_with_grab_class, xi2_child_toward, xi2_evtype,
    xi2_form_targets_for_source,
};

/// Resolved natural delivery for one attached slave ButtonPress. Xorg's
/// DeliverDeviceEvents checks XI2 and then XI1 at each window, stopping at
/// the first protocol/window with recipients; the press delivery and XI1
/// implicit-grab activation both consume this result.
#[derive(Debug)]
pub(crate) enum SlavePressDelivery {
    Xi2 {
        window: ResourceId,
        recipients: Vec<ClientId>,
    },
    Xi1 {
        window: ResourceId,
        recipients: Vec<ClientId>,
    },
    None,
}

/// Route one XI 1.x device input event through grab, freeze, and selection
/// semantics. Pointer and key fanouts and the AllowDeviceEvents thaw path
/// share this entry point. Synchronous grabs re-freeze after each key/button
/// event, passive grabs auto-release on their matching release, and a delivered
/// DeviceButtonPress selection creates an implicit grab (Xorg
/// `ActivateImplicitGrab`, `../xserver/dix/events.c:2152-2196`; MPX
/// `a511c445d` postdates XTS XSelectExtensionEvent assertion 5).
pub(crate) fn xi1_route_device_event(
    state: &mut ServerState,
    q: crate::server::Xi1QueuedEvent,
    allow_freeze: bool,
    slave_press_delivery: Option<&SlavePressDelivery>,
    receive: &mut ReceiveMemo,
) -> Vec<ClientId> {
    use crate::xinput::{
        XI_DEVICE_BUTTON_PRESS_OFFSET, XI_DEVICE_BUTTON_RELEASE_OFFSET, XI_DEVICE_KEY_PRESS_OFFSET,
        XI_DEVICE_KEY_RELEASE_OFFSET,
    };
    let first = crate::server::XI_FIRST_EVENT;
    state.xi1_last_input_time = state.xi1_last_input_time.max(q.time);
    let is_press = q.evcode == first + XI_DEVICE_KEY_PRESS_OFFSET
        || q.evcode == first + XI_DEVICE_BUTTON_PRESS_OFFSET;
    let is_release = q.evcode == first + XI_DEVICE_KEY_RELEASE_OFFSET
        || q.evcode == first + XI_DEVICE_BUTTON_RELEASE_OFFSET;
    let is_button_press = q.evcode == first + XI_DEVICE_BUTTON_PRESS_OFFSET;
    let is_button_release = q.evcode == first + XI_DEVICE_BUTTON_RELEASE_OFFSET;

    // 1. Frozen → queue (Xorg FreezeThaw switching processInputProc
    // to the enqueue proc: NOTHING is delivered while frozen, not
    // even to the grab owner).
    if state
        .xi1_frozen
        .get(&q.deviceid)
        .is_some_and(crate::server::Xi1Freeze::frozen)
    {
        state
            .sync_pending
            .push_back(crate::server::PendingSyncEvent {
                device: q.deviceid,
                event: crate::server::QueuedInputEvent::Xi1Routed(q),
            });
        log::debug!(
            "xi1_route: device {} frozen — queued evcode={} detail={}",
            q.deviceid,
            q.evcode,
            q.detail,
        );
        return Vec::new();
    }

    // Maintain the per-device axis values (Xorg `axisVal`): real
    // motion writes the sprite position into axes 0/1; faked device
    // motion writes its explicit payload. After the frozen check, like
    // the bitmask updates below.
    if q.evcode == first + crate::xinput::XI_DEVICE_MOTION_NOTIFY_OFFSET {
        let entry = state.xi1_device_input_state.entry(q.deviceid).or_default();
        if let Some(axes) = q.axes {
            for i in 0..usize::from(axes.count.min(6)) {
                if let Some(slot) = entry.valuators.get_mut(usize::from(axes.first) + i) {
                    *slot = axes.values[i];
                }
            }
        } else {
            entry.valuators[0] = i32::from(q.root_x);
            entry.valuators[1] = i32::from(q.root_y);
        }
    }

    // Maintain the per-device key/button-down bitmasks consumed by
    // DeviceStateNotify (Xorg `dev->key->down` / `dev->button->down`).
    // After the frozen check: queued events come back through here on
    // thaw, so updating at queue time would double-count them.
    if is_press || is_release {
        let is_key = q.evcode == first + XI_DEVICE_KEY_PRESS_OFFSET
            || q.evcode == first + XI_DEVICE_KEY_RELEASE_OFFSET;
        let entry = state.xi1_device_input_state.entry(q.deviceid).or_default();
        let bits = if is_key {
            &mut entry.keys_down
        } else {
            &mut entry.buttons_down
        };
        let (byte, bit) = (usize::from(q.detail) / 8, q.detail % 8);
        if is_press {
            bits[byte] |= 1 << bit;
        } else {
            bits[byte] &= !(1 << bit);
        }
    }

    // 2. Active grab.
    if let Some(grab) = state.xi1_active_grabs.get(&q.deviceid).copied() {
        // owner_events: natural delivery at the first window whose copy the
        // owner receives, unless a foreign allowed copy comes first. The
        // grab-window copy is its own attempt with one fresh check, made before
        // the implicit device-mask gate (`dix/events.c:4388-4398`); a denial
        // counts as delivered.
        let natural_window = if grab.owner_events {
            xi1_owner_events_window(state, &q, grab.owner, receive)
        } else {
            None
        };
        let event_window = natural_window.unwrap_or(grab.grab_window);
        let copy_allowed = natural_window.is_some()
            || xi1_grab_window_copy_allowed(state, &q, grab.owner, grab.grab_window);
        let targets = vec![grab.owner];
        log::debug!(
            "xi1_route: evcode={} GRAB owner={} window=0x{:x} detail={}",
            q.evcode,
            grab.owner.0,
            event_window.0,
            q.detail,
        );
        // A natural delivery goes through the window's selection; only the
        // grab-window copy is filtered by the grab's mask.
        let in_mask = grab.device_mask & xi1_event_mask_bit(q.evcode) != 0;
        let deliver = natural_window.is_some() || (copy_allowed && in_mask);
        // What Xorg counts as delivered: a policy denial at the grab window
        // pretends delivery (`dix/events.c:4390`), a copy outside the grab's
        // classes does not; an XKB-suppressed repeat release counted already.
        let denied =
            natural_window.is_none() && !copy_allowed && !xi1_gets_no_copy(state, &q, grab.owner);
        let counted = natural_window.is_some() || denied || in_mask;
        let dropped = if deliver {
            xi1_fan_device_event(state, &targets, event_window, &q)
        } else {
            Vec::new()
        };
        // Sync-state transition on a delivered key/button event (Xorg
        // FreezeThisEventIfNeededForSyncGrab, only after a delivery) — the
        // FreezeNextEvent / FreezeBothNextEvent armed states trip to
        // FrozenWithEvent here. A plain sync grab does NOT re-freeze on
        // every press: CheckGrabForSyncs froze it once at activation.
        if allow_freeze && counted && (is_press || is_release) {
            xi1_freeze_this_event_if_needed(state, q.deviceid, grab.owner, &q);
        }
        let implicit_grab_ended = grab.implicit
            && is_button_release
            && state
                .xi1_device_input_state
                .get(&q.deviceid)
                .is_none_or(|device| device.buttons_down.iter().all(|byte| *byte == 0));
        if (is_release && grab.passive_detail == Some(q.detail)) || implicit_grab_ended {
            xi1_deactivate_device_grab(state, q.deviceid);
        }
        return dropped;
    }

    // 3. Passive grab activation on press. A ReplayThisDevice
    // reprocessing pass skips grabs at or above the released grab's
    // window — "as though they were not present" (the replay floor).
    if is_press {
        let matched = xi1_matching_passive_grab(state, &q);
        if let Some(g) = matched {
            state.xi1_active_grabs.insert(
                q.deviceid,
                crate::server::Xi1ActiveGrab {
                    owner: g.owner,
                    deviceid: q.deviceid,
                    grab_window: g.grab_window,
                    owner_events: g.owner_events,
                    this_mode: g.this_mode,
                    other_mode: g.other_mode,
                    implicit: false,
                    device_mask: g.event_mask,
                    passive_detail: Some(q.detail),
                },
            );
            state.xi1_last_grab_time = q.time;
            // CheckGrabForSyncs at activation, then deliver the
            // activating press; a sync grab stores it for Replay
            // (FROZEN_NO_EVENT → FROZEN_WITH_EVENT, Xorg
            // DeliverGrabbedEvent / ActivateGrabNoDelivery tail).
            if allow_freeze {
                xi1_check_grab_for_syncs(
                    state,
                    q.deviceid,
                    g.owner,
                    g.this_mode == 0,
                    g.other_mode == 0,
                );
            }
            // The activating write is a grab-window copy: one fresh check; a
            // denial still activates and freezes with the stored press.
            let dropped = if xi1_grab_window_copy_allowed(state, &q, g.owner, g.grab_window) {
                xi1_fan_device_event(state, &[g.owner], g.grab_window, &q)
            } else {
                Vec::new()
            };
            if allow_freeze {
                let sync = state.xi1_frozen.entry(q.deviceid).or_default();
                if sync.state == crate::server::Xi1SyncState::FrozenNoEvent {
                    sync.state = crate::server::Xi1SyncState::FrozenWithEvent;
                    sync.stored = Some(crate::server::QueuedInputEvent::Xi1Routed(q));
                }
            }
            return dropped;
        }
    }

    // 4. Selection delivery, gated by the device-focus route
    // (DeliverFocusedEvent for keyboard devices; plain walk for
    // pointer devices).
    let (selection_filter, _direct_grab_route) =
        xi1_selection_filter_for_slave_grab(state, &q, receive);
    let mut dropped = Vec::new();
    let hit = if is_button_press
        && let Some(delivery) = slave_press_delivery
        && matches!(selection_filter, Xi1SelectionFilter::Unrestricted)
    {
        match delivery {
            SlavePressDelivery::Xi1 { window, recipients } => Some((recipients.clone(), *window)),
            SlavePressDelivery::Xi2 { .. } | SlavePressDelivery::None => None,
        }
    } else {
        match selection_filter {
            Xi1SelectionFilter::Suppress => None,
            Xi1SelectionFilter::Unrestricted => compute_xi1_route_targets(state, &q, Some(receive)),
            // The XI2 route already decided this owner copy with the dispatch
            // memo: write it at that window, no second walk.
            Xi1SelectionFilter::Client(client, window) => Some((vec![client], window)),
        }
    };
    let xi1_implicit_press = is_button_press
        && !state.xi1_active_grabs.contains_key(&q.deviceid)
        && !state.xi2_pointer_grabs.contains_key(&q.deviceid)
        && match slave_press_delivery {
            Some(SlavePressDelivery::Xi1 { recipients, .. }) => !recipients.is_empty(),
            Some(SlavePressDelivery::Xi2 { .. } | SlavePressDelivery::None) => false,
            None => matches!(selection_filter, Xi1SelectionFilter::Unrestricted) && hit.is_some(),
        };
    log::debug!(
        "xi1_route: evcode={} target=0x{:x} route={:?} hit={:?}",
        q.evcode,
        q.natural_target.0,
        q.focus_route,
        hit.as_ref()
            .map(|(t, w)| (t.iter().map(|c| c.0).collect::<Vec<_>>(), w.0)),
    );
    let xi1_dropped = hit.as_ref().map_or_else(Vec::new, |(targets, w)| {
        xi1_fan_device_event(state, targets, *w, &q)
    });
    merge_dropped(&mut dropped, xi1_dropped);
    if xi1_implicit_press && let Some((targets, grab_window)) = hit.as_ref() {
        // ../xserver/dix/events.c:2277-2310 walks every delivering node,
        // including duplicate clients. The first node with ButtonGrab wins;
        // otherwise the last delivering node owns the implicit grab.
        let owner = xi1_window_selectors_with_grab_class(state, *grab_window, q.evcode, q.deviceid)
            .iter()
            .find_map(|(client, has_grab_class)| {
                (*has_grab_class && targets.contains(client)).then_some(*client)
            })
            .or_else(|| targets.last().copied());
        if let Some(owner) = owner {
            let device_mask = xi1_device_mask_on_window(state, *grab_window, q.deviceid);
            state.xi1_active_grabs.insert(
                q.deviceid,
                crate::server::Xi1ActiveGrab {
                    owner,
                    deviceid: q.deviceid,
                    grab_window: *grab_window,
                    owner_events: false,
                    this_mode: 1,
                    other_mode: 1,
                    implicit: true,
                    device_mask,
                    passive_detail: None,
                },
            );
            state.xi1_last_grab_time = q.time;
        }
    }
    // A BRIDGED core grab (no XI1 grab, but the core pointer/keyboard
    // grab controls this device) must still trip an armed
    // FreezeNextEvent / FreezeBothNextEvent on key/button events —
    // Xorg delivers through that one grab slot and trips there.
    if allow_freeze
        && (is_press || is_release)
        && let Some(owner) = xi1_device_grab_owner(state, q.deviceid)
    {
        xi1_freeze_this_event_if_needed(state, q.deviceid, owner, &q);
    }
    dropped
}

/// The windows the XI1 selection walk visits, in order: unbounded walk,
/// walk bounded at the focus window, focus-window-only, or none.
pub(super) struct Xi1RouteWindows<'a> {
    state: &'a ServerState,
    next: Option<ResourceId>,
    stop_at: Option<ResourceId>,
}

impl Iterator for Xi1RouteWindows<'_> {
    type Item = ResourceId;

    fn next(&mut self) -> Option<Self::Item> {
        let window = self.next?;
        if window == ROOT_WINDOW || self.stop_at == Some(window) {
            self.next = None;
        } else {
            self.next = match self.state.resources.window(window).map(|w| w.parent) {
                Some(parent) if parent != window => Some(parent),
                _ => None,
            };
        }
        Some(window)
    }
}

pub(super) fn xi1_route_windows<'a>(
    state: &'a ServerState,
    q: &crate::server::Xi1QueuedEvent,
) -> Xi1RouteWindows<'a> {
    let (next, stop_at) = match q.focus_route {
        crate::server::Xi1FocusRoute::Walk => (Some(q.natural_target), None),
        crate::server::Xi1FocusRoute::WalkUpTo(stop) => (Some(q.natural_target), Some(stop)),
        crate::server::Xi1FocusRoute::WindowOnly(window) => (Some(window), Some(window)),
        crate::server::Xi1FocusRoute::Drop => (None, None),
    };
    Xi1RouteWindows {
        state,
        next,
        stop_at,
    }
}

/// True when `client` selected this event but gets no copy of it: a synthetic
/// repeat release to a detectable-repeat client. Receive is not asked for it.
pub(super) fn xi1_gets_no_copy(
    state: &ServerState,
    q: &crate::server::Xi1QueuedEvent,
    client: ClientId,
) -> bool {
    q.synthetic_repeat
        && q.evcode == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET
        && state
            .xkb_clients
            .get(&client.0)
            .is_some_and(|flags| flags.wants_detectable_auto_repeat())
}

/// The selectors at `window` that stop the walk there: those whose copy is
/// allowed, plus the no-copy ones (they stop it with no call). With no memo
/// every selector counts (today's selection-only walk).
pub(super) fn xi1_allowed_selectors(
    state: &ServerState,
    window: ResourceId,
    q: &crate::server::Xi1QueuedEvent,
    receive: Option<&mut ReceiveMemo>,
) -> Vec<ClientId> {
    let mut selectors = xi1_window_selectors(state, window, q.evcode, q.deviceid);
    if !state.policies_installed() || selectors.is_empty() {
        return selectors;
    }
    let Some(memo) = receive else {
        return selectors;
    };
    let batch = xi1_batch(q.evcode);
    let events = EventBatch::new(batch.as_slice());
    selectors.retain(|client| {
        xi1_gets_no_copy(state, q, *client)
            || memo.allows(state, *client, EventSubject::Window(window), &events)
    });
    selectors
}

/// Apply the event's [`Xi1FocusRoute`] to find selection-delivery
/// targets — the XI1 analogue of Xorg `DeliverFocusedEvent`
/// (dix/events.c:4202). A window with no allowed selector does not stop the
/// walk (a denied copy is a non-delivery); with `WindowOnly` it ends it.
pub(super) fn compute_xi1_route_targets(
    state: &ServerState,
    q: &crate::server::Xi1QueuedEvent,
    mut receive: Option<&mut ReceiveMemo>,
) -> Option<(Vec<ClientId>, ResourceId)> {
    xi1_route_windows(state, q).into_iter().find_map(|window| {
        let targets = xi1_allowed_selectors(state, window, q, receive.as_deref_mut());
        (!targets.is_empty()).then_some((targets, window))
    })
}

/// owner_events grab: the window whose copy the grab owner receives naturally.
/// At each window the owner qualifies first (its copy allowed, or no copy);
/// only if it does not are the foreign selectors evaluated (no short-circuit),
/// and an allowed one sends the event to the grab window. `None` = grab window.
pub(super) fn xi1_owner_events_window(
    state: &ServerState,
    q: &crate::server::Xi1QueuedEvent,
    owner: ClientId,
    receive: &mut ReceiveMemo,
) -> Option<ResourceId> {
    let policies_installed = state.policies_installed();
    for window in xi1_route_windows(state, q) {
        let selectors = xi1_window_selectors(state, window, q.evcode, q.deviceid);
        if selectors.is_empty() {
            continue;
        }
        if !policies_installed {
            return selectors.contains(&owner).then_some(window);
        }
        let batch = xi1_batch(q.evcode);
        let events = EventBatch::new(batch.as_slice());
        let mut copy_allowed = |client: ClientId| {
            xi1_gets_no_copy(state, q, client)
                || receive.allows(state, client, EventSubject::Window(window), &events)
        };
        if selectors.contains(&owner) && copy_allowed(owner) {
            return Some(window);
        }
        let mut rejected = false;
        for client in selectors.iter().filter(|c| **c != owner) {
            rejected |= copy_allowed(*client);
        }
        if rejected {
            return None;
        }
    }
    None
}

/// The grab-window copy of an XI1 event is its own attempt: one fresh check in
/// the XI1 form. An owner that gets no copy is not asked.
pub(super) fn xi1_grab_window_copy_allowed(
    state: &ServerState,
    q: &crate::server::Xi1QueuedEvent,
    owner: ClientId,
    grab_window: ResourceId,
) -> bool {
    if xi1_gets_no_copy(state, q, owner) {
        return false;
    }
    if !state.policies_installed() {
        return true;
    }
    let batch = xi1_batch(q.evcode);
    grab_window_allows_batch(state, owner, grab_window, batch.as_slice())
}

/// The XI1 passive grab an XI1 press activates, if any (the replay floor
/// hides the grabs at or above the released one).
pub(super) fn xi1_matching_passive_grab(
    state: &ServerState,
    q: &crate::server::Xi1QueuedEvent,
) -> Option<crate::server::Xi1PassiveGrab> {
    state
        .xi1_passive_grabs
        .iter()
        .find(|g| {
            g.deviceid == q.deviceid
                && (g.detail == 0 || g.detail == q.detail)
                && (g.modifiers == 0x8000 || g.modifiers == q.state_mask & 0x00ff)
                && xi1_window_in_chain(state, q.natural_target, g.grab_window)
                && !q
                    .replay_floor
                    .is_some_and(|floor| xi1_window_in_chain(state, floor, g.grab_window))
        })
        .copied()
}

/// True when the router queues the device's XI1 events instead of delivering.
pub(super) fn xi1_device_frozen(state: &ServerState, deviceid: u16) -> bool {
    state
        .xi1_frozen
        .get(&deviceid)
        .is_some_and(crate::server::Xi1Freeze::frozen)
}

/// Chooses the protocol of a slave press: at each window from the target up,
/// the slave XI2 selectors whose copy is allowed, else the XI1
/// `DeviceButtonPress` selectors whose copy is allowed, else the parent. With a
/// memo, an XI2 selection counts only if its copy is allowed (the same result
/// the write reuses); `xi1_checked` says the router writes the XI1 form, so its
/// selectors are asked too. The XI1 recipients returned are decided: the router
/// writes them as they stand and picks the XI1 implicit owner among them.
pub(super) fn resolve_slave_press_delivery(
    state: &ServerState,
    target: ResourceId,
    deviceid: u16,
    xi1_evcode: u8,
    receive: &mut ReceiveMemo,
    xi2_checked: bool,
    xi1_checked: bool,
) -> SlavePressDelivery {
    let mut window = target;
    for _ in 0..256 {
        let xi2_recipients = xi2_form_targets_for_source(
            state,
            window,
            Xi2PointerForm::Slave,
            xi2_evtype(PointerEventKind::ButtonPress),
            Some(deviceid),
            xi2_checked.then_some(&mut *receive),
        );
        if !xi2_recipients.is_empty() {
            return SlavePressDelivery::Xi2 {
                window,
                recipients: xi2_recipients,
            };
        }

        let mut xi1_recipients = xi1_window_selectors(state, window, xi1_evcode, deviceid);
        if xi1_checked && state.policies_installed() && !xi1_recipients.is_empty() {
            let xi1_description = xi1_batch(xi1_evcode);
            let xi1_events = EventBatch::new(xi1_description.as_slice());
            xi1_recipients.retain(|client| {
                receive.allows(state, *client, EventSubject::Window(window), &xi1_events)
            });
        }
        if !xi1_recipients.is_empty() {
            return SlavePressDelivery::Xi1 {
                window,
                recipients: xi1_recipients,
            };
        }

        if window == ROOT_WINDOW {
            break;
        }
        let Some(parent) = state.resources.parent_of(window) else {
            break;
        };
        window = parent;
    }
    SlavePressDelivery::None
}

/// True when `grab_window` is `target` or one of its ancestors.
pub(super) fn xi1_window_in_chain(
    state: &ServerState,
    target: ResourceId,
    grab_window: ResourceId,
) -> bool {
    let mut window = target;
    loop {
        if window == grab_window {
            return true;
        }
        if window == ROOT_WINDOW {
            return false;
        }
        match state.resources.window(window).map(|w| w.parent) {
            Some(parent) if parent != window => window = parent,
            _ => return false,
        }
    }
}

pub(super) fn xi1_fan_device_event(
    state: &mut ServerState,
    targets: &[ClientId],
    event_window: ResourceId,
    q: &crate::server::Xi1QueuedEvent,
) -> Vec<ClientId> {
    // DeviceMotionNotify MUST be a MORE_EVENTS chain with a trailing
    // deviceValuator: libXi's XInputWireToEvent returns DONT_ENQUEUE
    // unconditionally for the leading motion event and only enqueues
    // when the valuator continuation lands (XExtInt.c) — a bare motion
    // event silently vanishes inside every libXi client. Key/button
    // events enqueue standalone. The valuator payload mirrors the
    // device's X/Y axes (the sprite position), matching Xorg's
    // getValuatorEvents for a 2-axis motion.
    let is_motion =
        q.evcode == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_MOTION_NOTIFY_OFFSET;
    // Xorg FixUpEventFromWindow: coordinates relative to the event
    // window's inside origin; child per FindChildForEvent from the
    // sprite window (the pointer hit for pointer events, the deepest
    // window under the pointer for key events).
    let is_key = q.evcode
        == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_PRESS_OFFSET
        || q.evcode == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET;
    let targets: Vec<ClientId> = if q.synthetic_repeat
        && q.evcode == crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_KEY_RELEASE_OFFSET
    {
        targets
            .iter()
            .copied()
            .filter(|client| !xi1_gets_no_copy(state, q, *client))
            .collect()
    } else {
        targets.to_vec()
    };
    if targets.is_empty() {
        return Vec::new();
    }
    let sprite = if is_key {
        crate::core_loop::key_fanout::deepest_window_at_pointer(state)
    } else {
        q.natural_target
    };
    let child = xi2_child_toward(state, event_window, sprite);
    let (ox, oy) = state.resources.window_absolute_position(event_window);
    let event_x = clamp_grab_coord(q.root_x, ox);
    let event_y = clamp_grab_coord(q.root_y, oy);
    let mut dropped = Vec::new();
    // The general fanout deduplicates client IDs. XI1 selection delivery
    // instead sends once per InputClients node (../xserver/dix/events.c:2279-2316).
    for client in targets {
        let failed = fanout_event_to_clients(state, &[client], |buf, seq, order| {
            crate::xinput::encode_xi1_device_input_event(
                buf,
                order,
                q.evcode,
                q.detail,
                seq,
                q.time,
                ROOT_WINDOW.0,
                event_window.0,
                child.0,
                q.root_x,
                q.root_y,
                event_x,
                event_y,
                q.state_mask,
                if is_motion {
                    q.deviceid | u16::from(crate::xinput::XI1_MORE_EVENTS)
                } else {
                    q.deviceid
                },
            );
            if is_motion {
                // Faked motion carries its explicit axis payload; real
                // motion reports the X/Y axes (= sprite position).
                let (num, first_v, values) = match q.axes {
                    Some(a) => (a.count.min(6), a.first, a.values),
                    None => (2, 0, [i32::from(q.root_x), i32::from(q.root_y), 0, 0, 0, 0]),
                };
                #[allow(clippy::cast_possible_truncation)]
                crate::xinput::encode_xi1_device_valuator(
                    buf,
                    order,
                    crate::server::XI_FIRST_EVENT + crate::xinput::XI_DEVICE_VALUATOR_OFFSET,
                    q.deviceid as u8,
                    seq,
                    q.state_mask,
                    num,
                    first_v,
                    values,
                );
            }
        });
        merge_dropped(&mut dropped, failed);
    }
    dropped
}

/// Resolve the Xorg paired master from the requested device's current
/// attachment. Floating slaves have no paired device.
pub(crate) fn xi1_other_input_device(state: &ServerState, deviceid: u16) -> Option<u16> {
    state.xi_devices.paired_master(deviceid).or_else(|| {
        state
            .xi2_detached_masters
            .get(&deviceid)
            .and_then(|master| state.xi_devices.paired_master(*master))
    })
}

/// Force-thaw a device: reset its sync state outright and flush. Used
/// by teardown paths (client disconnect with no grabs left) where no
/// grab semantics apply — NOT by AllowDeviceEvents, which manipulates
/// the sync state per Xorg `AllowSome` and then calls
/// [`xi1_compute_freezes`].
pub(crate) fn xi1_thaw_device(
    state: &mut ServerState,
    backend: &mut dyn crate::backend::Backend,
    xid_map: &HostXidMap,
    deviceid: u16,
) {
    if let Some(freeze) = state.xi1_frozen.get_mut(&deviceid) {
        freeze.state = crate::server::Xi1SyncState::Thawed;
        freeze.other = None;
    }
    xi1_compute_freezes(state, backend, xid_map);
}

/// Port of Xorg `ComputeFreezes` (dix/events.c:1320) over the
/// two-device model: re-derive each device's frozen flag from its sync
/// state and flush the queued events of every no-longer-frozen device.
/// Re-freezing mid-flush (a queued press activating a sync passive
/// grab) leaves the remainder queued, exactly like Xorg's restart loop.
pub(crate) fn xi1_compute_freezes(
    state: &mut ServerState,
    backend: &mut dyn crate::backend::Backend,
    xid_map: &HostXidMap,
) {
    if state.playing_sync_events {
        return;
    }
    // SAFETY: local guard cannot outlive this mutable ServerState borrow.
    let _replay_guard =
        unsafe { crate::server::SyncReplayGuard::arm(&mut state.playing_sync_events) };
    // Xorg PlayReleasedEvents: after each delivery restart the search from
    // the head, because that delivery can change another device's freeze.
    loop {
        let index = state.sync_pending.iter().position(|pending| {
            !state
                .xi1_frozen
                .get(&pending.device)
                .is_some_and(crate::server::Xi1Freeze::frozen)
        });
        let Some(index) = index else { break };
        let pending = state
            .sync_pending
            .remove(index)
            .expect("pending index is valid");
        match pending.event {
            crate::server::QueuedInputEvent::HostPointer(event) => {
                let _ = pointer_event_fanout_to_state(state, backend, xid_map, event, false, false);
            }
            crate::server::QueuedInputEvent::HostPointerMaster(event, scroll_motion) => {
                let _ = play_queued_master_pointer_event(
                    state,
                    backend,
                    xid_map,
                    event,
                    pending.device,
                    scroll_motion,
                );
            }
            crate::server::QueuedInputEvent::HostKey(event) => {
                let _ = crate::core_loop::key_fanout::deliver_routed_key(state, event);
            }
            crate::server::QueuedInputEvent::HostKeyTransition(
                event,
                master_transition_accepted,
                synthetic_repeat,
            ) => {
                let _ = crate::core_loop::key_fanout::deliver_routed_key_after_transition(
                    state,
                    event,
                    master_transition_accepted,
                    synthetic_repeat,
                );
            }
            crate::server::QueuedInputEvent::Xi1Routed(event) => {
                let _ = xi1_route_device_event(state, event, true, None, &mut ReceiveMemo::new());
            }
            crate::server::QueuedInputEvent::RawKey(event) => {
                let _ = crate::core_loop::key_fanout::deliver_raw_key_master(state, event);
            }
        }
    }
}

/// End active grabs on a physical source, restore its saved attachments,
/// and replay input released by a dynamic XI2 grab's paired-device hold.
/// The caller keeps the source registered until held-state releases have
/// passed through the normal fanout path, then disables and unregisters it.
pub fn xi_cleanup_source(
    state: &mut ServerState,
    backend: &mut dyn crate::backend::Backend,
    source: crate::xinput::InputSourceId,
) {
    let device_ids: Vec<u16> = [
        state
            .xi_devices
            .facet(source, crate::xinput::XiFacetKind::Keyboard),
        state
            .xi_devices
            .facet(source, crate::xinput::XiFacetKind::PointerTouch),
    ]
    .into_iter()
    .flatten()
    .collect();

    for device_id in device_ids {
        xi1_deactivate_device_grab(state, device_id);

        let pointer_grab = state.xi2_pointer_grabs.get(&device_id).copied();
        let pointer_owner = pointer_grab
            .filter(|grab| !grab.implicit)
            .map(|grab| grab.owner);
        if pointer_grab.is_some_and(|grab| grab.implicit) {
            state.remove_implicit_xi2_pointer_grab(device_id);
        } else if pointer_grab.is_some() {
            state.xi2_pointer_grabs.remove(&device_id);
        }
        let keyboard_owner = state
            .xi2_keyboard_grabs
            .remove(&device_id)
            .map(|grab| grab.owner);
        for owner in [pointer_owner, keyboard_owner].into_iter().flatten() {
            if let Some(freeze) = state.xi1_frozen.get_mut(&device_id) {
                freeze.state = crate::server::Xi1SyncState::Thawed;
                freeze.stored = None;
            }
            xi1_core_grab_bridge_release(state, device_id, owner);
        }
        if pointer_owner.is_some()
            || keyboard_owner.is_some()
            || state.xi2_detached_masters.contains_key(&device_id)
        {
            state.reattach_xi2_slave(device_id);
        }
    }

    let xid_map = backend.xid_map().clone();
    xi1_compute_freezes(state, backend, &xid_map);
}

/// Port of Xorg `CheckGrabForSyncs` (dix/events.c:1424-1450): set the
/// sync state at grab activation. A sync `this_mode` freezes the
/// grabbed device ONCE (FrozenNoEvent); a sync `other_mode` holds the
/// paired device on behalf of this grab (`sync.other`). Async modes
/// release the same-client holds.
pub(crate) fn xi1_check_grab_for_syncs(
    state: &mut ServerState,
    deviceid: u16,
    owner: ClientId,
    this_sync: bool,
    other_sync: bool,
) {
    {
        let sync = state.xi1_frozen.entry(deviceid).or_default();
        if this_sync {
            sync.state = crate::server::Xi1SyncState::FrozenNoEvent;
        } else {
            sync.state = crate::server::Xi1SyncState::Thawed;
            if sync.other == Some(owner) {
                sync.other = None;
            }
        }
    }
    // Xorg CheckGrabForSyncs only synchronizes the paired device for a
    // master grab (dix/events.c:1439). Slave grabs force paired_device_mode
    // to Async and never freeze their paired master.
    if matches!(
        state.xi_devices.role(deviceid),
        Some(
            crate::xinput::XiDeviceRole::MasterPointer
                | crate::xinput::XiDeviceRole::MasterKeyboard
        )
    ) && let Some(other_dev) = xi1_other_input_device(state, deviceid)
    {
        let other = state.xi1_frozen.entry(other_dev).or_default();
        if other_sync {
            other.other = Some(owner);
        } else if other.other == Some(owner) {
            other.other = None;
        }
    }
}

/// Port of Xorg `FreezeThisEventIfNeededForSyncGrab`
/// (dix/events.c:4420-4447): after a key/button event is delivered
/// through the active grab, an armed FreezeNextEvent /
/// FreezeBothNextEvent state trips to FrozenWithEvent (storing the
/// event for Replay); FreezeBothNextEvent also re-holds the paired
/// device.
pub(crate) fn xi1_freeze_this_event_if_needed(
    state: &mut ServerState,
    deviceid: u16,
    owner: ClientId,
    q: &crate::server::Xi1QueuedEvent,
) {
    use crate::server::Xi1SyncState;
    let st = state
        .xi1_frozen
        .get(&deviceid)
        .map_or(Xi1SyncState::Thawed, |f| f.state);
    match st {
        Xi1SyncState::FreezeBothNextEvent => {
            let other_dev = xi1_other_input_device(state, deviceid);
            let Some(other_dev) = other_dev else {
                let sync = state.xi1_frozen.entry(deviceid).or_default();
                sync.state = Xi1SyncState::FrozenWithEvent;
                sync.stored = Some(crate::server::QueuedInputEvent::Xi1Routed(*q));
                return;
            };
            let other_owner = xi1_device_grab_owner(state, other_dev);
            let other = state.xi1_frozen.entry(other_dev).or_default();
            if other.state == Xi1SyncState::FreezeBothNextEvent && other_owner == Some(owner) {
                other.state = Xi1SyncState::FrozenNoEvent;
            } else {
                other.other = Some(owner);
            }
            let sync = state.xi1_frozen.entry(deviceid).or_default();
            sync.state = Xi1SyncState::FrozenWithEvent;
            sync.stored = Some(crate::server::QueuedInputEvent::Xi1Routed(*q));
        }
        Xi1SyncState::FreezeNextEvent => {
            let sync = state.xi1_frozen.entry(deviceid).or_default();
            sync.state = Xi1SyncState::FrozenWithEvent;
            sync.stored = Some(crate::server::QueuedInputEvent::Xi1Routed(*q));
        }
        _ => {}
    }
}

/// Deactivate the active XI1 grab on `deviceid` (UngrabDevice, passive
/// release auto-end, disconnect teardown): reset its sync state and
/// release a paired-device hold owned by this grab (Xorg
/// DeactivateKeyboard/PointerGrab clears only `sync.other` references to
/// the departing grab, `../xserver/dix/events.c:1698-1700,1799-1801`).
pub(crate) fn xi1_deactivate_device_grab(state: &mut ServerState, deviceid: u16) {
    let Some(grab) = state.xi1_active_grabs.remove(&deviceid) else {
        return;
    };
    if let Some(sync) = state.xi1_frozen.get_mut(&deviceid) {
        sync.state = crate::server::Xi1SyncState::Thawed;
        sync.stored = None;
    }
    // DeviceButtonPress implicit grabs are created on slave devices with
    // asynchronous paired-device mode. They never own a paired hold, so
    // an `other` hold from another same-client master grab must survive.
    let other_dev = (!grab.implicit)
        .then(|| xi1_other_input_device(state, deviceid))
        .flatten();
    if let Some(other) = other_dev.and_then(|id| state.xi1_frozen.get_mut(&id))
        && other.other == Some(grab.owner)
    {
        other.other = None;
    }
}

/// Release the core-grab bridge hold on `deviceid` at GRAB
/// DEACTIVATION (core UngrabPointer / UngrabKeyboard, passive key-grab
/// auto-release): thaw the device's sync state when no XI1 grab
/// controls it and release the paired device if held on `owner`'s
/// behalf — Xorg DeactivateKeyboard/PointerGrab clears every
/// `sync.other` pointing at the dying grab.
pub(crate) fn xi1_core_grab_bridge_release(
    state: &mut ServerState,
    deviceid: u16,
    owner: ClientId,
) {
    if !state.xi1_active_grabs.contains_key(&deviceid)
        && let Some(sync) = state.xi1_frozen.get_mut(&deviceid)
    {
        sync.state = crate::server::Xi1SyncState::Thawed;
        sync.stored = None;
    }
    let other_dev = xi1_other_input_device(state, deviceid);
    if let Some(other) = other_dev.and_then(|id| state.xi1_frozen.get_mut(&id))
        && other.other == Some(owner)
    {
        other.other = None;
    }
}

/// The client owning the grab that controls `deviceid`'s sync state:
/// the XI1 device grab, or the bridged core grab (core pointer grab ↔
/// slave pointer, core keyboard grab ↔ slave keyboard) — in Xorg these
/// are one `deviceGrab.grab` slot.
pub(crate) fn xi1_device_grab_owner(state: &ServerState, deviceid: u16) -> Option<ClientId> {
    if let Some(g) = state.xi1_active_grabs.get(&deviceid) {
        return Some(g.owner);
    }
    if let Some(g) = state.xi2_pointer_grabs.get(&deviceid) {
        return Some(g.owner);
    }
    if let Some(g) = state.xi2_keyboard_grabs.get(&deviceid) {
        return Some(g.owner);
    }
    match state.xi_devices.role(deviceid)? {
        crate::xinput::XiDeviceRole::MasterPointer => {
            state.active_pointer_grab.as_ref().map(|grab| grab.owner)
        }
        crate::xinput::XiDeviceRole::SlavePointer => {
            let master = state.xi_devices.attachment(deviceid)?;
            (master == crate::xinput::DEVICEID_MASTER_POINTER)
                .then(|| state.active_pointer_grab.as_ref().map(|grab| grab.owner))
                .flatten()
        }
        crate::xinput::XiDeviceRole::MasterKeyboard => {
            state.active_keyboard_grab.as_ref().map(|grab| grab.owner)
        }
        crate::xinput::XiDeviceRole::SlaveKeyboard => {
            let master = state.xi_devices.attachment(deviceid)?;
            (master == crate::xinput::DEVICEID_MASTER_KEYBOARD)
                .then(|| state.active_keyboard_grab.as_ref().map(|grab| grab.owner))
                .flatten()
        }
    }
}
