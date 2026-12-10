//! Headless yserver with an XIT-style config: a pointer and a keyboard on
//! inputtest sockets, driven like XIT's `DriverConnection`, observed by a
//! raw X client. `SYNC_FINISHED` must mean the events are already on the
//! client's socket, also under a frozen grab, where it must not wait for
//! the thaw. A config it cannot read fails before the display socket.
//!
//! Marked `#[ignore]` because `--headless` needs a Vulkan ICD (lavapipe
//! suffices): `VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json cargo test
//! -p yserver --features xit --test xit_inputtest -- --ignored`.
#![cfg(all(target_os = "linux", feature = "xit"))]

use std::{
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

const DISPLAY: u32 = 198;

/// Native-endian inputtest messages, laid out as
/// `xf86-input-inputtest-protocol.h` (sizes pinned in `xit::wire`).
mod it {
    fn header(len: usize, kind: u32) -> Vec<u8> {
        let mut out = vec![0u8; len];
        out[0..4].copy_from_slice(&(len as u32).to_ne_bytes());
        out[4..8].copy_from_slice(&kind.to_ne_bytes());
        out
    }
    pub fn client_version() -> Vec<u8> {
        let mut out = header(12, 0);
        out[8..10].copy_from_slice(&1u16.to_ne_bytes());
        out[10..12].copy_from_slice(&1u16.to_ne_bytes());
        out
    }
    pub fn wait_for_sync() -> Vec<u8> {
        header(8, 1)
    }
    pub fn rel_motion(dx: f64, dy: f64) -> Vec<u8> {
        let mut out = header(1056, 2);
        out[16 + 4] = 0b11;
        out[16 + 16..16 + 24].copy_from_slice(&dx.to_ne_bytes());
        out[16 + 24..16 + 32].copy_from_slice(&dy.to_ne_bytes());
        out
    }
    /// Relative motion on valuator 3, vertical scroll: no mapping yet.
    pub fn vertical_scroll(v120: f64) -> Vec<u8> {
        let mut out = header(1056, 2);
        out[16 + 4] = 1 << 3;
        out[16 + 16 + 3 * 8..16 + 16 + 4 * 8].copy_from_slice(&v120.to_ne_bytes());
        out
    }
    pub fn button(button: i32, press: bool) -> Vec<u8> {
        let mut out = header(1064, 4);
        out[12..16].copy_from_slice(&button.to_ne_bytes());
        out[16..20].copy_from_slice(&u32::from(press).to_ne_bytes());
        out
    }
    pub fn key(code: i32, press: bool) -> Vec<u8> {
        let mut out = header(16, 5);
        out[8..12].copy_from_slice(&code.to_ne_bytes());
        out[12..16].copy_from_slice(&u32::from(press).to_ne_bytes());
        out
    }
}

struct Device(UnixStream);

impl Device {
    fn connect(path: &Path) -> Self {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match UnixStream::connect(path) {
                Ok(stream) => break stream,
                Err(e) if Instant::now() < deadline => {
                    let _ = e;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("connect {}: {e}", path.display()),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(&it::client_version()).unwrap();
        let mut reply = [0u8; 12];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(u32::from_ne_bytes(reply[4..8].try_into().unwrap()), 0);
        assert_eq!((reply[8], reply[10]), (1, 1), "server version 1.1");
        Self(stream)
    }

    /// Send `message`, then sync as XIT does after every event.
    fn send(&mut self, message: &[u8]) {
        self.0.write_all(message).unwrap();
        self.0.write_all(&it::wait_for_sync()).unwrap();
        let mut reply = [0u8; 8];
        self.0.read_exact(&mut reply).unwrap();
        assert_eq!(u32::from_ne_bytes(reply[4..8].try_into().unwrap()), 1);
    }
}

/// A little-endian X client with just enough protocol for these checks.
struct XClient {
    stream: UnixStream,
    root: u32,
    pending: Vec<u8>,
}

impl XClient {
    fn connect() -> Self {
        let path = format!("/tmp/.X11-unix/X{DISPLAY}");
        let mut stream = UnixStream::connect(path).expect("connect X");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .write_all(&[b'l', 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            .unwrap();
        let mut head = [0u8; 8];
        stream.read_exact(&mut head).unwrap();
        assert_eq!(head[0], 1, "setup accepted");
        let mut data = vec![0u8; usize::from(u16::from_le_bytes([head[6], head[7]])) * 4];
        stream.read_exact(&mut data).unwrap();
        let vendor_len = usize::from(u16::from_le_bytes([data[16], data[17]]));
        let formats = usize::from(data[21]);
        let screen = 32 + vendor_len.div_ceil(4) * 4 + 8 * formats;
        let root = u32::from_le_bytes(data[screen..screen + 4].try_into().unwrap());
        Self {
            stream,
            root,
            pending: Vec::new(),
        }
    }

    fn request(&mut self, bytes: &[u8]) {
        assert_eq!(bytes.len() % 4, 0);
        self.stream.write_all(bytes).unwrap();
    }

    /// The next whole packet from `pending` (32 bytes, plus the extra
    /// length of a reply or GenericEvent).
    fn take_packet(&mut self) -> Option<Vec<u8>> {
        if self.pending.len() < 32 {
            return None;
        }
        let extra = if matches!(self.pending[0], 1 | 35) {
            u32::from_le_bytes(self.pending[4..8].try_into().unwrap()) as usize * 4
        } else {
            0
        };
        (self.pending.len() >= 32 + extra).then(|| self.pending.drain(..32 + extra).collect())
    }

    /// The next packet, waiting for it.
    fn next(&mut self) -> Vec<u8> {
        loop {
            if let Some(packet) = self.take_packet() {
                return packet;
            }
            let mut buf = [0u8; 4096];
            let n = self.stream.read(&mut buf).expect("read X");
            assert!(n > 0, "X connection closed");
            self.pending.extend_from_slice(&buf[..n]);
        }
    }

    fn reply(&mut self) -> Vec<u8> {
        loop {
            let packet = self.next();
            assert_ne!(packet[0], 0, "X error {packet:?}");
            if packet[0] == 1 {
                return packet;
            }
        }
    }

    /// Every packet already on the socket, without waiting.
    fn available(&mut self) -> Vec<Vec<u8>> {
        self.stream.set_nonblocking(true).unwrap();
        let mut buf = [0u8; 4096];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => panic!("read X: {e}"),
            }
        }
        self.stream.set_nonblocking(false).unwrap();
        std::iter::from_fn(|| self.take_packet()).collect()
    }

    fn xi_opcode(&mut self) -> u8 {
        let name = b"XInputExtension";
        let mut req = vec![98, 0, 0, 0];
        req.extend_from_slice(&(name.len() as u16).to_le_bytes());
        req.extend_from_slice(&[0, 0]);
        req.extend_from_slice(name);
        req.resize(req.len().div_ceil(4) * 4, 0);
        let words = (req.len() / 4) as u16;
        req[2..4].copy_from_slice(&words.to_le_bytes());
        self.request(&req);
        let reply = self.reply();
        assert_eq!(reply[8], 1, "XInputExtension present");
        let opcode = reply[9];
        // XIQueryVersion 2.2.
        self.request(&[opcode, 47, 2, 0, 2, 0, 2, 0]);
        self.reply();
        opcode
    }
}

/// `(extension, evtype)` of the GenericEvents in `packets`.
fn generic_events(packets: &[Vec<u8>]) -> Vec<(u8, u16)> {
    packets
        .iter()
        .filter(|p| p[0] & 0x7f == 35)
        .map(|p| (p[1], u16::from_le_bytes([p[8], p[9]])))
        .collect()
}

struct Server {
    child: Child,
    dir: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start(dir: &Path) -> Server {
    let config = dir.join("xit.conf");
    std::fs::write(
        &config,
        format!(
            r#"Section "InputDevice"
    Identifier "--device--"
    Driver "inputtest"
Option "CorePointer" "on"
Option "DeviceType" "Pointer"
Option "SocketPath" "{0}/ptr"
EndSection

Section "InputDevice"
    Identifier "--device-kbd--"
    Driver "inputtest"
Option "CoreKeyboard" "on"
Option "DeviceType" "Keyboard"
Option "SocketPath" "{0}/kbd"
EndSection

Section "InputDevice"
    Identifier "--absolute--"
    Driver "inputtest"
Option "DeviceType" "PointerAbsolute"
Option "SocketPath" "{0}/abs"
EndSection
"#,
            dir.display()
        ),
    )
    .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_yserver"))
        .args(["--headless", &format!(":{DISPLAY}"), "-config"])
        .arg(&config)
        .arg("-logfile")
        .arg(dir.join("server.log"))
        .args(["-logverbose", "12", "-noreset"])
        .spawn()
        .expect("start yserver");
    let server = Server {
        child,
        dir: dir.to_owned(),
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while UnixStream::connect(format!("/tmp/.X11-unix/X{DISPLAY}")).is_err() {
        assert!(Instant::now() < deadline, "yserver did not listen");
        std::thread::sleep(Duration::from_millis(50));
    }
    server
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn inputtest_events_reach_clients_before_sync_finished() {
    let dir = PathBuf::from(format!("/tmp/yxit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut server = start(&dir);
    let mut pointer = Device::connect(&dir.join("ptr"));
    let mut keyboard = Device::connect(&dir.join("kbd"));
    assert!(
        !dir.join("abs").exists(),
        "an unsupported device has no socket"
    );

    let mut x = XClient::connect();
    let xi = x.xi_opcode();
    // XISelectEvents(root, XIAllDevices: RawKeyPress 13, RawButtonPress 15,
    // RawMotion 17).
    let mask: u32 = (1 << 13) | (1 << 15) | (1 << 17);
    let mut req = vec![xi, 46, 5, 0];
    req.extend_from_slice(&x.root.to_le_bytes());
    req.extend_from_slice(&[1, 0, 0, 0, 0, 0, 1, 0]);
    req.extend_from_slice(&mask.to_le_bytes());
    x.request(&req);
    // GetInputFocus round trip: the selection is in place.
    x.request(&[43, 0, 1, 0]);
    x.reply();

    pointer.send(&it::rel_motion(5.0, 3.0));
    assert!(
        generic_events(&x.available()).contains(&(xi, 17)),
        "RawMotion"
    );
    // Refused at runtime, logged; the sync is still answered.
    pointer.send(&it::vertical_scroll(120.0));
    pointer.send(&it::button(1, true));
    assert!(
        generic_events(&x.available()).contains(&(xi, 15)),
        "RawButtonPress"
    );
    pointer.send(&it::button(1, false));
    x.available();
    keyboard.send(&it::key(38, true));
    assert!(
        generic_events(&x.available()).contains(&(xi, 13)),
        "RawKeyPress"
    );
    keyboard.send(&it::key(38, false));
    x.available();

    // GrabPointer(root, PointerMotion, pointer Sync, keyboard Async).
    let mut req = vec![26, 0, 6, 0];
    req.extend_from_slice(&x.root.to_le_bytes());
    req.extend_from_slice(&0x0040u16.to_le_bytes());
    req.extend_from_slice(&[0, 1]);
    req.extend_from_slice(&[0; 12]);
    x.request(&req);
    assert_eq!(x.reply()[1], 0, "GrabSuccess");
    x.available();
    pointer.send(&it::rel_motion(4.0, 0.0));
    let frozen = x.available();
    assert!(
        frozen.iter().all(|p| p[0] & 0x7f != 6),
        "no MotionNotify while frozen: {frozen:?}"
    );
    // AllowEvents(AsyncPointer): the parked motion comes out.
    x.request(&[35, 0, 2, 0, 0, 0, 0, 0]);
    let mut thawed = false;
    while !thawed {
        thawed = x.next()[0] & 0x7f == 6;
    }

    // SIGTERM: a clean exit that unlinks the sockets it created.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(server.child.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    let status = server.child.wait().unwrap();
    assert!(status.success(), "{status}");
    assert!(!dir.join("ptr").exists() && !dir.join("kbd").exists());
    let log = std::fs::read_to_string(dir.join("server.log")).unwrap();
    assert!(
        log.contains(
            r#"inputtest: unsupported device "--absolute--": DeviceType "PointerAbsolute""#
        ),
        "{log}"
    );
    assert!(
        log.contains(
            r#"inputtest: unsupported input on "--device--": valuators past x/y have no mapping"#
        ),
        "{log}"
    );
}

#[test]
#[ignore = "needs live Vulkan ICD"]
fn unreadable_config_fails_before_the_display_socket() {
    const DISPLAY: u32 = 196;
    let socket = PathBuf::from(format!("/tmp/.X11-unix/X{DISPLAY}"));
    assert!(!socket.exists(), "{} already exists", socket.display());
    let dir = PathBuf::from(format!("/tmp/yxit-missing-{}", std::process::id()));
    let mut child = Command::new(env!("CARGO_BIN_EXE_yserver"))
        .args(["--headless", &format!(":{DISPLAY}"), "-config"])
        .arg(dir.join("missing.conf"))
        .args(["-noreset"])
        .spawn()
        .expect("start yserver");
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("yserver kept running without its config");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let left_behind = socket.exists();
    if left_behind {
        // Ours: it did not exist before this server started.
        let _ = std::fs::remove_file(&socket);
    }
    assert!(!status.success(), "{status}");
    assert!(!left_behind, "{} left behind", socket.display());
}
