//! The core's half of xorg-integration-tests' inputtest devices: the
//! `WAIT_FOR_SYNC` barrier and the `Floating` option.
//!
//! Xorg answers a sync once its input queue has drained and a work proc has
//! run (`hw/xfree86/drivers/inputtest/xf86-input-inputtest.c:138-166`), so
//! the events of every earlier input are on the client sockets. Here a sync
//! arrives on the core channel behind the device's input, so those events
//! were dispatched (or parked by a frozen grab) before it. It is answered at
//! the end of the loop iteration, after the tail delivered deferred output,
//! once every client's buffered output has been written. A client whose
//! socket stays full while a write makes no progress already has bytes to
//! read; waiting for it to read would deadlock a test process that blocks on
//! the sync before reading its X connection, so it counts as written.

use crossbeam_channel::Sender;

use crate::{
    core_loop::client_io::{self, WriteOutcome},
    server::ServerState,
    xinput::{InputSourceId, XiFacetKind},
};

/// What an inputtest source asks of the core.
#[derive(Debug)]
pub enum InputTestRequest {
    /// `WAIT_FOR_SYNC`: send on `reply` once the output of every earlier
    /// input is on the client sockets.
    Sync { reply: Sender<()> },
    /// `Option "Floating"`: detach the source's slaves from their masters.
    Float { source_id: InputSourceId },
}

/// The syncs received in this loop iteration.
#[derive(Debug, Default)]
pub struct PendingSyncs(Vec<Sender<()>>);

impl PendingSyncs {
    pub fn push(&mut self, reply: Sender<()>) {
        self.0.push(reply);
    }

    /// Write out buffered client output, then answer every sync. Called
    /// after the iteration's output has settled. When a client's socket is
    /// full, the answer goes out while some of its events are still
    /// buffered: XIT's test process waits for the answer before it reads,
    /// so waiting for the buffer to drain would deadlock. That client
    /// already has bytes to read, and the rest follow on the writable path.
    pub fn answer(&mut self, state: &mut ServerState) {
        if self.0.is_empty() {
            return;
        }
        flush_client_output(state);
        for reply in self.0.drain(..) {
            // The source is gone when the receiver is: nothing to answer.
            let _ = reply.send(());
        }
    }
}

/// Write every client's buffered output until it is empty or a write makes
/// no progress (the socket is full). A failed write is left for the loop to
/// disconnect, as `settle_client_output` does.
fn flush_client_output(state: &mut ServerState) {
    for client in state.clients.values_mut() {
        loop {
            let before = client.outbound.len();
            if before == 0 {
                break;
            }
            match client_io::drain_outbound(client) {
                Ok(WriteOutcome::WouldBlock) if client.outbound.len() < before => {}
                _ => break,
            }
        }
    }
}

/// Float every slave of `source_id`, as Xorg creates a device with
/// `Option "Floating"` (`hw/xfree86/common/xf86Xinput.c`, `AttachDevice`
/// skipped for `XI86_FLOATING`).
pub fn float_source(state: &mut ServerState, source_id: InputSourceId) {
    for kind in [XiFacetKind::Keyboard, XiFacetKind::PointerTouch] {
        let Some(id) = state.xi_devices.facet(source_id, kind) else {
            continue;
        };
        if state.detach_xi2_slave(id) {
            // Permanently floating: no grab may restore an attachment.
            state.xi2_detached_masters.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Read, os::unix::net::UnixStream};

    use super::{PendingSyncs, float_source};
    use crate::{
        core_loop::{
            DeviceInfo,
            client_io::tests::{make_client, pair_with_small_sndbuf},
            message::LibinputConfigSnapshot,
        },
        server::ServerState,
        xinput::{InputCapabilities, InputSourceId, XiFacetKind},
    };

    fn state_with_client(writer: UnixStream) -> ServerState {
        let mut state = ServerState::new();
        state.clients.insert(7, make_client(writer));
        state
    }

    #[test]
    fn a_sync_writes_buffered_output_before_it_answers() {
        let (writer, mut reader) = UnixStream::pair().unwrap();
        writer.set_nonblocking(true).unwrap();
        let mut state = state_with_client(writer);
        state
            .clients
            .get_mut(&7)
            .unwrap()
            .outbound
            .extend([1u8, 2, 3, 4]);
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut syncs = PendingSyncs::default();
        syncs.push(tx);
        syncs.answer(&mut state);
        assert!(rx.try_recv().is_ok(), "answered");
        assert!(state.clients[&7].outbound.is_empty());
        reader.set_nonblocking(true).unwrap();
        let mut got = [0u8; 4];
        reader.read_exact(&mut got).unwrap();
        assert_eq!(got, [1, 2, 3, 4], "the bytes are on the socket first");
    }

    #[test]
    fn a_full_socket_does_not_hold_the_sync() {
        let (writer, mut reader) = pair_with_small_sndbuf();
        let mut state = state_with_client(writer);
        state
            .clients
            .get_mut(&7)
            .unwrap()
            .outbound
            .extend(std::iter::repeat_n(9u8, 1 << 20));
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut syncs = PendingSyncs::default();
        syncs.push(tx);
        syncs.answer(&mut state);
        assert!(rx.try_recv().is_ok(), "the deadlock guard answers");
        let left = state.clients[&7].outbound.len();
        assert!(left > 0 && left < 1 << 20, "some bytes went, the rest wait");
        assert!(!state.clients[&7].write_failed);
        reader.set_nonblocking(true).unwrap();
        let mut first = [0u8; 16];
        reader.read_exact(&mut first).unwrap();
        assert_eq!(first, [9; 16], "the client has bytes to read");
    }

    #[test]
    fn a_sync_without_output_answers_at_once() {
        let mut state = ServerState::new();
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut syncs = PendingSyncs::default();
        syncs.push(tx);
        syncs.answer(&mut state);
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn a_gone_source_is_not_an_error() {
        let mut state = ServerState::new();
        let (tx, rx) = crossbeam_channel::unbounded();
        drop(rx);
        let mut syncs = PendingSyncs::default();
        syncs.push(tx);
        syncs.answer(&mut state);
    }

    #[test]
    fn floating_detaches_the_slave_for_good() {
        let mut state = ServerState::new();
        let source = InputSourceId(0x1000);
        state.xi_register_source(&DeviceInfo {
            source_id: source,
            enabled: true,
            resume_key: None,
            capabilities: InputCapabilities {
                keyboard: false,
                pointer: true,
                touch: false,
            },
            name: "--device--".into(),
            device_node: String::new(),
            sysname: String::new(),
            vendor_id: 0,
            product_id: 0,
            is_touchpad: false,
            config: LibinputConfigSnapshot::default(),
        });
        let id = state
            .xi_devices
            .facet(source, XiFacetKind::PointerTouch)
            .unwrap();
        assert!(
            state
                .xi_devices
                .device(id)
                .unwrap()
                .attached_master
                .is_some()
        );
        float_source(&mut state, source);
        assert_eq!(state.xi_devices.device(id).unwrap().attached_master, None);
        assert!(!state.xi2_detached_masters.contains_key(&id));
        assert!(state.floating_pointer_positions.contains_key(&id));
    }
}
