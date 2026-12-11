//! A host's selection bridge: a window of the server's own that owns X
//! selections on the host's behalf and asks X clients for theirs, as a
//! Wayland compositor's X window manager does with a window of its own
//! (wlroots' `xwayland/selection`).
//!
//! A server window has no connection, so what the selection protocol would
//! send it -- the `SelectionRequest` a client's `ConvertSelection` sends a
//! selection's owner, the `SelectionClear` its owner hears when another
//! takes it, the `SelectionNotify` an owner sends the server window that
//! asked, and the `PropertyNotify` of a property on it -- is queued in
//! `Rootless` for the host to take ([`take_selection_events`]). So is the
//! `PropertyNotify` of a client's window the host watches
//! ([`watch_properties`]), the requestor of a transfer it answers, and that
//! window's destruction. With both the host can run ICCCM's INCR transfers
//! either way; the protocol itself is the host's. And as a compositor's X
//! window manager selects XFIXES `SelectionNotify`, the host hears who owns
//! the selections it watches ([`watch_selection`]) each time that changes,
//! so it never has to look.
//!
//! Only the bridge's own windows are the host's: its selection window
//! ([`selection_window`]), which owns selections, and the requestor windows
//! it asks owners from, one per conversion ([`create_requestor`]). The
//! server's other windows (the window manager's check window, which owns
//! `WM_S0`) hear nothing, as a window whose client is gone.
//!
//! The server's own actions use the requests' apply halves, past their
//! parsing and their checks: every client hears what it would from another
//! client's request. The server passes every access check
//! (`ServerState::check_resource` allows `SERVER_OWNER`), so what is left to
//! check is what the request would refuse as `BadWindow` or `BadAtom`.

use std::collections::HashSet;

use yserver_protocol::x11::{AtomId, ClientByteOrder, ResourceId, SequenceNumber};

use crate::{
    access::{Decision, EventBatch, EventDescription, EventSubject},
    backend::Backend,
    resources::{ROOT_WINDOW, ROOTLESS_SELECTION_WINDOW, SERVER_OWNER},
    server::{
        ROOTLESS_REQUESTOR_XID_FIRST, ROOTLESS_REQUESTOR_XID_LAST, SelectionOwner, ServerState,
    },
};

/// A selection event for the server's selection window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionEvent {
    /// A client's `ConvertSelection` of a selection the server's window
    /// owns: the `SelectionRequest` the owner would be sent.
    Request {
        /// The request's time, or 0 for `CurrentTime`.
        time: u32,
        /// The client's window the answer goes to.
        requestor: ResourceId,
        selection: AtomId,
        /// The type asked for.
        target: AtomId,
        /// Where on `requestor` to put it; `None` from an obsolete client,
        /// which means `target`.
        property: AtomId,
    },
    /// The `SelectionNotify` a selection's owner sent the server's window
    /// that asked for it, or the server sent itself when nothing owned it.
    Notify {
        /// The window that asked ([`convert_selection`]'s `requestor`).
        requestor: ResourceId,
        /// The answer's time. ICCCM §2.2 has the owner answer with its
        /// request's ([`convert_selection`]'s `time`), so an answer with
        /// another time is to another request.
        time: u32,
        selection: AtomId,
        /// The type asked for.
        target: AtomId,
        /// Where the answer is on the server's window; `None` when there is
        /// none.
        property: AtomId,
    },
    /// The `PropertyNotify` of `property` on the server's selection window
    /// or a window the host watches: a new value, or `deleted`. `time` is
    /// the event's, the server's time when it changed.
    Property {
        window: ResourceId,
        property: AtomId,
        time: u32,
        deleted: bool,
    },
    /// The `SelectionClear` the server's window would be sent: it owned
    /// `selection`, and a client took it or the server gave it up
    /// (`dix/selection.c:183-191`). `time` is the new owner's.
    Clear { selection: AtomId, time: u32 },
    /// A window the host watched ([`watch_properties`]) was destroyed: its
    /// watch is over, and so is a transfer to it.
    Destroyed { window: ResourceId },
    /// The owner of a selection the host watches ([`watch_selection`])
    /// changed, as XFIXES `SelectionNotify` tells a client that selected
    /// it, under the same three causes (`xfixes/select.c`): a
    /// `SetSelectionOwner`, the server's own included, gives `owner`
    /// (`None` for a release); the owner's window destroyed or its client
    /// gone gives `None`. `time` is the selection's last-change time.
    Owner {
        selection: AtomId,
        owner: Option<ResourceId>,
        time: u32,
    },
}

/// What the server's selection request named that does not exist: the
/// error the request would have had.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionError {
    BadWindow(ResourceId),
    BadAtom(AtomId),
    /// A property format other than 8, 16 or 32.
    BadValue(u32),
    /// Property data that is not a whole number of `format`-bit items.
    BadLength,
}

/// The selection bridge's share of `Rootless`.
#[derive(Debug, Default)]
pub(crate) struct SelectionBridge {
    /// What was sent the server's selection window.
    events: Vec<SelectionEvent>,
    /// The client windows whose `PropertyNotify` the host hears.
    watched: HashSet<ResourceId>,
    /// The selections whose owner changes the host hears.
    selections: HashSet<AtomId>,
    /// Where the search for the next requestor window's id starts.
    next_requestor: u32,
}

/// The server's selection window, made the first time it is asked for (and
/// again after a server reset took it): an unmapped `InputOnly` child of the
/// root.
#[must_use]
pub fn selection_window(state: &mut ServerState) -> ResourceId {
    if state.resources.window(ROOTLESS_SELECTION_WINDOW).is_none() {
        super::wm::create_input_only_as_server(state, ROOTLESS_SELECTION_WINDOW);
    }
    ROOTLESS_SELECTION_WINDOW
}

/// What was sent the server's selection window since the last call, in the
/// order it was sent.
pub fn take_selection_events(state: &mut ServerState) -> Vec<SelectionEvent> {
    state
        .rootless
        .as_mut()
        .map(|r| std::mem::take(&mut r.selection.events))
        .unwrap_or_default()
}

/// Hear the `PropertyNotify` of `window` ([`SelectionEvent::Property`]), or
/// stop (`watch == false`), as a client selecting `PropertyChangeMask` there
/// would: what an owner sending a requestor an INCR transfer waits for. The
/// watch ends when the window is destroyed. No-op when rootless is off.
pub fn watch_properties(state: &mut ServerState, window: ResourceId, watch: bool) {
    let Some(rootless) = state.rootless.as_mut() else {
        return;
    };
    if watch {
        rootless.selection.watched.insert(window);
    } else {
        rootless.selection.watched.remove(&window);
    }
}

/// Hear each change of `selection`'s owner ([`SelectionEvent::Owner`]), or
/// stop (`watch == false`), as a client's XFIXES `SelectSelectionInput`
/// with all three causes would. What owns it now is `state.selections`,
/// read once when the watch starts. No-op when rootless is off.
///
/// # Errors
///
/// `selection` is not an atom.
pub fn watch_selection(
    state: &mut ServerState,
    selection: AtomId,
    watch: bool,
) -> Result<(), SelectionError> {
    atoms_exist(state, &[selection])?;
    if let Some(rootless) = state.rootless.as_mut() {
        if watch {
            rootless.selection.selections.insert(selection);
        } else {
            rootless.selection.selections.remove(&selection);
        }
    }
    Ok(())
}

/// XFIXES `SelectionNotify` hook: `selection`'s owner is `owner` now (0 for
/// none), its last change at `time`; a watched selection is the host's to
/// hear.
pub(crate) fn note_owner(state: &mut ServerState, selection: AtomId, owner: u32, time: u32) {
    let watched = state
        .rootless
        .as_ref()
        .is_some_and(|rootless| rootless.selection.selections.contains(&selection));
    if !watched {
        return;
    }
    let descriptions = [EventDescription::extension(
        crate::nested::XFIXES_FIRST_EVENT,
        crate::nested::XFIXES_MAJOR_OPCODE,
        0,
    )];
    let batch = EventBatch::new(&descriptions);
    if let Decision::Deny(_) = state.check_receive(
        SERVER_OWNER,
        EventSubject::Global,
        &batch,
        state.receive_request,
    ) {
        return;
    }
    push(
        state,
        SelectionEvent::Owner {
            selection,
            owner: (owner != 0).then_some(ResourceId(owner)),
            time,
        },
    );
}

/// `window` was destroyed: its watch ends (`DeleteWindowFromAnyEvents`),
/// and the host hears it ([`SelectionEvent::Destroyed`]).
pub(crate) fn forget_window(state: &mut ServerState, window: ResourceId) {
    if let Some(rootless) = state.rootless.as_mut()
        && rootless.selection.watched.remove(&window)
    {
        rootless
            .selection
            .events
            .push(SelectionEvent::Destroyed { window });
    }
}

/// `window` is the bridge's own, the server's selection window.
fn is_bridge_window(state: &ServerState, window: ResourceId) -> bool {
    window == ROOTLESS_SELECTION_WINDOW
        && state.resources.window_owner(window) == Some(SERVER_OWNER)
}

/// `window` is one of the bridge's requestor windows ([`create_requestor`]).
fn is_requestor_window(state: &ServerState, window: ResourceId) -> bool {
    (ROOTLESS_REQUESTOR_XID_FIRST..=ROOTLESS_REQUESTOR_XID_LAST).contains(&window.0)
        && state.resources.window_owner(window) == Some(SERVER_OWNER)
}

/// `window` is one the bridge asks owners from: its selection window or a
/// requestor window.
fn is_bridge_destination(state: &ServerState, window: ResourceId) -> bool {
    is_bridge_window(state, window) || is_requestor_window(state, window)
}

/// Whether a `SendEvent` addressed to `window` will be received by the host
/// selection bridge. The request handler asks access policies before it
/// queues the bridge's notification.
pub(crate) fn is_selection_bridge_window(state: &ServerState, window: ResourceId) -> bool {
    state.rootless.is_some() && is_bridge_destination(state, window)
}

/// Whether `window`, a selection's owner, is the bridge's selection window,
/// whose `SelectionRequest`s the host answers.
pub(crate) fn is_selection_bridge_owner(state: &ServerState, window: ResourceId) -> bool {
    state.rootless.is_some() && is_bridge_window(state, window)
}

fn push(state: &mut ServerState, event: SelectionEvent) {
    if let Some(rootless) = state.rootless.as_mut() {
        rootless.selection.events.push(event);
    }
}

/// The server set `owner` (the record's `client`, the one that hears
/// what the selection's owner is sent), and it is the bridge's window.
fn bridge_owns(state: &ServerState, owner: &SelectionOwner) -> bool {
    owner.client == Some(SERVER_OWNER) && is_bridge_window(state, owner.window)
}

/// `ConvertSelection` hook: a selection the server's window owns is
/// answered by the host. Whether the request was taken here.
pub(crate) fn note_request(
    state: &mut ServerState,
    owner: &SelectionOwner,
    event: SelectionEvent,
) -> bool {
    if state.rootless.is_none() || !bridge_owns(state, owner) {
        return false;
    }
    push(state, event);
    true
}

/// `SetSelectionOwner` hook: `old` was the server's window, which is to
/// hear `SelectionClear` for `selection`. Whether it was taken here.
pub(crate) fn note_selection_clear(
    state: &mut ServerState,
    old: &SelectionOwner,
    selection: AtomId,
    time: u32,
) -> bool {
    if state.rootless.is_none() || !bridge_owns(state, old) {
        return false;
    }
    let descriptions = [EventDescription::core(29)];
    let batch = EventBatch::new(&descriptions);
    if let Decision::Deny(_) = state.check_receive(
        SERVER_OWNER,
        EventSubject::Window(old.window),
        &batch,
        state.receive_request,
    ) {
        return true;
    }
    push(state, SelectionEvent::Clear { selection, time });
    true
}

/// `ConvertSelection` hook, for a selection nothing owns: the server's
/// window that asked hears the refusal. Whether it was taken here.
pub(crate) fn note_refusal(
    state: &mut ServerState,
    requestor: ResourceId,
    time: u32,
    selection: AtomId,
    target: AtomId,
) -> bool {
    if state.rootless.is_none() || !is_bridge_destination(state, requestor) {
        return false;
    }
    push(
        state,
        SelectionEvent::Notify {
            requestor,
            time,
            selection,
            target,
            property: AtomId(0),
        },
    );
    true
}

/// `SendEvent` hook: a `SelectionNotify` for the server's window, the
/// answer to a [`convert_selection`]: its time, selection, target and
/// property. Whether it was taken here.
pub(crate) fn note_selection_notify(
    state: &mut ServerState,
    destination: ResourceId,
    words: [u32; 4],
) -> bool {
    if !is_selection_bridge_window(state, destination) {
        return false;
    }
    let [time, selection, target, property] = words;
    push(
        state,
        SelectionEvent::Notify {
            requestor: destination,
            time,
            selection: AtomId(selection),
            target: AtomId(target),
            property: AtomId(property),
        },
    );
    true
}

/// `PropertyNotify` hook, beside the clients' events: the host hears it of
/// the server's selection window and of the windows it watches.
pub(crate) fn note_property_notify(
    state: &mut ServerState,
    window: ResourceId,
    property: AtomId,
    time: u32,
    deleted: bool,
) {
    let heard = {
        let Some(rootless) = state.rootless.as_ref() else {
            return;
        };
        is_bridge_destination(state, window) || rootless.selection.watched.contains(&window)
    };
    if !heard {
        return;
    }
    let descriptions = [EventDescription::core(28)];
    let batch = EventBatch::new(&descriptions);
    if let Decision::Deny(_) = state.check_receive(
        SERVER_OWNER,
        EventSubject::Window(window),
        &batch,
        state.receive_request,
    ) {
        return;
    }
    push(
        state,
        SelectionEvent::Property {
            window,
            property,
            time,
            deleted,
        },
    );
}

fn atoms_exist(state: &ServerState, atoms: &[AtomId]) -> Result<(), SelectionError> {
    match atoms.iter().find(|atom| !state.atoms.exists(**atom)) {
        Some(atom) => Err(SelectionError::BadAtom(*atom)),
        None => Ok(()),
    }
}

/// Make the server's selection window the owner of `selection`, or give it
/// up (`own == false`), as a client's `SetSelectionOwner` at `CurrentTime`
/// would: the previous owner hears `SelectionClear`, and XFIXES subscribers
/// are told.
///
/// # Errors
///
/// `selection` is not an atom.
pub fn set_selection_owner(
    state: &mut ServerState,
    selection: AtomId,
    own: bool,
) -> Result<(), SelectionError> {
    atoms_exist(state, &[selection])?;
    let window = if own {
        selection_window(state)
    } else {
        ResourceId(0)
    };
    crate::core_loop::process_request::apply_set_selection_owner(
        state,
        SERVER_OWNER,
        SequenceNumber(0),
        window,
        selection,
        0,
    );
    Ok(())
}

/// A new requestor window of the bridge's, for one conversion: an unmapped
/// `InputOnly` child of the root, made as a client's `CreateWindow` would
/// (root's `SubstructureNotify` listeners hear `CreateNotify`). Destroyed
/// with [`destroy_requestor`], after which an owner's late answer to it is
/// `BadWindow`. `None` when every id of its range is in use.
pub fn create_requestor(state: &mut ServerState) -> Option<ResourceId> {
    // Round the range from past the last one made, skipping live ids: an id
    // comes back only after 61,440 more, so a late owner's property write
    // (which no timestamp guards) could reach a newer requestor only then.
    let span = ROOTLESS_REQUESTOR_XID_LAST - ROOTLESS_REQUESTOR_XID_FIRST + 1;
    let start = state
        .rootless
        .as_ref()
        .map_or(0, |rootless| rootless.selection.next_requestor);
    let window = (0..span)
        .map(|step| ResourceId(ROOTLESS_REQUESTOR_XID_FIRST + (start + step) % span))
        .find(|id| state.resources.window(*id).is_none())?;
    if let Some(rootless) = state.rootless.as_mut() {
        rootless.selection.next_requestor = (window.0 - ROOTLESS_REQUESTOR_XID_FIRST + 1) % span;
    }
    super::wm::create_input_only_as_server(state, window);
    if let Some(geometry) =
        state
            .resources
            .window(window)
            .map(|w| yserver_protocol::x11::Geometry {
                root: ROOT_WINDOW,
                x: w.x,
                y: w.y,
                width: w.width,
                height: w.height,
                border_width: w.border_width,
                depth: w.depth,
            })
    {
        let descriptions = [EventDescription::core(16)];
        let _dropped = crate::core_loop::fanout::emit_window_event_to_state_with_receive(
            state,
            ROOT_WINDOW,
            0x0008_0000, // SubstructureNotify
            &EventBatch::new(&descriptions),
            |buf, seq, order| {
                yserver_protocol::x11::encode_create_notify_event(
                    buf,
                    seq,
                    order,
                    ROOT_WINDOW,
                    window,
                    geometry,
                    true,
                );
            },
        );
    }
    Some(window)
}

/// Destroy a requestor window [`create_requestor`] made, as a client's
/// `DestroyWindow` would, with its properties. Any other window is left.
pub fn destroy_requestor(state: &mut ServerState, backend: &mut dyn Backend, window: ResourceId) {
    if !is_requestor_window(state, window) {
        return;
    }
    if let Err(error) =
        crate::core_loop::process_request::destroy_window_subtree(state, backend, None, window)
    {
        log::warn!(
            "rootless: destroying selection requestor 0x{:x}: {error}",
            window.0
        );
    }
}

/// Ask for `selection` as `target`, to be put in `property` on `requestor`,
/// the server's selection window or one of its requestor windows, as a
/// client's `ConvertSelection` at `time` would. The answer is a
/// [`SelectionEvent::Notify`], which has the time the owner answered with:
/// its request's (ICCCM §2.2), so a host that asks each time with a time of
/// its own knows which request an answer is to.
///
/// # Errors
///
/// `requestor` is not one of the bridge's windows, or `selection`, `target`
/// or `property` is not an atom.
pub fn convert_selection(
    state: &mut ServerState,
    requestor: ResourceId,
    selection: AtomId,
    target: AtomId,
    property: AtomId,
    time: u32,
) -> Result<(), SelectionError> {
    if requestor == ROOTLESS_SELECTION_WINDOW {
        let _ = selection_window(state);
    }
    if !is_bridge_destination(state, requestor) {
        return Err(SelectionError::BadWindow(requestor));
    }
    atoms_exist(state, &[selection, target, property])?;
    crate::core_loop::process_request::apply_convert_selection(
        state,
        SERVER_OWNER,
        SequenceNumber(0),
        requestor,
        [selection, target, property],
        time,
    );
    Ok(())
}

/// Tell `requestor`'s client the answer to its `ConvertSelection` is in
/// `property` (`None` for a refusal), as a selection owner's `SendEvent` of
/// a `SelectionNotify` with no event mask would: the event goes to the
/// window's creator, marked as sent. `time` is the request's
/// ([`SelectionEvent::Request`]), as ICCCM §2.2 has the owner answer.
///
/// # Errors
///
/// `requestor` is not a window.
pub fn send_selection_notify(
    state: &mut ServerState,
    time: u32,
    requestor: ResourceId,
    [selection, target, property]: [AtomId; 3],
) -> Result<(), SelectionError> {
    let targets: Vec<_> = {
        let mut candidates =
            crate::core_loop::process_request::send_event_recipients(state, requestor, 0, 0)
                .map_err(|_| SelectionError::BadWindow(requestor))?;
        candidates
            .next()
            .into_iter()
            .flat_map(|candidate| candidate.recipients)
            .collect()
    };
    let mut event = [0u8; 32];
    event[0] = 31 | 0x80; // SelectionNotify, from SendEvent
    event[4..8].copy_from_slice(&time.to_le_bytes());
    event[8..12].copy_from_slice(&requestor.0.to_le_bytes());
    event[12..16].copy_from_slice(&selection.0.to_le_bytes());
    event[16..20].copy_from_slice(&target.0.to_le_bytes());
    event[20..24].copy_from_slice(&property.0.to_le_bytes());
    let descriptions = [EventDescription::core(31)];
    let batch = EventBatch::new(&descriptions);
    let _dropped = crate::core_loop::fanout::fanout_raw_event_to_clients_with_receive(
        state,
        &targets,
        EventSubject::Window(requestor),
        &batch,
        &event,
        ClientByteOrder::LittleEndian,
    );
    Ok(())
}

/// Replace `property` on `window` with `data` of `type` in `format` (8, 16
/// or 32 bits, `data` in this machine's order), as a client's
/// `ChangeProperty` would: the window's watchers hear `PropertyNotify`. How
/// the host answers a [`SelectionEvent::Request`].
///
/// # Errors
///
/// What `ChangeProperty` would refuse, in its order (`ProcChangeProperty`):
/// `format` is not 8, 16 or 32, `data` is not a whole number of items,
/// `window` is not a window, or `property` or `type` is not an atom. Nothing
/// changes.
pub fn change_property(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    window: ResourceId,
    [property, r#type]: [AtomId; 2],
    format: u8,
    data: Vec<u8>,
) -> Result<(), SelectionError> {
    let format = crate::properties::PropertyFormat::from_protocol(format)
        .ok_or(SelectionError::BadValue(u32::from(format)))?;
    if !data.len().is_multiple_of(format.bytes()) {
        return Err(SelectionError::BadLength);
    }
    window_exists(state, window)?;
    atoms_exist(state, &[property, r#type])?;
    crate::core_loop::process_request::change_property_as_server(
        state, backend, window, property, r#type, format, data,
    );
    Ok(())
}

fn window_exists(state: &ServerState, window: ResourceId) -> Result<(), SelectionError> {
    match state.resources.window(window) {
        Some(_) => Ok(()),
        None => Err(SelectionError::BadWindow(window)),
    }
}

/// Delete `property` from `window`, as a client's `DeleteProperty` would:
/// the window's watchers hear `PropertyNotify`. How the host, having read an
/// INCR chunk an owner put on the server's window, asks for the next.
///
/// # Errors
///
/// `window` is not a window, or `property` is not an atom, as
/// `DeleteProperty` would refuse. Nothing changes.
pub fn delete_property(
    state: &mut ServerState,
    backend: &mut dyn Backend,
    window: ResourceId,
    property: AtomId,
) -> Result<(), SelectionError> {
    window_exists(state, window)?;
    atoms_exist(state, &[property])?;
    crate::core_loop::process_request::delete_window_property(state, backend, window, property);
    Ok(())
}
