//! X-server-style launch handling: argv parsing, display resolution,
//! the `/tmp/.X<N>-lock` protocol, socket binding, and the lightdm
//! readiness handshake. See
//! `docs/superpowers/specs/2026-06-12-lightdm-launch-design.md`.

#[cfg(windows)]
use std::path::PathBuf;
#[cfg(unix)]
use std::{
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::UnixListener,
        },
    },
    path::{Path, PathBuf},
};

/// `-displayfd`'s descriptor; Windows has none to name, but parses it alike.
#[cfg(windows)]
type RawFd = i32;

use yserver_core::core_loop::ResetPolicy;

use crate::settings::{Live, Mode, SetByArgv, Settings};

/// Display yserver uses when neither an explicit display nor `-displayfd`
/// is given. 7 avoids clashing with a real Xorg on `:0` (existing
/// convention).
pub const DEFAULT_DISPLAY: u16 = 7;

/// First display tried by [`LaunchOptions::pick_free_display`]: `:0` is left
/// to XQuartz, whose launchd agent may own it.
pub const FIRST_FREE_DISPLAY: u16 = 1;

const TCP_PORT_BASE: u16 = 6_000;

/// Default UDP port to the XDMCP manager (`XDM_UDP_PORT`,
/// `/usr/include/X11/Xdmcp.h:26`).
pub const XDM_UDP_PORT: u16 = 177;

/// Which of `-query`, `-broadcast` or `-indirect` selects the XDMCP query
/// mode. Mirrors Xorg's `XDM_INIT_STATE` (`../xserver/os/xdmcp.c:80`,
/// assigned at `:254-276`): note that in Xorg this is a *variable* holding
/// one of `XDM_QUERY`/`XDM_BROADCAST`/`XDM_INDIRECT`, not a member of the
/// protocol state enum itself — it only decides where the state machine
/// starts (and, per the design doc, where a reset sends it back to). The
/// three are mutually exclusive and ordered, last-wins, exactly like
/// `-listen`/`-nolisten` and `-noreset`/`-reset`/`-terminate` above:
/// `-query a -broadcast` ends up in `Broadcast` mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XdmcpQueryMode {
    /// `-query <host>` — direct query to that manager.
    Query(String),
    /// `-broadcast` — broadcast query; no manager address.
    Broadcast,
    /// `-indirect <host>` — indirect query to that manager.
    Indirect(String),
}

/// XDMCP configuration, parsed alongside the rest of `LaunchOptions`.
/// This is a pure configuration source: parsing it does not open a
/// socket, start a state machine, or touch the reset policy. It exists
/// only so the later steps that DO those things (the design doc's auth
/// and reset integrations) have something concrete to read.
///
/// `LaunchOptions::xdmcp` is `None` whenever argv contained none of
/// `-query`, `-broadcast` or `-indirect` — XDMCP is then fully disabled
/// and nothing else in this struct applies, matching Xorg where
/// `XDM_INIT_STATE` stays `XDM_OFF` absent one of those three options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdmcpOptions {
    /// The configured initial query mode. Always present whenever
    /// `XdmcpOptions` exists at all — there is no "unset" state to
    /// default away, deliberately: a later reset must target this exact
    /// mode and must never fall back to `Query` for a server that was
    /// actually configured with `-broadcast` or `-indirect`.
    mode: XdmcpQueryMode,
    /// `-port <n>`: UDP port to the manager. Defaults to
    /// [`XDM_UDP_PORT`] (177).
    pub port: u16,
    /// `-from <addr>`: source address to query from, unparsed (a later
    /// step resolves it when the socket is created).
    pub from: Option<String>,
    /// `-class <str>`: display class sent in `Manage`. `None` means the
    /// argument was not given; Xorg's own default (`"MIT-unspecified"`)
    /// is a packet-construction concern for a later step, not this one.
    pub class: Option<String>,
    /// `-displayID <str>`: manufacturer display ID sent in `Request`.
    pub display_id: Option<String>,
    /// `-once`: terminate after one session instead of renewing.
    pub once: bool,
}

impl XdmcpOptions {
    /// The mode a reset must return the state machine to
    /// (`../xserver/os/xdmcp.c:80,254-276`'s `XDM_INIT_STATE` again).
    /// Named to match the design doc's own reference to it: "the reset
    /// action is `state = options.initial_mode()`".
    #[must_use]
    pub fn initial_mode(&self) -> &XdmcpQueryMode {
        &self.mode
    }
}

/// Parsed X-server-style command line. Fields the issue's items 1-2 act
/// on; `vt`/`seat` are parsed + logged but otherwise ignored (logind owns
/// the seat/VT), `auth_file` is stashed for the deferred item 4.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LaunchOptions {
    /// `:N` or bare `N` → explicit display; `None` → resolved in `run()`.
    pub display: Option<u16>,
    /// `-displayfd N`.
    pub displayfd: Option<RawFd>,
    /// `vtN` — logged, otherwise ignored.
    pub vt: Option<u32>,
    /// `-seat NAME` — logged, otherwise ignored.
    pub seat: Option<String>,
    /// `-auth FILE` — stashed for item 4, unused now.
    pub auth_file: Option<PathBuf>,
    /// Whether `-listen tcp` is the last TCP transport option in argv.
    /// Off by default, matching Xorg's no-listen list, except on Windows,
    /// where TCP is the only transport.
    pub tcp_listen: bool,
    /// `--version` / `-version` — print version + git commit and exit
    /// (handled by the binary before `run()`).
    pub show_version: bool,
    /// `-layout NAME` — XKB layout for the startup keymap (Xorg-style).
    pub layout: Option<String>,
    /// `-dpi DPI` — initial RandR `DPI` on every output (default 96).
    pub output_dpi: Option<i32>,
    /// VRR policy for direct scanout: disabled or property-controlled.
    pub vrr: VrrMode,
    /// What happens when the last established client disconnects:
    /// `-noreset` (the default), `-reset` or `-terminate`. Ordered and
    /// last-wins, like `-listen`/`-nolisten`.
    pub reset_policy: ResetPolicy,
    /// XDMCP configuration: `None` unless one of `-query`, `-broadcast`
    /// or `-indirect` was given. See [`XdmcpOptions`].
    pub xdmcp: Option<XdmcpOptions>,
    /// `--headless`: run the surface platform without a window or display
    /// device (on KMS builds too: no DRM, no input).
    pub headless: bool,
    /// `--geometry WxH`: the screen size in pixels on a platform without
    /// KMS.
    pub geometry: Option<(u16, u16)>,
    /// `--rootless`: every top-level becomes a native window (a recording
    /// host with `--headless`; on a KMS build with the Wayland host, a
    /// window of the Wayland compositor's).
    pub rootless: bool,
    /// `--rooted`: one window shows the whole root, also from the app bundle.
    pub rooted: bool,
    /// `--rootless-record DIR`: the recording host writes its event log and
    /// every delivered frame there.
    pub rootless_record: Option<PathBuf>,
    /// `--scale auto|1|2`: backing pixels per X pixel in a window.
    pub scale: ScaleOption,
    /// Not from argv: set for a launch that cannot be given a display (the
    /// macOS app bundle). Without `:N` and `-displayfd`, the lowest free
    /// display from [`FIRST_FREE_DISPLAY`] is locked and used.
    pub pick_free_display: bool,
    /// Not from argv: started as the macOS app bundle, or on Windows (every
    /// launch there): rootless by default, and the saved settings apply.
    pub from_bundle: bool,
    /// The settings that apply immediately: the stored ones from the
    /// bundle ([`apply_settings`]), else the defaults.
    pub live: Live,
    /// Which stored settings argv overrode for this run.
    pub set_by_argv: SetByArgv,
    /// Not set by [`parse_args`]: argv changed something for this run
    /// ([`has_argv_overrides`]), which a restart from the Settings window
    /// does not keep.
    pub argv_overrides: bool,
    /// `-config FILE`: xorg-integration-tests' devices (`--headless` only).
    #[cfg(feature = "xit")]
    pub config: Option<PathBuf>,
    /// `-logfile FILE`: the log goes there (the binary's, with `xit`).
    #[cfg(feature = "xit")]
    pub logfile: Option<PathBuf>,
}

/// Command-line policy for adaptive sync on direct-scanned client windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VrrMode {
    /// VRR is disabled (the default), but inherited kernel state is cleared.
    #[default]
    Off,
    /// Enable VRR only when `_VARIABLE_REFRESH` has format 32, one item, and a nonzero value.
    Property,
    /// Enable VRR on direct-scanned client windows, subject to NVIDIA and Mesa application lists.
    All,
}

/// Whether `parsed` (straight from [`parse_args`]) differs from a launch
/// without arguments; flags that change nothing do not count.
#[must_use]
pub fn has_argv_overrides(parsed: &LaunchOptions) -> bool {
    *parsed != LaunchOptions::without_args()
}

impl LaunchOptions {
    /// The options of a launch without arguments.
    fn without_args() -> Self {
        Self {
            tcp_listen: cfg!(windows),
            ..Self::default()
        }
    }
}

/// Rooted (one window is the root) or rootless (one native window per
/// top-level).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShellMode {
    Rooted,
    Rootless,
}

/// How many backing pixels of a window one X pixel covers per axis.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ScaleOption {
    /// The window's backing scale, rounded: one X pixel per point.
    #[default]
    Auto,
    /// A fixed factor, 1 or 2.
    Factor(u32),
}

/// Parse `--scale`: `auto`, `1` or `2`.
pub(crate) fn parse_scale(value: &str) -> Result<ScaleOption, String> {
    match value {
        "auto" => Ok(ScaleOption::Auto),
        "1" => Ok(ScaleOption::Factor(1)),
        "2" => Ok(ScaleOption::Factor(2)),
        _ => Err(format!(
            "invalid --scale argument: {value} (expected auto, 1 or 2)"
        )),
    }
}

/// The mode for this launch (decision 1, spec §7): an explicit flag wins;
/// else rootless iff a window shell runs from the app bundle. `window_shell`:
/// this build has one (a KMS build's is the Wayland host).
///
/// # Errors
///
/// The combination is refused, with the reason.
pub fn shell_mode(o: &LaunchOptions, window_shell: bool) -> Result<ShellMode, String> {
    if o.rooted && o.rootless {
        return Err("--rooted and --rootless exclude each other".into());
    }
    if o.rootless_record.is_some() && !(o.rootless && o.headless) {
        return Err("--rootless-record needs --rootless --headless".into());
    }
    if o.rootless && !o.headless && !window_shell {
        return Err(
            "--rootless needs --headless: KMS is never rootless, and this yserver was built \
             without the Wayland host (the `wayland` build feature, on Linux)"
                .into(),
        );
    }
    Ok(
        if o.rootless || (!o.rooted && window_shell && o.from_bundle && !o.headless) {
            ShellMode::Rootless
        } else {
            ShellMode::Rooted
        },
    )
}

/// The `stored` settings under argv, for a launch from the app bundle
/// without `--headless`; any other launch keeps the defaults. A stored
/// window mode is `--rooted` (rootless is the bundle's default already).
#[must_use]
pub fn apply_settings(mut o: LaunchOptions, stored: &Settings) -> LaunchOptions {
    if !o.from_bundle || o.headless {
        return o;
    }
    if !o.set_by_argv.mode && stored.mode == Mode::Window {
        o.rooted = true;
    }
    if !o.set_by_argv.scale {
        o.scale = stored.scale;
    }
    o.live = stored.live;
    o
}

/// Parse a `WxH` screen size; both sides must be non-zero.
fn parse_geometry(value: &str) -> Result<(u16, u16), String> {
    let invalid = || format!("invalid --geometry argument: {value} (expected WxH)");
    let (w, h) = value.split_once(['x', 'X']).ok_or_else(invalid)?;
    let w = w.parse::<u16>().map_err(|_| invalid())?;
    let h = h.parse::<u16>().map_err(|_| invalid())?;
    if w == 0 || h == 0 {
        return Err(invalid());
    }
    Ok((w, h))
}

fn next_value(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} requires a value"))
}

/// Whether C `strtol(s, &end, 0)` would consume all of `s` (`*end == '\0'`):
/// optional leading whitespace and sign, then decimal, `0x` hex or `0` octal
/// digits. An empty string counts, as it does for `strtol`.
fn is_strtol_integer(s: &str) -> bool {
    let t = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    if t.is_empty() {
        return s.is_empty();
    }
    let t = t.strip_prefix(['+', '-']).unwrap_or(t);
    let (digits, radix) = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        (hex, 16)
    } else if t.len() > 1 && t.starts_with('0') {
        (&t[1..], 8)
    } else {
        (t, 10)
    };
    !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix))
}

/// Parse X-server-style argv. Tolerates unknown flags (warn + skip);
/// hard-errors only on malformed *explicit* requests and missing values
/// for known value-taking flags.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<LaunchOptions, String> {
    let mut o = LaunchOptions::without_args();
    let mut it = args.into_iter().peekable();
    // XDMCP fields build up alongside `o` as local state, and are only
    // assembled into `o.xdmcp` at the end of the loop: `XdmcpOptions`
    // exists at all only if one of the three query-mode options was
    // seen, however early or late in argv (mirroring Xorg, where
    // `xdm_udp_port`/`-from`/`-class`/etc. are process-global variables
    // that matter only once `XDM_INIT_STATE` leaves `XDM_OFF`).
    let mut xdmcp_mode: Option<XdmcpQueryMode> = None;
    let mut xdmcp_port: u16 = XDM_UDP_PORT;
    let mut xdmcp_from: Option<String> = None;
    let mut xdmcp_class: Option<String> = None;
    let mut xdmcp_display_id: Option<String> = None;
    let mut xdmcp_once = false;
    // Whether argv named a reset policy at all, so the XDMCP implication
    // below can tell "the default" from "the operator asked for this".
    let mut reset_policy_given = false;
    while let Some(arg) = it.next() {
        if let Some(rest) = arg.strip_prefix(':') {
            o.display = Some(
                rest.parse::<u16>()
                    .map_err(|_| format!("invalid display argument: {arg}"))?,
            );
        } else if let Some(rest) = arg.strip_prefix("vt") {
            o.vt = Some(
                rest.parse::<u32>()
                    .map_err(|_| format!("invalid vt argument: {arg}"))?,
            );
        } else if arg == "-seat" {
            o.seat = Some(next_value(&mut it, "-seat")?);
        } else if arg == "-auth" {
            o.auth_file = Some(PathBuf::from(next_value(&mut it, "-auth")?));
        } else if arg == "-displayfd" {
            let v = next_value(&mut it, "-displayfd")?;
            o.displayfd = Some(
                v.parse::<RawFd>()
                    .map_err(|_| format!("invalid -displayfd argument: {v}"))?,
            );
        } else if arg == "-layout" {
            o.layout = Some(next_value(&mut it, "-layout")?);
        } else if arg == "-dpi" {
            let value = next_value(&mut it, "-dpi")?;
            let dpi = value
                .parse::<i32>()
                .ok()
                .filter(|&dpi| dpi >= 0)
                .ok_or_else(|| {
                    format!("invalid -dpi argument: {value} (expected a nonnegative integer)")
                })?;
            o.output_dpi = (dpi != 0).then_some(dpi);
        } else if matches!(arg.as_str(), "-listen" | "-nolisten") {
            let transport = next_value(&mut it, &arg)?;
            if transport == "tcp" {
                // Xorg mutates one no-listen list as it scans argv, so the
                // final option for a transport wins.
                o.tcp_listen = arg == "-listen";
            } else {
                log::warn!("yserver: ignoring {arg} for unsupported transport {transport}");
            }
        } else if matches!(arg.as_str(), "-verbose" | "-logverbose") {
            // Known no-ops whose level is optional: Xorg consumes the next
            // argument only if all of it parses as an integer
            // (`strtol(.., 0)` with `*end == '\0'`, `hw/xfree86/common/
            // xf86Init.c:975-1000`). `-logverbose :133` keeps the display.
            if it.peek().is_some_and(|next| is_strtol_integer(next)) {
                it.next();
            }
        } else if matches!(arg.as_str(), "-config" | "-background" | "-logfile") {
            // Value-taking no-ops, except `-config` and `-logfile` with
            // `xit`. A missing value is tolerated.
            let value = it.next();
            if value.is_none() {
                log::warn!("yserver: {arg} given without a value; ignoring");
            }
            #[cfg(feature = "xit")]
            match arg.as_str() {
                "-config" => o.config = value.map(PathBuf::from),
                "-logfile" => o.logfile = value.map(PathBuf::from),
                _ => {}
            }
        } else if matches!(arg.as_str(), "-noreset" | "-reset" | "-terminate") {
            // Server-reset policy. Xorg mutates one
            // `dispatchExceptionAtReset` as it scans argv
            // (`dix/dispatch.c:3480`), so the LAST of the three wins —
            // the same last-wins rule as `-listen`/`-nolisten` above.
            // Our default inverts Xorg's: `-noreset` unless asked
            // otherwise, because `starty` and the `just *-hw` recipes
            // launch the server expecting it to outlive its clients.
            reset_policy_given = true;
            o.reset_policy = match arg.as_str() {
                "-reset" => ResetPolicy::Reset,
                "-terminate" => ResetPolicy::Terminate,
                _ => ResetPolicy::NoReset,
            };
        } else if arg == "-novtswitch" {
            // Known no-arg no-op (lightdm passes it).
        } else if arg == "--headless" {
            o.headless = true;
        } else if arg == "--rootless" {
            o.rootless = true;
            o.set_by_argv.mode = true;
        } else if arg == "--rooted" {
            o.rooted = true;
            o.set_by_argv.mode = true;
        } else if arg == "--rootless-record" {
            o.rootless_record = Some(PathBuf::from(next_value(&mut it, "--rootless-record")?));
        } else if arg == "--geometry" {
            o.geometry = Some(parse_geometry(&next_value(&mut it, "--geometry")?)?);
        } else if arg == "--scale" {
            o.scale = parse_scale(&next_value(&mut it, "--scale")?)?;
            o.set_by_argv.scale = true;
        } else if arg == "--vrr" {
            o.vrr = if it.peek().is_some_and(|next| next == "all") {
                it.next();
                VrrMode::All
            } else {
                VrrMode::Property
            };
        } else if matches!(arg.as_str(), "--version" | "-version") {
            // Print-and-exit; the binary acts on this before `run()`.
            // Keep scanning so it works regardless of position.
            o.show_version = true;
        } else if arg == "-query" {
            // The three query-mode options are mutually exclusive and
            // ordered, last-wins — same rule as `-listen`/`-nolisten`
            // and the reset-policy trio above (`../xserver/os/
            // xdmcp.c:252-276`: each just overwrites `XDM_INIT_STATE`).
            xdmcp_mode = Some(XdmcpQueryMode::Query(next_value(&mut it, "-query")?));
        } else if arg == "-indirect" {
            xdmcp_mode = Some(XdmcpQueryMode::Indirect(next_value(&mut it, "-indirect")?));
        } else if arg == "-broadcast" {
            xdmcp_mode = Some(XdmcpQueryMode::Broadcast);
        } else if arg == "-port" {
            let v = next_value(&mut it, "-port")?;
            // Xorg casts with `(unsigned short) atoi(...)`, which
            // silently wraps an out-of-range value. `u16::from_str`
            // rejects it instead, per the design's "use checked
            // arithmetic/parsing" — a typo'd port must be a startup
            // error, not a silently wrong one.
            xdmcp_port = v
                .parse::<u16>()
                .map_err(|_| format!("invalid -port argument: {v} (must fit in 0..=65535)"))?;
        } else if arg == "-from" {
            xdmcp_from = Some(next_value(&mut it, "-from")?);
        } else if arg == "-class" {
            xdmcp_class = Some(next_value(&mut it, "-class")?);
        } else if arg == "-displayID" {
            xdmcp_display_id = Some(next_value(&mut it, "-displayID")?);
        } else if arg == "-once" {
            xdmcp_once = true;
        } else if arg == "-cookie" {
            // Parsed (so a missing value still errors as "requires a
            // value", not silently), then REJECTED rather than ignored:
            // accepting this would imply XDM-AUTHENTICATION-1, which we
            // deliberately do not implement (see the design doc's
            // non-goals). Silently ignoring it would leave a user
            // believing authentication is active when it is not.
            let _cookie = next_value(&mut it, "-cookie")?;
            return Err(
                "yserver: -cookie is not supported: XDM-AUTHENTICATION-1 (the DES-based XDMCP \
                 authentication this key implies) is not implemented, and silently ignoring \
                 the flag would leave XDMCP looking authenticated when it is not"
                    .to_string(),
            );
        } else if let Ok(n) = arg.parse::<u16>() {
            // Bare number → display. Keeps `yserver 7` (Justfile) working.
            o.display = Some(n);
        } else {
            log::warn!("yserver: ignoring unrecognized argument: {arg}");
        }
    }
    // `XdmcpOptions` exists only if a query mode was actually selected —
    // `-port`/`-from`/`-class`/`-displayID`/`-once` alone (no `-query`,
    // `-broadcast` or `-indirect`) leave XDMCP disabled, matching Xorg
    // where none of those independently moves `XDM_INIT_STATE` off
    // `XDM_OFF`.
    o.xdmcp = xdmcp_mode.map(|mode| XdmcpOptions {
        mode,
        port: xdmcp_port,
        from: xdmcp_from,
        class: xdmcp_class,
        display_id: xdmcp_display_id,
        once: xdmcp_once,
    });
    apply_xdmcp_reset_policy(&mut o, reset_policy_given);
    Ok(o)
}

/// XDMCP owns the reset policy (design: "XDMCP owns the reset policy").
///
/// Our default is `-noreset`, deliberately opposite to Xorg's. XDMCP
/// inverts that back: an established session ends its generation and the
/// server queries again — the loop *is* the feature, and a `-noreset`
/// XDMCP display would serve one session and then sit there. So an XDMCP
/// option implies `-reset`, and `-once` implies `-terminate`.
///
/// `-once` is stronger than "terminate at session end": it turns *every*
/// XDMCP-driven renew condition into termination, including retransmission
/// exhaustion during a negotiation that never established a session
/// (`xdmcp.c:826-834` checks `OneSession` before `XdmcpDeadSession` is
/// reached). The state machine enforces that part; this only has to make
/// sure the loop's policy agrees.
///
/// The implication OVERRIDES an explicit `-noreset`/`-reset`/`-terminate`
/// rather than losing to it, because the two are not really the same knob:
/// `-noreset` answers "what happens when the last client leaves", and under
/// XDMCP the answer is fixed by the protocol. A contradicting explicit
/// value is warned about rather than silently honoured — that is the case
/// where an operator would otherwise get a display that never comes back.
fn apply_xdmcp_reset_policy(o: &mut LaunchOptions, reset_policy_given: bool) {
    let Some(xdmcp) = o.xdmcp.as_ref() else {
        // Invariant 4: with no XDMCP option nothing here changes.
        return;
    };
    let implied = if xdmcp.once {
        ResetPolicy::Terminate
    } else {
        ResetPolicy::Reset
    };
    if reset_policy_given && o.reset_policy != implied {
        log::warn!(
            "yserver: XDMCP overrides the reset policy ({:?} -> {implied:?}); \
             an XDMCP display resets at session end, and -once terminates",
            o.reset_policy
        );
    }
    o.reset_policy = implied;
}

/// X11's TCP port for a display, with overflow rejected at startup rather
/// than silently wrapping to an unrelated port.
pub fn tcp_port(display: u16) -> Result<u16, String> {
    TCP_PORT_BASE
        .checked_add(display)
        .ok_or_else(|| format!("display :{display} cannot use a TCP port"))
}

/// How `run()` should obtain the display + whether to take the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Use this exact display. `lock` is true only when `-displayfd` is
    /// absent (Xorg sets `nolock = TRUE` whenever `-displayfd` is parsed).
    Explicit { display: u16, lock: bool },
    /// Scan for the lowest free display (gdm-style `-displayfd`); no lock.
    AutoPick,
    /// The lowest display from `first` whose lock and socket are free;
    /// locked (see [`autopick_locked`]).
    FirstFree { first: u16 },
}

/// The display-resolution table from the spec. Lock iff `-displayfd` is
/// absent.
#[must_use]
pub fn resolve(opts: &LaunchOptions) -> Resolution {
    match (opts.display, opts.displayfd) {
        (Some(display), None) => Resolution::Explicit {
            display,
            lock: true,
        },
        (Some(display), Some(_)) => Resolution::Explicit {
            display,
            lock: false,
        },
        (None, Some(_)) => Resolution::AutoPick,
        (None, None) if opts.pick_free_display => Resolution::FirstFree {
            first: FIRST_FREE_DISPLAY,
        },
        (None, None) => Resolution::Explicit {
            display: DEFAULT_DISPLAY,
            lock: true,
        },
    }
}

#[cfg(unix)]
/// RAII handle for an acquired display lock. Dropping removes the lock
/// file. `run()` holds this for the server's lifetime and lets it drop
/// *after* the socket is removed at shutdown (the lock is the
/// authoritative occupancy marker, so it must outlive the socket).
#[derive(Debug)]
pub struct LockGuard {
    path: PathBuf,
}

#[cfg(unix)]
impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(unix)]
/// Removes the temp lock file when `acquire_lock` exits by ANY path —
/// including `?` error propagation. The success path's hard link
/// survives the temp's unlink, so unconditional cleanup is safe.
struct TmpGuard {
    path: PathBuf,
}

#[cfg(unix)]
impl Drop for TmpGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(unix)]
/// `/tmp/.X<N>-lock` path for a display.
#[must_use]
pub fn lock_path(lock_dir: &Path, display: u16) -> PathBuf {
    lock_dir.join(format!(".X{display}-lock"))
}

#[cfg(unix)]
enum LockState {
    Alive,
    Stale,
    Bogus,
}

#[cfg(unix)]
fn inspect_lock(path: &Path) -> io::Result<LockState> {
    let f = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(f) => f,
        // Vanished between link-failure and open → treat as stale (retry).
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(LockState::Stale),
        Err(e) => return Err(e),
    };
    // Xorg's lock format is exactly "%10d\n" = 11 bytes. read_to_end
    // (capped at 12 via `take`) loops over short reads — a single
    // read() may legally return fewer bytes; this is lock-DELETION
    // logic, so don't risk it. The 12th byte makes an over-long file
    // detectable (len == 12 ⇒ bogus). A genuine I/O error propagates —
    // never classify an unreadable lock as bogus (that would delete a
    // lock we couldn't actually inspect).
    let mut buf = Vec::with_capacity(12);
    f.take(12).read_to_end(&mut buf)?;
    if buf.len() != 11 || buf[10] != b'\n' {
        return Ok(LockState::Bogus);
    }
    let text = std::str::from_utf8(&buf[..11]).unwrap_or("").trim();
    let pid: i32 = match text.parse() {
        Ok(p) if p > 0 => p,
        _ => return Ok(LockState::Bogus),
    };
    // SAFETY: kill with signal 0 only probes existence/permissions.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Ok(LockState::Alive);
    }
    match io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Ok(LockState::Stale),
        // EPERM ⇒ a live process we may not signal (e.g. another user).
        // Anything else ⇒ be conservative and treat as occupied.
        _ => Ok(LockState::Alive),
    }
}

#[cfg(unix)]
/// Acquire the `/tmp/.X<N>-lock` display lock using Xorg's temp-file +
/// atomic `link()` protocol (`os/utils.c`), reclaiming stale/bogus locks.
/// Errors with `AddrInUse` if a live server owns the display.
pub fn acquire_lock(lock_dir: &Path, display: u16) -> io::Result<LockGuard> {
    let final_path = lock_path(lock_dir, display);
    // PID-suffixed temp name: each starter owns a unique temp file, so two
    // concurrent starters can never clobber each other's temp before the
    // atomic link() (a fixed name would let the winner link a file holding
    // the LOSER's pid, corrupting later stale/live detection). Deviation
    // from Xorg's fixed ".tX<N>-lock": race-free without Xorg's
    // O_EXCL+retry dance; a crash can orphan one 11-byte temp file, which
    // is harmless (nothing inspects temp names).
    let tmp_path = lock_dir.join(format!(".tX{display}-lock.{}", std::process::id()));
    let pid_line = format!("{:>10}\n", std::process::id());

    // Create the temp ONCE, outside the retry loop: its content never
    // changes between attempts, and a 0444 file cannot be re-opened for
    // write on a second iteration (mode applies at create time; reopening
    // a read-only file for write is EACCES). The pre-unlink handles a
    // stale 0444 temp left by a crashed earlier server that had our
    // (reused) PID.
    let _ = fs::remove_file(&tmp_path);
    {
        let mut tmp = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o444)
            .open(&tmp_path)?;
        tmp.write_all(pid_line.as_bytes())?;
    }
    // Create-time mode is masked by the process umask (a DM/systemd unit
    // may set e.g. UMask=0077 → 0400, unreadable to foreign launchers —
    // Xorg's LockServer READS existing locks). Force 0444 umask-immune,
    // like Xorg's fchmod after create (os/utils.c:312).
    fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o444))?;
    let _tmp_guard = TmpGuard {
        path: tmp_path.clone(),
    };

    // At most two attempts: acquire, or reclaim-once-then-acquire.
    for _ in 0..2 {
        match fs::hard_link(&tmp_path, &final_path) {
            Ok(()) => {
                return Ok(LockGuard { path: final_path });
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                // Identity-bracketed reclaim: note the lock's (dev, ino)
                // before inspecting, and only unlink if the path still
                // names that same inode afterwards. Narrows the race
                // where a concurrent starter reclaims the stale lock and
                // links its own fresh one between our inspect and our
                // unlink. Xorg has the full-width version of this race
                // (LockServer: read → kill(pid,0) → unlink, no identity
                // check); Linux has no unlink-by-fd, so a tiny
                // lstat→unlink window remains — and same-display
                // concurrent starts are DM-serialized in practice.
                let seen = fs::symlink_metadata(&final_path)
                    .ok()
                    .map(|m| (m.dev(), m.ino()));
                match inspect_lock(&final_path)? {
                    LockState::Stale | LockState::Bogus => {
                        let now = fs::symlink_metadata(&final_path)
                            .ok()
                            .map(|m| (m.dev(), m.ino()));
                        if seen.is_some() && now == seen {
                            let _ = fs::remove_file(&final_path);
                        }
                        // else: replaced under us — the retry link will
                        // hit EEXIST again and inspect the NEW lock
                        // (typically Alive → AddrInUse).
                    }
                    LockState::Alive => {
                        return Err(io::Error::new(
                            ErrorKind::AddrInUse,
                            format!(
                                "display :{display} already in use (lock {})",
                                final_path.display()
                            ),
                        ));
                    }
                }
            }
            Err(e) => {
                return Err(e);
            }
        }
    }
    Err(io::Error::new(
        ErrorKind::AddrInUse,
        format!("could not acquire display lock {}", final_path.display()),
    ))
}

#[cfg(unix)]
/// Occupancy classification for a path in the socket directory.
enum Occupancy {
    /// Nothing there — free to bind.
    Free,
    /// A server is listening (or its backlog is full — still occupied).
    Live,
    /// Socket node with no listener (`ECONNREFUSED`) — reclaimable.
    Stale,
    /// Exists but is not a socket — never delete.
    NonSocket,
    /// Unreadable/unidentifiable — never delete.
    Opaque,
}

#[cfg(unix)]
/// Probe a socket-dir path. The connect is NONBLOCKING: a blocking
/// connect to a live-but-backlogged AF_UNIX listener waits for accept —
/// potentially forever (a wedged server, or a hostile local user's
/// never-accepting listener in the world-writable socket dir, must not
/// hang the launch). EAGAIN ⇒ backlog full ⇒ the display IS occupied.
fn probe(path: &Path) -> Occupancy {
    use nix::{
        fcntl::{FcntlArg, FdFlag, OFlag, fcntl},
        sys::socket::{AddressFamily, SockFlag, SockType, UnixAddr, connect, socket},
    };

    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Occupancy::Free,
        Err(_) => return Occupancy::Opaque,
    };
    if !meta.file_type().is_socket() {
        return Occupancy::NonSocket;
    }
    // Flags via fcntl: Apple has no SOCK_NONBLOCK/SOCK_CLOEXEC.
    let fd = match socket(
        AddressFamily::Unix,
        SockType::Stream,
        SockFlag::empty(),
        None,
    ) {
        Ok(fd) => fd,
        Err(_) => return Occupancy::Opaque,
    };
    if fcntl(&fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).is_err()
        || fcntl(&fd, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).is_err()
    {
        return Occupancy::Opaque;
    }
    let addr = match UnixAddr::new(path) {
        Ok(a) => a,
        Err(_) => return Occupancy::Opaque,
    };
    match connect(fd.as_raw_fd(), &addr) {
        Ok(()) => Occupancy::Live,
        // Nonblocking AF_UNIX connect outcomes:
        Err(nix::errno::Errno::EAGAIN) => Occupancy::Live, // backlog full
        Err(nix::errno::Errno::EINPROGRESS) => Occupancy::Live,
        Err(nix::errno::Errno::ECONNREFUSED) => Occupancy::Stale,
        Err(_) => Occupancy::Opaque,
    }
    // fd is an OwnedFd — closed on drop.
}

#[cfg(unix)]
fn chmod_socket(path: &Path) -> io::Result<()> {
    // X clients connect as the invoking user; the socket needs world
    // write (connect() on AF_UNIX requires `w`). Xorg sets 0777.
    fs::set_permissions(path, fs::Permissions::from_mode(0o777))
}

#[cfg(unix)]
/// Bind `<socket_dir>/X<display>` for the explicit-`:N` and
/// back-compat-default cases. Probes an existing socket before removing
/// it: a live server's socket is NEVER stolen (old yservers take no
/// lock, so holding the lock alone doesn't prove the display is free).
pub fn bind_explicit(socket_dir: &Path, display: u16) -> io::Result<(UnixListener, PathBuf)> {
    let path = socket_dir.join(format!("X{display}"));
    match probe(&path) {
        Occupancy::Free => {}
        Occupancy::Stale => {
            // Stale socket from a dead server — reclaim it.
            let _ = fs::remove_file(&path);
        }
        Occupancy::Live => {
            return Err(io::Error::new(
                ErrorKind::AddrInUse,
                format!("display :{display} in use (live socket {})", path.display()),
            ));
        }
        Occupancy::NonSocket => {
            return Err(io::Error::new(
                ErrorKind::AddrInUse,
                format!(
                    "{} exists and is not a socket — refusing to replace it",
                    path.display()
                ),
            ));
        }
        Occupancy::Opaque => {
            return Err(io::Error::new(
                ErrorKind::AddrInUse,
                format!("cannot probe {} — refusing to replace it", path.display()),
            ));
        }
    }
    let listener = UnixListener::bind(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("bind({}): {e}", path.display())))?;
    if let Err(e) = chmod_socket(&path) {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok((listener, path))
}

#[cfg(unix)]
/// Scan `0..256` for the lowest free display and bind it. Disambiguates an
/// existing socket file via `connect()`: refused ⇒ stale ⇒ reclaim;
/// connected ⇒ live ⇒ skip; other error ⇒ occupied ⇒ skip. Moves on to the
/// next display on a `bind()` `EADDRINUSE` race. Takes no lock (matches
/// Xorg `nolock`).
pub fn autopick(socket_dir: &Path) -> io::Result<(u16, UnixListener, PathBuf)> {
    for n in 0u16..256 {
        let path = socket_dir.join(format!("X{n}"));
        match probe(&path) {
            Occupancy::Free => {}
            Occupancy::Stale => {
                // Stale socket node — reclaim it.
                let _ = fs::remove_file(&path);
            }
            // Live, non-socket, or unidentifiable: not ours — next k.
            Occupancy::Live | Occupancy::NonSocket | Occupancy::Opaque => continue,
        }
        match UnixListener::bind(&path) {
            Ok(listener) => {
                if let Err(e) = chmod_socket(&path) {
                    let _ = fs::remove_file(&path);
                    return Err(e);
                }
                return Ok((n, listener, path));
            }
            Err(e) if e.kind() == ErrorKind::AddrInUse => continue, // lost a race
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("bind({}): {e}", path.display()),
                ));
            }
        }
    }
    Err(io::Error::new(
        ErrorKind::AddrInUse,
        "no free X display in 0..256",
    ))
}

#[cfg(unix)]
/// Lock and bind the lowest display in `first..256` whose lock is not held
/// by a live server and whose socket is not live, skipping any display
/// lost to a concurrent starter.
pub fn autopick_locked(
    lock_dir: &Path,
    socket_dir: &Path,
    first: u16,
) -> io::Result<(u16, LockGuard, UnixListener, PathBuf)> {
    for n in first..256 {
        let guard = match acquire_lock(lock_dir, n) {
            Ok(guard) => guard,
            Err(e) if e.kind() == ErrorKind::AddrInUse => continue,
            Err(e) => return Err(e),
        };
        match bind_explicit(socket_dir, n) {
            Ok((listener, path)) => return Ok((n, guard, listener, path)),
            // Dropping the guard releases the lock before the next display.
            Err(e) if e.kind() == ErrorKind::AddrInUse => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        ErrorKind::AddrInUse,
        format!("no free X display in {first}..256"),
    ))
}

#[cfg(unix)]
/// Write `"<display>\n"` (Xorg's `-displayfd` format) to `fd`, then close
/// it. Takes ownership of the fd (closed on every exit path via drop).
/// Close errors are ignored: the fd is single-use and there is nothing
/// actionable after the payload was written.
pub fn write_displayfd(fd: RawFd, display: u16) -> io::Result<()> {
    // SAFETY: ownership transfer — the caller hands us the `-displayfd`
    // fd precisely so we consume it; no other owner exists. From here,
    // `File` closes it on drop (success and error paths alike).
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    f.write_all(format!("{display}\n").as_bytes())
}

#[cfg(unix)]
/// True if SIGUSR1's *inherited disposition* is `SIG_IGN` — the signal
/// the DM (lightdm/Xorg convention) uses to request "signal me when
/// ready". Querying via `sigaction(…, NULL, &old)` does not mutate the
/// disposition; signalfd masking (done later) only blocks delivery, so
/// the two are independent — call this any time before installing a
/// `sigaction` handler (yserver never does; it uses signalfd).
#[must_use]
pub fn sigusr1_is_ignored() -> bool {
    // SAFETY: zeroed sigaction is a valid "read current" target.
    let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::sigaction(libc::SIGUSR1, std::ptr::null(), &mut old) };
    rc == 0 && old.sa_sigaction == libc::SIG_IGN
}

#[cfg(unix)]
/// Capture the parent PID once at startup — Xorg's `InitParentProcess`
/// (`os/connection.c`). Returns `None` if already orphaned (`ppid <= 1`,
/// no DM to signal). MUST be called early, before long init during which
/// the parent could die and reparent us to a subreaper or PID 1.
#[must_use]
pub fn startup_parent_pid() -> Option<i32> {
    let ppid = unsafe { libc::getppid() };
    if ppid > 1 { Some(ppid) } else { None }
}

#[cfg(unix)]
/// Send SIGUSR1 to the parent (the DM) captured at startup, matching
/// Xorg's `NotifyParentProcess` (`ParentProcess` set in
/// `InitParentProcess`). `parent_pid` comes from [`startup_parent_pid`].
pub fn signal_ready_to_parent(parent_pid: i32) {
    // SAFETY: kill to a captured PID; harmless if it's since exited.
    unsafe { libc::kill(parent_pid, libc::SIGUSR1) };
}

#[cfg(unix)]
/// Perform the readiness handshake: report the chosen display on
/// `-displayfd` (if given) and signal the startup-captured parent (if
/// SIGUSR1 was inherited ignored). Call once, just before the core loop.
#[allow(clippy::collapsible_if)]
pub fn signal_ready(
    opts: &LaunchOptions,
    display: u16,
    sigusr1_was_ignored: bool,
    parent_pid: Option<i32>,
) {
    if let Some(fd) = opts.displayfd {
        if let Err(e) = write_displayfd(fd, display) {
            log::warn!("yserver: failed to write -displayfd {fd}: {e}");
        }
    }
    if sigusr1_was_ignored {
        match parent_pid {
            Some(pid) => {
                log::info!("yserver: signaling readiness to parent {pid} (SIGUSR1)");
                signal_ready_to_parent(pid);
            }
            None => log::warn!(
                "yserver: SIGUSR1 inherited-ignored but orphaned at startup — no parent to signal"
            ),
        }
    }
}

/// Windows has no inherited signal disposition to hand readiness over.
#[cfg(windows)]
#[must_use]
pub fn sigusr1_is_ignored() -> bool {
    false
}

#[cfg(windows)]
#[must_use]
pub fn startup_parent_pid() -> Option<i32> {
    None
}

/// TODO(windows): `-displayfd` names a descriptor, which Windows lacks.
#[cfg(windows)]
pub fn signal_ready(
    opts: &LaunchOptions,
    _display: u16,
    _sigusr1_was_ignored: bool,
    _parent_pid: Option<i32>,
) {
    if opts.displayfd.is_some() {
        log::warn!("yserver: -displayfd is unsupported on Windows");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::unix::net::UnixListener as TestListener;

    fn parse(args: &[&str]) -> Result<LaunchOptions, String> {
        parse_args(args.iter().map(|s| (*s).to_string()))
    }

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("yserver-launch-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_layout_arg() {
        let opts = parse_args(["-layout".to_string(), "be".to_string()]).unwrap();
        assert_eq!(opts.layout.as_deref(), Some("be"));
    }

    #[test]
    fn parse_dpi_consumes_value_and_leaves_display_alone() {
        assert_eq!(parse(&[]).unwrap().output_dpi, None);
        let opts = parse(&[":7", "-dpi", "120", "-dpi", "144"]).unwrap();
        assert_eq!(opts.display, Some(7));
        assert_eq!(opts.output_dpi, Some(144));
        assert_eq!(parse(&["-dpi", "144"]).unwrap().display, None);
        assert_eq!(
            parse(&["-dpi", "144", "-dpi", "0"]).unwrap().output_dpi,
            None
        );
    }

    #[test]
    fn parse_dpi_rejects_negative_invalid_and_missing_values() {
        for bad in ["-1", "1.5", "2147483648", ":7"] {
            assert!(parse(&["-dpi", bad]).unwrap_err().contains("invalid -dpi"));
        }
        assert_eq!(parse(&["-dpi"]).unwrap_err(), "-dpi requires a value");
    }

    #[test]
    fn lightdm_default_argv_parses_clean() {
        let o = parse(&[
            ":0",
            "-seat",
            "seat0",
            "-auth",
            "/var/run/lightdm/root/:0",
            "-nolisten",
            "tcp",
            "vt7",
            "-novtswitch",
        ])
        .unwrap();
        assert_eq!(o.display, Some(0));
        assert_eq!(o.displayfd, None);
        assert_eq!(o.vt, Some(7));
        assert_eq!(o.seat.as_deref(), Some("seat0"));
        assert_eq!(o.auth_file, Some(PathBuf::from("/var/run/lightdm/root/:0")));
        assert!(
            !o.tcp_listen,
            "LightDM's -nolisten tcp preserves the default"
        );
    }

    #[test]
    fn tcp_listen_arguments_are_ordered_and_last_wins() {
        // This catches a parser which accepts these familiar Xorg arguments
        // but discards them (the old behaviour): the enabled form must differ
        // from the default/disabled form, and later arguments reverse it.
        let bare = parse(&[]).unwrap();
        let disabled = parse(&["-nolisten", "tcp"]).unwrap();
        let enabled = parse(&["-listen", "tcp"]).unwrap();
        let enabled_then_disabled = parse(&["-listen", "tcp", "-nolisten", "tcp"]).unwrap();
        let disabled_then_enabled = parse(&["-nolisten", "tcp", "-listen", "tcp"]).unwrap();

        assert_eq!(disabled, bare);
        assert_ne!(enabled, bare);
        assert_eq!(enabled_then_disabled, bare);
        assert_eq!(disabled_then_enabled, enabled);
    }

    #[test]
    fn the_reset_policy_defaults_to_noreset() {
        // The inversion of Xorg's default, and the one that keeps
        // `starty` and every `just *-hw` recipe behaving as before.
        assert_eq!(parse(&[]).unwrap().reset_policy, ResetPolicy::NoReset);
        assert_eq!(
            parse(&[":1", "-nolisten", "tcp"]).unwrap().reset_policy,
            ResetPolicy::NoReset
        );
    }

    #[test]
    fn reset_policy_arguments_are_parsed() {
        assert_eq!(
            parse(&["-noreset"]).unwrap().reset_policy,
            ResetPolicy::NoReset
        );
        assert_eq!(parse(&["-reset"]).unwrap().reset_policy, ResetPolicy::Reset);
        assert_eq!(
            parse(&["-terminate"]).unwrap().reset_policy,
            ResetPolicy::Terminate
        );
    }

    #[test]
    fn reset_policy_arguments_are_ordered_and_last_wins() {
        // Xorg mutates one `dispatchExceptionAtReset` as it scans argv,
        // so the last of the three wins — the same rule as
        // `-listen`/`-nolisten`.
        for (argv, expected) in [
            (vec!["-reset", "-noreset"], ResetPolicy::NoReset),
            (vec!["-noreset", "-reset"], ResetPolicy::Reset),
            (vec!["-reset", "-terminate"], ResetPolicy::Terminate),
            (vec!["-terminate", "-reset"], ResetPolicy::Reset),
            (vec!["-terminate", "-noreset"], ResetPolicy::NoReset),
            (
                vec!["-reset", "-terminate", "-noreset", "-reset"],
                ResetPolicy::Reset,
            ),
        ] {
            assert_eq!(
                parse(&argv).unwrap().reset_policy,
                expected,
                "argv {argv:?}"
            );
        }
    }

    #[test]
    fn reset_policy_arguments_take_no_value() {
        // `-reset` is a bare flag: the token after it must still be
        // parsed. A value-consuming parse would swallow the display.
        let o = parse(&["-reset", ":9"]).unwrap();
        assert_eq!(o.reset_policy, ResetPolicy::Reset);
        assert_eq!(o.display, Some(9));
    }

    #[test]
    fn reset_policy_arguments_do_not_disturb_the_value_taking_no_ops() {
        // `-config`/`-background` swallow their value; a `-reset` in the
        // value position would be consumed by them, exactly as it is by
        // Xorg's parser.
        let o = parse(&[
            "-config",
            "xorg.conf",
            "-reset",
            "-background",
            "none",
            ":2",
        ])
        .unwrap();
        assert_eq!(o.reset_policy, ResetPolicy::Reset);
        assert_eq!(o.display, Some(2));
    }

    #[test]
    fn verbosity_level_is_consumed_only_when_it_is_an_integer() {
        // XIT launches `Xorg :133 -config f -logfile f -logverbose 12 -noreset`;
        // `12` used to fall through to the bare-number display rule.
        let o = parse(&[
            ":133",
            "-config",
            "xorg.conf",
            "-logfile",
            "x.log",
            "-logverbose",
            "12",
            "-noreset",
        ])
        .unwrap();
        assert_eq!(o.display, Some(133));
        assert_eq!(o.reset_policy, ResetPolicy::NoReset);

        // The level is optional: a non-integer next argument stays an argument.
        assert_eq!(parse(&["-verbose", ":133"]).unwrap().display, Some(133));
        let o = parse(&["-logverbose", "-reset", ":4"]).unwrap();
        assert_eq!(o.reset_policy, ResetPolicy::Reset);
        assert_eq!(o.display, Some(4));
        assert_eq!(parse(&["-verbose", "0x3", "5"]).unwrap().display, Some(5));
        assert_eq!(parse(&["-verbose"]).unwrap().display, None);
    }

    #[cfg(feature = "xit")]
    #[test]
    fn xit_keeps_the_config_and_log_files() {
        let o = parse(&[":133", "-config", "a.conf", "-logfile", "a.log"]).unwrap();
        assert_eq!(o.config, Some(PathBuf::from("a.conf")));
        assert_eq!(o.logfile, Some(PathBuf::from("a.log")));
        assert_eq!(o.display, Some(133));
    }

    #[test]
    fn strtol_integer_matches_c() {
        for yes in ["12", "-1", "+7", "0x1f", "0X1F", "017", "0", " 3", ""] {
            assert!(is_strtol_integer(yes), "{yes:?}");
        }
        for no in [":133", "-reset", "0x", "08", "1a", "3 ", " "] {
            assert!(!is_strtol_integer(no), "{no:?}");
        }
    }

    #[test]
    fn no_xdmcp_option_leaves_it_disabled() {
        assert_eq!(parse(&[]).unwrap().xdmcp, None);
        // Options that only matter once XDMCP is on don't enable it by
        // themselves — matches Xorg, where none of them touches
        // `XDM_INIT_STATE`.
        assert_eq!(
            parse(&["-port", "9999", "-once", "-class", "MIT-unspecified"])
                .unwrap()
                .xdmcp,
            None
        );
    }

    /// Step 5: "an XDMCP option implies `-reset`; `-once` implies
    /// `-terminate`". Without it a `-query` display would serve one session
    /// and then sit on the default `-noreset`, never querying again.
    #[test]
    fn an_xdmcp_option_implies_the_reset_policy() {
        for argv in [
            vec!["-query", "dm"],
            vec!["-broadcast"],
            vec!["-indirect", "dm"],
        ] {
            assert_eq!(
                parse(&argv).unwrap().reset_policy,
                ResetPolicy::Reset,
                "{argv:?}"
            );
        }
        // `-once` is the stronger form, on all three modes.
        for argv in [
            vec!["-query", "dm", "-once"],
            vec!["-once", "-broadcast"],
            vec!["-indirect", "dm", "-once"],
        ] {
            assert_eq!(
                parse(&argv).unwrap().reset_policy,
                ResetPolicy::Terminate,
                "{argv:?}"
            );
        }
    }

    /// The implication is not a default that an explicit flag can beat:
    /// under XDMCP the protocol decides what happens at session end.
    #[test]
    fn xdmcp_overrides_an_explicit_reset_policy() {
        for (argv, expected) in [
            (vec!["-noreset", "-query", "dm"], ResetPolicy::Reset),
            (vec!["-query", "dm", "-noreset"], ResetPolicy::Reset),
            (vec!["-terminate", "-query", "dm"], ResetPolicy::Reset),
            (
                vec!["-reset", "-query", "dm", "-once"],
                ResetPolicy::Terminate,
            ),
            (
                vec!["-noreset", "-broadcast", "-once"],
                ResetPolicy::Terminate,
            ),
        ] {
            assert_eq!(parse(&argv).unwrap().reset_policy, expected, "{argv:?}");
        }
    }

    /// Invariant 4: with no XDMCP option nothing about the reset policy
    /// changes — including `-once`, which is an XDMCP option and inert on
    /// its own.
    #[test]
    fn without_xdmcp_the_reset_policy_is_untouched() {
        assert_eq!(
            parse(&["-once"]).unwrap().reset_policy,
            ResetPolicy::NoReset
        );
        assert_eq!(
            parse(&["-once", "-reset"]).unwrap().reset_policy,
            ResetPolicy::Reset
        );
        assert_eq!(
            parse(&["-port", "177", "-noreset"]).unwrap().reset_policy,
            ResetPolicy::NoReset
        );
    }

    #[test]
    fn xdmcp_query_option_parses() {
        let o = parse(&["-query", "dm.example.com"]).unwrap();
        let xdmcp = o.xdmcp.unwrap();
        assert_eq!(
            *xdmcp.initial_mode(),
            XdmcpQueryMode::Query("dm.example.com".to_string())
        );
    }

    #[test]
    fn xdmcp_indirect_option_parses() {
        let o = parse(&["-indirect", "dm.example.com"]).unwrap();
        let xdmcp = o.xdmcp.unwrap();
        assert_eq!(
            *xdmcp.initial_mode(),
            XdmcpQueryMode::Indirect("dm.example.com".to_string())
        );
    }

    #[test]
    fn xdmcp_broadcast_option_parses() {
        let o = parse(&["-broadcast"]).unwrap();
        let xdmcp = o.xdmcp.unwrap();
        assert_eq!(*xdmcp.initial_mode(), XdmcpQueryMode::Broadcast);
    }

    #[test]
    fn xdmcp_port_defaults_to_the_xdm_udp_port() {
        let o = parse(&["-query", "dm"]).unwrap();
        assert_eq!(o.xdmcp.unwrap().port, XDM_UDP_PORT);
        assert_eq!(XDM_UDP_PORT, 177);
    }

    #[test]
    fn xdmcp_port_option_parses() {
        let o = parse(&["-query", "dm", "-port", "9999"]).unwrap();
        assert_eq!(o.xdmcp.unwrap().port, 9999);
    }

    #[test]
    fn xdmcp_port_out_of_range_is_rejected() {
        // Xorg's `(unsigned short) atoi(...)` would silently wrap this;
        // we must reject it instead.
        assert!(parse(&["-query", "dm", "-port", "70000"]).is_err());
        assert!(parse(&["-query", "dm", "-port", "-1"]).is_err());
        assert!(parse(&["-query", "dm", "-port", "notanumber"]).is_err());
    }

    #[test]
    fn xdmcp_from_class_and_display_id_options_parse() {
        let o = parse(&[
            "-query",
            "dm",
            "-from",
            "192.0.2.1",
            "-class",
            "MIT-unspecified",
            "-displayID",
            "thin-client-1",
        ])
        .unwrap();
        let xdmcp = o.xdmcp.unwrap();
        assert_eq!(xdmcp.from.as_deref(), Some("192.0.2.1"));
        assert_eq!(xdmcp.class.as_deref(), Some("MIT-unspecified"));
        assert_eq!(xdmcp.display_id.as_deref(), Some("thin-client-1"));
    }

    #[test]
    fn xdmcp_once_option_parses() {
        assert!(!parse(&["-query", "dm"]).unwrap().xdmcp.unwrap().once);
        assert!(
            parse(&["-query", "dm", "-once"])
                .unwrap()
                .xdmcp
                .unwrap()
                .once
        );
    }

    #[test]
    fn xdmcp_query_mode_options_are_ordered_and_last_wins() {
        // Mutually exclusive and ordered, last-wins — the same rule as
        // `-listen`/`-nolisten` and the reset-policy trio. Cover both
        // directions across all three modes, like
        // `reset_policy_arguments_are_ordered_and_last_wins`.
        for (argv, expected) in [
            (vec!["-query", "a", "-broadcast"], XdmcpQueryMode::Broadcast),
            (
                vec!["-broadcast", "-query", "a"],
                XdmcpQueryMode::Query("a".to_string()),
            ),
            (
                vec!["-query", "a", "-indirect", "b"],
                XdmcpQueryMode::Indirect("b".to_string()),
            ),
            (
                vec!["-indirect", "b", "-query", "a"],
                XdmcpQueryMode::Query("a".to_string()),
            ),
            (
                vec!["-broadcast", "-indirect", "b"],
                XdmcpQueryMode::Indirect("b".to_string()),
            ),
            (
                vec!["-indirect", "b", "-broadcast"],
                XdmcpQueryMode::Broadcast,
            ),
            (
                vec!["-query", "a", "-broadcast", "-indirect", "b", "-query", "c"],
                XdmcpQueryMode::Query("c".to_string()),
            ),
        ] {
            let o = parse(&argv).unwrap();
            assert_eq!(*o.xdmcp.unwrap().initial_mode(), expected, "argv {argv:?}");
        }
    }

    #[test]
    fn xdmcp_cookie_is_rejected_not_ignored() {
        // Accepting `-cookie` would imply XDM-AUTHENTICATION-1, which we
        // deliberately do not implement — silently ignoring it would
        // leave a user believing authentication is active when it is
        // not, so it must be a hard parse error.
        let err = parse(&["-query", "dm", "-cookie", "deadbeef"]).unwrap_err();
        assert!(
            err.contains("XDM-AUTHENTICATION-1"),
            "error should explain WHY, not just refuse: {err}"
        );
        // Missing value still errors, just with the ordinary message.
        assert!(parse(&["-cookie"]).is_err());
    }

    #[test]
    fn tcp_port_rejects_displays_that_would_overflow() {
        assert_eq!(tcp_port(59_535), Ok(65_535));
        assert!(tcp_port(59_536).is_err());
    }

    #[test]
    fn gdm_style_displayfd_without_explicit_display() {
        let o = parse(&["-displayfd", "12"]).unwrap();
        assert_eq!(o.displayfd, Some(12));
        assert_eq!(o.display, None);
        assert!(
            !o.tcp_listen,
            "GDM-style argv keeps TCP disabled by default"
        );
    }

    #[test]
    fn bare_number_is_back_compat_display() {
        assert_eq!(parse(&["7"]).unwrap().display, Some(7));
        assert_eq!(parse(&[]).unwrap().display, None);
    }

    #[test]
    fn explicit_colon_display() {
        assert_eq!(parse(&[":42"]).unwrap().display, Some(42));
    }

    #[test]
    fn shell_mode_follows_decision_1() {
        let bundle = LaunchOptions {
            from_bundle: true,
            ..parse(&[]).unwrap()
        };
        assert_eq!(shell_mode(&bundle, true), Ok(ShellMode::Rootless));
        assert_eq!(
            shell_mode(&parse(&[]).unwrap(), true),
            Ok(ShellMode::Rooted)
        );
        let headless = LaunchOptions {
            from_bundle: true,
            ..parse(&["--headless"]).unwrap()
        };
        assert_eq!(shell_mode(&headless, true), Ok(ShellMode::Rooted));
        assert_eq!(
            shell_mode(&bundle, false),
            Ok(ShellMode::Rooted),
            "no window shell"
        );
    }

    #[test]
    fn explicit_flags_win_and_conflict() {
        let o = parse(&["--rooted"]).unwrap();
        assert!(o.rooted);
        let o = LaunchOptions {
            from_bundle: true,
            ..o
        };
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rooted));
        let o = parse(&[":1", "--rootless"]).unwrap();
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rootless));
        let o = parse(&["--rooted", "--rootless"]).unwrap();
        assert!(shell_mode(&o, true).is_err(), "both flags");
        assert!(shell_mode(&o, false).is_err(), "both flags");
        let o = parse(&["--rooted", "--headless"]).unwrap();
        assert_eq!(shell_mode(&o, false), Ok(ShellMode::Rooted));
    }

    #[test]
    fn rootless_without_a_shell_needs_headless() {
        let o = parse(&[":1"]).unwrap();
        assert!(!o.rootless);
        assert_eq!(o.rootless_record, None);
        assert_eq!(shell_mode(&o, false), Ok(ShellMode::Rooted));
        let o = parse(&[
            ":1",
            "--headless",
            "--rootless",
            "--rootless-record",
            "/tmp/r",
        ])
        .unwrap();
        assert!(o.rootless);
        assert_eq!(o.rootless_record, Some(PathBuf::from("/tmp/r")));
        assert_eq!(shell_mode(&o, false), Ok(ShellMode::Rootless));
        assert!(parse(&["--rootless-record"]).is_err(), "missing value");
        let o = parse(&[":1", "--rootless"]).unwrap();
        assert!(shell_mode(&o, false).is_err(), "rootless needs --headless");
        let o = parse(&[":1", "--headless", "--rootless-record", "/tmp/r"]).unwrap();
        assert!(shell_mode(&o, false).is_err(), "a record needs --rootless");
    }

    /// A KMS build with the Wayland host passes `window_shell`: `--rootless`
    /// alone is the Wayland host, and with `--headless` the recording host.
    #[test]
    fn rootless_on_a_build_with_the_wayland_host() {
        let o = parse(&[":1", "--rootless"]).unwrap();
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rootless));
        assert!(shell_mode(&o, false).is_err(), "no Wayland host");
        let o = parse(&[":1"]).unwrap();
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rooted), "KMS");
        let o = parse(&[":1", "--headless", "--rootless"]).unwrap();
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rootless));
    }

    #[test]
    fn record_needs_headless_rootless() {
        let o = parse(&[":1", "--rootless", "--rootless-record", "/tmp/r"]).unwrap();
        assert!(
            shell_mode(&o, true).is_err(),
            "the recording host is headless"
        );
        let o = LaunchOptions {
            from_bundle: true,
            ..parse(&[":1", "--rootless-record", "/tmp/r"]).unwrap()
        };
        assert!(
            shell_mode(&o, true).is_err(),
            "a bundle default is no --rootless"
        );
    }

    fn bundle(args: &[&str]) -> LaunchOptions {
        LaunchOptions {
            from_bundle: true,
            ..parse(args).unwrap()
        }
    }

    #[test]
    fn stored_settings_apply_from_the_bundle() {
        let stored = Settings {
            mode: Mode::Window,
            scale: ScaleOption::Factor(2),
            live: Live {
                emulate_buttons: false,
                key_equivalents: false,
                sync_clipboard: false,
            },
        };
        let o = apply_settings(bundle(&[]), &stored);
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rooted));
        assert_eq!(o.scale, ScaleOption::Factor(2));
        assert_eq!(o.live, stored.live);
        assert_eq!(o.set_by_argv, SetByArgv::default());
        let o = apply_settings(bundle(&[]), &Settings::default());
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rootless));
        assert_eq!(o.scale, ScaleOption::Auto);
    }

    #[test]
    fn argv_wins_over_stored_settings_and_is_recorded() {
        let stored = Settings {
            mode: Mode::Window,
            scale: ScaleOption::Factor(2),
            ..Settings::default()
        };
        let o = apply_settings(bundle(&["--rootless", "--scale", "auto"]), &stored);
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rootless));
        assert_eq!(o.scale, ScaleOption::Auto);
        assert_eq!(
            o.set_by_argv,
            SetByArgv {
                mode: true,
                scale: true
            }
        );
        let o = apply_settings(bundle(&["--rooted"]), &Settings::default());
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rooted));
        assert_eq!(
            o.set_by_argv,
            SetByArgv {
                mode: true,
                scale: false
            }
        );
    }

    #[test]
    fn argv_overrides_are_not_written_back() {
        use crate::settings::{KEY_MODE, KEY_SCALE, tests::store};
        let st = store(&[(KEY_MODE, "window"), (KEY_SCALE, "1")]);
        let before = st.clone();
        let _ = apply_settings(
            bundle(&["--rootless", "--scale", "2"]),
            &Settings::load(&st),
        );
        assert_eq!(st, before);
    }

    #[test]
    fn argv_overrides_are_flags_that_change_something() {
        let given = |args: &[&str]| has_argv_overrides(&parse(args).unwrap());
        assert!(!given(&[]));
        assert!(!given(&["-novtswitch", "-noreset", "--unknown-flag"]));
        assert!(given(&["--scale", "2"]));
        assert!(given(&["--rootless"]));
        assert!(given(&[":3"]));
        assert!(given(&["--geometry", "800x600"]));
    }

    #[test]
    fn stored_settings_are_ignored_outside_the_bundle_and_headless() {
        let stored = Settings {
            mode: Mode::Window,
            scale: ScaleOption::Factor(2),
            live: Live {
                emulate_buttons: false,
                key_equivalents: false,
                sync_clipboard: false,
            },
        };
        for o in [parse(&[]).unwrap(), bundle(&["--headless"])] {
            assert_eq!(apply_settings(o.clone(), &stored), o);
        }
        let o = apply_settings(parse(&[]).unwrap(), &stored);
        assert_eq!(o.live, Live::default());
        assert_eq!(shell_mode(&o, true), Ok(ShellMode::Rooted));
    }

    #[test]
    fn headless_flag_parses() {
        assert!(!parse(&[":1"]).unwrap().headless);
        let o = parse(&[":1", "--headless"]).unwrap();
        assert!(o.headless);
        assert_eq!(o.display, Some(1));
    }

    #[test]
    fn geometry_parses_and_rejects_malformed_values() {
        assert_eq!(parse(&[":1"]).unwrap().geometry, None);
        assert_eq!(
            parse(&["--geometry", "1600x1000"]).unwrap().geometry,
            Some((1600, 1000))
        );
        for bad in ["1600", "0x10", "10x", "x10", "70000x10", "axb"] {
            assert!(parse(&["--geometry", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["--geometry"]).is_err(), "missing value");
    }

    #[test]
    fn scale_parses_and_rejects_other_values() {
        assert_eq!(parse(&[":1"]).unwrap().scale, ScaleOption::Auto);
        assert_eq!(
            parse(&["--scale", "auto"]).unwrap().scale,
            ScaleOption::Auto
        );
        assert_eq!(
            parse(&["--scale", "1"]).unwrap().scale,
            ScaleOption::Factor(1)
        );
        assert_eq!(
            parse(&["--scale", "2"]).unwrap().scale,
            ScaleOption::Factor(2)
        );
        for bad in ["0", "3", "1.5", "Auto", "", "-1"] {
            assert!(parse(&["--scale", bad]).is_err(), "{bad:?}");
        }
        assert!(parse(&["--scale"]).is_err(), "missing value");
    }

    #[test]
    // Mutation: consume a display argument after --vrr or fail to consume exactly `all`.
    fn launch_vrr_flag_forms() {
        assert_eq!(parse(&[]).unwrap().vrr, VrrMode::Off);
        assert_eq!(parse(&["--vrr"]).unwrap().vrr, VrrMode::Property);
        let property_before_display = parse(&["--vrr", ":5"]).unwrap();
        assert_eq!(property_before_display.vrr, VrrMode::Property);
        assert_eq!(property_before_display.display, Some(5));
        assert_eq!(parse(&["--vrr", "all"]).unwrap().vrr, VrrMode::All);
        let all_before_display = parse(&["--vrr", "all", ":6"]).unwrap();
        assert_eq!(all_before_display.vrr, VrrMode::All);
        assert_eq!(all_before_display.display, Some(6));
        let all_prefix = parse(&["--vrr", "allx", ":7"]).unwrap();
        assert_eq!(all_prefix.vrr, VrrMode::Property);
        assert_eq!(all_prefix.display, Some(7));
        assert_eq!(parse(&["--vrr", "--vrr"]).unwrap().vrr, VrrMode::Property);
        assert_eq!(
            parse(&["--vrr", "all", "--vrr"]).unwrap().vrr,
            VrrMode::Property
        );
    }

    #[test]
    fn unknown_flags_are_tolerated() {
        let o = parse(&["-bogus", "--whatever", ":1"]).unwrap();
        assert_eq!(o.display, Some(1));
    }

    #[test]
    fn version_flag_sets_show_version() {
        assert!(parse(&["--version"]).unwrap().show_version);
        assert!(parse(&["-version"]).unwrap().show_version);
        // Default is off, and it doesn't disturb normal parsing.
        assert!(!parse(&[":0"]).unwrap().show_version);
        // Works regardless of position alongside other args.
        let o = parse(&[":3", "--version", "-seat", "seat0"]).unwrap();
        assert!(o.show_version);
        assert_eq!(o.display, Some(3));
    }

    #[test]
    fn version_line_contains_crate_version_and_commit() {
        let line = crate::version::line();
        assert!(line.starts_with("yserver "));
        assert!(line.contains(env!("CARGO_PKG_VERSION")));
        // build.rs always sets the commit env (at worst "unknown").
        assert!(line.contains(crate::version::GIT_COMMIT));
        assert!(!crate::version::GIT_COMMIT.is_empty());
    }

    #[test]
    fn malformed_explicit_requests_error() {
        assert!(parse(&[":foo"]).is_err());
        assert!(parse(&["vtbad"]).is_err());
        assert!(parse(&["-displayfd", "notanumber"]).is_err());
    }

    #[test]
    fn missing_required_value_errors() {
        assert!(parse(&["-seat"]).is_err());
        assert!(parse(&["-auth"]).is_err());
        assert!(parse(&["-displayfd"]).is_err());
    }

    #[test]
    fn resolution_table() {
        let mk = |d: Option<u16>, fd: Option<RawFd>| LaunchOptions {
            display: d,
            displayfd: fd,
            ..Default::default()
        };
        assert_eq!(
            resolve(&mk(Some(0), None)),
            Resolution::Explicit {
                display: 0,
                lock: true
            }
        );
        assert_eq!(
            resolve(&mk(Some(0), Some(9))),
            Resolution::Explicit {
                display: 0,
                lock: false
            }
        );
        assert_eq!(resolve(&mk(None, Some(9))), Resolution::AutoPick);
        assert_eq!(
            resolve(&mk(None, None)),
            Resolution::Explicit {
                display: DEFAULT_DISPLAY,
                lock: true
            }
        );
        let pick = |d: Option<u16>, fd: Option<RawFd>| LaunchOptions {
            pick_free_display: true,
            ..mk(d, fd)
        };
        assert_eq!(
            resolve(&pick(None, None)),
            Resolution::FirstFree {
                first: FIRST_FREE_DISPLAY
            }
        );
        assert_eq!(
            resolve(&pick(Some(3), None)),
            Resolution::Explicit {
                display: 3,
                lock: true
            }
        );
        assert_eq!(resolve(&pick(None, Some(9))), Resolution::AutoPick);
    }

    #[test]
    fn autopick_locked_takes_first_free_and_locks_it() {
        let dir = unique_tmp_dir("autopick-locked");
        let (n, guard, listener, path) = autopick_locked(&dir, &dir, 1).unwrap();
        assert_eq!(n, 1);
        assert_eq!(path, dir.join("X1"));
        assert!(lock_path(&dir, 1).exists());
        assert!(!dir.join("X0").exists());
        drop(listener);
        drop(guard);
        assert!(!lock_path(&dir, 1).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn autopick_locked_skips_held_lock_and_live_socket() {
        let dir = unique_tmp_dir("autopick-locked-busy");
        // :1 locked by a live server (us), :2 served by a lock-less server.
        let held = acquire_lock(&dir, 1).unwrap();
        let live = TestListener::bind(dir.join("X2")).unwrap();
        let (n, guard, listener, _path) = autopick_locked(&dir, &dir, 1).unwrap();
        assert_eq!(n, 3);
        // The lock taken for :2 was released when its socket was live.
        assert!(!lock_path(&dir, 2).exists());
        drop((listener, guard, live, held));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_flag_does_not_consume_next_arg() {
        assert_eq!(parse(&["-bogus", ":1"]).unwrap().display, Some(1));
    }

    #[test]
    fn duplicate_display_args_last_wins() {
        assert_eq!(parse(&[":0", ":1"]).unwrap().display, Some(1));
        assert_eq!(parse(&["7", ":3"]).unwrap().display, Some(3));
    }

    #[test]
    fn lock_fresh_acquire_creates_file() {
        let dir = unique_tmp_dir("lock-fresh");
        let guard = acquire_lock(&dir, 5).unwrap();
        let p = lock_path(&dir, 5);
        assert!(p.exists());
        let tmp = dir.join(format!(".tX5-lock.{}", std::process::id()));
        assert!(!tmp.exists());
        // Xorg publishes the lock read-only (0444).
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o444);
        drop(guard);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lock_guard_drop_removes_file() {
        let dir = unique_tmp_dir("lock-drop");
        let guard = acquire_lock(&dir, 6).unwrap();
        let p = lock_path(&dir, 6);
        assert!(p.exists());
        drop(guard);
        assert!(!p.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lock_live_pid_is_rejected() {
        let dir = unique_tmp_dir("lock-live");
        // First acquire writes OUR pid into the lock; the second sees a
        // live owner (us) and must refuse.
        let _guard = acquire_lock(&dir, 7).unwrap();
        let err = acquire_lock(&dir, 7).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        let tmp = dir.join(format!(".tX7-lock.{}", std::process::id()));
        assert!(!tmp.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lock_stale_pid_is_reclaimed() {
        let dir = unique_tmp_dir("lock-stale");
        // A pid far above any real one → kill(pid,0) == ESRCH → stale.
        std::fs::write(lock_path(&dir, 8), format!("{:>10}\n", 2_147_483_646i32)).unwrap();
        let guard = acquire_lock(&dir, 8).unwrap();
        assert!(lock_path(&dir, 8).exists());
        drop(guard);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lock_bogus_contents_are_reclaimed() {
        let dir = unique_tmp_dir("lock-bogus");
        std::fs::write(lock_path(&dir, 9), b"not a pid").unwrap();
        let guard = acquire_lock(&dir, 9).unwrap();
        assert!(lock_path(&dir, 9).exists());
        drop(guard);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lock_short_numeric_contents_are_bogus() {
        // Xorg reads exactly 11 bytes ("%10d\n"); a short numeric file is
        // not a valid lock and must be reclaimed, not trusted.
        let dir = unique_tmp_dir("lock-short");
        std::fs::write(lock_path(&dir, 10), b"123\n").unwrap();
        let guard = acquire_lock(&dir, 10).unwrap();
        assert!(lock_path(&dir, 10).exists());
        drop(guard);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bind_explicit_binds_and_chmods() {
        let dir = unique_tmp_dir("bind-explicit");
        let (listener, path) = bind_explicit(&dir, 3).unwrap();
        assert_eq!(path, dir.join("X3"));
        assert!(path.exists());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o777);
        drop(listener);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn autopick_empty_dir_picks_zero() {
        let dir = unique_tmp_dir("autopick-empty");
        let (n, listener, path) = autopick(&dir).unwrap();
        assert_eq!(n, 0);
        assert_eq!(path, dir.join("X0"));
        drop(listener);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn autopick_skips_live_socket() {
        let dir = unique_tmp_dir("autopick-live");
        // A live listener on X0 — keep it bound for the duration.
        let live = TestListener::bind(dir.join("X0")).unwrap();
        let (n, listener, _path) = autopick(&dir).unwrap();
        assert_eq!(n, 1);
        drop(listener);
        drop(live);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn autopick_reclaims_stale_socket() {
        let dir = unique_tmp_dir("autopick-stale");
        // Bind then drop: the socket node remains on disk with no
        // listener (Rust does not unlink on drop) → a faithful stale
        // socket. connect() → ECONNREFUSED → reclaim.
        let stale = TestListener::bind(dir.join("X0")).unwrap();
        drop(stale);
        assert!(dir.join("X0").exists());
        let (n, listener, _path) = autopick(&dir).unwrap();
        assert_eq!(n, 0);
        drop(listener);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn autopick_skips_non_socket_file() {
        // A regular file named X0: the file-type check skips it without
        // deleting. (connect() to a non-socket gives ECONNREFUSED on
        // Linux — same errno as a stale socket — so the type check, not
        // errno, is what protects the file.)
        let dir = unique_tmp_dir("autopick-notsock");
        std::fs::write(dir.join("X0"), b"junk").unwrap();
        let (n, listener, _path) = autopick(&dir).unwrap();
        assert_eq!(n, 1);
        assert!(dir.join("X0").exists()); // untouched
        drop(listener);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bind_explicit_refuses_non_socket_file() {
        let dir = unique_tmp_dir("bind-notsock");
        std::fs::write(dir.join("X6"), b"junk").unwrap();
        let err = bind_explicit(&dir, 6).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        assert!(dir.join("X6").exists()); // untouched
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bind_explicit_refuses_live_socket() {
        // Explicit bind must never steal a live server's socket — probe
        // first, error AddrInUse if something is listening.
        let dir = unique_tmp_dir("bind-live");
        let live = TestListener::bind(dir.join("X4")).unwrap();
        let err = bind_explicit(&dir, 4).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        drop(live);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bind_explicit_reclaims_stale_socket() {
        let dir = unique_tmp_dir("bind-stale");
        let stale = TestListener::bind(dir.join("X5")).unwrap();
        drop(stale);
        assert!(dir.join("X5").exists());
        let (listener, path) = bind_explicit(&dir, 5).unwrap();
        assert_eq!(path, dir.join("X5"));
        drop(listener);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lock_released_when_bind_fails() {
        // Mimics run()'s error path: `?` after acquire_lock drops the
        // guard, which must remove the lock — never leave a lock we
        // don't back with a live socket.
        let dir = unique_tmp_dir("lock-bind-fail");
        let res: std::io::Result<()> = (|| {
            let _guard = acquire_lock(&dir, 11)?;
            let missing = dir.join("no-such-subdir");
            let _ = bind_explicit(&missing, 11)?; // fails: dir doesn't exist
            Ok(())
        })();
        assert!(res.is_err());
        assert!(!lock_path(&dir, 11).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn write_displayfd_writes_ascii_and_closes() {
        // libc pipe: write end gets the display number, read end verifies.
        let mut fds = [0 as RawFd; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (read_fd, write_fd) = (fds[0], fds[1]);

        write_displayfd(write_fd, 12).unwrap();

        let mut buf = [0u8; 8];
        let n = unsafe { libc::read(read_fd, buf.as_mut_ptr().cast(), buf.len()) };
        assert!(n > 0);
        assert_eq!(&buf[..n as usize], b"12\n");
        // EOF proves the write end was closed by write_displayfd.
        let n2 = unsafe { libc::read(read_fd, buf.as_mut_ptr().cast(), buf.len()) };
        assert_eq!(n2, 0);
        unsafe { libc::close(read_fd) };
    }

    #[test]
    fn sigusr1_disposition_roundtrip() {
        // Process-global: restore the prior disposition even on panic.
        // No other unit test in this crate touches SIGUSR1 disposition —
        // keep it that way (tests share one process).
        struct Restore(libc::sighandler_t);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe { libc::signal(libc::SIGUSR1, self.0) };
            }
        }
        let prev = unsafe { libc::signal(libc::SIGUSR1, libc::SIG_IGN) };
        let _restore = Restore(prev);
        assert!(sigusr1_is_ignored());
        unsafe { libc::signal(libc::SIGUSR1, libc::SIG_DFL) };
        assert!(!sigusr1_is_ignored());
    }

    #[test]
    fn startup_parent_pid_is_some_under_test_runner() {
        // The test process always has a real parent (the harness), ppid > 1.
        assert!(startup_parent_pid().is_some());
    }
}
