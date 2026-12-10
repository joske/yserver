//! One inputtest device: its socket, its connection and the translation of
//! its messages into host input (spec Part 4).

use std::{
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
};

use yserver_core::{
    core_loop::{
        CoreSender, DeviceInfo, HostInputEvent, InputOrigin, Message, SYNTH_SCROLL_DOWN,
        SYNTH_SCROLL_LEFT, SYNTH_SCROLL_RIGHT, SYNTH_SCROLL_UP, input_test::InputTestRequest,
        message::LibinputConfigSnapshot,
    },
    host_x11::HostKeyEvent,
    xinput::{InputCapabilities, InputSourceId},
};

use super::{
    config::{DeviceKind, DeviceSpec},
    wire::{self, Event, Valuators},
};

/// The `DeviceAdded` of `spec`: its Identifier is the XI name; the type
/// atom follows from the capabilities (`MOUSE`/`KEYBOARD`, as Xorg's
/// `get_type_name`, `xf86-input-inputtest.c:925-933`).
pub(super) fn device_info(spec: &DeviceSpec, source_id: InputSourceId) -> DeviceInfo {
    let keyboard = spec.kind == DeviceKind::Keyboard;
    DeviceInfo {
        source_id,
        enabled: true,
        resume_key: None,
        capabilities: InputCapabilities {
            keyboard,
            pointer: !keyboard,
            touch: false,
        },
        name: spec.identifier.clone(),
        device_node: String::new(),
        sysname: String::new(),
        vendor_id: 0,
        product_id: 0,
        is_touchpad: false,
        config: LibinputConfigSnapshot::default(),
    }
}

/// Create and listen on `path`. An existing path is an error: it is never
/// unlinked here. The driver's backlog of 1 is not reproduced: only the
/// first connection is ever accepted either way.
pub(super) fn listen(path: &Path) -> io::Result<UnixListener> {
    UnixListener::bind(path)
}

/// X button → the Linux code the backend maps back (inverse of
/// `portable/pointer.rs`'s table). Buttons 4–7 are the scroll codes.
fn linux_button(button: i32) -> Option<u16> {
    Some(match button {
        1 => 0x110,
        2 => 0x112,
        3 => 0x111,
        4 => SYNTH_SCROLL_UP,
        5 => SYNTH_SCROLL_DOWN,
        6 => SYNTH_SCROLL_LEFT,
        7 => SYNTH_SCROLL_RIGHT,
        8 => 0x113,
        9 => 0x114,
        10 => 0x115,
        _ => return None,
    })
}

/// A relative motion from axes 0 and 1: the cooked valuators move the
/// pointer (`motion_delta`); the unaccelerated ones, when sent, are the raw
/// delta. `None` without either axis.
fn relative_motion(
    origin: InputOrigin,
    valuators: &Valuators,
    time: u32,
) -> Result<Option<HostInputEvent>, String> {
    if valuators.any_set_from(2) {
        return Err("valuators past x/y have no mapping".to_owned());
    }
    if !valuators.is_set(0) && !valuators.is_set(1) {
        return Ok(None);
    }
    let axis = |values: &[f64; wire::MAX_VALUATORS], i: usize| {
        if valuators.is_set(i) { values[i] } else { 0.0 }
    };
    let cooked = [axis(&valuators.valuators, 0), axis(&valuators.valuators, 1)];
    let raw = if valuators.has_unaccelerated {
        [
            axis(&valuators.unaccelerated, 0),
            axis(&valuators.unaccelerated, 1),
        ]
    } else {
        cooked
    };
    #[allow(clippy::cast_possible_truncation)]
    let (dx, dy) = (raw[0].round() as i32, raw[1].round() as i32);
    Ok(Some(HostInputEvent::PointerMotion {
        origin,
        x: 0,
        y: 0,
        time,
        relative: true,
        dx,
        dy,
        motion_delta: Some(cooked),
        device_axes: None,
    }))
}

/// The host input for one message of a `kind` device, or why it has none.
pub(super) fn translate(
    kind: DeviceKind,
    origin: InputOrigin,
    event: &Event,
    time: u32,
) -> Result<Vec<HostInputEvent>, String> {
    match (kind, event) {
        (
            DeviceKind::Pointer,
            Event::Motion {
                is_absolute: false,
                valuators,
            },
        ) => Ok(relative_motion(origin, valuators, time)?
            .into_iter()
            .collect()),
        (
            DeviceKind::Pointer,
            Event::Button {
                is_absolute,
                button,
                is_press,
                valuators,
            },
        ) => {
            let code = linux_button(*button).ok_or(format!("button {button} has no mapping"))?;
            if *is_absolute && valuators.any_set_from(0) {
                return Err("absolute valuators have no mapping".to_owned());
            }
            // Xorg moves first, then presses (`GetPointerEvents`).
            let mut events: Vec<_> = relative_motion(origin, valuators, time)?
                .into_iter()
                .collect();
            events.push(HostInputEvent::PointerButton {
                origin,
                button: code,
                pressed: *is_press,
                time,
            });
            Ok(events)
        }
        (DeviceKind::Keyboard, Event::Key { key_code, is_press }) => {
            let keycode = u8::try_from(*key_code)
                .ok()
                .filter(|code| *code >= 8)
                .ok_or(format!("key code {key_code} out of range"))?;
            Ok(vec![HostInputEvent::Key(HostKeyEvent {
                origin,
                pressed: *is_press,
                keycode,
                time,
                root_x: 0,
                root_y: 0,
                event_x: 0,
                event_y: 0,
                state: 0,
            })])
        }
        (
            _,
            Event::Motion {
                is_absolute: true, ..
            },
        ) => Err("absolute motion has no mapping".to_owned()),
        (_, Event::Unmapped(kind)) => Err(format!("message type {kind} has no mapping")),
        (kind, event) => Err(format!("{} on a {kind:?} device", name(event))),
    }
}

/// The message type of `event`, for a refusal (its valuators would make a
/// `Debug` line kilobytes long).
fn name(event: &Event) -> &'static str {
    match event {
        Event::ClientVersion { .. } => "client version",
        Event::WaitForSync => "wait for sync",
        Event::Motion { .. } => "motion",
        Event::Button { .. } => "button",
        Event::Key { .. } => "key",
        Event::Unmapped(_) => "unmapped message",
    }
}

/// Serve one connection, then stop: the driver stops accepting once its
/// client is gone (`teardown_client_connection`), and the device stays.
pub(super) fn run(
    spec: &DeviceSpec,
    source_id: InputSourceId,
    listener: &UnixListener,
    sender: &CoreSender,
) {
    let name = &spec.identifier;
    let mut stream = match listener.accept() {
        Ok((stream, _)) => stream,
        Err(e) => {
            log::error!("inputtest: \"{name}\": accept: {e}");
            return;
        }
    };
    log::debug!("inputtest: \"{name}\": connected");
    match serve(spec, source_id, &mut stream, sender) {
        Ok(()) => log::debug!("inputtest: \"{name}\": disconnected"),
        Err(e) => log::error!("inputtest: \"{name}\": {e}; closing the connection"),
    }
}

fn serve(
    spec: &DeviceSpec,
    source_id: InputSourceId,
    stream: &mut UnixStream,
    sender: &CoreSender,
) -> io::Result<()> {
    let origin = InputOrigin::Physical(source_id);
    let mut buf = Vec::with_capacity(wire::MAX_MESSAGE);
    let mut chunk = [0u8; wire::MAX_MESSAGE];
    let mut ready = false;
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        while let Some((event, len)) = wire::decode(&buf).map_err(io::Error::other)? {
            buf.drain(..len);
            let Some(event) = event else {
                continue;
            };
            match (ready, event) {
                (false, Event::ClientVersion { major, minor }) => {
                    stream.write_all(&wire::server_version())?;
                    if major != wire::VERSION_MAJOR || minor > wire::VERSION_MINOR {
                        return Err(io::Error::other(format!(
                            "unsupported protocol version {major}.{minor}"
                        )));
                    }
                    ready = true;
                }
                (false, other) => {
                    return Err(io::Error::other(format!(
                        "{other:?} before the client version"
                    )));
                }
                (true, Event::ClientVersion { .. }) => {
                    return Err(io::Error::other("a second client version"));
                }
                (true, Event::WaitForSync) => {
                    let (reply, answer) = crossbeam_channel::bounded(1);
                    sender.send(Message::InputTest(InputTestRequest::Sync { reply }))?;
                    if answer.recv().is_err() {
                        return Ok(());
                    }
                    stream.write_all(&wire::sync_finished())?;
                }
                (true, event) => {
                    let time = crate::clock::server_time_ms();
                    match translate(spec.kind, origin, &event, time) {
                        Ok(events) => {
                            for event in events {
                                sender.send(Message::HostInput(event))?;
                            }
                        }
                        // Dropped, never approximated; tools/xit/compare.py
                        // reports a failing test with this line as unsupported.
                        Err(why) => log::warn!(
                            "inputtest: unsupported input on \"{}\": {why}",
                            spec.identifier
                        ),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use yserver_core::{
        core_loop::{HostInputEvent, InputOrigin, SYNTH_SCROLL_UP},
        xinput::InputSourceId,
    };

    use super::{DeviceKind, serve, translate};
    use crate::xit::{
        config::DeviceSpec,
        wire::{self, Event, decode, encode},
    };

    const ORIGIN: InputOrigin = InputOrigin::Physical(InputSourceId(0x1000));

    fn event(bytes: &[u8]) -> Event {
        decode(bytes).unwrap().unwrap().0.unwrap()
    }

    #[test]
    fn relative_motion_moves_by_the_cooked_delta_and_reports_the_raw_one() {
        let events = translate(
            DeviceKind::Pointer,
            ORIGIN,
            &event(&encode::motion(
                false,
                &[(0, 2.5, Some(1.4)), (1, -3.0, Some(-2.6))],
            )),
            5,
        )
        .unwrap();
        let [
            HostInputEvent::PointerMotion {
                origin,
                relative: true,
                dx: 1,
                dy: -3,
                motion_delta: Some([2.5, -3.0]),
                device_axes: None,
                time: 5,
                ..
            },
        ] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(*origin, ORIGIN);
    }

    #[test]
    fn without_unaccelerated_values_the_raw_delta_is_the_cooked_one() {
        let events = translate(
            DeviceKind::Pointer,
            ORIGIN,
            &event(&encode::motion(false, &[(1, 10.0, None)])),
            0,
        )
        .unwrap();
        assert!(matches!(
            events.as_slice(),
            [HostInputEvent::PointerMotion {
                dx: 0,
                dy: 10,
                motion_delta: Some([0.0, 10.0]),
                ..
            }]
        ));
    }

    #[test]
    fn unmapped_motion_is_refused() {
        for bytes in [
            encode::motion(true, &[(0, 100.0, None)]),
            encode::motion(false, &[(3, 120.0, None)]),
        ] {
            assert!(translate(DeviceKind::Pointer, ORIGIN, &event(&bytes), 0).is_err());
        }
    }

    #[test]
    fn x_buttons_become_the_codes_the_backend_maps_back() {
        for (button, code) in [
            (1, 0x110),
            (2, 0x112),
            (3, 0x111),
            (4, SYNTH_SCROLL_UP),
            (8, 0x113),
        ] {
            let events = translate(
                DeviceKind::Pointer,
                ORIGIN,
                &event(&encode::button(button, true)),
                0,
            )
            .unwrap();
            let [
                HostInputEvent::PointerButton {
                    button: got,
                    pressed: true,
                    ..
                },
            ] = events.as_slice()
            else {
                panic!("{events:?}");
            };
            assert_eq!(*got, code, "X button {button}");
        }
        assert!(
            translate(
                DeviceKind::Pointer,
                ORIGIN,
                &event(&encode::button(11, true)),
                0
            )
            .is_err()
        );
    }

    #[test]
    fn keys_carry_the_x_keycode() {
        let events = translate(
            DeviceKind::Keyboard,
            ORIGIN,
            &event(&encode::key(38, false)),
            0,
        )
        .unwrap();
        let [HostInputEvent::Key(key)] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!((key.keycode, key.pressed, key.origin), (38, false, ORIGIN));
        assert!(
            translate(
                DeviceKind::Pointer,
                ORIGIN,
                &event(&encode::key(38, true)),
                0
            )
            .is_err()
        );
    }

    #[test]
    fn refused_input_sends_nothing_and_the_next_sync_is_answered() {
        use std::{
            io::{Read, Write},
            os::unix::net::UnixStream,
            time::Duration,
        };

        use yserver_core::core_loop::{Message, channel, input_test::InputTestRequest};

        let (_poll, sender, rx) = channel().unwrap();
        let (mut client, mut server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let spec = DeviceSpec {
            identifier: "--device--".to_owned(),
            kind: DeviceKind::Pointer,
            socket_path: std::path::PathBuf::new(),
            floating: false,
        };
        let device =
            std::thread::spawn(move || serve(&spec, InputSourceId(0x1000), &mut server, &sender));
        client.write_all(&encode::client_version(1, 1)).unwrap();
        let mut version = wire::server_version();
        client.read_exact(&mut version).unwrap();
        // Vertical scroll (axis 3) has no mapping: refused, not fabricated.
        client
            .write_all(&encode::motion(false, &[(3, 120.0, None)]))
            .unwrap();
        client.write_all(&encode::wait_for_sync()).unwrap();
        let (_, message) = rx.recv_tagged_timeout(Duration::from_secs(10)).unwrap();
        let Message::InputTest(InputTestRequest::Sync { reply }) = message else {
            panic!("the refused motion reached the core: {message:?}");
        };
        reply.send(()).unwrap();
        let mut finished = wire::sync_finished();
        client.read_exact(&mut finished).unwrap();
        assert_eq!(finished, wire::sync_finished());
        drop(client);
        device.join().unwrap().unwrap();
        assert!(rx.try_recv_all().next().is_none());
    }
}
