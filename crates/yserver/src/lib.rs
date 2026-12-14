#[cfg(any(target_os = "macos", test))]
pub mod app_bundle;
pub mod clock;
#[cfg(kms)]
pub mod drm;
#[cfg(unix)]
pub mod fatal_signal;
#[cfg(kms)]
pub mod input;
#[cfg(kms)]
pub mod input_thread;
#[cfg(kms)]
#[doc(hidden)]
pub mod internal_probe;
pub mod kms;
pub mod launch;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(kms)]
pub(crate) mod platform;
#[cfg(kms)]
pub mod present;
pub(crate) mod rootless;
pub(crate) mod scroll_v120;
pub mod settings;
// Only the macOS shell uses all of it (Windows: a rooted window without the
// clipboard); elsewhere the window half is unused.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) mod surface;
pub mod version;
#[cfg(kms)]
mod vt;
#[cfg(wayland_host)]
mod wayland;
#[cfg(windows)]
mod windows;

#[cfg(kms)]
pub mod vrr_exclusions;
#[cfg(all(unix, feature = "xit"))]
pub mod xit;

// `crate::vk_count!` call sites outside the render crate resolve through this.
pub use yserver_render::vk_count;

use std::io;
#[cfg(unix)]
use std::thread;
#[cfg(kms)]
use std::{fs, path::PathBuf};

#[cfg(unix)]
use nix::sys::signal::{SigSet, Signal};
#[cfg(target_os = "linux")]
use nix::sys::signal::{SigmaskHow, sigprocmask};
#[cfg(target_os = "linux")]
use nix::sys::signalfd::SignalFd;

#[cfg(unix)]
use yserver_core::core_loop::Message;
use yserver_core::core_loop::{self, ResetPolicy};
// Moved into core (`backend::install_backend_root_bindings`) so the
// server-reset generation boundary can re-run the identical binding step
// against a freshly constructed `ServerState`. Imported under its own name
// here so this crate's call sites and test read as before.
#[cfg(kms)]
use yserver_core::{
    backend::{Backend, BackendTopology, install_backend_root_bindings},
    core_loop::poll_tokens::ClientIdAllocator,
};

/// Refuse to start when libinput's initial seat enumeration opened zero
/// **usable** (keyboard- or pointer-capable) input devices. A display server
/// with no keyboard or mouse is unusable — you can't even zap out — so we fail
/// fast with an actionable error instead of coming up dead (issue #64).
///
/// `opened` counts keyboard/pointer-capable devices only. This matters when the
/// process lacks input access (e.g. started over SSH, not from the console): the
/// real keyboard/mouse are permission-denied, yet a lone non-usable node (e.g. a
/// HID "System Control" collection) can still open — that must not satisfy the
/// guard.
#[cfg(kms)]
fn ensure_input_devices_opened(opened: usize) -> io::Result<()> {
    if opened == 0 {
        return Err(io::Error::other(
            "no usable input devices (keyboard or pointer) could be opened under \
             /dev/input (the device nodes exist but are permission-denied).\n\
             yserver needs direct access to input devices: add the user to the \
             'input' group, and start it from the console — not over SSH.",
        ));
    }
    Ok(())
}

/// What the startup path should do about input: spawn the input thread if a
/// libinput context was created, or refuse to start if not. A rootless host's
/// seat is the input of a server that has one, and libinput is not used.
#[cfg(kms)]
#[derive(Debug, PartialEq, Eq)]
enum InputStartup {
    /// A live libinput context — spawn the input thread.
    DirectSpawn,
    /// No libinput context at all — refuse to start.
    AbortNoInput,
    /// The host's seat is the input (the Wayland host): the host's window
    /// system owns the devices, so no libinput context was made
    /// ([`crate::kms::outputs::InputSource::HostSeat`]) and no input thread
    /// starts.
    HostSeat,
}

/// Decide the input-startup action. yserver is always Direct and requires
/// input: coming up without it yields a session that is dead on arrival and
/// cannot even be zapped (zap is itself an input event), so we refuse to start.
/// `has_input_ctx == false` means `SendContext::new()` failed — libinput was
/// unavailable or every input device was permission-denied (not in the `input`
/// group / not on the console). Extracted as a pure fn so the abort is
/// unit-testable; `run()` itself is not.
#[cfg(kms)]
fn input_startup_action(has_input_ctx: bool, host_seat: bool) -> InputStartup {
    if host_seat {
        InputStartup::HostSeat
    } else if has_input_ctx {
        InputStartup::DirectSpawn
    } else {
        InputStartup::AbortNoInput
    }
}

/// Build the process-lifetime authorization state from argv.
///
/// XDMCP is an approved *dynamic* authorization source: with `-query` and
/// friends the session cookie arrives in an `Accept` rather than from
/// `-auth`, which is what lets `-listen tcp` come up without an auth file —
/// and what makes the file cookies stop authorizing TCP clients. See
/// `core_loop::auth::AuthState::new_with_xdmcp`.
fn build_auth_state(opts: &launch::LaunchOptions) -> std::sync::Arc<core_loop::auth::AuthState> {
    core_loop::auth::AuthState::new_with(
        opts.auth_file.clone(),
        opts.xdmcp.is_some(),
        opts.tcp_listen,
    )
}

/// Validate TCP prerequisites before opening hardware or sockets, using the
/// same authorization state that will serve every accepted connection.
fn validate_tcp_startup(
    opts: &launch::LaunchOptions,
    auth: &core_loop::auth::AuthState,
) -> io::Result<()> {
    // Refuse an XDMCP option HERE, and not in `build_xdmcp_service`: this
    // runs before any hardware is opened and before any socket is bound,
    // while `build_xdmcp_service` runs after `bind_client_listeners` and
    // after KMS init. Rejecting there would initialise the GPU and briefly
    // bind a TCP listener on a binary that cannot serve XDMCP at all —
    // exactly the startup-order defect `dc417cfd` fixed. The parser stays
    // unconditional so this reads as "built without", never as a typo.
    #[cfg(not(feature = "xdmcp"))]
    if opts.xdmcp.is_some() {
        return Err(io::Error::other(
            "this yserver was built without XDMCP support: -query, -broadcast and \
             -indirect need the `xdmcp` build feature",
        ));
    }
    // Same reasoning as the XDMCP refusal above: reject here, before any
    // hardware or socket is touched, so a minimal build never comes up
    // silently unix-only. `-nolisten tcp` (`opts.tcp_listen == false`) stays
    // accepted in this build — asking not to listen is satisfiable when the
    // binary cannot listen at all.
    #[cfg(not(tcp_transport))]
    if opts.tcp_listen {
        return Err(io::Error::other(
            "this yserver was built without TCP support: -listen tcp needs the \
             `tcp-transport` build feature",
        ));
    }
    if !opts.tcp_listen {
        // XDMCP without a TCP listener starts happily and can never finish:
        // the manager completes Query/Willing/Request/Accept/Manage over
        // UDP and then starts a session whose clients have no X server to
        // connect to, because the only socket we bound is the unix one it
        // cannot reach. Every documented invocation pairs them
        // (`docs/setup.md`, and the stage-4 plan's deliverable is
        // `yserver :N -query <host> -listen tcp`); this makes the pairing a
        // startup error instead of a silent dead end.
        if opts.xdmcp.is_some() {
            return Err(io::Error::other(
                "XDMCP requires -listen tcp: the manager's session has no way to                  reach this display without it",
            ));
        }
        return Ok(());
    }
    auth.require_tcp_auth_at_startup()
        .map_err(io::Error::other)?;
    if let launch::Resolution::Explicit { display, .. } = launch::resolve(opts) {
        let _ = launch::tcp_port(display).map_err(io::Error::other)?;
    }
    Ok(())
}

/// Build the XDMCP service from argv, or `None` when no XDMCP option was
/// given — in which case no UDP socket is opened and nothing about the
/// server changes (design invariant 4).
///
/// Binding here, at the point the display number is finally known, is also
/// where the display-class default lands: `-class` is left unset by the
/// parser precisely because a default is only meaningful where the packet
/// is built (`xdmcp.c:65`, `defaultDisplayClass`).
#[cfg(feature = "xdmcp")]
fn build_xdmcp_service(
    opts: &launch::LaunchOptions,
    display: u16,
) -> io::Result<Option<yserver_core::core_loop::XdmcpService>> {
    use yserver_core::core_loop::{XdmcpMode, XdmcpService, XdmcpSetup};

    let Some(xdmcp) = opts.xdmcp.as_ref() else {
        return Ok(None);
    };
    let mode = match xdmcp.initial_mode() {
        launch::XdmcpQueryMode::Query(host) => XdmcpMode::Query(host.clone()),
        launch::XdmcpQueryMode::Broadcast => XdmcpMode::Broadcast,
        launch::XdmcpQueryMode::Indirect(host) => XdmcpMode::Indirect(host.clone()),
    };
    let service = XdmcpService::bind(&XdmcpSetup {
        mode,
        port: xdmcp.port,
        from: xdmcp.from.clone(),
        class: xdmcp.class.clone(),
        display_id: xdmcp.display_id.clone(),
        once: xdmcp.once,
        display_number: display,
    })?;
    Ok(Some(service))
}

/// The feature-off twin: no XDMCP module is compiled in, so there is no
/// service to build and no UDP socket to open.
///
/// The `Err` arm is a second line of defence only — `validate_tcp_startup`
/// has already refused the option long before this point, before hardware
/// or sockets. It exists so a future caller that skipped that check still
/// cannot come up silently ignoring `-query`.
#[cfg(not(feature = "xdmcp"))]
fn build_xdmcp_service(
    opts: &launch::LaunchOptions,
    _display: u16,
) -> io::Result<Option<yserver_core::core_loop::XdmcpService>> {
    if opts.xdmcp.is_some() {
        return Err(io::Error::other(
            "this yserver was built without XDMCP support: -query, -broadcast and \
             -indirect need the `xdmcp` build feature",
        ));
    }
    Ok(None)
}

#[cfg(unix)]
fn bind_client_listeners(
    unix: std::os::unix::net::UnixListener,
    display: u16,
    opts: &launch::LaunchOptions,
    auth: &core_loop::auth::AuthState,
) -> io::Result<Vec<yserver_core::transport::Listener>> {
    use yserver_core::transport::Listener;

    let mut listeners = vec![Listener::Unix(unix)];
    if opts.tcp_listen {
        // Keep the validation adjacent to the first network bind as well as
        // the early startup check. In particular AutoPick resolves its actual
        // display only after the early validation.
        auth.require_tcp_auth_at_startup()
            .map_err(io::Error::other)?;
        let port = launch::tcp_port(display).map_err(io::Error::other)?;
        listeners.extend(bind_tcp_listeners(port)?.into_iter().map(Listener::Tcp));
    }
    Ok(listeners)
}

/// Windows has no Unix-domain listener, so TCP is its only transport.
#[cfg(windows)]
fn bind_client_listeners(
    display: u16,
    opts: &launch::LaunchOptions,
    auth: &core_loop::auth::AuthState,
) -> io::Result<Vec<yserver_core::transport::Listener>> {
    if !opts.tcp_listen {
        return Err(io::Error::other(
            "Windows has no Unix-domain sockets: start with -listen tcp",
        ));
    }
    auth.require_tcp_auth_at_startup()
        .map_err(io::Error::other)?;
    let port = launch::tcp_port(display).map_err(io::Error::other)?;
    bind_tcp_listeners(port)?
        .into_iter()
        .map(yserver_core::transport::Listener::tcp)
        .collect()
}

/// The one place a `tcp-transport` build actually opens TCP sockets.
/// `Transport::Tcp` / `Listener::Tcp` stay compiled in every configuration —
/// the type is `std` and costs nothing, and forking every `match` on
/// `Transport` would buy no meaningful size win — so only the ABILITY to
/// create the listeners is gated here.
///
/// `0.0.0.0:port`, then `[::]:port` with `IPV6_V6ONLY` as xtrans sets it
/// (`Xtranssock.c` `SocketOpen`), so IPv4 peers keep plain IPv4 addresses.
/// Like xtrans `MakeAllCOTSServerListeners`, `EADDRINUSE` on either is
/// "server already running" and fatal; any other IPv6 failure (no IPv6 in
/// the kernel) leaves an IPv4-only server, Xorg's default `PartialNetwork`.
#[cfg(tcp_transport)]
fn bind_tcp_listeners(port: u16) -> io::Result<Vec<std::net::TcpListener>> {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

    let v4 = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    let v6 = SocketAddr::from((Ipv6Addr::UNSPECIFIED, port));
    let cannot = |addr: SocketAddr, err: io::Error| {
        io::Error::new(err.kind(), format!("cannot listen on TCP {addr}: {err}"))
    };
    let mut listeners = vec![bind_tcp_listener(v4).map_err(|err| cannot(v4, err))?];
    match bind_tcp_listener(v6) {
        Ok(listener) => {
            listeners.push(listener);
            log::info!("yserver: listening on TCP {v4} and {v6}");
        }
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => return Err(cannot(v6, err)),
        Err(err) => {
            log::warn!("yserver: no IPv6 TCP listener on {v6} ({err}); IPv4 only");
            log::info!("yserver: listening on TCP {v4}");
        }
    }
    Ok(listeners)
}

/// One listening socket; an IPv6 one accepts IPv6 only.
#[cfg(tcp_transport)]
fn bind_tcp_listener(addr: std::net::SocketAddr) -> io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};

    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    if addr.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    // As std's `TcpListener::bind` and xtrans do; on Windows it would let
    // another process bind the same port.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    // std's `TcpListener::bind` backlog.
    socket.listen(128)?;
    Ok(socket.into())
}

/// The feature-off twin: `validate_tcp_startup` has already refused
/// `-listen tcp` long before this point, before any hardware or sockets are
/// touched. This is a second line of defence only, mirroring
/// `build_xdmcp_service`'s feature-off twin above.
#[cfg(not(tcp_transport))]
fn bind_tcp_listeners(_port: u16) -> io::Result<Vec<std::net::TcpListener>> {
    Err(io::Error::other(
        "this yserver was built without TCP support: -listen tcp needs the \
         `tcp-transport` build feature",
    ))
}

/// Log target for the once-a-second resource lines (`vram`, `vram by use`,
/// `gpu load`, `pixmap pool live`).
///
/// Deliberately NOT the crate-root target. At `RUST_LOG=info` this
/// server writes ~2.1 MB/s — MEASURED, 434 MB over 195 s on silence,
/// which extrapolates to ~179 GB/day. A contributor asked to leave a
/// session running for a day needs these lines and nothing
/// else, which this target makes expressible:
///
/// ```text
/// RUST_LOG=warn,yserver::resources=info
/// ```
///
/// The other three lines run ~150 B each; `vram by use` measured 273 B of
/// message with near-zero values, ~400 B with GiB-scale values and
/// `untracked=`, plus ~49 B of env_logger prefix. ~0.85 KB/s is ~73 MB/day,
/// which is a log you can keep.
pub const RESOURCE_TELEMETRY_TARGET: &str = "yserver::resources";

/// Run the server on macOS.
#[cfg(all(not(kms), target_os = "macos"))]
pub fn run(opts: launch::LaunchOptions) -> io::Result<()> {
    let mode = launch::shell_mode(&opts, true).map_err(io::Error::other)?;
    macos::run(opts, mode)
}

/// The settings stored in the user defaults.
#[cfg(target_os = "macos")]
#[must_use]
pub fn stored_settings() -> settings::Settings {
    macos::stored_settings()
}

/// The settings stored in `%APPDATA%\yserver\settings.conf`.
#[cfg(windows)]
#[must_use]
pub fn stored_settings() -> settings::Settings {
    windows::stored_settings()
}

/// Run the server on Windows: in a window, in a window per top-level with
/// `--rootless`, or headless with `--headless`.
#[cfg(windows)]
pub fn run(opts: launch::LaunchOptions) -> io::Result<()> {
    let mode = launch::shell_mode(&opts, true).map_err(io::Error::other)?;
    windows::run(opts, mode)
}

/// Run the server on a platform with neither KMS nor a window shell.
#[cfg(all(not(kms), not(target_os = "macos"), not(windows)))]
pub fn run(opts: launch::LaunchOptions) -> io::Result<()> {
    launch::shell_mode(&opts, false).map_err(io::Error::other)?;
    surface::server::run_headless(opts)
}

/// Run the server on the DRM/KMS platform: rootless on the Wayland
/// compositor with `--rootless`, where the build has the Wayland host.
#[cfg(kms)]
pub fn run(opts: launch::LaunchOptions) -> io::Result<()> {
    let mode = launch::shell_mode(&opts, cfg!(wayland_host)).map_err(io::Error::other)?;
    if opts.headless {
        // The surface platform with no surface: no DRM device, no input.
        return surface::server::run_headless(opts);
    }
    if opts.geometry.is_some() {
        log::warn!("yserver: --geometry is for --headless or platforms without KMS; ignored");
    }
    if opts.scale != launch::ScaleOption::Auto {
        log::warn!("yserver: --scale is for platforms without KMS; ignored");
    }

    // A dedicated target so the hardware recipes (which log at `warn` plus the
    // telemetry target) can keep the build hash in every log without enabling
    // the whole crate at `info`. A log without the hash cannot say which commit
    // it measured — that bit the 2026-09-03 z400 runs.
    log::info!(target: "yserver::startup", "yserver: startup — {}", crate::version::line());
    raise_open_files_limit();

    // Validate TCP's startup invariants before opening devices or sockets.
    let auth = build_auth_state(&opts);
    validate_tcp_startup(&opts, &auth)?;

    // Capture the inherited SIGUSR1 disposition before signalfd masking.
    // If the DM started us with SIGUSR1 ignored, we signal it when ready.
    let sigusr1_was_ignored = launch::sigusr1_is_ignored();

    // Capture the parent (DM) PID now, before long init — if the parent
    // dies during startup and we get reparented, getppid() at readiness
    // would point at a subreaper or PID 1. Xorg captures it the same way.
    let parent_pid = launch::startup_parent_pid();

    // Block the termination signals and take the signalfd BEFORE spawning
    // ANY thread. A process-directed signal (e.g. the `kill -TERM` a
    // launcher sends at shutdown) is delivered by the kernel to an
    // ARBITRARY thread that has not blocked it. If even one thread has
    // SIGTERM unblocked — e.g. the `YSERVER_LOOP_TELEMETRY` vk-call-rate
    // thread spawned just below, which previously started before this
    // point and so inherited the empty startup mask — the signal lands
    // there and runs the DEFAULT action, terminating the process WITHOUT
    // the signalfd, the graceful `Message::Shutdown`, or
    // `ConsoleGuard::Drop`. On a VC that left the console dead (K_OFF +
    // KD_GRAPHICS never restored) — the telemetry-mode-logout hang. Block
    // here, first, so every later-spawned thread inherits the mask and the
    // signal can only reach the signalfd. MUST stay after
    // `sigusr1_is_ignored()` above, which reads the inherited SIGUSR1
    // disposition before we mask it.
    let signal_fd = block_termination_signals()?;

    // Vulkan-call-rate telemetry: emit a per-second snapshot of
    // call counters from `kms::vk::call_stats::VK_CALLS`. Gated on
    // the same `YSERVER_LOOP_TELEMETRY` env var the core-loop
    // telemetry uses so the two rollups appear together. The
    // counter increments at each call site are unconditional
    // (atomic-add is ~1ns); only the per-second emission is
    // env-gated.
    if std::env::var_os("YSERVER_LOOP_TELEMETRY").is_some() {
        // Announced at warn! so it survives the narrow filter a
        // long run uses. An empty resources log then means "the
        // filter is wrong", not "the server was idle" — absence of
        // an unloggable line is not evidence, and a log that comes
        // out empty otherwise reads as a clean run.
        log::warn!(
            "resource telemetry active: 1 Hz on target `{RESOURCE_TELEMETRY_TARGET}` \
             (vram / vram by use / vram churn / gpu load / pixmap pool live). For a long run filter with \
             RUST_LOG=warn,{RESOURCE_TELEMETRY_TARGET}=info \
             — full `info` writes ~2 MB/s."
        );
        thread::spawn(|| {
            use std::time::Duration;
            // Previous-snapshot cache for the pool delta. The pool's
            // stats counters are cumulative; we emit per-second
            // deltas so the line reads the same way as the vk-call
            // rates.
            let mut prev_pool = crate::kms::vk::pixmap_pool::PixmapPoolStats::default();
            // Previous GPU-engine reading + when it was taken. The
            // fdinfo counters are cumulative, so a busy fraction
            // needs both the delta and the wall interval it spans —
            // the 1 s sleep below is nominal, not exact.
            let mut prev_gpu: Option<(crate::drm::fdinfo::GpuLoadSample, std::time::Instant)> =
                None;
            // Previous churn counters, pixmap-pool counters and when they
            // were read: `vram churn` reports rates over the real interval.
            let mut prev_churn = (
                crate::kms::vk::mem_accounting::churn_snapshot(),
                crate::kms::vk::pixmap_pool::telemetry_snapshot().map(|s| s.pool_counters()),
                std::time::Instant::now(),
            );
            loop {
                thread::sleep(Duration::from_secs(1));
                let s = crate::kms::vk::call_stats::VK_CALLS.snapshot_and_reset();
                log::info!(
                    "vk call rate [1s]: barrier2={} draw={} bind_pl={} bind_ds={} \
                     push_const={} viewport={} scissor={} begin_rendering={} \
                     end_rendering={} copy_b2i={} copy_i={} copy_i2b={} \
                     clear_color_image={} queue_submit2={} begin_cb={} end_cb={}",
                    s.cmd_pipeline_barrier2,
                    s.cmd_draw,
                    s.cmd_bind_pipeline,
                    s.cmd_bind_descriptor_sets,
                    s.cmd_push_constants,
                    s.cmd_set_viewport,
                    s.cmd_set_scissor,
                    s.cmd_begin_rendering,
                    s.cmd_end_rendering,
                    s.cmd_copy_buffer_to_image,
                    s.cmd_copy_image,
                    s.cmd_copy_image_to_buffer,
                    s.cmd_clear_color_image,
                    s.queue_submit2,
                    s.begin_command_buffer,
                    s.end_command_buffer,
                );
                // Real submits by cause, thread CPU inside them, and the
                // live allocation / idle pool counts they scale with (#214).
                log::info!(
                    "{}",
                    crate::kms::vk::submit_stats::format_line(
                        &crate::kms::vk::submit_stats::SUBMITS.snapshot_and_reset(),
                        crate::kms::vk::mem_accounting::churn_snapshot().live_count(),
                        crate::kms::vk::pixmap_pool::residency_snapshot().map_or(0, |r| r.entries),
                    ),
                );
                // Submit attribution: which call sites drive
                // queue_submit2. Sum should approximately equal
                // queue_submit2 above (off by ≤ Idle-flush count from
                // the flush_if_needed pre-attribution).
                log::info!(
                    "vk submit src [1s]: vis_composite={} readback={} ext_sync={} \
                     protocol_barrier={} size_limit={} latency_limit={} shutdown={} \
                     one_shot={} compositor={} other={}",
                    s.submit_visible_composite,
                    s.submit_readback,
                    s.submit_external_sync,
                    s.submit_protocol_barrier,
                    s.submit_size_limit,
                    s.submit_latency_limit,
                    s.submit_shutdown,
                    s.submit_one_shot,
                    s.submit_compositor,
                    s.submit_other,
                );
                // ProtocolBarrier per-site breakdown — the sum of
                // these eight counters equals `protocol_barrier`
                // above. Identifies which lifecycle path drives the
                // ProtocolBarrier flush rate.
                log::info!(
                    "vk pb src [1s]: drawable_destroy={} window_resize={} \
                     image_dealloc_fb={} dmabuf_release={} picture_destroy={} \
                     cursor_picture={}",
                    s.pb_drawable_destroy,
                    s.pb_window_resize,
                    s.pb_image_dealloc_fallback,
                    s.pb_dmabuf_release,
                    s.pb_picture_destroy,
                    s.pb_cursor_picture,
                );
                // submit_other per-caller breakdown — sum equals
                // `other` above. Distinguishes cursor / window /
                // pixmap mirror init clears.
                log::info!(
                    "vk init_clear src [1s]: cursor={} window={} pixmap={}",
                    s.init_clear_cursor,
                    s.init_clear_window,
                    s.init_clear_pixmap,
                );
                // Render-batch flush attribution — why an open
                // PendingRenderBatch closed its render pass. Sizes the
                // same-target render-pass coalescing phases:
                // key_change_same_dst + the per-kind buckets are the
                // merge opportunity; key_change_diff_dst / readback /
                // present are genuine pass boundaries; self_sample
                // bounds the realistic win (these must flush even under
                // a generalised same-dst session). `other` should stay
                // near-zero.
                log::info!(
                    "vk renderpass flush src [1s]: key_change_same_dst={} \
                     key_change_diff_dst={} fill={} copy={} glyph={} traps={} \
                     put_image={} readback={} present={} other={} self_sample={}",
                    s.rpflush_key_change_same_dst,
                    s.rpflush_key_change_diff_dst,
                    s.rpflush_for_fill,
                    s.rpflush_for_copy,
                    s.rpflush_for_glyph,
                    s.rpflush_for_traps,
                    s.rpflush_for_put_image,
                    s.rpflush_for_readback,
                    s.rpflush_for_present,
                    s.rpflush_for_other,
                    s.rp_self_sample,
                );
                // Frame-builder close-replay coalescing — the ACTUAL
                // render-pass hot path for compositing desktops (xfce).
                // pass_ops ≈ begin_rendering/s; coalescable = passes a
                // same-dst session could merge away (all-slices ceiling),
                // partitioned into: mergeable (Slice 1, composite-only,
                // fold-clean) + dirty_clear (Slice 1.5, blocked only by a
                // solid clear → per-op scratch unlocks) + cross_kind
                // (Slice 2, needs the recorder split). self_sample bounds
                // the headroom (composites reading their own dst).
                log::info!(
                    "vk frame coalescing [1s]: pass_ops={} coalescable={} mergeable={} dirty_clear={} cross_kind={} self_sample={}",
                    s.fb_pass_ops,
                    s.fb_pass_coalescable,
                    s.fb_pass_mergeable,
                    s.fb_coalescable_dirty_clear,
                    s.fb_coalescable_cross_kind,
                    s.fb_self_sample,
                );
                // PixmapPool deltas — cumulative counters minus the
                // previous snapshot. Tells us per second whether the
                // pool is being consulted (takes_hit+takes_miss),
                // whether mirrors return to it (returns_accepted),
                // and which rejection path fires (bucket_full means
                // PIXMAP_POOL_BUCKET_BUDGET_BYTES is too small for
                // this key's working set; oversize means
                // MAX_POOLED_DIM is too small).
                //
                // bucket_full tracking takes_miss 1:1 is the signature
                // of a cap-bound pool: every rejected return becomes a
                // kernel allocation on the next take.
                if let Some(cur) = crate::kms::vk::pixmap_pool::telemetry_snapshot() {
                    let d_hit = cur.total_takes_hit.wrapping_sub(prev_pool.total_takes_hit);
                    let d_miss = cur
                        .total_takes_miss
                        .wrapping_sub(prev_pool.total_takes_miss);
                    let d_acc = cur
                        .total_returns_accepted
                        .wrapping_sub(prev_pool.total_returns_accepted);
                    let d_full = cur
                        .total_returns_rejected_bucket_full
                        .wrapping_sub(prev_pool.total_returns_rejected_bucket_full);
                    let d_over = cur
                        .total_returns_rejected_oversize
                        .wrapping_sub(prev_pool.total_returns_rejected_oversize);
                    // Per-bin oversize-reject breakdown by max(width, height).
                    // Bins match `pixmap_pool::OVERSIZE_BIN_THRESHOLDS`:
                    // `<=256`, `<=512`, `<=1024`, `>1024`.
                    let d_over_bins: [u64; 4] = std::array::from_fn(|i| {
                        cur.total_returns_rejected_oversize_by_bucket[i]
                            .wrapping_sub(prev_pool.total_returns_rejected_oversize_by_bucket[i])
                    });
                    log::info!(
                        "pixmap pool [1s]: takes_hit={} takes_miss={} \
                         returns_accepted={} returns_rejected_bucket_full={} \
                         returns_rejected_oversize={} \
                         returns_rejected_oversize_by_bin[<=256,<=512,<=1024,>1024]=[{},{},{},{}]",
                        d_hit,
                        d_miss,
                        d_acc,
                        d_full,
                        d_over,
                        d_over_bins[0],
                        d_over_bins[1],
                        d_over_bins[2],
                        d_over_bins[3],
                    );
                    prev_pool = cur;
                }
                // Device-memory use, as the driver accounts it for
                // THIS process — so a reading is not polluted by
                // another compositor holding memory on a different
                // VT. `usage` is ours; `budget` is what we may still
                // allocate and shrinks when others take the heap, so
                // a small budget beside a small usage means someone
                // else is the tenant.
                //
                // Absent (no `VK_EXT_memory_budget`, or Vulkan not up
                // yet) the line is omitted rather than printed as
                // zeros, which would read as "we use no memory".
                // Live pool occupancy, which the cumulative counters
                // above cannot answer. `bytes` is the real allocation
                // size the budget is enforced on; `nominal_bytes` is a
                // FLOOR. The evicted totals are cumulative: budget
                // evictions climbing under steady load mean the budget
                // is below the working set.
                if let Some(r) = crate::kms::vk::pixmap_pool::residency_snapshot() {
                    let s = crate::kms::vk::pixmap_pool::telemetry_snapshot().unwrap_or_default();
                    log::info!(
                        target: RESOURCE_TELEMETRY_TARGET,
                        "pixmap pool live: buckets={} entries={} bytes={:.1}MiB \
                         nominal_bytes_floor={:.1}MiB evicted_budget_total={} \
                         evicted_idle_total={}",
                        r.buckets,
                        r.entries,
                        r.bytes as f64 / (1024.0 * 1024.0),
                        r.nominal_bytes as f64 / (1024.0 * 1024.0),
                        s.total_evicted_budget,
                        s.total_evicted_idle,
                    );
                }
                // Per-process GPU engine time, from DRM fdinfo —
                // summed over EVERY DRM fd this process holds,
                // because rendering goes through the fd Mesa opens
                // for the Vulkan device, not the KMS fd we open.
                //
                // This answers "is the GPU load ours or the
                // client's", which no Vulkan API reports: timestamp
                // queries (`gpu_render_ns`) time one pass of our own
                // work, not our share of the device.
                //
                // Percentages can legitimately exceed 100 in total:
                // two engines each busy for a second inside one
                // second of wall time is 200% of engine time.
                if let Some(cur_gpu) = crate::drm::fdinfo::sample() {
                    let now = std::time::Instant::now();
                    if let Some((prev, at)) = prev_gpu.take() {
                        let elapsed_ns =
                            u64::try_from(now.duration_since(at).as_nanos()).unwrap_or(u64::MAX);
                        // One line PER PHYSICAL GPU. silence and the
                        // hybrid laptops hold fds to two, and summing
                        // engine time across them describes neither.
                        for (pdev, dev) in &cur_gpu.devices {
                            let engines = crate::drm::fdinfo::busy_percent(
                                prev.devices.get(pdev),
                                dev,
                                elapsed_ns,
                            )
                            .iter()
                            .map(|(name, pct)| format!("{name}={pct:.1}%"))
                            .collect::<Vec<_>>()
                            .join(" ");
                            let mib = |b: Option<u64>| {
                                b.map_or_else(
                                    || "n/a".to_owned(),
                                    |b| format!("{:.1}MiB", b as f64 / (1024.0 * 1024.0)),
                                )
                            };
                            log::info!(
                                target: RESOURCE_TELEMETRY_TARGET,
                                "gpu load [1s] {} {pdev}: {} clients={} drm_vram={} drm_gtt={}",
                                dev.driver,
                                // amdgpu emits no engine counters
                                // until work is submitted, so an
                                // empty list is idle-or-unused, not
                                // unsupported.
                                if engines.is_empty() {
                                    "(no engine counters)".to_owned()
                                } else {
                                    engines
                                },
                                dev.clients,
                                mib(dev.vram_bytes),
                                mib(dev.gtt_bytes),
                            );
                        }
                    }
                    prev_gpu = Some((cur_gpu, now));
                }
                let vram = crate::kms::vk::vram::sample();
                if let Some(v) = vram {
                    // MiB at one decimal: the numbers under
                    // investigation are GiB-scale, and byte counts
                    // make a per-second log unreadable.
                    let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
                    log::info!(
                        target: RESOURCE_TELEMETRY_TARGET,
                        "vram [1s]: device_local_usage={:.1}MiB device_local_budget={:.1}MiB \
                         other_usage={:.1}MiB device_local_heaps={}",
                        mib(v.device_local_usage),
                        mib(v.device_local_budget),
                        mib(v.other_usage),
                        v.device_local_heaps,
                    );
                }
                // Our own allocations by use; `untracked` is heapUsage minus them.
                log::info!(
                    target: RESOURCE_TELEMETRY_TARGET,
                    "{}",
                    crate::kms::vk::mem_accounting::format_line(
                        &crate::kms::vk::mem_accounting::snapshot(),
                        vram.map(|v| v.device_local_usage),
                    ),
                );
                // Allocate/free RATES per call-site class (#177). The
                // live ledger above is sampled once a second, so an
                // allocation that lives one frame never shows in it —
                // yet a few hundred of those per second is what makes
                // libdrm's VA free list hot on amdgpu. `live_allocs`
                // is every VkDeviceMemory we hold, whatever its heap.
                let churn_now = std::time::Instant::now();
                let churn = crate::kms::vk::mem_accounting::churn_snapshot();
                let pix =
                    crate::kms::vk::pixmap_pool::telemetry_snapshot().map(|s| s.pool_counters());
                let (prev_c, prev_pix, prev_at) = &prev_churn;
                log::info!(
                    target: RESOURCE_TELEMETRY_TARGET,
                    "{}",
                    crate::kms::vk::mem_accounting::format_churn_line(
                        prev_c,
                        &churn,
                        churn_now.duration_since(*prev_at).as_secs_f64(),
                        pix.map(|p| p.since(&prev_pix.unwrap_or_default())),
                    ),
                );
                prev_churn = (churn, pix, churn_now);
            }
        });
    }

    // Take over the console TTY before opening anything else: stops the
    // kernel keyboard driver from delivering Ctrl-C / Ctrl-Z / etc. as
    // signals to the controlling TTY's foreground process group, which
    // would otherwise kill the whole session when the user hits Ctrl-C
    // inside an X client. Skipped silently when not on a Linux VC (pty
    // under SSH or a graphical terminal emulator).
    //
    // A client of a Wayland compositor owns neither the console nor a card:
    // the compositor has both, and the server runs on its renderer alone.
    let wayland = mode == launch::ShellMode::Rootless;
    let console_guard = if wayland {
        None
    } else {
        crate::kms::console::ConsoleGuard::acquire(opts.vt)?
    };
    let device_paths = if wayland {
        Vec::new()
    } else {
        crate::platform::drm::resolve_default_kms_devices()?
    };
    if device_paths.is_empty() {
        log::info!("yserver: no DRM devices to open; starting zero-card headless");
    } else {
        log::info!(
            "yserver: opening DRM devices (primary first): {}",
            device_paths
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    // Always Direct (self-managed DRM master + VT_PROCESS): open DRM +
    // libinput directly, arming VT_PROCESS when a controlling console is
    // present.
    // A host's seat is the input: no libinput context is made for it.
    let input = if wayland {
        crate::kms::outputs::InputSource::HostSeat
    } else {
        crate::kms::outputs::InputSource::Libinput
    };
    let mut backend = build_kms_backend(
        &device_paths,
        input,
        console_guard,
        opts.layout.clone(),
        opts.vrr,
    )?;
    // The rootless Wayland host, which the root's size and the keymap come
    // from: attached before the topology is read.
    #[cfg(wayland_host)]
    let wayland_host = if wayland {
        let host = std::rc::Rc::new(std::cell::RefCell::new(wayland::WaylandHost::connect()?));
        backend.attach_rootless_host(host.clone())?;
        let (width, height) = backend.fb_dimensions();
        log::info!("wayland: the root window is the compositor's screen, {width}x{height}");
        Some(host)
    } else {
        None
    };
    // One snapshot of everything `ServerState` needs from the live
    // backend — screen extent, RandR outputs/modes/providers, backend
    // capabilities. The server-reset boundary re-derives a generation
    // through this same call, so a second session is seeded exactly the
    // way the first one was.
    let topology = BackendTopology::from_backend(&mut backend);
    let (fb_w, fb_h) = (topology.width, topology.height);
    log::info!("yserver: scanout {fb_w}x{fb_h}");
    let mut state = topology.into_server_state_with_dpi(opts.output_dpi);
    // Seed the core's master sprite snapshot from the same real KMS cursor
    // position used by libinput. Slave routing on the first motion must see
    // the startup sprite window, before the master processes that motion.
    let (init_cx, init_cy) = backend.initial_pointer_position();
    state.seed_master_sprite_position(init_cx, init_cy);
    // Tie the libinput thread's `clock::server_time_ms()` baseline
    // to ServerState's `start_instant` so the input-event timestamps
    // and the `state.timestamp_now()` clock used by the
    // UngrabPointer / AllowEvents / SetInputFocus time-check arms
    // share the same origin. Without this, the two `Instant`s were
    // initialised ~1.8 s apart (clock::START lazy-init on the input
    // thread's first dispatch, well after this point), and X clients
    // saw event timestamps drift behind `state.timestamp_now()` by
    // the same amount — wedging menu close paths that ungrab with
    // saved press timestamps.
    crate::clock::init(state.start_instant);
    install_backend_root_bindings(&mut state, &backend);
    yserver_core::core_loop::process_request::install_default_font(&mut state, &mut backend)?;
    #[cfg(wayland_host)]
    if let Some(host) = &wayland_host {
        backend
            .start_rootless(&mut state)
            .map_err(|e| io::Error::other(format!("rootless: {e}")))?;
        if let Some(name) = host.borrow().window_manager_name() {
            log::info!("wayland: the window manager is {name}");
            yserver_core::rootless::name_window_manager(&mut state, &mut backend, &name);
        }
        log::info!("yserver: rootless, on the Wayland compositor");
    }

    let socket_dir = PathBuf::from("/tmp/.X11-unix");
    fs::create_dir_all(&socket_dir).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("create_dir_all({}): {e}", socket_dir.display()),
        )
    })?;
    let lock_dir = PathBuf::from("/tmp");

    // Resolve the effective display, acquire the lock (when -displayfd is
    // absent), and bind the socket. `_lock_guard` is held for the server's
    // lifetime; it drops at the end of `run()` — after the socket file is
    // removed at shutdown — so the lock (the authoritative occupancy
    // marker) outlives the socket. On any error after lock acquisition the
    // `?` unwinds and drops the guard, releasing the lock.
    let (display, listener, _lock_guard, socket_path) = match launch::resolve(&opts) {
        launch::Resolution::Explicit { display, lock } => {
            let guard = if lock {
                Some(launch::acquire_lock(&lock_dir, display)?)
            } else {
                None
            };
            let (listener, socket_path) = launch::bind_explicit(&socket_dir, display)?;
            (display, listener, guard, socket_path)
        }
        launch::Resolution::AutoPick => {
            let (display, listener, socket_path) = launch::autopick(&socket_dir)?;
            (display, listener, None, socket_path)
        }
        launch::Resolution::FirstFree { first } => {
            let (display, guard, listener, socket_path) =
                launch::autopick_locked(&lock_dir, &socket_dir, first)?;
            (display, listener, Some(guard), socket_path)
        }
    };
    log::info!("yserver: listening on unix socket DISPLAY=:{display}");
    let listeners = bind_client_listeners(listener, display, &opts, &auth)?;
    // XDMCP binds HERE, with the other listeners, and not later.
    //
    // It used to be built last — "so an unresolvable manager fails after the
    // display is known but before the loop takes the thread". The display is
    // known here too, and building it last meant a bad `-query` host or a
    // UDP bind failure returned `Err` through `?` from a point where the
    // input thread, the core channel and the signal handlers were all
    // already live, and after the parent had been told the server was up.
    // Every one of those is skipped by `?`; only process exit cleaned them.
    //
    // Everything this call can fail on — argument parsing, host resolution,
    // the UDP bind — depends on nothing but `opts` and `display`, so there
    // is no reason for it to run after resources it cannot use.
    let xdmcp = build_xdmcp_service(&opts, display)?;

    // Initial composite+flip so the screen has a known frame before any
    // client connects.
    if let Err(e) = backend.composite_and_flip(&state) {
        log::warn!("yserver: initial composite_and_flip failed: {e}");
    }

    // Build the channel + waker before spawning anything: senders need
    // a clone, run_core needs the receiver.
    let (poll, sender, rx) = core_loop::channel()?;
    // Backend-originated failures (GPU/device loss, unrecoverable VT resume
    // errors) use the same core-channel shutdown path as input hotkeys.
    backend.set_input_sender(sender.clone_handle());

    // Spawn the dedicated libinput sender thread. After `take_input_ctx`
    // the backend's `poll_fds()` no longer returns the libinput fd, so
    // run_core's E3 registration step won't double-poll libinput.
    // Take the libinput context (created in `platform_init`). `None` means
    // `SendContext::new()` failed — libinput unavailable, or every input
    // device was permission-denied — so we refuse to start below.
    let direct_input_ctx = backend.take_input_ctx();
    match input_startup_action(direct_input_ctx.is_some(), wayland) {
        InputStartup::HostSeat => {
            debug_assert!(direct_input_ctx.is_none(), "a host seat opens no libinput");
            log::info!("yserver: input comes from the host's seat; no libinput");
        }
        InputStartup::AbortNoInput => {
            // libinput could not be set up at all (`SendContext::new()` failed
            // → `take_input_ctx()` is None). Refuse to start: a session with no
            // input is dead on arrival and cannot even be zapped.
            ensure_input_devices_opened(0)?;
            unreachable!("ensure_input_devices_opened(0) always returns Err");
        }
        InputStartup::DirectSpawn => {
            let mut input_ctx =
                direct_input_ctx.expect("DirectSpawn action implies Some(input_ctx)");
            // Drain libinput's initial seat enumeration here, on the main thread,
            // BEFORE signalling readiness — so we can refuse to start when no input
            // device could be opened (issue #64) rather than coming up with a dead
            // keyboard and mouse. `udev_assign_seat` queues `DeviceAdded`
            // synchronously and a single dispatch consumes the initial enumeration
            // (the same contract the input thread relied on). The drained events
            // are handed to the thread so device registration is unchanged.
            let initial_events = match input_ctx.dispatch() {
                Ok(evs) => evs,
                Err(err) => {
                    log::warn!("yserver: initial libinput dispatch: {err}");
                    Vec::new()
                }
            };
            // Count only USABLE (keyboard- or pointer-capable) devices, not
            // every DeviceAdded: when not on seat0, the real keyboard/mouse
            // are permission-denied while a lone non-usable node (e.g. a HID
            // "System Control" collection) may still open — that must NOT
            // satisfy the guard, or we come up with a dead, un-zappable
            // session. The context tracks capability at add time.
            let opened = input_ctx.usable_input_device_count();
            ensure_input_devices_opened(opened)?;
            log::info!("yserver: {opened} usable input device(s) opened at startup");

            let input_sender = sender.clone_handle();
            let input_control =
                std::sync::Arc::new(crate::input_thread::InputThreadControl::new()?);
            // Lock-LED relay: the core thread owns the XKB lock state, the
            // input thread owns the libinput devices; LED transitions
            // cross via this eventfd-backed mask.
            let led_relay = std::sync::Arc::new(crate::input::LedRelay::new()?);
            backend.set_input_thread_control(std::sync::Arc::clone(&input_control));
            backend.set_led_relay(std::sync::Arc::clone(&led_relay));
            log::info!("yserver: Direct mode — spawning libinput sender thread");
            // Seed the input thread's cursor at the primary-output centre so it
            // agrees with the core's startup position (Xorg-style warp to display 0).
            thread::Builder::new()
                .name("yserver-libinput".into())
                .spawn(move || {
                    if let Err(err) = input_thread::run(
                        input_ctx,
                        initial_events,
                        input_sender,
                        u32::from(fb_w),
                        u32::from(fb_h),
                        init_cx,
                        init_cy,
                        input_control,
                        led_relay,
                    ) {
                        log::warn!("yserver: libinput thread exited: {err}");
                    }
                })?;
        }
    }

    spawn_signal_thread(signal_fd, sender.clone_handle(), opts.reset_policy)?;

    // Readiness handshake: ServerState is fully constructed, the socket is
    // bound + chmod'd, and the lock is held — we can complete an initial X
    // connection setup now. This is the analog of Xorg signaling after
    // CreateConnectionBlock() and before Dispatch().
    launch::signal_ready(&opts, display, sigusr1_was_ignored, parent_pid);

    let alloc = ClientIdAllocator::new();
    if opts.auth_file.is_some() {
        log::info!(
            "yserver: authorization enabled via -auth {:?}",
            opts.auth_file
        );
    } else {
        log::info!("yserver: no -auth file; local access open (Xorg default)");
    }
    log::info!("yserver: entering single-threaded core loop");
    let result = core_loop::run_core(
        poll,
        rx,
        sender,
        &mut state,
        &mut backend,
        listeners,
        &alloc,
        auth,
        opts.reset_policy,
        xdmcp,
    );
    if let Err(err) = &result {
        log::warn!("yserver: run_core returned error: {err}");
    }

    log::info!("yserver: shutting down, disabling output");
    if let Err(e) = backend.disable_output() {
        log::warn!("yserver: disable_output failed: {e}");
    }
    // Stage 5 Task 6.1: fan out any PRESENT completions deferred past
    // shutdown drain — events must reach clients before we tear down
    // the socket.
    for entry in backend.take_shutdown_present_events() {
        yserver_core::core_loop::process_request::fire_present_completion_events(
            &mut state, &entry,
        );
    }

    // `fire_pending_present_entry` now retains wake pins instead of signalling
    // them (core paces at vblank). At teardown there is no more vblank clock,
    // so flush every still-retained wake to release the buffers clients are
    // blocked on. This replaces the release the old shutdown/force path did.
    backend.signal_all_retained_present_wakes();
    // Symmetric flush for the *pre*-copy half: any Present still parked in
    // the unified pending-present store (source wait not yet signalled)
    // would otherwise leak its entry pin and strand the client's idle
    // fence / release syncobj forever once the socket goes away.
    yserver_core::core_loop::process_request::shutdown_drain_present_pending_exec(
        &mut state,
        &mut backend,
    );

    // 2026-05-31: destroy every drawable's Vk handles before
    // `backend` drops, so `vkDestroyDevice` doesn't warn about
    // leaked `VkImage` / `VkImageView` / `VkDeviceMemory`.
    // `DrawableStore` has no `Drop` (`Storage::destroy` needs
    // `&PlatformBackend` for pool-return + DRI3-import handling
    // and Drop has no access to disjoint sibling fields), so
    // bridge them explicitly here.
    backend.shutdown_destroy_drawables();

    let _ = fs::remove_file(&socket_path);
    log::info!("yserver: master released, exiting");
    result
}

/// signalfd → Message bridge. yserver-core deliberately doesn't
/// depend on nix; a tiny thread wraps the SignalFd read so run_core
/// only sees channel-side messages. SIGINT/SIGTERM map to
/// `Shutdown`; SIGUSR1/SIGUSR2 map to VT release/acquire messages
/// (a no-op when VT switching is not armed).
///
/// SIGUSR1 carries three distinct, non-conflicting meanings here:
/// (1) the *inherited disposition* read once at startup
/// (`sigusr1_was_ignored` in `run`) drives the readiness handshake
/// *to the parent* DM (`launch::signal_ready`); (2) masked-and-
/// signalfd-consumed *delivery to self* drives the VT release/
/// acquire handshake; (3) we *send* SIGUSR1 outward to the parent
/// at readiness. Disposition-in, delivery-to-self, and signal-out
/// are separate.
#[cfg(unix)]
fn spawn_signal_thread(
    signal_fd: SignalSource,
    signal_sender: core_loop::CoreSender,
    signal_reset_policy: ResetPolicy,
) -> io::Result<()> {
    thread::Builder::new()
        .name("yserver-signalfd".into())
        .spawn(move || {
            let signal_fd = signal_fd;
            #[cfg(target_os = "linux")]
            loop {
                match signal_fd.read_signal() {
                    Ok(Some(siginfo)) => {
                        let signo = siginfo.ssi_signo as i32;
                        if signo == drawable_dump_signal() {
                            log::info!("drawable dump requested by signal");
                            if signal_sender.send(Message::DumpDrawables).is_err() {
                                return;
                            }
                            continue;
                        }
                        if signo == scanout_dump_signal() {
                            log::info!("scanout dump requested by signal");
                            if signal_sender.send(Message::DumpScanout).is_err() {
                                return;
                            }
                            continue;
                        }
                        if signo == nix::libc::SIGUSR1 {
                            log::info!("yserver: received SIGUSR1, forwarding VT release");
                            if signal_sender.send(Message::VtRelease).is_err() {
                                return;
                            }
                            continue;
                        }
                        if signo == nix::libc::SIGUSR2 {
                            log::info!("yserver: received SIGUSR2, forwarding VT acquire");
                            if signal_sender.send(Message::VtAcquire).is_err() {
                                return;
                            }
                            continue;
                        }
                        let (message, what) = signal_action(signo, signal_reset_policy);
                        log::info!("yserver: received signal {signo}, requesting {what}");
                        let stop = matches!(message, Message::Shutdown);
                        if signal_sender.send(message).is_err() || stop {
                            return;
                        }
                        continue;
                    }
                    Ok(None) => {}
                    Err(err) => {
                        log::warn!("yserver: signalfd read error: {err}");
                        let _ = signal_sender.send(Message::Shutdown);
                        return;
                    }
                }
            }
            #[cfg(kqueue)]
            {
                use nix::sys::event::KEvent;
                let mut events = [KEvent::new(
                    0,
                    nix::sys::event::EventFilter::EVFILT_SIGNAL,
                    nix::sys::event::EvFlags::empty(),
                    nix::sys::event::FilterFlag::empty(),
                    0,
                    0isize,
                ); 4];
                loop {
                    let n = match signal_fd.kevent(&[], &mut events, None) {
                        Ok(n) => n,
                        Err(nix::errno::Errno::EINTR) => continue,
                        Err(err) => {
                            log::warn!("yserver: kevent signal read error: {err}");
                            let _ = signal_sender.send(Message::Shutdown);
                            return;
                        }
                    };
                    for ev in &events[..n] {
                        let signo = ev.ident() as i32;
                        if signo == nix::libc::SIGUSR1 {
                            log::info!("yserver: received SIGUSR1, forwarding VT release");
                            if signal_sender.send(Message::VtRelease).is_err() {
                                return;
                            }
                            continue;
                        }
                        if signo == nix::libc::SIGUSR2 {
                            log::info!("yserver: received SIGUSR2, forwarding VT acquire");
                            if signal_sender.send(Message::VtAcquire).is_err() {
                                return;
                            }
                            continue;
                        }
                        let (message, what) = signal_action(signo, signal_reset_policy);
                        log::info!("yserver: received signal {signo}, requesting {what}");
                        let stop = matches!(message, Message::Shutdown);
                        if signal_sender.send(message).is_err() || stop {
                            return;
                        }
                    }
                }
            }
        })?;
    Ok(())
}

/// Build a `KmsBackend`. yserver is always Direct — self-managed DRM master
/// with VT_PROCESS — so this opens DRM + libinput directly, arming VT_PROCESS
/// when a real controlling console is present. (libseat/logind session
/// management was removed; the Direct model is the sole seat model.)
#[cfg(kms)]
fn build_kms_backend(
    device_paths: &[std::path::PathBuf],
    input: crate::kms::outputs::InputSource,
    console_guard: crate::kms::ConsoleGuardOpt,
    layout: Option<String>,
    vrr_mode: crate::launch::VrrMode,
) -> io::Result<crate::kms::render::KmsBackend> {
    crate::kms::render::KmsBackend::open(device_paths, input, console_guard, layout, vrr_mode)
}

/// Map a delivered signal to the core-loop message it requests, plus a
/// word for the log line.
///
/// Only SIGHUP is policy-dependent. Xorg's `AutoResetServer`
/// (`os/utils.c:407`) resets unconditionally on SIGHUP; we deliberately
/// do not. Under `-noreset` — the default — SIGHUP keeps requesting a
/// clean shutdown exactly as it does today, because adopting Xorg's
/// behaviour would make SIGHUP destroy a default server's session where
/// today it stops it cleanly. Under `-reset` / `-terminate` the operator
/// has asked for generations, so SIGHUP forces one (a reset, not a
/// terminate — matching `AutoResetServer` raising `DE_RESET`).
///
/// SIGINT/SIGTERM and anything else still map to `Shutdown` under every
/// policy. SIGUSR1/SIGUSR2 never reach here — the signalfd loops handle
/// the VT handshake before calling this.
#[cfg(any(target_os = "linux", kqueue))]
fn signal_action(signo: i32, policy: ResetPolicy) -> (Message, &'static str) {
    if signo == nix::libc::SIGHUP && policy != ResetPolicy::NoReset {
        return (Message::ResetRequested, "a server reset");
    }
    (Message::Shutdown, "shutdown")
}

/// Every client, DRM device and the probe helper's inherited slots (fds 198,
/// 199 and copies from 256) need descriptors. OpenBSD's daemon login class,
/// which a display manager runs as, starts at 128; raise the soft limit to
/// Linux's usual 1024, capped by the hard limit.
#[cfg(kms)]
fn raise_open_files_limit() {
    const WANTED: libc::rlim_t = 1024;
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes one rlimit into the stack-local struct.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } != 0
        || limit.rlim_cur >= WANTED
    {
        return;
    }
    let from = limit.rlim_cur;
    limit.rlim_cur = WANTED.min(limit.rlim_max);
    // SAFETY: setrlimit reads the struct; raising the soft limit no higher
    // than the hard one needs no privilege.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) } == 0 {
        log::info!(
            "yserver: open-files limit raised from {from} to {}",
            limit.rlim_cur
        );
    } else {
        log::warn!(
            "yserver: cannot raise the open-files limit from {from}: {}",
            io::Error::last_os_error()
        );
    }
}

/// TODO(windows): Ctrl+C and console close should request `Shutdown`
/// (`SetConsoleCtrlHandler`); until then nothing watches for them.
#[cfg(windows)]
struct SignalSource;

#[cfg(windows)]
#[allow(clippy::unnecessary_wraps)]
fn block_termination_signals() -> io::Result<SignalSource> {
    Ok(SignalSource)
}

#[cfg(windows)]
#[allow(clippy::unnecessary_wraps)]
fn spawn_signal_thread(
    _signal_source: SignalSource,
    _signal_sender: core_loop::CoreSender,
    _signal_reset_policy: ResetPolicy,
) -> io::Result<()> {
    Ok(())
}

/// What the signal thread reads signals from.
#[cfg(target_os = "linux")]
type SignalSource = SignalFd;
#[cfg(kqueue)]
type SignalSource = nix::sys::event::Kqueue;

/// `SIGRTMIN+3` requests the drawable dump the Ctrl+Alt+F12 hotkey does
/// (`kill -RTMIN+3 $(pidof yserver)`), for sessions where a client reacts to
/// the modifiers.
#[cfg(target_os = "linux")]
fn drawable_dump_signal() -> i32 {
    nix::libc::SIGRTMIN() + 3
}

/// `SIGRTMIN+2` requests the scanout-only dump the Ctrl+Alt+Enter hotkey
/// does (`kill -RTMIN+2 $(pidof yserver)`): what is on screen, cheaply
/// enough to capture repeatedly from a script.
#[cfg(target_os = "linux")]
fn scanout_dump_signal() -> i32 {
    nix::libc::SIGRTMIN() + 2
}

#[cfg(target_os = "linux")]
fn block_termination_signals() -> io::Result<SignalFd> {
    let mask = signalfd_mask();
    sigprocmask(SigmaskHow::SIG_BLOCK, Some(&mask), None)
        .map_err(|err| io::Error::other(format!("sigprocmask SIG_BLOCK: {err}")))?;
    SignalFd::new(&mask).map_err(|err| io::Error::other(format!("signalfd: {err}")))
}

/// The signals the signalfd thread consumes; all are blocked process-wide.
#[cfg(target_os = "linux")]
fn signalfd_mask() -> SigSet {
    let mut mask = SigSet::empty();
    mask.add(Signal::SIGINT);
    mask.add(Signal::SIGTERM);
    // SIGHUP → route through the signalfd → graceful shutdown, same as
    // SIGTERM. On session/logout the kernel can HUP the process; with
    // SIGHUP at its default disposition the process terminates WITHOUT
    // running `Drop`, so `ConsoleGuard` never restores the VT and the
    // console is left dead (K_OFF + KD_GRAPHICS). Blocking it here makes
    // the signalfd log it ("received signal 1") and drive the graceful
    // path that restores the console. (dirty-exit-on-telemetry-logout hunt)
    mask.add(Signal::SIGHUP);
    // SIGUSR1 → VT release (see the signalfd loop). Blocked so signalfd
    // consumes it instead of the default action, which would terminate us.
    mask.add(Signal::SIGUSR1);
    // SIGUSR2 → VT acquire. Same blocking rationale as SIGUSR1.
    mask.add(Signal::SIGUSR2);
    // SIGRTMIN+3 → drawable dump, SIGRTMIN+2 → scanout dump; their
    // default action would terminate us.
    let mut raw = *mask.as_ref();
    // SAFETY: `raw` is an initialised sigset and the signal numbers are
    // valid real-time signals.
    unsafe {
        nix::libc::sigaddset(&raw mut raw, drawable_dump_signal());
        nix::libc::sigaddset(&raw mut raw, scanout_dump_signal());
        SigSet::from_sigset_t_unchecked(raw)
    }
}

/// kqueue platforms: ignore the same signals and return a kqueue fd with
/// EVFILT_SIGNAL filters registered.
#[cfg(kqueue)]
fn block_termination_signals() -> io::Result<nix::sys::event::Kqueue> {
    use nix::sys::{
        event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue},
        signal::{SaFlags, SigAction, SigHandler, sigaction},
    };

    // Unlike signalfd, EVFILT_SIGNAL is reported after normal signal
    // delivery processing. Blocking these signals keeps them pending and
    // prevents the kqueue event from arriving. Ignoring them avoids default
    // termination while still letting kqueue record each delivery attempt.
    let ignore = SigAction::new(SigHandler::SigIgn, SaFlags::empty(), SigSet::empty());
    for sig in [
        Signal::SIGINT,
        Signal::SIGTERM,
        Signal::SIGHUP,
        Signal::SIGUSR1,
        Signal::SIGUSR2,
    ] {
        // SAFETY: installing SIG_IGN for process-control signals before
        // worker threads are spawned; kqueue is the synchronous consumer.
        unsafe { sigaction(sig, &ignore) }
            .map_err(|err| io::Error::other(format!("sigaction {sig:?} SIG_IGN: {err}")))?;
    }

    let kq = Kqueue::new().map_err(|err| io::Error::other(format!("kqueue: {err}")))?;
    let changes = [
        KEvent::new(
            libc::SIGINT as usize,
            EventFilter::EVFILT_SIGNAL,
            EvFlags::EV_ADD,
            FilterFlag::empty(),
            0,
            0isize,
        ),
        KEvent::new(
            libc::SIGTERM as usize,
            EventFilter::EVFILT_SIGNAL,
            EvFlags::EV_ADD,
            FilterFlag::empty(),
            0,
            0isize,
        ),
        KEvent::new(
            libc::SIGHUP as usize,
            EventFilter::EVFILT_SIGNAL,
            EvFlags::EV_ADD,
            FilterFlag::empty(),
            0,
            0isize,
        ),
        KEvent::new(
            libc::SIGUSR1 as usize,
            EventFilter::EVFILT_SIGNAL,
            EvFlags::EV_ADD,
            FilterFlag::empty(),
            0,
            0isize,
        ),
        KEvent::new(
            libc::SIGUSR2 as usize,
            EventFilter::EVFILT_SIGNAL,
            EvFlags::EV_ADD,
            FilterFlag::empty(),
            0,
            0isize,
        ),
    ];
    let mut out = Vec::new();
    kq.kevent(&changes, &mut out, None)
        .map_err(|err| io::Error::other(format!("kevent register signals: {err}")))?;
    Ok(kq)
}

#[cfg(all(test, tcp_transport))]
mod tcp_tests;

#[cfg(test)]
mod tests {
    #[cfg(kms)]
    use super::{
        InputStartup, ensure_input_devices_opened, input_startup_action,
        install_backend_root_bindings,
    };
    use super::{
        Message, ResetPolicy, build_auth_state, build_xdmcp_service, launch, signal_action,
        validate_tcp_startup,
    };
    #[cfg(kms)]
    use yserver_core::{
        backend::Backend,
        resources::{ARGB_COLORMAP, ARGB_VISUAL, ROOT_VISUAL, ROOT_WINDOW},
        server::ServerState,
    };

    #[cfg(target_os = "linux")]
    #[test]
    fn signalfd_consumes_the_dump_signals_and_the_vt_signals() {
        let mask = super::signalfd_mask();
        let dump = super::drawable_dump_signal();
        assert_eq!(dump, nix::libc::SIGRTMIN() + 3);
        let scanout = super::scanout_dump_signal();
        assert_eq!(scanout, nix::libc::SIGRTMIN() + 2);
        for signo in [
            dump,
            scanout,
            nix::libc::SIGUSR1,
            nix::libc::SIGUSR2,
            nix::libc::SIGTERM,
        ] {
            // SAFETY: `mask` holds an initialised sigset.
            let member = unsafe { nix::libc::sigismember(mask.as_ref(), signo) };
            assert_eq!(member, 1, "signal {signo} not in the signalfd mask");
        }
    }

    #[test]
    fn sighup_still_shuts_down_under_the_default_policy() {
        // The deliberate deviation from Xorg's `AutoResetServer`
        // (`os/utils.c:407`), which resets unconditionally. Adopting that
        // would make SIGHUP destroy a default server's session where
        // today it stops it cleanly — and SIGHUP is exactly what the
        // kernel sends on logout.
        let (message, _) = signal_action(nix::libc::SIGHUP, ResetPolicy::NoReset);
        assert!(matches!(message, Message::Shutdown));
    }

    #[test]
    fn sighup_requests_a_reset_once_a_reset_policy_is_asked_for() {
        for policy in [ResetPolicy::Reset, ResetPolicy::Terminate] {
            let (message, _) = signal_action(nix::libc::SIGHUP, policy);
            assert!(
                matches!(message, Message::ResetRequested),
                "SIGHUP under {policy:?} must request a reset"
            );
        }
    }

    /// Design invariant 4: with no XDMCP option, no UDP socket is opened
    /// and nothing else changes. Asserted at the one place a socket could
    /// come from, so it cannot drift back in.
    #[test]
    fn no_xdmcp_option_opens_no_socket() {
        let opts = launch::parse_args([":7".to_string()]).unwrap();
        assert!(opts.xdmcp.is_none());
        assert!(build_xdmcp_service(&opts, 7).unwrap().is_none());
        assert_eq!(opts.reset_policy, ResetPolicy::NoReset);
    }

    /// And with one, the socket is opened and the policy follows.
    #[cfg(feature = "xdmcp")]
    #[test]
    fn an_xdmcp_option_opens_a_socket_and_implies_a_reset() {
        let opts = launch::parse_args(
            [":7", "-query", "127.0.0.1", "-port", "17177"]
                .into_iter()
                .map(String::from),
        )
        .unwrap();
        assert_eq!(opts.reset_policy, ResetPolicy::Reset);
        let service = build_xdmcp_service(&opts, 7).unwrap();
        assert!(service.is_some(), "an XDMCP option must open the socket");
    }

    /// A build without the `xdmcp` feature must refuse `-query` in
    /// `validate_tcp_startup` — before `bind_client_listeners` and before
    /// KMS init — and must say the option was BUILT OUT.
    ///
    /// `-listen tcp` is deliberately part of the invocation: on its own it
    /// is valid in a `tcp-transport`-only build, so this is the
    /// combination that distinguishes an early guard from a late one. A
    /// test asserting only that it errored would pass just as well if
    /// `-query` had degraded to "unknown option", which is the failure
    /// this whole step exists to prevent — hence the message assertions.
    #[cfg(not(feature = "xdmcp"))]
    #[test]
    fn a_build_without_xdmcp_refuses_query_at_startup_validation() {
        let opts = launch::parse_args(
            [":7", "-query", "127.0.0.1", "-listen", "tcp"]
                .into_iter()
                .map(String::from),
        )
        .expect("the argument parser stays unconditional");
        assert!(
            opts.xdmcp.is_some(),
            "-query must still parse, so the error can be about the build"
        );

        let auth = build_auth_state(&opts);
        let err = validate_tcp_startup(&opts, &auth)
            .expect_err("-query must be refused before anything is bound");
        let message = err.to_string();
        assert!(
            message.contains("built without XDMCP support"),
            "the error must say the option was built out, got: {message}"
        );
        assert!(
            message.contains("-query"),
            "the error must name the option the operator passed, got: {message}"
        );
        assert!(
            !message.contains("unknown option"),
            "-query is a known option in a build that simply lacks the feature: {message}"
        );
    }

    /// A build without the `tcp-transport` feature must refuse `-listen tcp`
    /// in `validate_tcp_startup`, and must say the option was BUILT OUT — a
    /// test asserting only that it errored would pass just as well if
    /// `-listen` had degraded to "unknown option", which is the failure this
    /// step exists to prevent.
    #[cfg(not(tcp_transport))]
    #[test]
    fn a_build_without_tcp_transport_refuses_listen_tcp_at_startup_validation() {
        let opts = launch::parse_args([":7", "-listen", "tcp"].into_iter().map(String::from))
            .expect("the argument parser stays unconditional");
        assert!(
            opts.tcp_listen,
            "-listen tcp must still parse, so the error can be about the build"
        );

        let auth = build_auth_state(&opts);
        let err = validate_tcp_startup(&opts, &auth)
            .expect_err("-listen tcp must be refused before anything is bound");
        let message = err.to_string();
        assert!(
            message.contains("built without TCP support"),
            "the error must say the option was built out, got: {message}"
        );
        assert!(
            message.contains("-listen"),
            "the error must name the option the operator passed, got: {message}"
        );
        assert!(
            !message.contains("unknown option"),
            "-listen is a known option in a build that simply lacks the feature: {message}"
        );
    }

    /// `-nolisten tcp` asks not to listen, which a build lacking
    /// `tcp-transport` can always satisfy — it must not be swept up in the
    /// refusal above.
    #[cfg(not(tcp_transport))]
    #[test]
    fn a_build_without_tcp_transport_still_accepts_nolisten_tcp() {
        let opts = launch::parse_args([":7", "-nolisten", "tcp"].into_iter().map(String::from))
            .expect("the argument parser stays unconditional");
        assert!(!opts.tcp_listen);

        let auth = build_auth_state(&opts);
        validate_tcp_startup(&opts, &auth)
            .expect("-nolisten tcp must be satisfiable without tcp-transport");
    }

    #[test]
    fn every_other_signal_shuts_down_under_every_policy() {
        for policy in [
            ResetPolicy::NoReset,
            ResetPolicy::Reset,
            ResetPolicy::Terminate,
        ] {
            for signo in [nix::libc::SIGINT, nix::libc::SIGTERM] {
                let (message, _) = signal_action(signo, policy);
                assert!(
                    matches!(message, Message::Shutdown),
                    "signal {signo} under {policy:?} must shut down"
                );
            }
        }
    }

    #[cfg(kms)]
    #[test]
    fn install_backend_root_bindings_sets_root_host_xid_and_visuals() {
        let mut state = ServerState::new();
        let backend = crate::kms::render::KmsBackend::for_tests();

        install_backend_root_bindings(&mut state, &backend as &dyn Backend);

        let root = state.resources.window(ROOT_WINDOW).expect("root");
        assert_eq!(root.host_xid.map(|h| h.as_raw()), Some(backend.window_id()));
        let root_visual = state.resources.visual(ROOT_VISUAL).expect("root visual");
        assert_eq!(
            root_visual.host_visual_xid.map(|v| v.as_raw()),
            Some(backend.root_visual_xid())
        );
        let argb_visual = state.resources.visual(ARGB_VISUAL).expect("argb visual");
        assert_eq!(
            argb_visual.host_visual_xid.map(|v| v.as_raw()),
            backend.argb_visual_xid()
        );
        let argb_colormap = state
            .resources
            .colormap(ARGB_COLORMAP)
            .expect("argb colormap");
        assert_eq!(
            argb_colormap.host_colormap_xid.map(|c| c.as_raw()),
            backend.argb_colormap_xid()
        );
    }

    #[cfg(kms)]
    #[test]
    fn ensure_input_devices_opened_rejects_zero_with_actionable_message() {
        let err = ensure_input_devices_opened(0).expect_err("zero devices must abort startup");
        let msg = err.to_string();
        // The message must steer the user to the real cause, not just fail.
        assert!(msg.contains("/dev/input"), "missing device path: {msg}");
        assert!(
            msg.contains("'input' group"),
            "missing input-group hint: {msg}"
        );
        assert!(
            msg.contains("console") || msg.contains("SSH"),
            "missing console/SSH hint: {msg}"
        );
    }

    #[cfg(kms)]
    #[test]
    fn ensure_input_devices_opened_accepts_one_or_more() {
        assert!(ensure_input_devices_opened(1).is_ok());
        assert!(ensure_input_devices_opened(8).is_ok());
    }

    #[cfg(kms)]
    #[test]
    fn direct_mode_without_input_ctx_aborts_startup() {
        // Regression: always-Direct with a failed libinput setup
        // (`SendContext::new()` Err → `take_input_ctx()` None) must abort,
        // not fall through to a dead session that can't be zapped. This is
        // the gap the `opened == 0` guard did NOT cover.
        assert_eq!(
            input_startup_action(false, false),
            InputStartup::AbortNoInput
        );
    }

    #[cfg(kms)]
    #[test]
    fn with_input_ctx_spawns_input_thread() {
        assert_eq!(input_startup_action(true, false), InputStartup::DirectSpawn);
    }

    /// A rootless host's seat is the input: no libinput thread, whether or
    /// not a context opened, and no refusal for want of devices.
    #[cfg(kms)]
    #[test]
    fn a_host_seat_takes_the_place_of_libinput() {
        assert_eq!(input_startup_action(true, true), InputStartup::HostSeat);
        assert_eq!(input_startup_action(false, true), InputStartup::HostSeat);
    }

    // TCP-only behaviour of `validate_tcp_startup` (auth-file requirement,
    // port range) is unreachable in a build without `tcp-transport`: the new
    // built-without-TCP refusal fires first. Per the design's test-gating
    // rule, a test is gated by the narrowest feature whose behaviour it
    // asserts.
    #[cfg(tcp_transport)]
    #[test]
    fn listen_tcp_without_auth_is_rejected_before_startup() {
        let opts = crate::launch::parse_args(["-listen".into(), "tcp".into()]).unwrap();
        let auth = build_auth_state(&opts);

        let err = validate_tcp_startup(&opts, &auth).expect_err("-auth is mandatory for TCP");
        assert!(err.to_string().contains("-auth"));
    }

    #[cfg(feature = "xdmcp")]
    #[test]
    fn listen_tcp_with_an_xdmcp_option_needs_no_auth_file() {
        // The stage-1 contradiction: XDMCP has no cookie at startup — it
        // arrives in the `Accept` — but TCP has to be listening already for
        // the manager's session to connect. XDMCP is therefore an approved
        // dynamic authorization source for this check.
        let opts = crate::launch::parse_args([
            "-listen".into(),
            "tcp".into(),
            "-query".into(),
            "manager.example".into(),
        ])
        .unwrap();
        assert!(opts.xdmcp.is_some() && opts.auth_file.is_none());

        let auth = build_auth_state(&opts);
        validate_tcp_startup(&opts, &auth)
            .expect("an XDMCP option satisfies the -listen tcp startup check");

        // And it fails closed until an `Accept` arrives: passing the startup
        // check authorizes nobody.
        assert!(matches!(
            auth.check(
                &yserver_core::peer::PeerIdentity {
                    transport: yserver_core::core_loop::auth::AuthTransport::Tcp,
                    addr: None,
                    cred: None,
                },
                yserver_core::core_loop::generation::Generation::default(),
                yserver_core::xauth::MIT_MAGIC_COOKIE.as_bytes(),
                &[0u8; 16],
            ),
            yserver_core::core_loop::auth::AuthVerdict::Reject(_)
        ));
    }

    #[cfg(tcp_transport)]
    #[test]
    fn tcp_startup_port_validation_accepts_65535_and_rejects_overflow() {
        let path = std::env::temp_dir().join(format!(
            "yserver-tcp-startup-port-test-{}",
            std::process::id()
        ));
        let cookie = [0x7Bu8; 16];
        let mut record = 256u16.to_be_bytes().to_vec(); // FamilyLocal
        for field in [
            b"host".as_slice(),
            b"7".as_slice(),
            b"MIT-MAGIC-COOKIE-1".as_slice(),
            cookie.as_slice(),
        ] {
            record.extend_from_slice(&(field.len() as u16).to_be_bytes());
            record.extend_from_slice(field);
        }
        std::fs::write(&path, record).unwrap();

        for (display, succeeds) in [(59_535, true), (59_536, false)] {
            let opts = crate::launch::parse_args([
                format!(":{display}"),
                "-listen".into(),
                "tcp".into(),
                "-auth".into(),
                path.display().to_string(),
            ])
            .unwrap();
            let auth = build_auth_state(&opts);
            assert_eq!(
                validate_tcp_startup(&opts, &auth).is_ok(),
                succeeds,
                "display :{display}"
            );
        }

        let _ = std::fs::remove_file(path);
    }
}
