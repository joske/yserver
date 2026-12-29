//! Single-threaded X11 request dispatch: `process_request` matches the
//! opcode and hands the request to a handler. State mutations go through
//! `&mut ServerState`, backend calls through `&mut dyn Backend`, reply and
//! event bytes through `client_io::write_or_buffer`. This file keeps the
//! dispatch `match` and the shared validation/error helpers; handlers live
//! in:
//!
//! Core protocol
//! - `windows`: window create/destroy/reparent, exposures.
//! - `drawing`: PutImage/GetImage, image text, XY↔Z conversion.
//! - `gc_pixmap_cursor`: GC, pixmap and cursor resources.
//! - `colormaps`, `fonts`, `props` (properties and atoms), `selection`
//!   (selections, SendEvent).
//! - `focus_pointer`: input focus, QueryPointer, WarpPointer.
//! - `grabs`: core grabs and AllowEvents.
//! - `input_ctl`: keyboard/pointer control and mappings, Bell.
//! - `misc`: QueryExtension, server grabs, hosts, KillClient, BIG-REQUESTS,
//!   Generic Event, X-Resource.
//!
//! Extensions
//! - `render`, `shape_xfixes`, `composite_damage`, `redirect` (Composite
//!   backing storage), `present_ext`, `dri3`, `xshm`, `glx`, `sync_ext`.
//! - `xi` (XInput), `xkb`, `xtest`.
//! - `randr_ext` (RANDR, Xinerama), `vidmode`, `saver_dpms`
//!   (MIT-SCREEN-SAVER, DPMS, IDLETIME counter).
//!
//! Tests: `tests/*` per area, `get_image_reply_tests`,
//! `largest_free_xid_gap_tests`.

mod colormaps;
mod composite_damage;
mod drawing;
mod dri3;
mod focus_pointer;
mod fonts;
mod gc_pixmap_cursor;
mod glx;
mod grabs;
mod input_ctl;
mod misc;
mod present_ext;
mod props;
mod randr_ext;
mod redirect;
mod render;
mod saver_dpms;
mod selection;
pub(crate) use selection::{SendEventCandidate, describe_wire_event};
mod shape_xfixes;
mod sync_ext;
mod vidmode;
mod window_destroy;
pub(crate) use window_destroy::{destroy_window_subtree, execute_destroy};
mod windows;
mod xi;
mod xkb;
pub(crate) use xkb::xkb_access_device;
#[cfg(unix)]
mod xshm;
mod xtest;

#[cfg(unix)]
use crate::core_loop::process_request::xshm::handle_mit_shm_request;
use crate::core_loop::process_request::{
    colormaps::{
        handle_alloc_color, handle_alloc_color_cells, handle_alloc_color_planes,
        handle_alloc_named_color, handle_copy_colormap_and_free, handle_create_colormap,
        handle_free_colormap, handle_free_colors, handle_install_colormap,
        handle_list_installed_colormaps, handle_lookup_color, handle_query_colors,
        handle_store_colors, handle_store_named_color, handle_uninstall_colormap,
    },
    composite_damage::{handle_composite_request, handle_damage_request},
    drawing::{
        handle_clear_area, handle_copy_area, handle_copy_plane, handle_fill_poly, handle_get_image,
        handle_image_text8, handle_image_text16, handle_poly_arc, handle_poly_fill_arc,
        handle_poly_fill_rectangle, handle_poly_line, handle_poly_point, handle_poly_rectangle,
        handle_poly_segment, handle_poly_text8, handle_poly_text16, handle_put_image,
        zpixmap_row_stride,
    },
    dri3::handle_dri3_request,
    fonts::{
        handle_close_font, handle_get_font_path, handle_list_fonts, handle_list_fonts_with_info,
        handle_open_font, handle_query_font, handle_query_text_extents, handle_set_font_path,
    },
    gc_pixmap_cursor::{
        handle_change_gc, handle_copy_gc, handle_create_cursor, handle_create_gc,
        handle_create_glyph_cursor, handle_create_pixmap, handle_free_cursor, handle_free_gc,
        handle_free_pixmap, handle_query_best_size, handle_recolor_cursor,
        handle_set_clip_rectangles, handle_set_dashes,
    },
    glx::handle_glx_request,
    input_ctl::{
        handle_bell, handle_change_keyboard_control, handle_change_keyboard_mapping,
        handle_change_pointer_control, handle_get_keyboard_control, handle_get_keyboard_mapping,
        handle_get_modifier_mapping, handle_get_pointer_control, handle_get_pointer_mapping,
        handle_query_keymap, handle_set_modifier_mapping, handle_set_pointer_mapping,
    },
    misc::{
        handle_big_requests_request, handle_change_hosts, handle_ge_request,
        handle_get_motion_events, handle_grab_server, handle_kill_client, handle_list_extensions,
        handle_list_hosts, handle_query_extension, handle_set_access_control,
        handle_set_close_down_mode, handle_ungrab_server, handle_x_resource_request,
        handle_xcmisc_request,
    },
    render::handle_render_request,
    vidmode::handle_xf86vidmode_request,
    xkb::handle_xkb_request,
    xtest::handle_xtest_request,
};
pub(crate) use dri3::complete_dri3_export;
pub use dri3::{Dri3ExportOp, PendingDri3Export};
pub(crate) use focus_pointer::*;
pub use fonts::install_default_font;
pub(crate) use grabs::*;
pub use present_ext::*;
pub(crate) use props::*;
pub use randr_ext::*;
pub(crate) use redirect::*;
pub(crate) use saver_dpms::*;
pub(crate) use selection::*;
pub(crate) use shape_xfixes::*;
pub(crate) use sync_ext::*;
pub(crate) use vidmode::reinstall_vidmode_gamma;
pub(crate) use windows::*;
pub(crate) use xi::*;

#[cfg(test)]
mod get_image_reply_tests;
#[cfg(test)]
mod largest_free_xid_gap_tests;
#[cfg(test)]
pub(crate) mod tests;

use std::io;

use log::debug;
use yserver_protocol::{
    x11,
    x11::{ClientId, RequestHeader, ResourceId, SequenceNumber},
};

#[cfg(test)]
use crate::core_loop::pointer_fanout::pointer_event_fanout_to_state;
use crate::{
    access::{AccessMode, Decision, RequestOpcodes, ResourceKind, ResourceTarget},
    backend::{Backend, OriginContext},
    core_loop::{client_io, client_io::WriteOutcome},
    fd::OwnedFd,
    nested::XI2_MAJOR_OPCODE,
    server::ServerState,
};

macro_rules! return_on_access_denial {
    ($result:expr, $state:ident, $client_id:ident, $sequence:ident, $request:ident $(,)?) => {
        if let Err((code, value)) = $result {
            return $crate::core_loop::process_request::emit_x11_error_with_minor(
                $state,
                $client_id,
                $sequence,
                code,
                value,
                u16::from($request.minor),
                $request.major,
            );
        }
    };
}
pub(crate) use return_on_access_denial;

macro_rules! check_resource {
    ($state:ident, $client_id:ident, $sequence:ident, $request:ident, $id:expr, $kind:expr, $mode:expr $(,)?) => {
        $crate::core_loop::process_request::return_on_access_denial!(
            $crate::core_loop::process_request::validate_resource_if_present(
                $state, $client_id, $id, $kind, $mode, $request,
            ),
            $state,
            $client_id,
            $sequence,
            $request,
        );
    };
}
pub(crate) use check_resource;

macro_rules! check_creation {
    ($state:ident, $client_id:ident, $sequence:ident, $request:ident, $id:expr, $kind:expr $(,)?) => {
        $crate::core_loop::process_request::check_creation!(
            $state, $client_id, $sequence, $request, $id, $kind, None,
        );
    };
    ($state:ident, $client_id:ident, $sequence:ident, $request:ident, $id:expr, $kind:expr, $parent:expr $(,)?) => {
        $crate::core_loop::process_request::return_on_access_denial!(
            $crate::core_loop::process_request::validate_resource_access(
                $state,
                $client_id,
                $crate::access::ResourceTarget {
                    id: $id,
                    kind: $kind,
                    creation: Some($crate::access::Creation {
                        parent: $parent,
                        owner: $client_id,
                    }),
                    owner: None,
                },
                $crate::access::AccessMode::CREATE,
                $request,
            ),
            $state,
            $client_id,
            $sequence,
            $request,
        );
    };
}
pub(crate) use check_creation;

/// XInput extension first-error base (matches `nested.rs::XI2_FIRST_ERROR`).
/// `XI_BadDevice = 0`, so the wire `BadDevice` code is `XI2_FIRST_ERROR + 0`.
const XI2_FIRST_ERROR: u8 = 157;
const XFIXES_MAJOR_OPCODE: u8 = 140;
/// Core request major opcodes for the three resource-release requests
/// that must report an unresolvable XID. Values match this file's own
/// dispatch arms and `yserver_protocol::x11::request_lengths`
/// (`54 => FreePixmap`, `60 => FreeGC`, `95 => FreeCursor`).
const FREE_PIXMAP_OPCODE: u8 = 54;
const FREE_GC_OPCODE: u8 = 60;
const FREE_CURSOR_OPCODE: u8 = 95;
const XI2_SERVER_MAJOR_VERSION: u16 = 2;
const XI2_SERVER_MINOR_VERSION: u16 = 4;
/// Highest request numbers in the corresponding Xorg dispatch tables.
const RENDER_LAST_REQUEST: u8 = 36;
const RANDR_REQUEST_COUNT: u8 = 47;
/// RANDR's fixed first-error base from `extension_metadata("RANDR")`.
const RANDR_BAD_OUTPUT: u8 = 147;
const RANDR_BAD_CRTC: u8 = 147 + 1;
const RANDR_BAD_MODE: u8 = 147 + 2;
const RANDR_BAD_PROVIDER: u8 = 147 + 3;
/// XFIXES `BadRegion` and SYNC `BadFence` wire error codes. Their extension
/// bases are fixed by `nested::extension_metadata`; the resource-specific
/// errors are offsets 0 and 2 respectively.
const XFIXES_BAD_REGION: u8 = 163;
const SYNC_BAD_FENCE: u8 = 164 + 2;
/// Xorg `PresentAllOptions`: Async, Copy, UST, Suboptimal, AsyncMayTear.
const PRESENT_ALL_OPTIONS: u32 = 0x1f;
// No RANDR_BAD_LEASE: randr.h defines `BadRRLease = 4`, but Xorg references it
// nowhere — RRLeaseType keeps dix's default `errorValue = BadValue`, so a failed
// lease lookup reports BadValue. See the FreeLease arm.
const XINPUT_LAST_REQUEST: u8 = 61;
const XKB_LAST_REQUEST: u8 = 25;
/// XKB request minors (`X_kb*`).
const X_KB_USE_EXTENSION: u8 = 0;
const X_KB_SELECT_EVENTS: u8 = 1;
const X_KB_GET_CONTROLS: u8 = 6;
const X_KB_SET_CONTROLS: u8 = 7;
const X_KB_SET_MAP: u8 = 9;
const X_KB_SET_COMPAT_MAP: u8 = 11;
const X_KB_SET_INDICATOR_MAP: u8 = 14;
const X_KB_SET_NAMES: u8 = 18;
const X_KB_SET_GEOMETRY: u8 = 20;
/// FocusChangeMask
const FOCUS_CHANGE_MASK: u32 = 0x0020_0000;

/// Outcome of `process_request` for one request.
#[derive(Debug)]
pub enum RequestOutcome {
    /// Request handled to completion. Any reply or event bytes are
    /// already buffered/written via `client_io`.
    Handled,
    /// The peer's outbound buffer overflowed (or its socket is
    /// unrecoverable); the core should issue a `Message::ClientDisconnected`.
    Disconnect(ClientId),
    /// A backend operation is still running. The core must withhold this
    /// request's flow-control credit and park later requests from the same
    /// client until the token becomes ready.
    PendingCrtcConfig(PendingCrtcConfig),
    /// A DRI3 export waits until its pixmap leaves every CRTC. Parked like
    /// [`Self::PendingCrtcConfig`].
    PendingDri3Export(PendingDri3Export),
    /// A recognized physical libinput property write. The core runner owns
    /// validation, source-targeted application, and commit ordering.
    PendingXiConfig(crate::core_loop::message::XiConfigRequest),
}

/// Dispatch one X11 request entirely on the core thread.
///
/// Every X11 core opcode (1-127) plus every extension dispatcher
/// (128 RANDR through 145 PRESENT) lives in this match. Unknown opcodes
/// return `BadRequest`, matching Xorg's `ProcBadRequest` dispatch entries.
#[allow(
    clippy::needless_pass_by_value,
    reason = "attached_fd is moved into the segment table on AttachFd; \
              passing by value keeps the OwnedFd ownership story simple"
)]
pub fn process_request(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
    attached_fd: Option<OwnedFd>,
) -> io::Result<RequestOutcome> {
    let previous_receive_request = state.receive_request;
    state.receive_request = Some(RequestOpcodes::for_request(header));
    let result = process_request_inner(
        state,
        backend,
        client_id,
        sequence,
        header,
        body,
        attached_fd,
    );
    state.receive_request = previous_receive_request;
    result
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "attached_fd is moved into the segment table on AttachFd; \
              passing by value keeps the OwnedFd ownership story simple"
)]
fn process_request_inner(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
    body: &[u8],
    attached_fd: Option<OwnedFd>,
) -> io::Result<RequestOutcome> {
    let origin = Some(OriginContext {
        client_id,
        nested_seq: sequence.0,
        opcode: header.opcode,
    });
    let access_request = RequestOpcodes::for_request(header);
    // Stamp the per-client sequence counter so any event fanouts
    // generated by this request encode the correct `seq` field.
    // Pre-F2 the legacy `nested::handle_client` did this after each
    // `handle_request`; run_core's path needs the same store, but
    // earlier — before any fanout helper reads the counter.
    if let Some(client) = state.clients.get(&client_id.0) {
        client
            .last_sequence
            .store(sequence.0, std::sync::atomic::Ordering::Relaxed);
    }
    if !x11::request_lengths::validate_core_request_length(header.opcode, header.length_units) {
        return emit_x11_error(
            state,
            client_id,
            sequence,
            x11::error::BAD_LENGTH,
            0,
            header.opcode,
        );
    }
    // Maximum request length: u16::MAX without BIG-REQUESTS,
    // MAX_BIG_REQUEST_UNITS with it (the value BigRequestsEnable advertises).
    let big_enabled = state
        .clients
        .get(&client_id.0)
        .is_some_and(|c| c.big_requests_enabled);
    let max_length_units = if big_enabled {
        x11::MAX_BIG_REQUEST_UNITS
    } else {
        u32::from(u16::MAX)
    };
    if header.length_units > max_length_units {
        // The reader parks on every Enable until the core answers it.
        if header.opcode == 135 && header.data == 0 {
            misc::release_big_requests_reader(state, client_id);
        }
        return emit_x11_error(
            state,
            client_id,
            sequence,
            x11::error::BAD_LENGTH,
            0,
            header.opcode,
        );
    }
    if header.opcode >= 128
        && state.policies_installed()
        && let Some(extension) = misc::extension_by_opcode(header.opcode)
        && let Decision::Deny(_) = state.check_extension_dispatch(
            client_id,
            extension.name,
            Some(RequestOpcodes::for_request(header)),
        )
    {
        debug!(
            "client {} #{} {} request (major {} minor {}) denied by access policy -> BadRequest",
            client_id.0, sequence.0, extension.name, header.opcode, header.data
        );
        if extension.name == "BIG-REQUESTS" && header.data == 0 {
            misc::release_big_requests_reader(state, client_id);
        }
        return emit_x11_error_with_minor(
            state,
            client_id,
            sequence,
            x11::error::BAD_REQUEST,
            0,
            u16::from(header.data),
            header.opcode,
        );
    }
    if let Some(outcome) = reject_non_local_extension_request(state, client_id, sequence, header) {
        return outcome;
    }
    // Phase F: variable-length opcodes need content-derived exact-length
    // validation (the spec's `length one less/greater than the minimum
    // required to contain the request` xts probes).
    if !x11::request_lengths::validate_exact_request_length(
        header.opcode,
        header.data,
        header.length_units,
        body,
    ) {
        let required =
            x11::request_lengths::exact_required_length(header.opcode, header.data, body);
        let preview_len = body.len().min(64);
        debug!(
            "exact-length BadLength: client={} seq={} opcode={} header.data={:#x} \
             length_units={} body.len={} required={:?} body_preview={:02x?}",
            client_id.0,
            sequence.0,
            header.opcode,
            header.data,
            header.length_units,
            body.len(),
            required,
            &body[..preview_len],
        );
        return emit_x11_error(
            state,
            client_id,
            sequence,
            x11::error::BAD_LENGTH,
            0,
            header.opcode,
        );
    }
    if matches!(header.opcode, 1..=119 | 127)
        && state.policies_installed()
        && let Decision::Deny(_) =
            state.check_core_dispatch(client_id, header.opcode, Some(access_request))
    {
        return emit_x11_error(
            state,
            client_id,
            sequence,
            x11::error::BAD_ACCESS,
            0,
            header.opcode,
        );
    }
    if matches!(header.opcode, 36 | 107 | 115)
        && state.denied_with_status(client_id, access_request)
    {
        return Ok(RequestOutcome::Handled);
    }
    // ChangeKeyboardControl asks MANAGE once on yserver's shared master
    // keyboard after exact sizing and once the mask is present; Xorg checks
    // each eligible keyboard in its loop (`dix/devices.c:2225`). Keeping this
    // before value checks makes BadValue exits precede post-dispatch sync.
    if header.opcode == 102
        && body.len() >= 4
        && let Decision::Deny(error) = state.check_device(
            client_id,
            crate::xinput::DEVICEID_MASTER_KEYBOARD,
            AccessMode::MANAGE,
            Some(access_request),
        )
    {
        return emit_device_access_denial(state, client_id, sequence, access_request, error);
    }
    if let Some(bad) = x11::request_lengths::invalid_value_mask(header.opcode, body) {
        return emit_x11_error(
            state,
            client_id,
            sequence,
            x11::error::BAD_VALUE,
            bad,
            header.opcode,
        );
    }
    // Per-opcode scalar value-range validation (Group A: fixed-position
    // fields like grab modes, owner_events bool, CopyPlane single-bit).
    if let Some(bad) = x11::request_lengths::invalid_value(header.opcode, header.data, body) {
        return emit_x11_error(
            state,
            client_id,
            sequence,
            x11::error::BAD_VALUE,
            bad,
            header.opcode,
        );
    }
    let outcome = match header.opcode {
        // ── server scheduling grab ──
        36 => handle_grab_server(state, client_id, sequence),
        37 => handle_ungrab_server(state, client_id, sequence),
        // ── void requests with local state/backend handling ──
        96 => handle_recolor_cursor(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        102 => {
            // Xorg's XkbSetRepeatKeys: the RepeatKeys control follows the
            // global auto-repeat, with a ControlsNotify for what changed.
            let old = crate::core_loop::xkb_controls::RepeatControls::of(state);
            let outcome = handle_change_keyboard_control(state, client_id, sequence, header, body);
            crate::core_loop::xkb_controls::send_controls_notify(state, &*backend, old, (0, 0));
            outcome
        }
        104 => handle_bell(state, client_id, sequence, header),
        105 => handle_change_pointer_control(state, client_id, sequence, header, body),
        107 => handle_set_screen_saver(state, client_id, sequence, header, body),
        115 => handle_force_screen_saver(state, backend, client_id, sequence, header),
        127 => log_void(client_id, sequence, "NoOperation"),
        // ── trivial replies (no state mutation, no body parsing) ──
        43 => handle_get_input_focus(state, client_id, sequence, access_request),
        44 => handle_query_keymap(state, client_id, sequence, access_request),
        103 => handle_get_keyboard_control(state, client_id, sequence, access_request),
        106 => handle_get_pointer_control(state, client_id, sequence, access_request),
        108 => handle_get_screen_saver(state, client_id, sequence),
        110 => handle_list_hosts(state, client_id, sequence),
        // ── host access control (`xhost`) ──
        109 => handle_change_hosts(state, client_id, sequence, header, body),
        111 => handle_set_access_control(state, client_id, sequence, header),
        117 => handle_get_pointer_mapping(state, client_id, sequence, access_request),
        // ── replies backed by small or backend-owned state ──
        39 => handle_get_motion_events(state, client_id, sequence, access_request, body),
        51 => handle_set_font_path(state, backend, origin, client_id, sequence, header, body),
        52 => handle_get_font_path(state, backend, client_id, sequence),
        83 => handle_list_installed_colormaps(state, client_id, sequence, access_request, body),
        // ── GC dashes (multi-byte pattern; opcode 58 is its own request,
        //    distinct from the single-byte CreateGC/ChangeGC dash form). ──
        58 => handle_set_dashes(state, client_id, sequence, access_request, body),
        // ── colormap lifecycle (BadIDChoice on duplicate ID) ──
        78 => handle_create_colormap(state, client_id, sequence, access_request, body),
        79 => handle_free_colormap(state, client_id, sequence, access_request, body),
        80 => handle_copy_colormap_and_free(state, client_id, sequence, access_request, body),
        81 => handle_install_colormap(state, client_id, sequence, access_request, body),
        82 => handle_uninstall_colormap(state, client_id, sequence, access_request, body),
        // ── SetCloseDownMode: validate mode (0/1/2 valid) ──
        112 => handle_set_close_down_mode(state, client_id, sequence, header),
        // ── KillClient (AllTemporary or by resource owner) ──
        113 => handle_kill_client(state, backend, client_id, sequence, access_request, body),
        // ── pointer/modifier mapping (reply + MappingNotify fanout) ──
        116 => handle_set_pointer_mapping(state, client_id, sequence, header, body),
        118 => {
            handle_set_modifier_mapping(state, backend, origin, client_id, sequence, header, body)
        }
        // ── state-read replies (read state, no backend, no mutation) ──
        14 => handle_get_geometry(state, client_id, sequence, access_request, body),
        15 => handle_query_tree(state, client_id, sequence, access_request, body),
        16 => handle_intern_atom(state, client_id, sequence, header, body),
        21 => handle_list_properties(state, client_id, sequence, header, body),
        23 => handle_get_selection_owner(state, client_id, sequence, body),
        40 => handle_translate_coordinates(state, client_id, sequence, access_request, body),
        // ── grabs (pure state mutation on ServerState.{pointer,key}_grabs) ──
        26 => handle_grab_pointer(state, backend, client_id, sequence, header, body),
        27 => handle_ungrab_pointer(state, backend, client_id, sequence, body),
        28 => handle_grab_button(state, client_id, sequence, header, body),
        29 => handle_ungrab_button(state, client_id, sequence, header, body),
        30 => handle_change_active_pointer_grab(state, client_id, sequence, access_request, body),
        31 => handle_grab_keyboard(state, client_id, sequence, header, body),
        32 => handle_ungrab_keyboard(state, backend, client_id, sequence, body),
        33 => handle_grab_key(state, client_id, sequence, header, body),
        34 => handle_ungrab_key(state, client_id, sequence, header, body),
        // ── font / size queries (pure state-read replies) ──
        47 => handle_query_font(state, client_id, sequence, access_request, body),
        48 => handle_query_text_extents(state, client_id, sequence, header, body),
        97 => handle_query_best_size(state, client_id, sequence, access_request, body),
        // ── properties (state mutation + PropertyNotify fanout) ──
        18 => handle_change_property(state, backend, client_id, sequence, header, body),
        19 => handle_delete_property(state, backend, client_id, sequence, header, body),
        114 => handle_rotate_properties(state, backend, client_id, sequence, header, body),
        20 => handle_get_property(state, backend, client_id, sequence, header, body),
        // ── backend-proxy replies (state-light, host-RPC) ──
        17 => handle_get_atom_name(state, backend, origin, client_id, sequence, body),
        38 => handle_query_pointer(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        41 => handle_warp_pointer(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        119 => {
            handle_get_modifier_mapping(state, backend, origin, client_id, sequence, access_request)
        }
        // ── selections + SendEvent (cross-client fanout) ──
        22 => handle_set_selection_owner(state, client_id, sequence, access_request, body),
        24 => handle_convert_selection(state, client_id, sequence, access_request, body),
        25 => handle_send_event(state, backend, client_id, sequence, header, body),
        // ── fonts (state mutation + backend lifecycle) ──
        45 => handle_open_font(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        46 => handle_close_font(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── color queries (no state, just protocol replies) ──
        84 => handle_alloc_color(state, client_id, sequence, access_request, body),
        85 => handle_alloc_named_color(state, client_id, sequence, access_request, body),
        86 => handle_alloc_color_cells(state, client_id, sequence, access_request, body),
        87 => handle_alloc_color_planes(state, client_id, sequence, access_request, body),
        88 => handle_free_colors(state, client_id, sequence, access_request, body),
        89 => handle_store_colors(state, client_id, sequence, access_request, body),
        90 => handle_store_named_color(state, client_id, sequence, access_request, body),
        91 => handle_query_colors(state, client_id, sequence, access_request, body),
        92 => handle_lookup_color(state, client_id, sequence, access_request, body),
        // ── keyboard mapping (server-wide MappingNotify + backend proxy) ──
        100 => handle_change_keyboard_mapping(state, backend, client_id, sequence, header, body),
        101 => handle_get_keyboard_mapping(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── save-set + cursor lifecycle ──
        6 => handle_change_save_set(state, client_id, sequence, header, body),
        95 => handle_free_cursor(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── pixmaps (state + backend lifecycle) ──
        53 => handle_create_pixmap(state, backend, origin, client_id, sequence, header, body),
        54 => handle_free_pixmap(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── font listing (backend proxy with reply sequence rewrite) ──
        49 => handle_list_fonts(state, backend, origin, client_id, sequence, body),
        50 => handle_list_fonts_with_info(state, backend, origin, client_id, sequence, body),
        // ── GContext (pure state mutation) ──
        55 => handle_create_gc(state, client_id, sequence, access_request, body),
        56 => handle_change_gc(state, backend, origin, client_id, sequence, header, body),
        57 => handle_copy_gc(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        59 => handle_set_clip_rectangles(state, backend, origin, client_id, sequence, header, body),
        60 => handle_free_gc(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── drawing (state read + backend RPC + damage) ──
        61 => handle_clear_area(state, backend, origin, client_id, sequence, header, body),
        62 => handle_copy_area(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        63 => handle_copy_plane(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        64 => handle_poly_point(state, backend, origin, client_id, sequence, header, body),
        65 => handle_poly_line(state, backend, origin, client_id, sequence, header, body),
        66 => handle_poly_segment(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        67 => handle_poly_rectangle(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        68 => handle_poly_arc(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        69 => handle_fill_poly(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        70 => handle_poly_fill_rectangle(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        71 => handle_poly_fill_arc(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        72 => handle_put_image(state, backend, origin, client_id, sequence, header, body),
        73 => handle_get_image(state, backend, origin, client_id, sequence, header, body),
        74 => handle_poly_text8(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        75 => handle_poly_text16(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        76 => handle_image_text8(state, backend, origin, client_id, sequence, header, body),
        77 => handle_image_text16(state, backend, origin, client_id, sequence, header, body),
        // ── focus + AllowEvents ──
        42 => handle_set_input_focus(state, client_id, sequence, header, body),
        35 => handle_allow_events(state, backend, client_id, sequence, header, body),
        // ── extension queries ──
        98 => handle_query_extension(state, backend, client_id, sequence, body),
        99 => handle_list_extensions(state, backend, client_id, sequence),
        // ── cursor creation ──
        93 => handle_create_cursor(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        94 => handle_create_glyph_cursor(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── window queries / circulation ──
        3 => handle_get_window_attributes(state, client_id, sequence, header, body),
        13 => handle_circulate_window(state, backend, client_id, sequence, header, body),
        // ── extension extension-protocol arms (standalone, not full
        //    extension dispatchers) ──
        138 => handle_ge_request(state, client_id, sequence, header), // GE
        135 => handle_big_requests_request(state, client_id, sequence, header), // BIG-REQUESTS
        // ── unmap (window lifecycle) ──
        10 => handle_unmap_window(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        11 => handle_unmap_subwindows(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── map (window lifecycle) ──
        8 => handle_map_window(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        9 => handle_map_subwindows(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── destroy (window lifecycle) ──
        4 => handle_destroy_window(state, backend, origin, client_id, sequence, header, body),
        5 => handle_destroy_subwindows(state, backend, origin, client_id, sequence, header, body),
        // ── configure (window geometry/stacking) ──
        12 => handle_configure_window(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── attributes ──
        2 => handle_change_window_attributes(
            state, backend, origin, client_id, sequence, header, body,
        ),
        // ── window create ──
        1 => handle_create_window(state, backend, origin, client_id, sequence, header, body),
        // ── reparent ──
        7 => handle_reparent_window(
            state,
            backend,
            origin,
            client_id,
            sequence,
            access_request,
            body,
        ),
        // ── XKB extension proxy ──
        136 => handle_xkb_request(state, backend, origin, client_id, sequence, header, body),
        // ── XI2 extension dispatcher ──
        137 => handle_xi2_request(state, backend, origin, client_id, sequence, header, body),
        // ── PRESENT extension dispatcher ──
        145 => handle_present_request(state, backend, origin, client_id, sequence, header, body),
        151 => handle_xinerama_request(state, client_id, sequence, header, body), // XINERAMA
        // ── DAMAGE extension dispatcher ──
        143 => handle_damage_request(state, backend, client_id, sequence, header, body),
        // ── MIT-SHM extension dispatcher ──
        #[cfg(unix)]
        130 => handle_mit_shm_request(
            state,
            backend,
            origin,
            client_id,
            sequence,
            header,
            body,
            attached_fd,
        ),
        // ── COMPOSITE extension dispatcher ──
        144 => handle_composite_request(state, backend, origin, client_id, sequence, header, body),
        // ── XFIXES extension dispatcher ──
        140 => dispatch_xfixes_request(state, backend, origin, client_id, sequence, header, body),
        // ── SHAPE extension dispatcher ──
        141 => handle_shape_request(state, backend, origin, client_id, sequence, header, body),
        // ── SYNC extension dispatcher ──
        142 => handle_sync_request(state, backend, client_id, sequence, header, body),
        // ── RANDR extension dispatcher ──
        128 => handle_randr_request(state, backend, client_id, sequence, header, body),
        // ── RENDER extension dispatcher ──
        133 => handle_render_request(state, backend, origin, client_id, sequence, header, body),
        // ── DPMS extension dispatcher ──
        134 => handle_dpms_request(state, backend, client_id, sequence, header, body),
        // ── XTEST extension dispatcher ──
        146 => handle_xtest_request(state, backend, client_id, sequence, header, body),
        // ── DRI3 extension dispatcher ──
        147 => handle_dri3_request(
            state,
            backend,
            client_id,
            sequence,
            header,
            body,
            attached_fd,
        ),
        // ── GLX extension dispatcher ──
        148 => handle_glx_request(state, backend, origin, client_id, sequence, header, body),
        // ── X-Resource (XRes) extension dispatcher ──
        149 => handle_x_resource_request(state, client_id, sequence, header, body),
        // ── MIT-SCREEN-SAVER extension dispatcher ──
        150 => handle_screen_saver_request(state, backend, client_id, sequence, header, body),
        // ── XC-MISC extension dispatcher ──
        152 => handle_xcmisc_request(state, client_id, sequence, header, body),
        // ── XFree86-VidModeExtension dispatcher ──
        153 => handle_xf86vidmode_request(state, backend, client_id, sequence, header, body),
        // ── RECORD extension dispatcher ──
        154 => crate::core_loop::record::handle_record_request(
            state, client_id, sequence, header, body,
        ),
        opcode => {
            debug!(
                "client {} #{} unknown opcode {} ({} bytes) -> BadRequest",
                client_id.0,
                sequence.0,
                opcode,
                body.len() + 4
            );
            emit_x11_error(
                state,
                client_id,
                sequence,
                x11::error::BAD_REQUEST,
                0,
                opcode,
            )
        }
    };
    backend.sync_floating_keyboard_states(state);
    outcome
}

/// Apply Xorg's per-client locality policy before an extension handler sees a
/// request.  Extensions remain advertised; remote clients receive the same
/// dispatch errors that they do from Xorg.
fn reject_non_local_extension_request(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    header: RequestHeader,
) -> Option<io::Result<RequestOutcome>> {
    let (is_local, fd_passing) = state
        .clients
        .get(&client_id.0)
        .map_or((true, true), |client| (client.is_local, client.fd_passing));

    // DRI3 needs a DESCRIPTOR, not merely a local peer — every one of its
    // requests either sends or receives one. So it is gated on
    // `fd_passing`, which is false for any TCP peer however local.
    //
    // This is finer-grained than Xorg, deliberately. There a loopback TCP
    // client is `client->local` (`xtransLocalClient`, os/access.c), so
    // DRI3 dispatch is allowed and the request fails later, at the
    // descriptor it cannot carry. Same refusal, worse diagnosis: the
    // client sees the extension work and then break. Refusing at the gate
    // reports `BadMatch` where the client already handles it.
    if header.opcode == 147 && !fd_passing {
        return Some(emit_x11_error_with_minor(
            state,
            client_id,
            sequence,
            x11::error::BAD_MATCH,
            0,
            u16::from(header.data),
            147,
        ));
    }

    // MIT-SHM's two descriptor-bearing minors need the same treatment, and
    // for the same reason: `is_local` is an ADDRESS property, so a loopback
    // TCP peer is local and reaches them, then fails at the descriptor the
    // transport cannot carry. `Attach` is deliberately NOT here — it passes
    // a SysV shmid, not a descriptor, and stays available to a local TCP
    // client (see `tcp_tests.rs`). Neither is `QueryVersion`.
    //
    // The codes are Xorg's, per minor rather than uniform: `ProcShmAttachFd`
    // reaches `ReadFdFromClient` and returns `BadMatch` when it fails
    // (`Xext/shm.c:1163`), while `ProcShmCreateSegment` returns `BadAlloc`
    // when `WriteFdToClient` does (`Xext/shm.c:1323`). A client that handles
    // Xorg's answer handles ours.
    if header.opcode == 130 && !fd_passing {
        use yserver_protocol::x11::mit_shm;
        let code = match header.data {
            mit_shm::ATTACH_FD => Some(x11::error::BAD_MATCH),
            mit_shm::CREATE_SEGMENT => Some(x11::error::BAD_ALLOC),
            _ => None,
        };
        if let Some(code) = code {
            return Some(emit_x11_error_with_minor(
                state,
                client_id,
                sequence,
                code,
                0,
                u16::from(header.data),
                130,
            ));
        }
    }

    if is_local {
        return None;
    }

    match header.opcode {
        // dri3/dri3_request.c rejects every DRI3 request from a non-local
        // client, before inspecting its minor opcode or body.
        147 => Some(emit_x11_error_with_minor(
            state,
            client_id,
            sequence,
            x11::error::BAD_MATCH,
            0,
            u16::from(header.data),
            147,
        )),
        // Xext/shm.c keeps QueryVersion available to remote clients but
        // rejects the descriptor- and shared-memory-bearing requests.
        130 if header.data != yserver_protocol::x11::mit_shm::QUERY_VERSION => {
            Some(emit_x11_error_with_minor(
                state,
                client_id,
                sequence,
                x11::error::BAD_REQUEST,
                0,
                u16::from(header.data),
                130,
            ))
        }
        // Xext/vidmode.c lets its read-only requests through for remote
        // clients, but reports ClientNotLocal for known mutating minors and
        // BadRequest for unknown minors.
        153 => {
            use crate::nested::{XF86VIDMODE_FIRST_ERROR, XF86VIDMODE_MAJOR_OPCODE};
            use yserver_protocol::x11::xf86vidmode as x11vm;

            let code = match header.data {
                x11vm::QUERY_VERSION
                | x11vm::GET_MODE_LINE
                | x11vm::GET_MONITOR
                | x11vm::GET_ALL_MODE_LINES
                | x11vm::VALIDATE_MODE_LINE
                | x11vm::GET_VIEW_PORT
                | x11vm::GET_DOT_CLOCKS
                | x11vm::SET_CLIENT_VERSION
                | x11vm::GET_GAMMA
                | x11vm::GET_GAMMA_RAMP
                | x11vm::GET_GAMMA_RAMP_SIZE
                | x11vm::GET_PERMISSIONS => return None,
                x11vm::MOD_MODE_LINE
                | x11vm::SWITCH_MODE
                | x11vm::LOCK_MODE_SWITCH
                | x11vm::ADD_MODE_LINE
                | x11vm::DELETE_MODE_LINE
                | x11vm::SWITCH_TO_MODE
                | x11vm::SET_VIEW_PORT
                | x11vm::SET_GAMMA
                | x11vm::SET_GAMMA_RAMP => XF86VIDMODE_FIRST_ERROR + x11vm::CLIENT_NOT_LOCAL,
                _ => x11::error::BAD_REQUEST,
            };
            Some(emit_x11_error_with_minor(
                state,
                client_id,
                sequence,
                code,
                0,
                u16::from(header.data),
                XF86VIDMODE_MAJOR_OPCODE,
            ))
        }
        // Present intentionally has no locality gate in Xorg.
        _ => None,
    }
}

/// Special-case writer for MIT-SHM CreateSegment: sends a normal X11
/// reply alongside an SCM_RIGHTS file descriptor. This is the one path
/// where the lifted code reaches around `client_io::write_or_buffer`
/// because the kernel only delivers the fd if it accompanies inline
/// bytes — buffering would split them apart. Once the outbound buffer
/// is non-empty we can't insert an FD-carrying frame, so we drain
/// first.
fn send_reply_with_fd(
    client: &mut crate::server::ClientState,
    bytes: &[u8],
    fd: crate::fd::RawFd,
) -> io::Result<()> {
    if client.gone {
        return Ok(());
    }
    if !client.fd_passing {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file descriptor passing is unavailable on this transport",
        ));
    }
    // Queued with the client's output, as Xorg's `WriteFdToClient`: a
    // client that reads slowly holds up only itself.
    match client_io::write_with_fd(client, bytes, fd)? {
        client_io::WriteOutcome::Done | client_io::WriteOutcome::WouldBlock => Ok(()),
        client_io::WriteOutcome::Disconnect => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "client outbound disconnect during fd send",
        )),
    }
}

/// A window or pixmap of that id.
fn drawable_exists(state: &ServerState, id: ResourceId) -> bool {
    state.resources.window(id).is_some() || state.resources.pixmap(id).is_some()
}

#[derive(Debug, Clone, Copy)]
struct PresentDomainSelection {
    crtc_id: u32,
    crtc_epoch: u64,
    msc_offset: u64,
    raw_msc: u64,
    raw_ust: u64,
}

#[derive(Debug)]
struct CurrentVidModeOutput {
    output_id: u32,
    crtc_id: u32,
    connector: String,
    mode: yserver_protocol::x11::xf86vidmode::ModeLine,
}

fn motion_history_range(
    state: &ServerState,
    start: u32,
    stop: u32,
) -> Vec<crate::server::PointerMotionRecord> {
    let now = state.timestamp_now();
    let start = if start == 0 { now } else { start };
    let stop = if stop == 0 { now } else { stop.min(now) };
    if start > stop || start > now {
        return Vec::new();
    }
    state
        .pointer_motion_history
        .iter()
        .copied()
        .filter(|record| (start..=stop).contains(&record.time))
        .collect()
}

fn supported_pixmap_depth(depth: u8) -> bool {
    matches!(depth, 1 | 4 | 8 | 24 | 32)
}

/// Resolve a `Drawable` resource id to its kind + depth for error
/// validation. Mirrors Xorg's `dixLookupDrawable` shape: the four
/// outcomes the spec distinguishes.
enum DrawableLookup {
    InputOutputWindow { depth: u8 },
    InputOnlyWindow,
    Pixmap { depth: u8 },
    Missing,
}

fn drawable_lookup(state: &ServerState, id: ResourceId) -> DrawableLookup {
    if let Some(w) = state.resources.window(id) {
        return match w.class {
            crate::resources::WindowClass::InputOnly => DrawableLookup::InputOnlyWindow,
            // `CopyFromParent` / `Other` only show up pre-CreateWindow
            // resolution and shouldn't be reachable for a registered window;
            // treat them the same as the regular InputOutput case.
            crate::resources::WindowClass::InputOutput
            | crate::resources::WindowClass::CopyFromParent
            | crate::resources::WindowClass::Other(_) => {
                DrawableLookup::InputOutputWindow { depth: w.depth }
            }
        };
    }
    if let Some(p) = state.resources.pixmap(id) {
        return DrawableLookup::Pixmap { depth: p.depth };
    }
    DrawableLookup::Missing
}

/// Result of validating (drawable, gc) for a paint request. The
/// shape mirrors Xorg's `VALIDATE_DRAWABLE_AND_GC` macro: emit
/// BadDrawable, BadMatch (inputonly), BadGC, or BadMatch
/// (gc-drawable-depth) in that priority order.
/// Optional access modes let callers that share this structural check
/// defer or omit policy checks while retaining the request's site order.
///
/// `gc-drawable-screen` is not modelled — yserver has one screen
/// so the BadMatch-screen case is structurally unreachable, and
/// XTS marks the corresponding TPs UNSUPPORTED on a single-screen
/// server already.
fn validate_drawable_and_gc(
    state: &ServerState,
    client: ClientId,
    request: RequestOpcodes,
    drawable: ResourceId,
    gc: ResourceId,
    drawable_mode: Option<AccessMode>,
    gc_mode: Option<AccessMode>,
) -> Result<(), (u8, u32)> {
    let (target_depth, drawable_kind) = match drawable_lookup(state, drawable) {
        DrawableLookup::InputOutputWindow { depth } => (depth, ResourceKind::Window),
        DrawableLookup::Pixmap { depth } => (depth, ResourceKind::Pixmap),
        DrawableLookup::InputOnlyWindow => return Err((x11::error::BAD_MATCH, 0)),
        DrawableLookup::Missing => return Err((x11::error::BAD_DRAWABLE, drawable.0)),
    };
    if let Some(mode) = drawable_mode {
        validate_resource_access(
            state,
            client,
            ResourceTarget {
                owner: None,
                id: drawable,
                kind: drawable_kind,
                creation: None,
            },
            mode,
            request,
        )?;
    }
    let Some(gc_entry) = state.resources.gc(gc) else {
        return Err((x11::error::BAD_GC, gc.0));
    };
    if let Some(mode) = gc_mode {
        validate_resource_access(
            state,
            client,
            ResourceTarget {
                owner: None,
                id: gc,
                kind: ResourceKind::Gc,
                creation: None,
            },
            mode,
            request,
        )?;
    }
    // GC depth is fixed at CreateGC to the depth of the origin drawable
    // (X11 spec). Stored on the GC entry directly so it survives the
    // origin drawable being freed. `depth == 0` means "GC was created
    // before the depth field was tracked" — skip the check rather than
    // emit a spurious BadMatch.
    if gc_entry.depth != 0 && gc_entry.depth != target_depth {
        return Err((x11::error::BAD_MATCH, 0));
    }
    Ok(())
}

/// Sibling of [`validate_drawable_and_gc`] for paint ops that consume
/// a drawable WITHOUT a GC depth-match constraint — the `src` side of
/// `CopyPlane`, for instance, where any depth is acceptable because
/// the plane mask extracts a single bit from whatever the source is.
/// Still emits BadDrawable for missing and BadMatch for `InputOnly`
/// windows.
fn validate_drawable_only(
    state: &ServerState,
    client: ClientId,
    request: RequestOpcodes,
    drawable: ResourceId,
    mode: AccessMode,
) -> Result<(), (u8, u32)> {
    let kind = match drawable_lookup(state, drawable) {
        DrawableLookup::InputOutputWindow { .. } => Ok(ResourceKind::Window),
        DrawableLookup::Pixmap { .. } => Ok(ResourceKind::Pixmap),
        DrawableLookup::InputOnlyWindow => Err((x11::error::BAD_MATCH, 0)),
        DrawableLookup::Missing => Err((x11::error::BAD_DRAWABLE, drawable.0)),
    }?;
    validate_resource_access(
        state,
        client,
        ResourceTarget {
            owner: None,
            id: drawable,
            kind,
            creation: None,
        },
        mode,
        request,
    )
}

/// Sibling for ChangeGC / SetDashes / SetClipRectangles: BadGC on
/// missing id, no drawable involvement. When a mode is supplied, it
/// asks the resource policy after resolving the GC. Mirrors Xorg's
/// `dixLookupGC` gate (`dix/dispatch.c:1589,1639,1664`).
fn validate_gc_only(
    state: &ServerState,
    client: ClientId,
    request: RequestOpcodes,
    gc: ResourceId,
    mode: Option<AccessMode>,
) -> Result<(), (u8, u32)> {
    if state.resources.gc(gc).is_some() {
        if let Some(mode) = mode {
            validate_resource_access(
                state,
                client,
                ResourceTarget {
                    owner: None,
                    id: gc,
                    kind: ResourceKind::Gc,
                    creation: None,
                },
                mode,
                request,
            )
        } else {
            Ok(())
        }
    } else {
        Err((x11::error::BAD_GC, gc.0))
    }
}

pub(super) fn validate_resource_access(
    state: &ServerState,
    client: ClientId,
    target: ResourceTarget,
    mode: AccessMode,
    request: RequestOpcodes,
) -> Result<(), (u8, u32)> {
    match state.check_resource(client, &target, mode, Some(request)) {
        Decision::Allow => Ok(()),
        Decision::Deny(error) => Err((error.code, error.value)),
    }
}

/// Resolve a core X resource's concrete kind using the same narrow store
/// order that KillClient uses. Extension resources and colormaps remain out
/// of this lookup so their existing KillClient behavior stays unchanged.
pub(super) fn core_resource_kind_for_access(
    state: &ServerState,
    id: ResourceId,
) -> Option<ResourceKind> {
    [
        ResourceKind::Window,
        ResourceKind::Pixmap,
        ResourceKind::Gc,
        ResourceKind::Font,
        ResourceKind::Cursor,
        ResourceKind::Picture,
        ResourceKind::GlyphSet,
        ResourceKind::Dri3Syncobj,
    ]
    .into_iter()
    .find(|kind| state.access_resource_owner(id, *kind).is_some())
}

/// Resolve any policy-visible X resource in a deterministic store order.
/// Keep the eight core-store kinds first, in `core_resource_kind_for_access`
/// order, then check the remaining extension stores in `ResourceKind` order.
pub(super) fn arbitrary_resource_kind_for_access(
    state: &ServerState,
    id: ResourceId,
) -> Option<ResourceKind> {
    core_resource_kind_for_access(state, id).or_else(|| {
        [
            ResourceKind::Colormap,
            ResourceKind::Region,
            ResourceKind::PointerBarrier,
            ResourceKind::SyncCounter,
            ResourceKind::SyncAlarm,
            ResourceKind::SyncFence,
            ResourceKind::Damage,
            ResourceKind::PresentEventSelection,
            ResourceKind::ShmSegment,
            ResourceKind::GlxContext,
            ResourceKind::GlxDrawable,
            ResourceKind::RecordContext,
            ResourceKind::RandrOutput,
            ResourceKind::RandrCrtc,
            ResourceKind::RandrMode,
            ResourceKind::RandrProvider,
        ]
        .into_iter()
        .find(|kind| state.access_resource_owner(id, *kind).is_some())
    })
}

fn validate_resource_if_present_with_resolver(
    state: &ServerState,
    client: ClientId,
    id: ResourceId,
    mode: AccessMode,
    request: RequestOpcodes,
    resolve: fn(&ServerState, ResourceId) -> Option<ResourceKind>,
) -> Result<(), (u8, u32)> {
    if !state.policies_installed() || client == crate::resources::SERVER_OWNER {
        return Ok(());
    }
    let Some(kind) = resolve(state, id) else {
        return Ok(());
    };
    validate_resource_access(
        state,
        client,
        ResourceTarget {
            owner: None,
            id,
            kind,
            creation: None,
        },
        mode,
        request,
    )
}

/// Check an arbitrary core X resource operand, preserving unresolved-id
/// behavior and KillClient's core-store scope.
pub(super) fn validate_core_resource_if_present(
    state: &ServerState,
    client: ClientId,
    id: ResourceId,
    mode: AccessMode,
    request: RequestOpcodes,
) -> Result<(), (u8, u32)> {
    validate_resource_if_present_with_resolver(
        state,
        client,
        id,
        mode,
        request,
        core_resource_kind_for_access,
    )
}

/// Check an arbitrary policy-visible resource operand without making an
/// unresolved id into a new validity error.
pub(super) fn validate_arbitrary_resource_if_present(
    state: &ServerState,
    client: ClientId,
    id: ResourceId,
    mode: AccessMode,
    request: RequestOpcodes,
) -> Result<(), (u8, u32)> {
    validate_resource_if_present_with_resolver(
        state,
        client,
        id,
        mode,
        request,
        arbitrary_resource_kind_for_access,
    )
}

/// Check the client that owns an arbitrary policy-visible resource operand,
/// preserving None, unresolved-id, and server-owned behavior.
pub(super) fn validate_arbitrary_client_if_present(
    state: &ServerState,
    client: ClientId,
    id: ResourceId,
    mode: AccessMode,
    request: RequestOpcodes,
) -> Result<(), (u8, u32)> {
    if !state.policies_installed() || id.0 == 0 {
        return Ok(());
    }
    let Some(kind) = arbitrary_resource_kind_for_access(state, id) else {
        return Ok(());
    };
    let Some(owner) = state.access_resource_owner(id, kind) else {
        return Ok(());
    };
    if owner == crate::resources::SERVER_OWNER {
        return Ok(());
    }
    match state.check_client(client, owner, mode, Some(request)) {
        Decision::Allow => Ok(()),
        Decision::Deny(error) => Err((error.code, error.value)),
    }
}

/// Whether a client connected as untrusted, for a check the policy cannot make
/// because the object does not exist.
pub(super) fn client_is_untrusted(state: &ServerState, client: ClientId) -> bool {
    state
        .clients
        .get(&client.0)
        .is_some_and(|c| c.admission.is_untrusted())
}

/// Check an operand whose historical validation is missing, without
/// introducing a new error when its id does not resolve to this type.
pub(super) fn validate_resource_if_present(
    state: &ServerState,
    client: ClientId,
    id: ResourceId,
    kind: ResourceKind,
    mode: AccessMode,
    request: RequestOpcodes,
) -> Result<(), (u8, u32)> {
    if !state.policies_installed() || client == crate::resources::SERVER_OWNER {
        return Ok(());
    }
    if state.access_resource_owner(id, kind).is_none() {
        return Ok(());
    }
    validate_resource_access(
        state,
        client,
        ResourceTarget {
            owner: None,
            id,
            kind,
            creation: None,
        },
        mode,
        request,
    )
}

/// Encode an X11 protocol error and ship it to the client through
/// `client_io::write_or_buffer`. Mirrors `nested::emit_x11_error` but
/// operates on the new `&mut ClientState` plumbing.
fn emit_x11_error(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    code: u8,
    bad_value: u32,
    major_opcode: u8,
) -> io::Result<RequestOutcome> {
    emit_x11_error_with_minor(state, client_id, sequence, code, bad_value, 0, major_opcode)
}

pub(super) fn emit_x11_error_with_minor(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    code: u8,
    bad_value: u32,
    minor_opcode: u16,
    major_opcode: u8,
) -> io::Result<RequestOutcome> {
    debug!(
        "emit_x11_error: client={} seq={} code={} bad_value=0x{:x} minor={} major_opcode={}",
        client_id.0, sequence.0, code, bad_value, minor_opcode, major_opcode
    );
    let Some(client) = state.clients.get_mut(&client_id.0) else {
        return Ok(RequestOutcome::Handled);
    };
    let byte_order = client.byte_order;
    let mut buf: Vec<u8> = Vec::with_capacity(32);
    x11::write_error(
        &mut buf,
        byte_order,
        sequence,
        code,
        bad_value,
        minor_opcode,
        major_opcode,
    )?;
    Ok(write_to_client(client, client_id, &buf))
}

pub(in crate::core_loop) fn emit_device_access_denial(
    state: &mut ServerState,
    client_id: ClientId,
    sequence: SequenceNumber,
    request: crate::access::RequestOpcodes,
    error: crate::access::DenyError,
) -> io::Result<RequestOutcome> {
    emit_x11_error_with_minor(
        state,
        client_id,
        sequence,
        error.code,
        error.value,
        u16::from(if request.major < 128 {
            0
        } else {
            request.minor
        }),
        request.major,
    )
}

fn log_void(
    client_id: ClientId,
    sequence: SequenceNumber,
    name: &str,
) -> io::Result<RequestOutcome> {
    debug!("client {} #{} {name}", client_id.0, sequence.0);
    Ok(RequestOutcome::Handled)
}

fn xid_out_of_client_range(state: &ServerState, client_id: ClientId, xid: u32) -> bool {
    let Some(client) = state.clients.get(&client_id.0) else {
        return false;
    };
    !crate::server::IdAllocator::validate_owned(
        xid,
        client.resource_id_base,
        client.resource_id_mask,
    )
}

/// Xorg `LegalNewID`: true when `xid` is inside `client_id`'s resource-ID
/// range and not occupied in any server namespace.
pub(crate) fn new_xid_is_legal(state: &ServerState, client_id: ClientId, xid: u32) -> bool {
    !xid_out_of_client_range(state, client_id, xid) && !state.xid_occupied(xid)
}

/// Compute the expected ZPixmap data length for `width × height` at
/// `depth`, returning `None` for unsupported depths or arithmetic
/// overflow. Mirrors `nested::zpixmap_expected_len`.
fn zpixmap_expected_len(width: u16, height: u16, depth: u8) -> Option<usize> {
    let stride_bytes = zpixmap_row_stride(width, depth)?;
    stride_bytes.checked_mul(usize::from(height))
}

/// True for a window that is not viewable (Xorg: not realized); false for pixmaps.
fn window_unviewable(state: &ServerState, id: ResourceId) -> bool {
    state
        .resources
        .window(id)
        .is_some_and(|w| w.map_state != crate::resources::MapState::Viewable)
}

/// Rectangle in destination-window-local coordinates, used by the
/// X11 CopyArea clipping pipeline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CopyAreaSubRect {
    x: i16,
    y: i16,
    width: u16,
    height: u16,
}

pub(super) fn write_to_client(
    client: &mut crate::server::ClientState,
    client_id: ClientId,
    bytes: &[u8],
) -> RequestOutcome {
    crate::core_loop::fanout::record_outbound_telemetry(client_id, client.byte_order, bytes);
    match client_io::write_or_buffer(client, bytes) {
        Ok(WriteOutcome::Done | WriteOutcome::WouldBlock) => RequestOutcome::Handled,
        Ok(WriteOutcome::Disconnect) => RequestOutcome::Disconnect(client_id),
        Err(_) => RequestOutcome::Disconnect(client_id),
    }
}
