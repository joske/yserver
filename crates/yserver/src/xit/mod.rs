//! xorg-integration-tests support (`--features xit`): the devices of a
//! `-config` file as inputtest sockets of a `--headless` server.
//! Design: `docs/superpowers/specs/2026-12-10-xit-inputtest-design.md`.

pub mod config;
mod source;
pub mod wire;

use std::{fs, io, path::PathBuf};

use yserver_core::{
    core_loop::{CoreSender, HostInputEvent, Message, input_test::InputTestRequest},
    xinput::InputSourceId,
};

/// Clear of the window shells' two sources.
const FIRST_SOURCE: u64 = 0x1000;

/// The sockets this server created; unlinked on drop (shutdown).
#[derive(Debug, Default)]
pub struct InputTestSources {
    sockets: Vec<PathBuf>,
}

impl Drop for InputTestSources {
    fn drop(&mut self) {
        for path in &self.sockets {
            let _ = fs::remove_file(path);
        }
    }
}

/// Read `config_path` and log each device it refuses. Called before the
/// display socket is bound, so a bad `-config` leaves nothing behind.
///
/// # Errors
///
/// The config cannot be read.
pub fn load(config_path: &std::path::Path) -> io::Result<config::Config> {
    let text = fs::read_to_string(config_path).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("inputtest: config {}: {e}", config_path.display()),
        )
    })?;
    let config = config::parse(&text);
    for refused in &config.unsupported {
        log::warn!(
            "inputtest: unsupported device \"{}\": {}",
            refused.identifier,
            refused.reason
        );
    }
    Ok(config)
}

/// Announce each supported device of `config` to the core and serve its
/// socket on a thread of its own.
///
/// # Errors
///
/// The core channel is gone, or a thread cannot be spawned.
pub fn start(config: config::Config, sender: &CoreSender) -> io::Result<InputTestSources> {
    let mut sources = InputTestSources::default();
    for (index, spec) in (FIRST_SOURCE..).zip(config.devices) {
        let source_id = InputSourceId(index);
        let listener = match source::listen(&spec.socket_path) {
            Ok(listener) => listener,
            Err(e) => {
                log::error!(
                    "inputtest: \"{}\": {}: {e}",
                    spec.identifier,
                    spec.socket_path.display()
                );
                continue;
            }
        };
        sources.sockets.push(spec.socket_path.clone());
        sender.send(Message::HostInput(HostInputEvent::DeviceAdded(
            source::device_info(&spec, source_id),
        )))?;
        if spec.floating {
            sender.send(Message::InputTest(InputTestRequest::Float { source_id }))?;
        }
        log::info!(
            "inputtest: \"{}\" ({:?}{}) on {}",
            spec.identifier,
            spec.kind,
            if spec.floating { ", floating" } else { "" },
            spec.socket_path.display()
        );
        let sender = sender.clone_handle();
        std::thread::Builder::new()
            .name(format!("inputtest {index:#x}"))
            .spawn(move || source::run(&spec, source_id, &listener, &sender))?;
    }
    Ok(sources)
}
