//! The launch contract xorg-integration-tests (and display managers) rely on,
//! with XIT's argv: a parent that started the server with SIGUSR1 ignored
//! gets SIGUSR1 once it is ready, and SIGTERM ends it with exit status 0.
//!
//! Marked `#[ignore]` because `--headless` needs a Vulkan ICD (lavapipe
//! suffices): `VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json cargo test
//! -p yserver --test xorg_launch_lifecycle -- --ignored`.
#![cfg(kms)]
#![cfg(target_os = "linux")]

use std::process::Command;

/// The shell traps SIGUSR1 and starts the server in a subshell that ignores
/// it, so the server inherits SIG_IGN across exec with the shell as its parent.
/// The trap only records readiness; the loop polls it, so a signal that lands
/// before the shell would block cannot be missed.
const HARNESS: &str = r#"
ready=0
trap 'ready=1' USR1
( trap '' USR1; exec "$@" ) &
pid=$!
while [ "$ready" = 0 ] && kill -0 $pid 2>/dev/null; do sleep 0.05; done
[ "$ready" = 1 ] && echo READY
[ -S "/tmp/.X11-unix/X$DISPLAY_NUMBER" ] && echo LISTENING
kill -TERM $pid
wait $pid
echo "EXIT $?"
"#;

#[test]
#[ignore = "needs live Vulkan ICD"]
fn xit_argv_signals_readiness_and_exits_zero_on_sigterm() {
    let display_number = "197";
    let dir = std::env::temp_dir().join(format!("yserver-lifecycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("server.log");
    let out = Command::new("timeout")
        .arg("30")
        .args(["sh", "-c", HARNESS, "harness"])
        .env("DISPLAY_NUMBER", display_number)
        .arg(env!("CARGO_BIN_EXE_yserver"))
        .args([
            "--headless",
            &format!(":{display_number}"),
            "-config",
            "/dev/null",
            "-logfile",
        ])
        .arg(&log)
        .args(["-logverbose", "12", "-noreset"])
        .output()
        .expect("run harness");
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("READY"),
        "no SIGUSR1 readiness; stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("EXIT 0"),
        "server did not exit 0 on SIGTERM; stdout: {stdout}"
    );
    // `-logverbose 12` must not have moved the display to :12.
    assert!(
        stdout.contains("LISTENING"),
        "no socket for :{display_number}; stdout: {stdout}"
    );
}
