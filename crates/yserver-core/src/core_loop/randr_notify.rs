//! RANDR notification emission.

use super::client_io;
use crate::{
    access::{EventDescription, EventSubject},
    core_loop::fanout::selected_copy_allowed,
    server::ServerState,
};

const RANDR_FIRST_EVENT: u8 = 89;
const SCREEN_CHANGE: EventDescription =
    EventDescription::extension(RANDR_FIRST_EVENT, crate::nested::RANDR_MAJOR_OPCODE, 0);
const RR_NOTIFY: EventDescription =
    EventDescription::extension(RANDR_FIRST_EVENT + 1, crate::nested::RANDR_MAJOR_OPCODE, 1);

fn selected_copy_checks(
    state: &ServerState,
    owner: yserver_protocol::x11::ClientId,
    request_window: yserver_protocol::x11::ResourceId,
    mask: u16,
    screen_mask: u16,
    crtc_count: usize,
    output_count: usize,
) -> Option<Vec<bool>> {
    if !state.policies_installed() {
        return None;
    }
    let descriptions = [(mask & screen_mask != 0).then_some(SCREEN_CHANGE)]
        .into_iter()
        .flatten()
        .chain(std::iter::repeat_n(RR_NOTIFY, crtc_count))
        .chain(std::iter::repeat_n(RR_NOTIFY, output_count));
    Some(
        descriptions
            .map(|description| {
                selected_copy_allowed(
                    state,
                    owner,
                    EventSubject::Window(request_window),
                    description,
                )
            })
            .collect(),
    )
}

/// Tell RANDR subscribers the layout changed without the screen resizing.
///
/// Xorg treats a primary-output change as a layout change, not a geometry one:
/// `RRSetPrimaryOutput` marks the affected outputs via `RROutputChanged`, sets
/// `layoutChanged`, and calls `RRTellChanged` (randr/rroutput.c), which fans out
/// ScreenChangeNotify plus one OutputChangeNotify per changed output. No
/// CrtcChangeNotify: no CRTC moved. Without this, panels and desktop shells
/// never learn the primary moved, because polling `GetOutputPrimary` is not how
/// they are written — they wait for the notify.
///
/// Screen dimensions come straight from `state.randr`, so this stays correct if
/// it is ever called after a resize.
pub(crate) fn notify_randr_layout_changed(state: &mut ServerState, changed_outputs: &[u32]) {
    use std::sync::atomic::Ordering;
    use yserver_protocol::x11::{SequenceNumber, randr as x11randr};

    let timestamp = state.randr.timestamp;
    let config_timestamp = state.randr.config_timestamp;
    let (screen_rotation, width, height, width_mm, height_mm) = state.randr.screen_change_fields();
    let size_id = state.randr_view().rr10_current_size_id();
    // Resolve each changed output's current crtc/mode for the notify payload.
    let view = state.randr_view();
    let changed: Vec<(u32, u32, u32, u8, u16)> = changed_outputs
        .iter()
        .filter_map(|id| {
            state
                .randr
                .outputs
                .iter()
                .find(|o| o.output_id == *id)
                .map(|o| {
                    (
                        o.output_id,
                        if o.mode_id != 0 { o.crtc_id } else { 0 },
                        view.crtc_current_mode(o),
                        if o.connected {
                            x11randr::CONNECTION_CONNECTED
                        } else {
                            x11randr::CONNECTION_DISCONNECTED
                        },
                        if o.mode_id != 0 {
                            o.rotation
                        } else {
                            crate::randr::RR_ROTATE_0
                        },
                    )
                })
        })
        .collect();

    let subscribers: Vec<(u32, yserver_protocol::x11::ResourceId, u16)> = state
        .randr_select_masks
        .iter()
        .map(|((owner, window), mask)| (*owner, *window, *mask))
        .collect();
    for (owner, request_window, mask) in subscribers {
        let checks = selected_copy_checks(
            state,
            yserver_protocol::x11::ClientId(owner),
            request_window,
            mask,
            x11randr::NOTIFY_MASK_SCREEN_CHANGE,
            0,
            if mask & x11randr::NOTIFY_MASK_OUTPUT_CHANGE != 0 {
                changed.len()
            } else {
                0
            },
        );
        let Some(client) = state.clients.get_mut(&owner) else {
            continue;
        };
        let sequence = SequenceNumber(client.last_sequence.load(Ordering::Relaxed));
        let mut checks = checks.into_iter().flatten();
        if mask & x11randr::NOTIFY_MASK_SCREEN_CHANGE != 0 && checks.next().unwrap_or(true) {
            let event = x11randr::encode_screen_change_notify_event(
                client.byte_order,
                RANDR_FIRST_EVENT,
                sequence,
                x11randr::ScreenChangeNotify {
                    rotation: screen_rotation,
                    timestamp,
                    config_timestamp,
                    root: crate::resources::ROOT_WINDOW.0,
                    request_window: request_window.0,
                    size_id,
                    width,
                    height,
                    width_mm,
                    height_mm,
                },
            );
            crate::core_loop::fanout::record_outbound_telemetry(
                yserver_protocol::x11::ClientId(owner),
                client.byte_order,
                &event,
            );
            let _ = client_io::write_or_buffer(client, &event);
        }
        if mask & x11randr::NOTIFY_MASK_OUTPUT_CHANGE != 0 {
            for &(output, crtc, mode, connection, rotation) in &changed {
                if !checks.next().unwrap_or(true) {
                    continue;
                }
                let event = x11randr::encode_output_change_notify_event(
                    client.byte_order,
                    RANDR_FIRST_EVENT,
                    sequence,
                    x11randr::OutputChangeNotify {
                        timestamp,
                        config_timestamp,
                        request_window: request_window.0,
                        output,
                        crtc,
                        mode,
                        rotation,
                        connection,
                    },
                );
                crate::core_loop::fanout::record_outbound_telemetry(
                    yserver_protocol::x11::ClientId(owner),
                    client.byte_order,
                    &event,
                );
                let _ = client_io::write_or_buffer(client, &event);
            }
        }
    }
}

/// Fan out `RRNotify_ProviderChange` after an output-source relationship
/// actually changes. Xorg marks and announces the initiating provider only;
/// the peer's reciprocal association is observable through `GetProviderInfo`
/// without a second event.
pub(crate) fn notify_randr_provider_changed(state: &mut ServerState, provider: u32) {
    use std::sync::atomic::Ordering;
    use yserver_protocol::x11::{SequenceNumber, randr as x11randr};

    let subscribers: Vec<(u32, yserver_protocol::x11::ResourceId, u16)> = state
        .randr_select_masks
        .iter()
        .map(|((owner, window), mask)| (*owner, *window, *mask))
        .collect();
    for (owner, request_window, mask) in subscribers {
        if mask & x11randr::NOTIFY_MASK_PROVIDER_CHANGE == 0 {
            continue;
        }
        if state.policies_installed()
            && !selected_copy_allowed(
                state,
                yserver_protocol::x11::ClientId(owner),
                EventSubject::Window(request_window),
                RR_NOTIFY,
            )
        {
            continue;
        }
        let Some(client) = state.clients.get_mut(&owner) else {
            continue;
        };
        let sequence = SequenceNumber(client.last_sequence.load(Ordering::Relaxed));
        let event = x11randr::encode_provider_change_notify_event(
            client.byte_order,
            RANDR_FIRST_EVENT,
            sequence,
            x11randr::ProviderChangeNotify {
                timestamp: state.randr.timestamp,
                request_window: request_window.0,
                provider,
            },
        );
        crate::core_loop::fanout::record_outbound_telemetry(
            yserver_protocol::x11::ClientId(owner),
            client.byte_order,
            &event,
        );
        let _ = client_io::write_or_buffer(client, &event);
    }
}

/// Fans out `RRNotify_OutputProperty` (randr/rrproperty.c
/// `RRDeliverPropertyEvent`) to every client that selected
/// `NOTIFY_MASK_OUTPUT_PROPERTY` via `RRSelectInput`. Unlike
/// `notify_randr_layout_changed`, this is not gated on
/// `NOTIFY_MASK_SCREEN_CHANGE`/`NOTIFY_MASK_OUTPUT_CHANGE` — property
/// changes are a distinct notify sub-type in the real protocol.
pub(crate) fn notify_randr_output_property_changed(
    state: &mut ServerState,
    output: u32,
    atom: yserver_protocol::x11::AtomId,
    property_state: u8,
) {
    use std::sync::atomic::Ordering;
    use yserver_protocol::x11::{SequenceNumber, randr as x11randr};

    // Xorg stamps property notifies with the current time and leaves
    // lastSetTime alone (`rrproperty.c:75`): mutter/muffin compare
    // lastSetTime with their own SetCrtcConfig reply to tell their
    // configuration from an external one.
    let timestamp = state.timestamp_now();
    let subscribers: Vec<(u32, yserver_protocol::x11::ResourceId, u16)> = state
        .randr_select_masks
        .iter()
        .map(|((owner, window), mask)| (*owner, *window, *mask))
        .collect();
    for (owner, request_window, mask) in subscribers {
        if mask & x11randr::NOTIFY_MASK_OUTPUT_PROPERTY == 0 {
            continue;
        }
        if state.policies_installed()
            && !selected_copy_allowed(
                state,
                yserver_protocol::x11::ClientId(owner),
                EventSubject::Window(request_window),
                RR_NOTIFY,
            )
        {
            continue;
        }
        let Some(client) = state.clients.get_mut(&owner) else {
            continue;
        };
        let sequence = SequenceNumber(client.last_sequence.load(Ordering::Relaxed));
        let event = x11randr::encode_output_property_notify_event(
            client.byte_order,
            RANDR_FIRST_EVENT,
            sequence,
            x11randr::OutputPropertyNotify {
                request_window: request_window.0,
                output,
                atom: atom.0,
                timestamp,
                state: property_state,
            },
        );
        crate::core_loop::fanout::record_outbound_telemetry(
            yserver_protocol::x11::ClientId(owner),
            client.byte_order,
            &event,
        );
        let _ = client_io::write_or_buffer(client, &event);
    }
}

/// Fan out RANDR change notifications for a topology/geometry change.
pub fn emit_randr_change_notifications(state: &mut ServerState, changed: &[(u32, u32, u32)]) {
    emit_randr_change_notifications_split(state, changed, changed);
}

/// Fan out a connector-registry change while allowing Output-only changes to
/// remain distinct from changes to current CRTC assignment or geometry.
/// The dirty sets are independent: a recompact can move a surviving CRTC
/// without changing its output association, while a mode-list or connection
/// refresh can dirty only an Output.
pub fn emit_randr_connector_change_notifications(
    state: &mut ServerState,
    crtc_changed: &[(u32, u32, u32)],
    output_changed: &[(u32, u32, u32)],
) {
    emit_randr_change_notifications_split(state, crtc_changed, output_changed);
}

fn emit_randr_change_notifications_split(
    state: &mut ServerState,
    crtc_changed: &[(u32, u32, u32)],
    output_changed: &[(u32, u32, u32)],
) {
    use std::sync::atomic::Ordering;
    use yserver_protocol::x11::{SequenceNumber, randr as x11randr};

    // Mode ids as clients see them (`RandrView`).
    let view = state.randr_view();
    let project = |changed: &[(u32, u32, u32)]| -> Vec<(u32, u32, u32)> {
        changed
            .iter()
            .map(|&(output, crtc, mode)| (output, crtc, view.project_crtc_mode(crtc, mode)))
            .collect()
    };
    let crtc_changed = &project(crtc_changed);
    let output_changed = &project(output_changed);

    let timestamp = state.randr.timestamp;
    let config_timestamp = state.randr.config_timestamp;
    let (screen_rotation, width, height, width_mm, height_mm) = state.randr.screen_change_fields();
    let size_id = state.randr_view().rr10_current_size_id();
    // Per-CRTC geometry (position AND mode size). CrtcChangeNotify must
    // report each CRTC's own mode dimensions — NOT the logical screen
    // size — or a multi-monitor client sees every CRTC as e.g. 5120×1440
    // instead of its real 2560×1440. An off CRTC (no mode) reports 0×0.
    let crtc_geom: std::collections::HashMap<u32, (i16, i16, u16, u16, u16)> = state
        .randr
        .outputs
        .iter()
        .map(|o| (o.crtc_id, (o.x, o.y, o.width, o.height, o.rotation)))
        .collect();
    let output_states: std::collections::HashMap<u32, (u8, u32, u16)> = state
        .randr
        .outputs
        .iter()
        .map(|output| {
            (
                output.output_id,
                (
                    if output.connected {
                        x11randr::CONNECTION_CONNECTED
                    } else {
                        x11randr::CONNECTION_DISCONNECTED
                    },
                    if output.mode_id != 0 {
                        output.crtc_id
                    } else {
                        0
                    },
                    if output.mode_id != 0 {
                        output.rotation
                    } else {
                        crate::randr::RR_ROTATE_0
                    },
                ),
            )
        })
        .collect();

    let subscribers: Vec<(u32, yserver_protocol::x11::ResourceId, u16)> = state
        .randr_select_masks
        .iter()
        .map(|((owner, window), mask)| (*owner, *window, *mask))
        .collect();
    for (owner, request_window, mask) in subscribers {
        let checks = selected_copy_checks(
            state,
            yserver_protocol::x11::ClientId(owner),
            request_window,
            mask,
            x11randr::NOTIFY_MASK_SCREEN_CHANGE,
            if mask & x11randr::NOTIFY_MASK_CRTC_CHANGE != 0 {
                crtc_changed.len()
            } else {
                0
            },
            if mask & x11randr::NOTIFY_MASK_OUTPUT_CHANGE != 0 {
                output_changed.len()
            } else {
                0
            },
        );
        let Some(client) = state.clients.get_mut(&owner) else {
            continue;
        };
        let sequence = SequenceNumber(client.last_sequence.load(Ordering::Relaxed));
        let mut checks = checks.into_iter().flatten();
        if mask & x11randr::NOTIFY_MASK_SCREEN_CHANGE != 0 && checks.next().unwrap_or(true) {
            let event = x11randr::encode_screen_change_notify_event(
                client.byte_order,
                RANDR_FIRST_EVENT,
                sequence,
                x11randr::ScreenChangeNotify {
                    rotation: screen_rotation,
                    timestamp,
                    config_timestamp,
                    root: crate::resources::ROOT_WINDOW.0,
                    request_window: request_window.0,
                    size_id,
                    width,
                    height,
                    width_mm,
                    height_mm,
                },
            );
            crate::core_loop::fanout::record_outbound_telemetry(
                yserver_protocol::x11::ClientId(owner),
                client.byte_order,
                &event,
            );
            let _ = client_io::write_or_buffer(client, &event);
        }
        // Xorg fans out all dirty CRTCs before all dirty outputs for each
        // subscriber; do not interleave the two event classes per output.
        if mask & x11randr::NOTIFY_MASK_CRTC_CHANGE != 0 {
            for &(_output, crtc, mode) in crtc_changed {
                if !checks.next().unwrap_or(true) {
                    continue;
                }
                let (x, y, crtc_w, crtc_h, rotation) = crtc_geom.get(&crtc).copied().unwrap_or((
                    0,
                    0,
                    0,
                    0,
                    crate::randr::RR_ROTATE_0,
                ));
                let event = x11randr::encode_crtc_change_notify_event(
                    client.byte_order,
                    RANDR_FIRST_EVENT,
                    sequence,
                    x11randr::CrtcChangeNotify {
                        timestamp,
                        request_window: request_window.0,
                        crtc,
                        mode,
                        rotation,
                        x,
                        y,
                        width: crtc_w,
                        height: crtc_h,
                    },
                );
                crate::core_loop::fanout::record_outbound_telemetry(
                    yserver_protocol::x11::ClientId(owner),
                    client.byte_order,
                    &event,
                );
                let _ = client_io::write_or_buffer(client, &event);
            }
        }
        if mask & x11randr::NOTIFY_MASK_OUTPUT_CHANGE != 0 {
            for &(output, projected_crtc, projected_mode) in output_changed {
                if !checks.next().unwrap_or(true) {
                    continue;
                }
                let (connection, current_crtc, rotation) =
                    output_states.get(&output).copied().unwrap_or((
                        x11randr::CONNECTION_CONNECTED,
                        projected_crtc,
                        crate::randr::RR_ROTATE_0,
                    ));
                let event = x11randr::encode_output_change_notify_event(
                    client.byte_order,
                    RANDR_FIRST_EVENT,
                    sequence,
                    x11randr::OutputChangeNotify {
                        timestamp,
                        config_timestamp,
                        request_window: request_window.0,
                        output,
                        crtc: current_crtc,
                        mode: projected_mode,
                        rotation,
                        connection,
                    },
                );
                crate::core_loop::fanout::record_outbound_telemetry(
                    yserver_protocol::x11::ClientId(owner),
                    client.byte_order,
                    &event,
                );
                let _ = client_io::write_or_buffer(client, &event);
            }
        }
    }
}
