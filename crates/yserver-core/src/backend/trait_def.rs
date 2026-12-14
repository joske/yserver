//! `Backend` trait — the surface `process_request` and the core loop
//! call on the host backend. Exists primarily as a seam for testing
//! (`RecordingBackend` lives next door, gated `#[cfg(test)]`) and so
//! that the KMS backend can sit alongside the host-X11 backend without
//! touching every call site.
//!
//! Method signatures mirror the existing `HostX11Backend::*` methods
//! 1:1 — no `Param` structs, no parameter renaming. Several methods
//! still take raw `u32` host xids rather than handle newtypes — call
//! sites pass `u32` from the `ResourceTable`'s `host_xid` field, and
//! rewrapping/unwrapping at every call boundary is noise.

use std::{any::Any, io};

use yserver_protocol::x11::{AtomId, ClipRectangles, FontMetrics, glx, xfixes};

use crate::{
    backend::{
        AnyHandle, ClipState, CursorHandle, DrawState, FillState, FontHandle, GlyphSetHandle,
        OriginContext, PictureHandle, PixmapHandle, WindowHandle,
    },
    core_loop::HostInputEvent,
    host_x11::{HostEvent, HostSubwindowConfig, HostSubwindowVisual, HostXidMap, PointerPosition},
    server::ServerState,
};

use yserver_protocol::x11::ResourceId;

/// A resolved display mode passed from core RANDR to the backend so it
/// can find the exact DRM mode without a core→DRM type leak.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeSpec {
    pub width: u16,
    pub height: u16,
    pub vrefresh: u32,
    /// The full timing to program, for a mode that is not in the output's
    /// own list (a user mode, or another output's mode added with
    /// `RRAddOutputMode`). `None`: the backend finds the mode by width,
    /// height and refresh in the connector's list.
    pub user_timing: Option<UserTiming>,
}

/// A RANDR mode converted for programming as Xorg's `xf86RandRModeConvert`
/// does (`hw/xfree86/modes/xf86RandR12.c:1102-1128`): the clock in kHz,
/// `dotClock / 1000` truncated, every sync field and `hSkew` verbatim, and
/// the flags masked to `FLAG_BITS`, which RANDR and DRM share bit for bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserTiming {
    pub width: u16,
    pub height: u16,
    pub timing: crate::randr::ModeTiming,
}

impl UserTiming {
    #[must_use]
    pub fn from_mode_info(info: &yserver_protocol::x11::randr::ModeInfo) -> Self {
        Self {
            width: info.width,
            height: info.height,
            timing: crate::randr::ModeTiming {
                clock_khz: info.dot_clock / 1000,
                hsync_start: info.hsync_start,
                hsync_end: info.hsync_end,
                htotal: info.htotal,
                hskew: info.hskew,
                vsync_start: info.vsync_start,
                vsync_end: info.vsync_end,
                vtotal: info.vtotal,
                mode_flags: info.mode_flags & crate::randr::RR_MODE_FLAG_BITS,
            },
        }
    }

    /// The refresh the kernel reports for this timing (`drm_mode_vrefresh`):
    /// clock over the totals, rounded to nearest, doubled for interlace and
    /// halved for doublescan; 0 without totals.
    #[must_use]
    pub fn vrefresh(&self) -> u32 {
        const INTERLACE: u32 = 1 << 4;
        const DBLSCAN: u32 = 1 << 5;
        let t = &self.timing;
        let mut num = u64::from(t.clock_khz) * 1000;
        let mut den = u64::from(t.htotal) * u64::from(t.vtotal);
        if den == 0 {
            return 0;
        }
        if t.mode_flags & INTERLACE != 0 {
            num *= 2;
        }
        if t.mode_flags & DBLSCAN != 0 {
            den *= 2;
        }
        u32::try_from((num + den / 2) / den).unwrap_or(u32::MAX)
    }
}

/// Opaque identity of an asynchronous CRTC configuration operation.
///
/// Tokens must remain unique until the core calls either
/// [`Backend::finish_crtc_config`] or [`Backend::cancel_crtc_config`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CrtcConfigToken(pub u64);

/// What `Backend::realize_window_storage` does about the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealizeBackground {
    /// Paint it now (`miPaintWindow` on realize).
    Paint,
    /// The core paints it once the redirect backing the window paints into
    /// exists; until then the storage shows what is underneath.
    Deferred,
    /// Never: Xorg's `inhibitBGPaint` (`mi/miexpose.c:435`). The storage shows
    /// what is underneath, as for a None background.
    Inhibited,
}

/// Initial disposition of a client-driven CRTC configuration request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrtcConfigApply {
    /// The backend completed synchronously. The boolean has the same
    /// changed/no-op meaning as [`Backend::apply_crtc_config`].
    Applied(bool),
    /// Work continues outside the core thread. The core parks the requesting
    /// client's reply and later calls [`Backend::finish_crtc_config`] after a
    /// `Message::CrtcConfigReady` wake identifies this token as ready.
    Pending(CrtcConfigToken),
}

/// Categorises the raw fds a backend wants the core's mio poller to
/// watch on its behalf (returned by `Backend::poll_fds`).
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum BackendFdKind {
    /// libinput's epoll fd. Readiness is dispatched to the libinput
    /// thread (KMS) — but the fd inventory still flows through the
    /// trait so the core's poller can register it uniformly.
    Libinput,
    /// DRM device fd; readiness drives `on_page_flip_ready` with this fd so a
    /// multi-device backend drains only the ready device.
    Drm,
    /// Host X11 connection fd (ynest only); readiness drives
    /// `Backend::drain_host_socket` on the core thread.
    HostX11,
    /// Stage 5 Task 6.1: backend-internal epoll FD aggregating
    /// per-batch sync_file FDs for deferred PRESENT completion +
    /// a fallback wakeup_eventfd. Readiness drives
    /// `Backend::drain_completed_present_events`. Spec
    /// `2026-05-23-deferred-present-completion-design.md`.
    PresentCompletion,
    /// udev monitor fd for DRM hotplug (KMS/Linux). Readiness drives
    /// `Backend::on_display_hotplug`.
    DrmHotplug,
    /// Backend-internal readiness aggregator for source-render completion
    /// fences which gate a copied scanout path. Readiness means work rendered
    /// on the source GPU may advance to the sink-GPU copy.
    ScanoutRenderCompletion,
    /// A rootless host's connection to its window system, served on the
    /// core thread (a Wayland compositor's socket). Readiness drives
    /// `Backend::on_host_display_ready`.
    HostDisplay,
}

/// Result of arming the implicit producer fence for a `PresentPixmap`
/// source. `Ready` means the caller may copy immediately; `Deferred` means
/// the backend retained the exact source drawable and will return `wait_id`
/// from [`Backend::drain_ready_present_source_waits`] once its sync-file is
/// readable.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PresentSourceWait {
    Ready,
    Deferred(u64),
}

/// Read-only description of a Present that is about to execute its Copy path.
/// Backends may use this to measure whether a future zero-copy path would be
/// legal. The observer cannot retain core resources or alter Present control
/// flow.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PresentScanoutCandidate {
    pub client_id: u32,
    /// Local peer PID for the Presenting X client, when the platform exposes it.
    pub client_pid: Option<u32>,
    pub present_id: u64,
    /// RANDR CRTC XID selected for this Present. `0` is the synthetic
    /// headless domain used when no output is enabled.
    pub crtc_id: u32,
    pub crtc_epoch: u64,
    pub src_pixmap_xid: u32,
    pub dst_window_xid: u32,
    /// The presented window has `_VARIABLE_REFRESH` as CARDINAL/32 with
    /// at least one item and a first value of 1.
    pub variable_refresh: bool,
    pub src_host_xid: u32,
    pub paint_dst_host_xid: u32,
    pub completion_dst_host_xid: u32,
    pub src_width: u16,
    pub src_height: u16,
    pub x_off: i16,
    pub y_off: i16,
    pub valid_region_xid: u32,
    pub update_region_xid: u32,
    pub update_is_full: bool,
    /// True for DRI3 `PresentPixmapSynced`. Live scanout must preserve its
    /// acquire point as a KMS input fence; M2a therefore rejects it.
    pub explicit_sync: bool,
    pub options: u32,
}

/// Outcome of a single `Backend::drain_host_socket` pass. Re-exported
/// from `host_x11` so non-host-X11 backends can spell the type
/// without depending on the host module.
pub use crate::host_x11::HostSocketStatus;

/// Stage 5 unblock for protocol-audit item #14 — snapshot of the
/// active on-screen cursor returned by `Backend::get_active_cursor_image`.
/// `bgra_bytes` is straight-alpha BGRA8 (the canonical
/// `CursorRecord` representation); the XFIXES `GetCursorImage`
/// encoder premultiplies + byte-swaps at the wire boundary.
#[derive(Debug, Clone)]
pub struct ActiveCursorImage {
    /// Host handle of the displayed cursor (the core maps it to the
    /// cursor's XFIXES name).
    pub host_xid: u32,
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub x: i16,
    pub y: i16,
    /// Monotonically-increasing serial — XFIXES clients compare
    /// this against the previous reply's serial to detect cursor
    /// changes. Backed by `Arc<CursorRecord>.version` in v2.
    pub serial: u32,
    pub bgra_bytes: std::sync::Arc<Vec<u8>>,
}

/// The cursor the backend's sprite now shows after a change, reported
/// through `Backend::take_displayed_cursor_change` so the core can send
/// XFIXES `CursorNotify`. This is the cursor the pointer *should* show —
/// an XFIXES `HideCursor` does not change it (Xorg `CursorDisplayCursor`
/// compares the requested cursor, not the blanked one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayedCursor {
    /// Host handle of the cursor, as stored in the core's cursor table.
    pub host_xid: u32,
    /// Same serial `get_active_cursor_image` reports for this cursor.
    pub serial: u32,
}

/// Present capability surface. Phase 4.2 design §4. Per-window
/// because Present's `QueryCapabilities` is per-window in the wire
/// protocol; in single-output single-GPU configurations the same
/// values are returned for every window.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PresentCaps {
    /// Both KMS plane `IN_FENCE_FD` property *and* CRTC `OUT_FENCE_PTR`
    /// are available; explicit-fence flip handshake works. When
    /// false, the path selector short-circuits to `Copy` regardless
    /// of pixmap/window match per design §3.3.1.
    pub flip_path: bool,
    /// The window's KMS device supports `DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP`.
    /// Advertises Present's Async capability independently of `flip_path`.
    pub async_flip: bool,
    /// `DRM_MODE_ATOMIC_NONBLOCK` accepted by the kernel — the
    /// `PresentOptionAsyncMayTear` bit is honourable. When false,
    /// the bit is **silently cleared** on incoming requests (per
    /// design §4 row "Kernel rejects DRM_MODE_ATOMIC_NONBLOCK"),
    /// not folded into `PresentOptionAsync`.
    pub async_may_tear: bool,
    /// `Dri3Caps::syncobj` mirror — Present syncobj cap requires
    /// DRI3 syncobj support to be useful, so we don't advertise it
    /// without DRI3-side timeline plumbing.
    pub syncobj: bool,
}

impl PresentCaps {
    /// Encode as a `u32` for the `QueryCapabilities` reply.
    /// `presentproto` bit assignments:
    ///  - `Async` (0x1)        — advertised if `flip_path` or `async_flip`.
    ///  - `Fence` (0x2)        — XSync `Fence` always supported once
    ///    DRI3 fence_fd cap is true; Phase 4.2 always advertises.
    ///  - `UST` (0x4)          — vblank UST timestamps; Phase 4.1's
    ///    pageflip path already produces these.
    ///  - `AsyncMayTear` (0x8) — `async_may_tear`.
    ///  - `Syncobj` (0x10)     — `syncobj`.
    #[must_use]
    pub fn encode(self) -> u32 {
        const ASYNC: u32 = 0x1;
        const FENCE: u32 = 0x2;
        const UST: u32 = 0x4;
        const ASYNC_MAY_TEAR: u32 = 0x8;
        const SYNCOBJ: u32 = 0x10;
        let mut out = FENCE | UST;
        if self.flip_path || self.async_flip {
            out |= ASYNC;
        }
        if self.async_may_tear {
            out |= ASYNC_MAY_TEAR;
        }
        if self.syncobj {
            out |= SYNCOBJ;
        }
        out
    }
}

/// Stage 5 Task 6.1: payload of a deferred PRESENT completion
/// returned by [`Backend::drain_completed_present_events`]. Carries
/// everything the main loop needs to fan out `IdleNotify` +
/// `CompleteNotify { mode: Copy }` events plus trigger the X11
/// resource-id-keyed wake objects (xshmfence / DRM syncobj). The
/// backend does NOT signal the underlying primitive when returning
/// this struct: it retains the `Arc`-pinned wake and fires it only
/// when core calls [`Backend::signal_present_wake`] with `present_id`
/// at the target vblank (vblank-paced completion, Task 4/7).
#[derive(Debug, Clone)]
pub struct CompletedPresentEvent {
    pub client_id: yserver_protocol::x11::ClientId,
    pub serial: u32,
    pub host_xid: u32,
    pub dst_host_xid: u32,
    pub options: u32,
    /// Server-generated monotonic correlation id (from
    /// `ServerState::next_present_id`). Keys the backend's retained-wake
    /// map and core's pacing gate. Never 0 for a real completion.
    pub present_id: u64,
    /// Non-reusable identity for the destination window's current Present
    /// lifetime. A backend completion carrying an older generation is
    /// discarded if the numeric XID has since been destroyed/reused.
    pub window_generation: u64,
    /// RANDR CRTC XID whose raw MSC clock owns this completion. `0` is the
    /// synthetic headless domain.
    pub crtc_id: u32,
    pub crtc_epoch: u64,
    /// Per-window Xorg-style MSC offset captured when the request selected
    /// `crtc_id`. Wire MSC is `raw_crtc_msc - msc_offset`; retaining the
    /// request-time snapshot prevents a later window/CRTC switch from
    /// reinterpreting an older completion.
    pub msc_offset: u64,
    /// Exact selected-CRTC retirement sample when the backend already owns
    /// it (notably grouped direct scanout). Copy completions leave this
    /// `None` and core samples `crtc_id` through the trait.
    pub completion_clock: Option<PresentClockSample>,
    pub wake: PresentWake,
    /// Present wire completion mode (Copy, Flip, or Skip).
    pub completion_mode: u8,
    /// Whether this completion also makes its own source buffer idle.
    /// A direct flip completes before it idles, so this is false there.
    pub emit_idle: bool,
}

/// Provenance of the display-clock sample that releases a Present
/// completion. Keeping this attached to the sample prevents a standalone
/// sequence event from being confused with pageflip retirement.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PresentClockSource {
    PageFlip,
    IdleSequence,
    /// Backend with a real vblank clock but no finer source distinction.
    BackendVblank,
    /// Async/no-clock completion released without waiting for a vblank.
    Immediate,
}

/// A display-clock watermark eligible to release paced Present completions.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PresentClockSample {
    pub msc: u64,
    pub ust: u64,
    pub source: PresentClockSource,
}

/// Per-PRESENT-path wake target. Surfaces the original
/// PRESENT::Pixmap (xshmfence-driven) vs PRESENT::PixmapSynced
/// (DRM syncobj timeline) distinction back to the loop. The xids
/// in each variant are for X11-protocol bookkeeping
/// (`state.sync_fences[xid].triggered = true`) only — the actual
/// release operation against the underlying primitive happens inside the
/// backend. A synced Copy may publish a pending GPU fence into the release
/// point at submit time; legacy fences and fallback syncobj releases signal
/// at completion.
#[derive(Debug, Clone)]
pub enum PresentWake {
    Pixmap {
        idle_fence_xid: u32,
    },
    PixmapSynced {
        /// Exact release object resolved when the Present request is
        /// accepted.  XIDs may be freed and reused while a Present is
        /// parked; completion must never re-resolve the numeric name.
        release: std::sync::Arc<dyn SyncobjHandle>,
        /// Wire identity used only for IdleNotify and diagnostics.
        release_syncobj: u32,
        release_value: u64,
    },
}

#[cfg(test)]
mod present_caps_tests {
    use super::PresentCaps;

    #[test]
    fn default_advertises_fence_and_ust() {
        // Default = all-false: still advertises Fence + UST per
        // Phase 4.2 (Fence is from XSync, UST from existing pageflip
        // path), but not Async / AsyncMayTear / Syncobj.
        let bits = PresentCaps::default().encode();
        assert_eq!(bits & 0x1, 0, "Async unset without flip_path");
        assert_eq!(bits & 0x2, 0x2, "Fence advertised");
        assert_eq!(bits & 0x4, 0x4, "UST advertised");
        assert_eq!(bits & 0x8, 0, "AsyncMayTear unset");
        assert_eq!(bits & 0x10, 0, "Syncobj unset");
    }

    #[test]
    fn full_caps_set_all_bits() {
        let caps = PresentCaps {
            flip_path: true,
            async_flip: true,
            async_may_tear: true,
            syncobj: true,
        };
        assert_eq!(caps.encode(), 0x1 | 0x2 | 0x4 | 0x8 | 0x10);
    }

    #[test]
    fn present_caps_encode_async_bit_from_async_flip() {
        // Mutation killed: dropping `async_flip` from `encode` leaves Async unset.
        let caps = PresentCaps {
            flip_path: false,
            async_flip: true,
            async_may_tear: false,
            syncobj: false,
        };

        assert_eq!(caps.encode() & 0x1, 0x1, "Async advertised for async flip");
        assert_eq!(caps.encode() & 0x8, 0, "AsyncMayTear stays unset");
    }
}

/// DRI3 capability surface. Phase 4.2 design §4. `version == (0, 0)`
/// is the "DRI3 unsupported" sentinel; any other value advertises
/// DRI3 to clients. The other booleans gate individual request types
/// How the layout of a client-supplied dma-buf is known.
///
/// The two DRI3 import requests differ in exactly this, and conflating
/// them is #138: `PixmapFromBuffers` (DRI3 1.2) carries an explicit
/// modifier on the wire, while the legacy `PixmapFromBuffer` (DRI3 1.0)
/// carries none. "No modifier on the wire" means the layout is
/// **implicit** and must be resolved from the buffer itself. It does
/// **not** mean linear, and assuming linear makes the server re-export
/// false metadata that a client then samples by — scrambling its own
/// output with no bad pixel ever passing through us.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dri3ImportModifier {
    /// The client named the layout (`PixmapFromBuffers`). `0` here is a
    /// real, explicit `DRM_FORMAT_MOD_LINEAR` and must stay meaningful.
    Explicit(u64),
    /// The client did not name it (`PixmapFromBuffer`), and carried a
    /// buffer `size` on the wire that an export must report verbatim.
    ///
    /// **The backend cannot currently resolve the real layout**, and does
    /// not pretend to: it builds its own Vulkan view as if the buffer
    /// were linear, records the layout as unknown, and reports
    /// `DRM_FORMAT_MOD_INVALID` to anyone who asks — so a client can
    /// resolve the layout itself, which is what fixes #138. The
    /// consequence is that the *server's* view of such a pixmap is
    /// wrong whenever the buffer is not in fact linear, so anything
    /// that would sample or scan it out server-side must refuse it
    /// rather than render garbage. Making the view itself correct needs
    /// an EGL implicit-import path or a driver-specific layout
    /// resolver; gbm cannot do it on amdgpu (measured: it answers
    /// `DRM_FORMAT_MOD_INVALID` even for its own fresh allocation).
    Implicit { size: u32 },
}

/// rather than the whole extension.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Dri3Caps {
    /// Max DRI3 version this backend can serve. `(0, 0)` = unsupported.
    pub version: (u32, u32),
    /// `VK_EXT_image_drm_format_modifier` enabled — non-LINEAR
    /// modifiers can be imported. When false, `GetSupportedModifiers`
    /// only advertises `DRM_FORMAT_MOD_LINEAR`.
    pub modifiers: bool,
    /// `VK_KHR_external_semaphore_fd` with `SYNC_FD` handle type
    /// available — XSync `Fence` import via `FenceFromFD` works.
    /// When false, those requests reject with `BadImplementation`
    /// per the §4 fallback matrix.
    pub fence_fd: bool,
    /// `DRM_CAP_SYNCOBJ_TIMELINE` on the render node — the kernel
    /// capability that gates the DRM_SYNCOBJ ioctls. When false,
    /// `ImportSyncobj` / `FreeSyncobj` reject and the advertised
    /// version caps at `(1, 3)`.
    pub syncobj: bool,
}

impl Dri3Caps {
    /// The "DRI3 unsupported" sentinel. Used as the default-impl
    /// return value on backends that don't speak DRI3.
    #[must_use]
    pub const fn unsupported() -> Self {
        Self {
            version: (0, 0),
            modifiers: false,
            fence_fd: false,
            syncobj: false,
        }
    }
}

/// Result of a DRI3 `BuffersFromPixmap` (op 8) export — the single-plane
/// modifier-aware superset of what `BufferFromPixmap` (op 3) returns.
///
/// yserver exports are single-plane BGRA8, so `offset` is 0 and there is
/// one `(stride, offset)` pair; the struct exists so the op-8 reply can
/// carry the DRM `modifier`, which op 3 cannot. `stride` is `u32` (op 8
/// uses CARD32 strides; op 3 truncates to CARD16). The `fd`'s ownership
/// transfers to the caller.
#[derive(Debug)]
pub struct Dri3PixmapExport {
    pub size: u32,
    pub width: u16,
    pub height: u16,
    pub stride: u32,
    pub offset: u32,
    pub depth: u8,
    pub bpp: u8,
    pub modifier: u64,
    pub fd: crate::fd::OwnedFd,
}

/// Opaque identity of a DRI3 export the backend deferred.
///
/// Tokens stay unique until the core calls [`Backend::release_dri3_export`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Dri3ExportToken(pub u64);

/// How a DRI3 pixmap export began.
#[derive(Debug)]
pub enum Dri3ExportBegin {
    /// Exported now.
    Ready(Dri3PixmapExport),
    /// The pixmap's storage is still scanned out. The core parks the client
    /// and finishes the token once [`Backend::drain_ready_dri3_exports`]
    /// returns it.
    Pending(Dri3ExportToken),
}

/// Stage 5 Task 6.1: opaque handle to a DRI3 xshmfence's underlying
/// shared-memory segment. Concrete impl in `yserver::kms::xshmfence::
/// FenceMapping`. Held as `Arc<dyn XshmfenceHandle>` by the deferred
/// PRESENT completion path so the underlying primitive can be
/// lifetime-pinned past `XFixesDestroyFence` while the resource id's
/// registry entry is dropped.
pub trait XshmfenceHandle: std::fmt::Debug + Send + Sync {
    /// Set the shared-memory fence's counter so any futex waiter on
    /// the client side wakes up. Mirrors the body of the existing
    /// `Backend::dri3_trigger_fence(xid)` after its registry lookup.
    fn trigger(&self) -> std::io::Result<()>;
}

/// Stage 5 Task 6.1: opaque handle to a DRI3 syncobj. Concrete impl in
/// `yserver::kms::render::imported_syncobj::ImportedSyncobj`. Held as
/// `Arc<dyn SyncobjHandle>` by the deferred PRESENT completion path so
/// the underlying DRM syncobj handle can be lifetime-pinned past
/// `FreeSyncobj`.
pub trait SyncobjHandle: std::fmt::Debug + Send + Sync {
    /// Signal the syncobj timeline point at the given value. Mirrors
    /// the body of the existing `Backend::dri3_signal_syncobj(xid,
    /// value)` after its registry lookup.
    fn signal(&self, value: u64) -> std::io::Result<()>;

    /// Import a GPU completion `sync_file` at `value` on this timeline.
    ///
    /// Unlike [`Self::signal`], this makes the point available to waiters
    /// immediately while leaving it unsignalled until the imported fence
    /// completes. This is the PresentPixmapSynced Copy-path operation used
    /// by Xorg/Xwayland: clients may queue dependent work without reusing the
    /// pixmap before the server's GPU read has retired.
    fn import_sync_file(&self, _value: u64, _fd: crate::fd::BorrowedFd<'_>) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "sync_file import unsupported",
        ))
    }
}

/// Broadcast data for the `XkbNewKeyboardNotify` a successful
/// `XkbGetKbdByName` load must fan out to all clients. The core loop owns
/// the client tables, so the backend (which owns the keymap) hands back the
/// old/new keycode range it needs to fill the notify; `changed` mirrors
/// Xorg's `nkn.changed` (Keycodes, plus Geometry when geometry reloaded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XkbNewKeyboardInfo {
    pub min_keycode: u8,
    pub max_keycode: u8,
    pub old_min_keycode: u8,
    pub old_max_keycode: u8,
    pub changed: u16,
}

/// One notification step of an XKB Set* request, in Xorg's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XkbSetEvent {
    /// `XkbSendNewKeyboardNotify` (with its legacy core MappingNotify); the
    /// request's opcodes are the cause.
    NewKeyboard(XkbNewKeyboardInfo),
    /// `XkbSendNotification`: MapNotify (when `map_notify.changed` isn't 0)
    /// with its legacy core MappingNotify, the per-key repeat ControlsNotify
    /// and the IndicatorMapNotify.
    Notification(KeyboardMappingChange),
    /// Per-key repeat bits re-derived with no notification (the end of
    /// `XkbUpdateActions`, when the request sent a NewKeyboardNotify
    /// instead): copied to the core keyboard feedback.
    Repeats(Vec<(u8, bool)>),
    /// `_XkbSetCompatMap`'s `XkbSendCompatMapNotify`, to every client with a
    /// compat map interest (`compatNotifyMask` ≠ 0).
    CompatMap(yserver_protocol::x11::XkbCompatMapNotify),
    /// `XkbApplyLedMapChanges`' notifications for new indicator maps.
    IndicatorMaps(XkbIndicatorMapsChange),
    /// `XkbSendNamesNotify`, to every client whose names interest ∩
    /// `changed` ≠ 0.
    Names(yserver_protocol::x11::XkbNamesNotify),
    /// `_XkbSetNames`' ExtensionDeviceNotify for new indicator names
    /// (reason IndicatorNames) on the core keyboard's default LED feedback.
    IndicatorNames {
        /// `sli->namesPresent | sli->mapsPresent` afterwards.
        leds_defined: u32,
        /// The indicators lit (`sli->effectiveState`).
        state: u32,
    },
}

/// What new indicator maps did (Xorg `XkbApplyLedMapChanges` +
/// `XkbUpdateLedAutoState` on the core keyboard's default feedback), for
/// its IndicatorMapNotify, IndicatorStateNotify and ExtensionDeviceNotify.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XkbIndicatorMapsChange {
    /// The indicators whose map the request set.
    pub maps_changed: u32,
    /// The indicators the new maps turned on or off (0 = none).
    pub state_changed: u32,
    /// The indicators lit afterwards (`sli->effectiveState`).
    pub state: u32,
    /// `sli->namesPresent | sli->mapsPresent` afterwards.
    pub leds_defined: u32,
}

/// What an XKB Set* request did (a port of Xorg's handler in the backend).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XkbSetOutcome {
    /// The request's error, `(code, errorValue)`. A request that fails its
    /// checks changes nothing and sends nothing.
    pub error: Option<(u8, u32)>,
    pub events: Vec<XkbSetEvent>,
}

/// What an XKB backend's `ChangeKeyboardMapping` or `SetModifierMapping` did
/// to its keymap, for the notifications the core loop sends (Xorg
/// `XkbApplyMappingChange` → `XkbSendNotification`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardMappingChange {
    /// The `XkbMapNotify` Xorg sends for it: KeySyms over the requested keys
    /// or ModifierMap over the keycode range, plus the key actions and
    /// vmodmap it re-derived and, when a virtual modifier's real mapping
    /// changed, the virtual modifiers and the key types naming them.
    pub map_notify: yserver_protocol::x11::XkbMapNotify,
    /// Groups in the keymap afterwards (`XkbControlsNotify.numGroups`).
    pub num_groups: u8,
    /// The XKB controls the backend reports enabled in GetControls
    /// (`XkbControlsNotify.enabledControls`).
    pub enabled_controls: u32,
    /// Per re-derived key whose auto-repeat the keymap derives (no explicit
    /// `repeat=`): whether it repeats now. Xorg's `XkbUpdateActions`
    /// recomputes these bits of `per_key_repeat` from the interprets.
    pub repeats: Vec<(u8, bool)>,
    /// Indicators whose map a virtual modifier mapping change altered
    /// (`XkbIndicatorMapNotify.changed`; 0 = none).
    pub indicator_map_changed: u32,
    /// The indicators lit (`XkbIndicatorMapNotify.state`).
    pub indicator_state: u32,
    /// Group compat maps whose resolved mask a virtual modifier mapping
    /// change altered (`changes->compat.changed_groups`; 0 = none): Xorg's
    /// `XkbSendNotification` sends a CompatMapNotify for them.
    pub compat_changed_groups: u8,
    /// Symbol interprets in the compat map (that CompatMapNotify's
    /// `nTotalSI`).
    pub compat_total_si: u16,
}

/// Outcome of an XkbGetKbdByName keymap load by component names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeymapLoad {
    /// Parse failed-closed, or compilation failed — current keymap kept.
    Failed,
    /// Loaded successfully. `changed` is false if the requested map equals
    /// the one already active (still a successful load, Xorg `loaded=TRUE`).
    Loaded {
        min_keycode: u8,
        max_keycode: u8,
        changed: bool,
    },
}

/// The dynamic backend surface. Object-safe (`dyn Backend`): the core
/// loop owns exactly one backend by `&mut dyn Backend` on the single
/// core-loop thread (`run_core`), so the backend never crosses a thread
/// boundary and needs no `Send`/`Sync` bound. (Historically this was
/// `Backend: Send`, to make an `Arc<Mutex<dyn Backend>>` `Send + Sync`
/// for worker threads to hold; that shape is gone from the run path —
/// see issue #86.)
pub trait Backend {
    // ──────────────────────────────────────────────────────────────
    // Lifecycle / state accessors
    // ──────────────────────────────────────────────────────────────

    fn window_id(&self) -> u32;
    fn root_visual_xid(&self) -> u32;
    fn argb_visual_xid(&self) -> Option<u32>;
    fn argb_colormap_xid(&self) -> Option<u32>;

    /// Virtual-screen extent in pixels — the size the root window and
    /// the COW are built at.
    ///
    /// On the trait rather than inherent on `KmsBackend` because the
    /// core has to re-derive screen topology at a generation boundary
    /// (`core_loop::reset::reset_generation`), where all it holds is
    /// `&mut dyn Backend`. Same reason as
    /// [`crate::server::BackendCapabilities::from_backend`], and it is
    /// read through the same snapshot type, [`BackendTopology`].
    ///
    /// [`BackendTopology`]: crate::backend::BackendTopology
    fn fb_dimensions(&self) -> (u16, u16);

    /// The live RandR output set plus the full deduped mode table.
    ///
    /// `&mut self` because a real KMS implementation reserves provider
    /// XIDs as a side effect, so outputs and providers keep colliding-free
    /// identities. Not a pure getter, and deliberately not memoised: a
    /// reset must see the topology as it is NOW, not as it was at
    /// process start.
    fn randr_outputs_and_modes(
        &mut self,
    ) -> (Vec<crate::randr::RandrOutput>, Vec<crate::randr::RandrMode>);

    /// The live RandR provider set (`RRGetProviders`). Empty for
    /// backends that expose no provider topology.
    fn randr_providers(&mut self) -> Vec<crate::randr::RandrProvider>;
    /// What the CRTCs can do and the screen size range.
    fn randr_limits(&self) -> crate::randr::RandrLimits {
        crate::randr::RandrLimits::default()
    }
    fn render_opcode(&self) -> Option<u8>;
    fn xkb_opcode(&self) -> Option<u8>;
    fn xkb_info(&self) -> Option<(u8, u8, u8)>;
    /// Whether this backend serves XKB `PerClientFlags` from the core's
    /// per-client state. The nested host-X11 backend keeps proxying it.
    fn xkb_per_client_flags_in_core(&self) -> bool {
        false
    }
    /// Set the authoritative locked keyboard group (read by
    /// `serialize_modifiers` into key-event group bits). Default no-op for
    /// backends without an XKB keymap.
    fn set_locked_group(&mut self, _group: u8) {}
    /// The current authoritative locked keyboard group.
    fn current_group(&self) -> u8 {
        0
    }
    /// Lock or unlock the real modifiers named by `affect` to the matching
    /// bits of `values` — `XkbLatchLockState`'s affectModLocks/modLocks,
    /// which is how `numlockx` (`XkbLockModifiers`) turns NumLock on.
    ///
    /// `values` has no bits outside `affect` (the request is BadMatch
    /// otherwise), so implementations merge with `(old & !affect) | values`.
    /// They own the lock-LED side effect too: locking Num_Lock/Caps_Lock
    /// this way must light the keyboard LED exactly as pressing the key does.
    ///
    /// Default no-op for backends without an XKB state machine.
    fn set_locked_mods(&mut self, _affect: u8, _values: u8) {}
    /// The current real-modifier state as `(effective, base, latched,
    /// locked)` masks, read from the live xkb state. Drives
    /// `XkbStateNotify` so libxkbcommon clients track modifier changes.
    /// Default `(0,0,0,0)` for backends without an XKB keymap.
    fn current_xkb_mods(&self) -> (u8, u8, u8, u8) {
        (0, 0, 0, 0)
    }
    /// The core keyboard's lit XKB indicators and the defined ones, `(Xorg
    /// sli->effectiveState, namesPresent | mapsPresent)`. Default none.
    fn xkb_indicators(&mut self) -> (u32, u32) {
        (0, 0)
    }
    fn composite_opcode(&self) -> Option<u8>;
    fn render_format_for_ynest_id(&self, ynest_fmt: u32) -> Option<u32>;
    fn ping(&mut self, origin: Option<OriginContext>) -> io::Result<()>;

    // ──────────────────────────────────────────────────────────────
    // Single-threaded core hooks
    // ──────────────────────────────────────────────────────────────

    /// Dispatch a host input event the core received over the
    /// `Message::HostInput` channel. The backend produces zero or more
    /// X11 wire events via `state` fanout helpers. Filled in by E2
    /// (KMS) and F2 (host-X11); inert until then.
    fn on_host_input(&mut self, state: &mut ServerState, ev: HostInputEvent);

    /// Reconcile backend-owned per-device state after XI slave attachment
    /// changes. XKB implementations use this to create a floating slave's
    /// independent state or retire it when the slave is attached again.
    /// Backends without per-device keyboard state need no work.
    fn sync_floating_keyboard_states(&mut self, _state: &ServerState) {}

    /// Release holds owned by one still-enabled physical XI facet before a
    /// client-driven Device Enabled disable is committed. Backends without
    /// host-device state have no cleanup to perform.
    fn disable_xi_facet(&mut self, _state: &mut ServerState, _device_id: u16) {}

    /// Reconcile backend-owned state after a client-driven XI facet enable.
    /// The core has already restored the facet's role-derived home master.
    fn enable_xi_facet(&mut self, _state: &mut ServerState, _device_id: u16) {}

    /// `drm_fd` is readable. The backend should drain completion events from
    /// that exact DRM device and submit the next composite/flip. The fd is one
    /// returned by [`Backend::poll_fds`] with [`BackendFdKind::Drm`].
    fn on_page_flip_ready(&mut self, state: &mut ServerState, drm_fd: crate::fd::RawFd);

    /// The DRM hotplug monitor is readable. Default: no-op.
    fn on_display_hotplug(&mut self, _state: &mut ServerState) {}

    /// One or more source-GPU render completions are ready. Backends drain the
    /// stable completion aggregator, submit the corresponding sink-GPU copies,
    /// and arm KMS presentation. Default: no-op.
    fn on_scanout_render_completion(&mut self, _state: &mut ServerState) {}

    /// Force a connector re-probe (RANDR `GetScreenResources`,
    /// `force_query=TRUE` in Xorg `RRGetInfo`). Re-reads connection
    /// state and mode lists into the registry WITHOUT changing any enabled
    /// output's config or running full KMS assignment/property discovery.
    /// Physical topology boundaries separately refresh heavier identity
    /// metadata. Publishes scoped RANDR output changes when connection, modes,
    /// or invalidated monitor identity changes; bumps `config_timestamp` only
    /// for connection/mode-list changes and leaves `timestamp` untouched.
    /// A no-op probe leaves both timestamps untouched.
    /// `Err` is surfaced by the handler as `BadAlloc`. Default
    /// `Ok(())` no-op for fixed-topology backends (ynest, recording).
    fn reprobe_connectors(&mut self, _state: &mut ServerState) -> io::Result<()> {
        Ok(())
    }

    /// Attach or detach a RANDR output-sink provider to the selected
    /// output-source provider. `source_provider = None` detaches the sink.
    ///
    /// The backend owns this relationship because it must enforce the policy
    /// before enabling the sink's CRTCs. Implementations also refresh
    /// `state.randr` so `GetProviderInfo` observes the association
    /// immediately, while preserving RANDR's existing last-set and
    /// last-config timestamps. Returns `Ok(true)` only when the relationship
    /// actually changed; the request handler emits `ProviderChangeNotify`
    /// only in that case.
    fn set_provider_output_source(
        &mut self,
        _state: &mut ServerState,
        _provider: u32,
        _source_provider: Option<u32>,
    ) -> io::Result<bool> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "provider output-source relationships are unsupported",
        ))
    }

    /// Apply a client-driven CRTC configuration to `output_id` / `connector`.
    /// `mode = None` disables the output (frees its scanout, removes it
    /// from the active set, registry → Off, connector stays known).
    /// `mode = Some` enables/changes it at `(x, y)` (reallocating the
    /// scanout pool on a resolution change), registry → Enabled. On
    /// DDX/alloc failure returns Err and leaves the server in its prior
    /// consistent state (no partial enable). Returns `Ok(true)` when the
    /// config actually changed (handler then fires change-notifies),
    /// `Ok(false)` when the request matched the current config and was a
    /// no-op (handler must NOT notify — matches Xorg `RRTellChanged`,
    /// which only fires on a real change; notifying on a redundant
    /// re-assert makes RANDR clients re-apply in a loop). Default
    /// `Ok(false)` no-op for nested/recording backends.
    /// Whether [`Self::apply_crtc_config`] programs [`ModeSpec::user_timing`].
    /// Without it, `SetCrtcConfig` to a mode only on an output's user list
    /// answers `RRSetConfigFailed` before reaching the backend, as from a
    /// DDX whose `crtcSet` refuses (`rrcrtc.c:1459-1483`).
    fn programs_user_mode_timings(&self) -> bool {
        false
    }

    fn apply_crtc_config(
        &mut self,
        _output_id: u32,
        _connector: &str,
        _mode: Option<ModeSpec>,
        _x: i32,
        _y: i32,
    ) -> io::Result<bool> {
        Ok(false)
    }

    /// Begin applying a CRTC configuration without requiring the operation
    /// to finish on the core thread.
    ///
    /// The additive default preserves existing backends exactly: they keep
    /// using the synchronous [`Backend::apply_crtc_config`] implementation.
    /// A backend with an asynchronous executor overrides this method, returns
    /// [`CrtcConfigApply::Pending`], and wakes the core with
    /// `Message::CrtcConfigReady` when one or more tokens can be drained.
    fn begin_crtc_config(
        &mut self,
        output_id: u32,
        connector: &str,
        mode: Option<ModeSpec>,
        x: i32,
        y: i32,
    ) -> io::Result<CrtcConfigApply> {
        self.apply_crtc_config(output_id, connector, mode, x, y)
            .map(CrtcConfigApply::Applied)
    }

    /// Drain tokens announced by a `Message::CrtcConfigReady` wake.
    /// Implementations should remove the returned tokens from their ready
    /// queue, but retain each operation's result until
    /// [`Backend::finish_crtc_config`] or [`Backend::cancel_crtc_config`].
    fn drain_ready_crtc_configs(&mut self) -> Vec<CrtcConfigToken> {
        Vec::new()
    }

    /// Finish a ready asynchronous CRTC operation on the core thread.
    /// Returns the same changed/no-op result as `apply_crtc_config`.
    fn finish_crtc_config(&mut self, _token: CrtcConfigToken) -> io::Result<bool> {
        Err(io::Error::other(
            "unknown asynchronous CRTC configuration token",
        ))
    }

    /// Cancel or discard an asynchronous CRTC operation whose client is no
    /// longer waiting. Implementations must tolerate a completion racing the
    /// cancellation and must never install that cancelled result later.
    fn cancel_crtc_config(&mut self, _token: CrtcConfigToken) {}

    /// Number of entries in the RANDR CRTC's hardware gamma LUT (`0` = gamma
    /// unsupported). The XID, rather than a connector name, preserves device
    /// identity when multiple providers expose identically named connectors.
    fn crtc_gamma_size(&self, _crtc: u32) -> u16 {
        0
    }

    /// Cache the gamma LUT for `crtc` (cache-before-apply: store
    /// the requested ramp first), then apply it to the live CRTC. Each
    /// of `red`/`green`/`blue` has `crtc_gamma_size` entries. A transient
    /// apply failure keeps the cached ramp so a later reapply retries it.
    /// Default: Ok(()) no-op.
    fn set_crtc_gamma(
        &mut self,
        _crtc: u32,
        _red: &[u16],
        _green: &[u16],
        _blue: &[u16],
    ) -> io::Result<()> {
        Ok(())
    }

    /// The CRTC's current cached gamma LUT (lazily seeded with a
    /// linear identity ramp on first query/set). Default: empty triple.
    fn get_crtc_gamma(&self, _crtc: u32) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
        (Vec::new(), Vec::new(), Vec::new())
    }

    /// The screen's VidMode gamma table, under every CRTC's RANDR ramp
    /// (Xorg's CMap gamma on modesetting): each CRTC's hardware LUT becomes
    /// [`VidModeGammaTable::crtc_lut`] of its RANDR ramp, now, whenever
    /// that ramp changes and whenever the CRTC is lit. `None` loads the
    /// RANDR ramps alone. `get_crtc_gamma` keeps reporting the RANDR ramp.
    /// Default: Ok(()) no-op, for a backend without gamma.
    ///
    /// [`VidModeGammaTable::crtc_lut`]: crate::backend::gamma::VidModeGammaTable::crtc_lut
    fn set_vidmode_gamma(
        &mut self,
        _table: Option<&crate::backend::gamma::VidModeGammaTable>,
    ) -> io::Result<()> {
        Ok(())
    }

    /// Refresh RANDR state after a successful `RRSetCrtcConfig`, setting
    /// `lastSetTime` to the client's request timestamp (0/CurrentTime
    /// already resolved to `now` by the caller). A CRTC set bumps
    /// `lastSetTime` but NOT `lastConfigTime` (the available config did
    /// not change). Also after a host resize (`host_screen_resized`), with
    /// the resize's timestamp. Default no-op for nested/recording backends.
    fn refresh_randr_state_set_time(&mut self, _state: &mut ServerState, _set_time: u32) {}

    /// The RANDR layout changed (a CRTC set, a screen resize or a server
    /// reset): take the CRTC transforms and root extent from `state.randr`
    /// and move the pointer onto a CRTC (`RRPointerScreenConfigured`).
    /// Default no-op.
    fn randr_layout_changed(&mut self, _state: &mut ServerState) {}

    /// Resize the logical (virtual) screen to `w`×`h`: reallocate the
    /// root + Composite-overlay backing storage and update the pointer
    /// clamp / logical extent. Default no-op `Ok(())` for nested
    /// backends (ynest follows its host window size instead).
    fn set_logical_screen_size(&mut self, _w: u16, _h: u16) -> io::Result<()> {
        Ok(())
    }

    /// Whether the backend has armed VT switching in direct mode.
    /// Default: false.
    fn vt_switching_armed(&self) -> bool {
        false
    }

    /// Direct-mode VT release signal. Default no-op.
    fn on_vt_release(&mut self, _state: &mut ServerState) {}

    /// Begin a direct-mode VT release before the core drains input-thread
    /// configuration results. Return true only when a FIFO pause barrier was
    /// queued; the core waits for its acknowledgement only in that case.
    fn begin_vt_release(&mut self) -> bool {
        false
    }

    /// Finish the release after the core has consumed the input pause barrier.
    /// Backends that only implement `on_vt_release` retain their old behavior.
    fn finish_vt_release(
        &mut self,
        state: &mut ServerState,
        _input_inventory: &crate::core_loop::input_inventory::InputInventory,
    ) {
        self.on_vt_release(state);
    }

    /// Direct-mode VT acquire signal. Default no-op.
    fn on_vt_acquire(&mut self, _state: &mut ServerState) {}

    /// Request a switch to VT `n` (from a `Ctrl+Alt+F<n>` hotkey), via
    /// `VT_ACTIVATE`. Default no-op (only direct-mode KMS acts on it).
    fn request_vt_switch(&mut self, _vt: u32) {}

    /// The libinput fd is readable and libinput is owned by the core loop.
    /// Dispatch libinput inline. Default: no-op; direct KMS uses a dedicated
    /// input thread and never registers this fd.
    fn on_libinput_ready(&mut self, _state: &mut ServerState) {}

    /// The rootless host's display connection is readable
    /// ([`BackendFdKind::HostDisplay`]), or writable while
    /// [`Backend::host_display_wants_writable`]: send what is queued, read
    /// its events and act on them with `state` in hand. `false` when the window system closed the
    /// connection, which ends the server as the loss of its only display
    /// would. Default: `true`; only a host that registers the fd sees this.
    fn on_host_display_ready(&mut self, _state: &mut ServerState) -> bool {
        true
    }

    /// The rootless host's display connection holds output its last flush
    /// could not send, the socket being full. Asked each loop iteration
    /// after [`Backend::before_block`]: while it is true the loop watches the
    /// [`BackendFdKind::HostDisplay`] fd for writable as well as readable,
    /// and its readiness comes as [`Backend::on_host_display_ready`], which
    /// flushes. A client's output is watched the same way. Default: `false`.
    fn host_display_wants_writable(&self) -> bool {
        false
    }

    /// Called once per core-loop iteration (with `state`) so a backend can
    /// service time-based backend work that isn't tied to an fd readiness
    /// edge. The backend reports any deadline via [`Backend::next_wakeup`] so
    /// the loop wakes for it. Default: no-op.
    fn poll_deferred_input(&mut self, _state: &mut ServerState) {}

    /// Called once per core-loop iteration, immediately before the loop
    /// blocks in `poll`. This is the BlockHandler analog (cf. Xorg
    /// `glamor_block_handler` → `glamor_flush`): the backend reaps GPU
    /// render-op resources whose fences have signaled, INDEPENDENT of the
    /// page-flip cadence. Default: no-op.
    ///
    /// Why this exists: the KMS v2 backend's per-op command buffers /
    /// retired images live in an engine `submitted` queue drained only by
    /// `poll_retired`, which was driven solely by `on_page_flip_ready`.
    /// While the display is dark (DPMS-off / monitor standby / VT-away)
    /// page-flips stop, but clients keep submitting render ops — so the
    /// queue grew unbounded until the GPU ran out of command-submission
    /// memory and the device was lost (project_reclamation_starvation_leak).
    /// Reclamation must therefore ride the dispatch loop, not scanout.
    fn before_block(&mut self) {}

    /// Drain libinput's INITIAL device enumeration and seed the XI2
    /// device registry (`state.xi_devices`) BEFORE the core serves any
    /// client — the Xorg model of probing input at startup.
    ///
    /// Without this, the registry carries only the static {2,3,4,5}
    /// model until libinput's first `DeviceAdded` burst is dispatched
    /// from the main loop. On real hardware the desktop's clients can
    /// enumerate devices (`XIQueryDevice` / `XListInputDevices`) seconds
    /// before that burst lands, so they cache a plain pointer and never
    /// recognise the physical touchpad facet (observed on M2/Asahi MATE:
    /// all four libinput devices first processed ~2s after clients queried
    /// the registry's initial devices).
    ///
    /// Implementations MUST be bounded and non-blocking: if libinput has
    /// nothing yet, return immediately rather than waiting. Backends without
    /// core-owned libinput use this default.
    ///
    /// Returns the number of devices seeded so the caller can log that
    /// the probe ran before clients connected.
    fn probe_input_devices(&mut self, _state: &mut ServerState) -> usize {
        0
    }

    /// Start applying a decoded libinput config change to the live input
    /// source. `Applied` confirms synchronous application; `Pending(token)`
    /// means the backend will report the actual setter result later.
    ///
    /// Default: no-op success — only backends that own a live libinput
    /// context write through to a device.
    ///
    /// # Errors
    ///
    /// Returns `DeviceConfigError::Unsupported` when the setting isn't
    /// available on the addressed device, or `Invalid` when the value
    /// is out of range / not a legal one-hot.
    fn start_device_config(
        &mut self,
        _source: crate::xinput::InputSourceId,
        _change: crate::xinput::libinput_props::DeviceConfigChange,
        _cancel: crate::xinput::libinput_props::DeviceConfigCancelToken,
    ) -> Result<
        crate::xinput::libinput_props::DeviceConfigStart,
        crate::xinput::libinput_props::DeviceConfigError,
    > {
        Ok(crate::xinput::libinput_props::DeviceConfigStart::Applied)
    }

    /// Hand the backend a core-channel sender so backend-originated shutdowns
    /// or diagnostics can use the same message path as input hotkeys.
    /// Default: no-op.
    fn set_input_sender(&mut self, _sender: crate::core_loop::CoreSender) {}

    /// Ask the next composite to re-inspect the scene after core-driven
    /// paint outside request handling (Present execution, server reset).
    /// Not called per request: backend calls that change on-screen pixels
    /// or scene structure raise their own wake. Default is a no-op for
    /// backends (e.g. host-X11) that don't drive their own composite loop.
    fn mark_dirty(&mut self) {}

    /// Submit drawing before exposing its damage to an external compositor,
    /// through DamageNotify or the Subtract/FetchRegion requests that retrieve
    /// coalesced damage without another notification.
    /// Immediate-rendering backends keep the default no-op.
    fn flush_before_damage_notify(&mut self) {}

    /// Earliest backend-owned deadline the core loop must wake for
    /// even when no fd is readable. Backends use this for retry
    /// timers that would otherwise be stranded behind an indefinite
    /// `poll()`. Default: no deadline.
    fn next_wakeup(&self) -> Option<std::time::Instant> {
        None
    }

    /// If the backend has pending damage and no flip is currently in
    /// flight, kick the next composite. Called once per core-loop
    /// iteration so a backend that went dormant after the last
    /// pageflip-complete (because nothing was dirty) wakes back up
    /// when fresh damage arrives. Default no-op.
    ///
    /// # Errors
    ///
    /// Propagates whatever the backend's composite path returns
    /// (e.g. DRM/Vulkan submit errors on KMS).
    fn maybe_composite(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// The platform posted `Message::PlatformEvent`: drain its queue.
    /// Default no-op for backends whose platform never posts one.
    fn on_platform_event(&mut self, _state: &mut ServerState) {}

    /// Rootless top-level events of this iteration (spec §4.1, §4.2), after the
    /// Present drain and before `maybe_composite`. Default no-op.
    fn on_rootless_events(
        &mut self,
        _state: &ServerState,
        _events: &[crate::rootless::RootlessEvent],
    ) {
    }

    /// `state.clients` gained or lost an established client; `count` is
    /// its new size. Default no-op.
    fn note_client_count(&mut self, _count: usize) {}

    /// Dump the current scanout buffer to a file in the process's
    /// cwd. Diagnostic-only — fired from `Message::DumpScanout`
    /// (Ctrl-Alt-Enter on KMS). Default no-op for backends that don't
    /// drive their own composite.
    fn dump_scanout(&mut self) {}

    /// Dump the storage content of every "interesting" drawable
    /// (root, COW, every redirected backing) to files in cwd.
    /// Diagnostic-only — fired from `Message::DumpDrawables`
    /// (Ctrl-Alt-F12 on KMS). Default no-op for backends that don't
    /// own per-drawable storage (the nested `HostX11Backend`,
    /// `RecordingBackend`).
    fn dump_drawables(&mut self) {}

    /// Diagnostic: log exported backings joined with `core()`'s holders if they changed; returns whether they did.
    fn report_export_holders(
        &mut self,
        _core: &dyn Fn() -> crate::backend::export_holders::CoreHolders,
    ) -> bool {
        false
    }

    /// Notify the backend that a window property changed or was deleted.
    /// Platforms may use it to refresh policy tied to a live window.
    /// Default no-op.
    fn on_window_property_changed(
        &mut self,
        _state: &ServerState,
        _host_xid: u32,
        _property: AtomId,
    ) {
    }

    /// Recompile the keyboard map from RMLVO names and swap it in.
    /// Returns `Some((min_keycode, max_keycode))` of the new map on a
    /// successful change, `None` if compilation failed or the RMLVO was
    /// unchanged. Backends without a real keymap return `None`.
    fn set_keymap_rmlvo(
        &mut self,
        _rules: &str,
        _model: &str,
        _layout: &str,
        _variant: &str,
        _options: Option<&str>,
    ) -> Option<(u8, u8)> {
        None
    }

    /// The active RMLVO (rules, model, layout, variant, options) the
    /// backend currently has compiled, as five strings in that order
    /// (options is the empty string when unset). Returned so the core
    /// can publish `_XKB_RULES_NAMES` on the root window the way Xorg
    /// does at startup and on every keymap change — `setxkbmap` reads
    /// this property to learn the current rules before applying a new
    /// layout. Backends without a real keymap return `None`.
    fn current_xkb_rules_names(&self) -> Option<[String; 5]> {
        None
    }

    /// Notify the backend that a window has become top-level under
    /// root. This lets backends re-apply stack hints that were set
    /// before the window re-entered `core.top_level_order`.
    /// Default no-op.
    fn on_window_became_top_level(&mut self, _state: &ServerState, _host_xid: u32) {}

    /// Reproject the backend's top-level z-order from the core resource
    /// tree (the single source of truth). Called by core handlers after
    /// any change to root's child order (restack, create/destroy of a
    /// root child, reparent to/from root, COW materialize/teardown).
    ///
    /// Backends that keep a parallel top-level order rebuild it from
    /// `state.resources.children(ROOT_WINDOW)` — host-backed children,
    /// mapped to host xids, in core's bottom→top order — so they cannot
    /// drift from core (DRIFT 2; findings 2026-06-18 §8 Step 2). Order
    /// is independent of map state: X11 stacking includes unmapped
    /// windows. Default no-op (host_x11 / recording keep no projection).
    fn sync_top_level_order(&mut self, _state: &ServerState) {}

    /// Observer hook fired on every PRESENT::Pixmap request, with
    /// the source pixmap xid and destination window xid the
    /// compositor named in the request. Backends use it to track
    /// which client offscreens drive presents to which targets —
    /// notably, the diagnostic drawable-dump (v2) uses the COW-
    /// targeted sources to extend its dump set to "marco's
    /// offscreen of the most recent compose," so a bisect of the
    /// "shadow only" bug can see the pixmap marco actually
    /// PresentPixmap'd. Default no-op; not part of paint
    /// correctness.
    fn note_present_pixmap(&mut self, _src_pixmap_xid: u32, _dst_window_xid: u32) {}

    /// Observer fired immediately before the executed Present Copy. This is
    /// deliberately separate from `note_present_pixmap`: it carries the raw
    /// protocol constraints needed by direct-scanout telemetry and observes
    /// only Presents that survived scheduling/supersession.
    fn note_present_scanout_candidate(&mut self, _candidate: PresentScanoutCandidate) {}

    /// Attempt a direct display before executing the Present Copy.
    /// `Ok(true)` transfers completion/wake ownership to the backend; the
    /// caller must not execute the Copy or enqueue its normal Copy completion.
    /// `Ok(false)` and `Err` preserve the ordinary Copy fallback unchanged.
    fn try_present_direct(
        &mut self,
        _candidate: PresentScanoutCandidate,
        _event: CompletedPresentEvent,
    ) -> std::io::Result<bool> {
        Ok(false)
    }

    /// Observer hook fired once per pending Present scrapped by
    /// same-target supersession (spec §Supersession /
    /// `supersede_covered_pending_presents`) — the victim never reaches
    /// `execute_present_pixmap_copy`, so this is the copy that did NOT
    /// happen. Backends surface a rate counter from this (KMS:
    /// `present_skips/s` in the `render_telemetry` line) so HW captures
    /// can show the copy-rate collapse without debug logging. Default
    /// no-op; not part of paint correctness.
    fn note_present_skip(&mut self) {}

    /// Arm the producing client's implicit dma-buf fence before a
    /// `PresentPixmap` Copy reads `src_pixmap_host_xid`. Backends without an
    /// asynchronous fence bridge return `Ready` and preserve their existing
    /// immediate-copy behavior.
    fn arm_present_source_wait(
        &mut self,
        _src_pixmap_host_xid: u32,
        _dst_window_host_xid: u32,
    ) -> std::io::Result<PresentSourceWait> {
        Ok(PresentSourceWait::Ready)
    }

    /// Arm the explicit acquire timeline point for a
    /// `PresentPixmapSynced` Copy. KMS returns a deferred id backed by a DRM
    /// syncobj eventfd until `acquire_value` signals; backends without DRI3
    /// explicit-sync support preserve the historical immediate behavior.
    fn arm_present_syncobj_wait(
        &mut self,
        _src_pixmap_host_xid: u32,
        _dst_window_host_xid: u32,
        _acquire_syncobj: u32,
        _acquire_value: u64,
    ) -> std::io::Result<PresentSourceWait> {
        Ok(PresentSourceWait::Ready)
    }

    /// Return producer-wait ids whose sync-files are now readable. Readiness
    /// is driven by the stable `PresentCompletion` backend fd, with a
    /// `next_wakeup` polling fallback if registration failed.
    fn drain_ready_present_source_waits(&mut self) -> Vec<u64> {
        Vec::new()
    }

    /// Mark the deferred Present destination's next write as covered by the
    /// fence snapshot associated with `wait_id`.
    fn begin_ready_present_destination_write(&mut self, _wait_id: u64) {}

    /// Release the exact source-drawable pin held for `wait_id`. The core calls
    /// this after it has recorded the deferred copy (or abandoned it because
    /// the destination disappeared).
    fn finish_present_source_wait(&mut self, _wait_id: u64) {}

    /// Whether a Present that is not yet executed is scrapped (completed as
    /// Skip) by a later one for the same window and target MSC, as Xorg's
    /// `present_scmd.c` does ("don't bother doing the previous one if this
    /// one will overwrite it in the same frame"). Default true. A backend
    /// whose windows are another window system's says false, since that
    /// window system -- not the X server -- decides which frame a refresh
    /// shows, and copies each present in turn. Xwayland scraps no copy at
    /// arrival (`xwl_present_pixmap`); what it does scrap is a flip queued
    /// behind a pending one (`xwl_present_execute`'s mailbox handling), and
    /// such a backend has no flips.
    fn present_supersedes_same_msc(&self) -> bool {
        true
    }

    /// A scanout pageflip is submitted and not yet retired. Used ONLY by
    /// the immediate-target arrival rule (spec §msc-due). Default false:
    /// non-KMS backends execute everything at arrival.
    fn present_flip_in_flight(&self, _crtc_id: u32) -> bool {
        false
    }
    /// No flip in flight AND nothing composing. Used ONLY by the
    /// idle-display fallback. Distinct from present_flip_in_flight: with
    /// the drain hoisted above maybe_composite, flips can be false while
    /// a compose is pending. Default true (nothing ever composes).
    fn present_display_idle(&self, _crtc_id: u32) -> bool {
        true
    }
    /// Epoch of the raw MSC counter currently resolved by this stable RANDR
    /// CRTC XID. Backends return a different token when topology remaps the
    /// XID to a different physical counter; zero is a stable default for
    /// single-domain/non-KMS backends.
    fn present_crtc_clock_epoch(&self, _crtc_id: u32) -> u64 {
        0
    }
    /// Kernel accepts CRTC_QUEUE_SEQUENCE arming. Gates the idle-display
    /// fallback to flip-driven-clock drivers. Default false.
    fn present_absolute_vblank_arm_supported(&self, _crtc_id: u32) -> bool {
        false
    }
    /// Keep one tagged next-vblank wake outstanding for Present work on a
    /// CRTC. The wake covers every Present target on that CRTC and is
    /// independent of the untagged idle-vblank arm.
    ///
    /// Returns `true` when the tagged wake is already outstanding or was
    /// newly armed. `false` means no wake is available; `Err` reports an
    /// arming failure. Default `Ok(false)`.
    fn arm_present_shared_wake(&mut self, _crtc_id: u32) -> std::io::Result<bool> {
        Ok(false)
    }
    /// Display cannot scan out at all (VT-away OR DPMS-off). Gates the
    /// blackout flush. Default false.
    fn present_scanout_blackout(&self) -> bool {
        false
    }
    /// Pin a present source drawable by xid; resolves the xid ONCE and
    /// holds the DrawableId behind an opaque token (xid reuse / FreePixmap
    /// cannot re-point it). None if the xid does not resolve.
    fn pin_present_source(&mut self, _host_xid: u32) -> Option<u64> {
        None
    }
    /// Release the pin taken by `pin_present_source`. Unknown token is a
    /// silent no-op.
    fn release_present_source(&mut self, _pin_id: u64) {}

    /// Raw fds the core's poller should watch on this backend's behalf. The
    /// core gives every entry a unique token and retains both the fd and its
    /// `BackendFdKind` for readiness dispatch.
    fn poll_fds(&self) -> Vec<(crate::fd::RawFd, BackendFdKind)>;

    /// Downcast to `Any` for backend-specific operations (e.g. KMS composite).
    fn as_any(&self) -> &dyn Any;
    /// Mutable downcast to `Any` for backend-specific operations.
    fn as_any_mut(&mut self) -> &mut dyn Any;

    // ──────────────────────────────────────────────────────────────
    // Subwindow lifecycle
    // ──────────────────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn create_subwindow(
        &mut self,
        origin: Option<OriginContext>,
        host_parent: WindowHandle,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        border_width: u16,
        visual: HostSubwindowVisual,
        background_pixel: Option<u32>,
        background_pixmap: Option<u32>,
    ) -> io::Result<WindowHandle>;

    fn destroy_subwindow(&mut self, origin: Option<OriginContext>, host_xid: u32)
    -> io::Result<()>;

    fn map_subwindow(&mut self, origin: Option<OriginContext>, host_xid: u32) -> io::Result<()>;

    fn unmap_subwindow(&mut self, origin: Option<OriginContext>, host_xid: u32) -> io::Result<()>;

    /// A window became viewable: allocate and paint its storage (parent first; never root/COW).
    fn realize_window_storage(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        background: RealizeBackground,
    ) -> io::Result<()> {
        let _ = (origin, host_xid, background);
        Ok(())
    }

    /// A window became unviewable: drop its storage (core: child first, never root/COW).
    fn release_window_storage(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
    ) -> io::Result<()> {
        let _ = (origin, host_xid);
        Ok(())
    }

    fn configure_subwindow(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        config: HostSubwindowConfig,
    ) -> io::Result<()>;

    fn reparent_subwindow(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        host_parent: u32,
        x: i16,
        y: i16,
    ) -> io::Result<()>;

    fn change_subwindow_attributes(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        value_mask: u32,
        values: &[u32],
    ) -> io::Result<()>;

    fn update_host_event_mask(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        mask: u32,
        enabled: bool,
    ) -> io::Result<()>;

    /// Phase 6.3 Step 4: register a freshly-created host top-level so
    /// pointer / expose events on it route to `nested_id` through
    /// `pointer_event_fanout` / `expose_event_fanout`. Replaces the
    /// pre-Step-4 pump-handle `register_top_level`.
    fn register_top_level(
        &mut self,
        origin: Option<OriginContext>,
        nested_id: ResourceId,
        host_xid: u32,
    ) -> io::Result<()>;

    /// Phase 6.3 Step 4: same as [`Backend::register_top_level`] but
    /// for sub-windows — selects `Exposure` only so pointer events
    /// bubble up to the top-level ancestor where dispatch lives.
    fn register_subwindow(
        &mut self,
        origin: Option<OriginContext>,
        nested_id: ResourceId,
        host_xid: u32,
    ) -> io::Result<()>;

    /// Phase 6.3 Step 4: drop a `host_xid → ResourceId` mapping at
    /// DestroyWindow / Reparent-out so stale host events never
    /// misroute.
    fn unregister_host_window(&mut self, host_xid: u32);

    /// View of the `host_xid → ResourceId` map. F2: plain HashMap —
    /// the core thread is the only writer/reader, so no Arc/Mutex.
    fn xid_map(&self) -> &HostXidMap;

    /// F2: drain whatever the kernel has buffered on the host fd and
    /// classify into `pending_replies` / `pending_events`. KMS
    /// backend has no host fd; the default no-op suits.
    fn drain_host_socket(&mut self) -> io::Result<HostSocketStatus> {
        Ok(HostSocketStatus::WouldBlock)
    }

    /// F2: pop the next decoded host event so the core can fan out at
    /// the outer-loop boundary. Default `None` — only HostX11Backend
    /// produces these.
    fn pop_pending_host_event(&mut self) -> Option<HostEvent> {
        None
    }

    /// F2: did the host close the connection? `run_core` posts
    /// `Message::Shutdown` once this flips true.
    fn host_socket_eof(&self) -> bool {
        false
    }

    fn name_window_pixmap(
        &mut self,
        origin: Option<OriginContext>,
        host_window: WindowHandle,
    ) -> io::Result<PixmapHandle>;

    /// L2 plan B.6a: allocate the off-screen mirror that backs a
    /// newly redirected window. The backend allocates a fresh pixmap
    /// handle, sets up a mirror at `(width, height)` for `depth`,
    /// and seeds the alias registry's refcount=1 hold (reason 1 —
    /// "window is redirected"). Subsequent
    /// [`Self::name_window_pixmap`] calls on the same `host_window`
    /// return this same handle with an incremented refcount.
    ///
    /// Default `Unsupported` so test doubles and host-X11 backends
    /// don't have to implement it until they grow real redirect
    /// support.
    ///
    /// # Errors
    ///
    /// Returns `io::ErrorKind::Unsupported` when the backend hasn't
    /// implemented redirect activation. KMS overrides this in
    /// `crates/yserver/src/kms/backend.rs`.
    fn allocate_redirected_backing(
        &mut self,
        origin: Option<OriginContext>,
        host_window: WindowHandle,
        width: u16,
        height: u16,
        depth: u8,
    ) -> io::Result<PixmapHandle> {
        let _ = (origin, host_window, width, height, depth);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "allocate_redirected_backing not supported",
        ))
    }

    /// `miPaintWindow(PW_BORDER)` over `rects` of `host_xid`'s border, in
    /// its content space (`mi/miexpose.c:445-470`). Default no-op.
    ///
    /// # Errors
    ///
    /// A failed fill.
    fn paint_window_border_rects(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        rects: &[yserver_protocol::x11::xfixes::RegionRect],
    ) -> io::Result<()> {
        let _ = (origin, host_xid, rects);
        Ok(())
    }

    /// `compReallocPixmap` (composite/compalloc.c:670-712): give
    /// `host_window` a new backing of `width x height`, seeded from its
    /// parent, and move its route and reason-1 hold off `old`. The caller
    /// keeps `old` retained; nothing is read back from window leaves.
    ///
    /// # Errors
    ///
    /// `Unsupported` by default. On error the window stays on `old`.
    fn reallocate_redirected_backing(
        &mut self,
        origin: Option<OriginContext>,
        host_window: WindowHandle,
        old: PixmapHandle,
        width: u16,
        height: u16,
        depth: u8,
    ) -> io::Result<PixmapHandle> {
        let _ = (origin, host_window, old, width, height, depth);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "reallocate_redirected_backing not supported",
        ))
    }

    /// Move children repositioned by `win_gravity` (`(host_xid, x, y)`).
    /// With `carry_from`, a child sharing its parent's backing takes its
    /// pixels from that old backing (`compCopyWindow` from `pOldPixmap`,
    /// composite/compwindow.c:489-528); otherwise each child moves as a
    /// plain `configure_subwindow`.
    ///
    /// # Errors
    ///
    /// The first failing move.
    fn move_subwindows_for_gravity(
        &mut self,
        origin: Option<OriginContext>,
        moves: &[(u32, i16, i16)],
        carry_from: Option<PixmapHandle>,
    ) -> io::Result<()> {
        let _ = carry_from;
        for &(host_xid, x, y) in moves {
            self.configure_subwindow(
                origin,
                host_xid,
                crate::host_x11::HostSubwindowConfig {
                    x: Some(x),
                    y: Some(y),
                    width: None,
                    height: None,
                    border_width: None,
                    sibling: None,
                    stack_mode: None,
                },
            )?;
        }
        Ok(())
    }

    /// L2 plan B.6c: release a redirect's reason-1 hold on a
    /// backing pixmap. The backend decrements the alias registry's
    /// refcount and frees the underlying pixmap if no
    /// `NameWindowPixmap` alias holds it. Surviving aliases keep
    /// it alive until their own `FreePixmap`.
    ///
    /// Default no-op so test doubles and host-X11 backends without
    /// redirect support don't have to track aliases.
    ///
    /// # Errors
    ///
    /// Propagates backend errors from the underlying free path
    /// (e.g. KMS's `free_pixmap` on the final reference drop).
    fn release_redirected_backing(
        &mut self,
        origin: Option<OriginContext>,
        backing: PixmapHandle,
    ) -> io::Result<()> {
        let _ = (origin, backing);
        Ok(())
    }

    /// Take an extra alias_registry reference on a redirected
    /// backing. Used by `rotate_redirected_backing_on_resize` to
    /// keep OLD's storage alive across the release→copy gap when
    /// no `NameWindowPixmap` aliases hold it; paired with
    /// [`Self::drop_backing_storage`] after the copy.
    ///
    /// Default no-op so test doubles and non-redirect backends
    /// don't need to model the alias registry.
    ///
    /// # Errors
    /// Propagates backend-internal failures (none today; reserved).
    fn retain_backing_storage(
        &mut self,
        origin: Option<OriginContext>,
        backing: PixmapHandle,
    ) -> io::Result<()> {
        let _ = (origin, backing);
        Ok(())
    }

    /// Drop the extra alias_registry reference taken by
    /// [`Self::retain_backing_storage`]. Frees the underlying
    /// storage iff no other holds remain (no Reason-1 redirect
    /// hold, no `NameWindowPixmap` aliases).
    ///
    /// Default no-op.
    ///
    /// # Errors
    /// Propagates backend-internal failures from the free path on
    /// the final-ref drop.
    fn drop_backing_storage(
        &mut self,
        origin: Option<OriginContext>,
        backing: PixmapHandle,
    ) -> io::Result<()> {
        let _ = (origin, backing);
        Ok(())
    }

    /// Drop exactly the one alias ref a freed name held; host-X11 names own a host pixmap each.
    fn release_window_pixmap_name(
        &mut self,
        origin: Option<OriginContext>,
        backing: PixmapHandle,
    ) -> io::Result<()> {
        self.free_pixmap(origin, backing.as_raw())
    }

    /// Returns whether the existing redirected backing storage already
    /// IS `(width, height, depth)`, so a resize can keep it without
    /// reallocating the underlying pixmap. `width`/`height` are the
    /// bordered extent.
    ///
    /// #143: this is an equality, not a high-water mark — a backing
    /// that is merely big enough must still be replaced, because the
    /// border ring and the parent seed live inside the storage and are
    /// laid out for the extent it was allocated at. Xorg keys the same
    /// decision off `pix_w != pOld->drawable.width ||
    /// pix_h != pOld->drawable.height`
    /// (../xserver/composite/compalloc.c:698).
    #[must_use]
    fn redirected_backing_can_fit(
        &self,
        backing: PixmapHandle,
        width: u16,
        height: u16,
        depth: u8,
    ) -> bool {
        let _ = (backing, width, height, depth);
        false
    }

    /// Update the logical geometry metadata for an existing
    /// redirected backing without reallocating its underlying
    /// storage. Used together with [`Self::redirected_backing_can_fit`]
    /// to keep COMPOSITE/DRI3-visible size in sync when the storage
    /// is already large enough.
    fn update_redirected_backing_geometry(
        &mut self,
        origin: Option<OriginContext>,
        backing: PixmapHandle,
        width: u16,
        height: u16,
        depth: u8,
    ) -> io::Result<()> {
        let _ = (origin, backing, width, height, depth);
        Ok(())
    }

    /// Stage 4b — capability flag: returns `true` when the backend
    /// implements the full COMPOSITE-redirect activation path
    /// (`allocate_redirected_backing` + `release_redirected_backing` +
    /// `name_window_pixmap` + the scene-participation flips). The
    /// `process_request.rs` Composite handlers gate the activation
    /// path on this so v1 (still on the pre-Stage-4 "redirect record
    /// but no backing routing" shape) doesn't regress on MATE the
    /// way commit `92a2a83` did before being reverted at `3751c11`.
    ///
    /// Default `false` covers v1 + the host-X11 test backends.
    /// v2 (`KmsBackend`) overrides to `true`.
    fn supports_redirect_activation(&self) -> bool {
        false
    }

    /// Whether this backend can allocate and export a BGRA8 dma-buf via
    /// the Vulkan external-memory path.  When `true`, the GLX extension
    /// string includes `GLX_EXT_texture_from_pixmap`.
    ///
    /// **Cached at construction** (real probe in `KmsBackend::new`);
    /// this getter is a trivial field read — no Vulkan calls.
    /// Default `false` covers all non-KMS backends.
    fn supports_dmabuf_export(&self) -> bool {
        false
    }

    /// Client GLX vendor library names for `GLX_VENDOR_NAMES_EXT`, in
    /// libglvnd priority order, space-separated.
    ///
    /// libglvnd's `__glXLookupVendorByScreen` splits the reply with
    /// `strtok_r(..., " ", ...)` and tries each name in turn, moving to
    /// the next when a vendor fails to load or its `isScreenSupported`
    /// returns False, so a list is a real fallback chain rather than a
    /// wire curiosity (verified against libglvnd 1.7.0,
    /// `src/GLX/libglxmapping.c:519-600`).
    ///
    /// The default is `VENDOR_NAMES` ("mesa"), which is also what
    /// Xorg's glamor GLX provider falls back to
    /// (`glamor/glamor_glx_provider.c:425`). Only `KmsBackend`
    /// overrides it.
    fn glx_vendor_names(&self) -> &'static str {
        glx::VENDOR_NAMES
    }

    /// Whether this backend can actually power-cycle a display.
    /// `yserver-hw` returns `true`; ynest and recording backends
    /// return `false`. `ServerState` snapshots this at init so the
    /// idle timer never fires on a backend that can't act on it.
    fn dpms_capable(&self) -> bool {
        false
    }

    /// Drive the display to a DPMS power level (`0=On, 1=Standby,
    /// 2=Suspend, 3=Off`). `yserver-hw` collapses non-On levels to a
    /// single "outputs disabled" KMS state. Default is a no-op so
    /// ynest, host-X11, and recording backends remain protocol-
    /// compliant without touching the host display.
    ///
    /// # Errors
    ///
    /// May return DRM atomic-commit errors; the caller (the
    /// `apply_dpms_transition` helper) logs and advances the
    /// in-memory state regardless of the result.
    fn set_dpms_power(&mut self, _level: u8) -> std::io::Result<()> {
        Ok(())
    }

    /// Stage 4b — flip a window's scene-participation under
    /// COMPOSITE redirect. Manual mode: `participating = false`
    /// removes the window from the scene walk so the external
    /// compositor (reading via `NameWindowPixmap`) drives the
    /// on-screen presentation; the I5 transactional rule on
    /// `set_scene_participating` clears unpresented presentation
    /// damage + bumps the epoch. Automatic mode: stays `true`.
    /// On unredirect, restored to the window's `mapped` state.
    ///
    /// Default no-op for backends without scene-state (v1's
    /// per-window-mirror model has no equivalent flip; the test
    /// `RecordingBackend` keeps the default too).
    ///
    /// # Errors
    /// Propagates backend-internal failures on the participation
    /// flip path (no path errors today, but reserved).
    fn set_window_scene_participation(
        &mut self,
        origin: Option<OriginContext>,
        host_window: WindowHandle,
        participating: bool,
    ) -> io::Result<()> {
        let _ = (origin, host_window, participating);
        Ok(())
    }

    /// Stage 4b — flip a backing's scene-participation under
    /// COMPOSITE redirect. Used by Automatic mode so paint that
    /// resolves through the backing accumulates presentation
    /// damage on B (which the scene walk picks up via W's
    /// `redirected_target` indirection in 4c's `build_scene`
    /// patch). Manual backings stay `false`; only Automatic
    /// activations call this with `true`. On unredirect /
    /// destroy, `release_redirected_backing` drops the flag
    /// internally so the protocol handler doesn't need to fire
    /// a separate `false` call.
    ///
    /// Default no-op as for `set_window_scene_participation`.
    ///
    /// # Errors
    /// Same shape as `set_window_scene_participation`.
    fn set_backing_scene_participation(
        &mut self,
        origin: Option<OriginContext>,
        backing: PixmapHandle,
        participating: bool,
    ) -> io::Result<()> {
        let _ = (origin, backing, participating);
        Ok(())
    }

    /// Composite Overlay Window materialization.
    ///
    /// Core owns the claim list ([`crate::server::ServerState::cow_claims`])
    /// and is the single authority on how many holds the overlay has;
    /// **the backend must not count**. Two counters that can disagree is
    /// what leaked the overlay across a compositor crash. Core calls this
    /// from GetOverlayWindow whenever the core COW record is absent,
    /// whatever the claim count (Xorg `compext.c:303`), so an
    /// implementation may assume no COW of its own is live (bar a
    /// physical teardown it deferred behind direct scanout, which it
    /// re-adopts here).
    ///
    /// Allocate backing storage AND populate the backend's window-tree
    /// projection: a `windows` entry sized to full screen extent
    /// (mapped=true, depth=24, parent=root) and a slot at the top of
    /// `top_level_order`.
    ///
    /// Returns `Ok(true)` when the backend now owns a materialized COW
    /// and [`Backend::cow_host_xid`] resolves — core then mirrors it with
    /// `materialize_cow_resource`. `Ok(false)` means this backend has no
    /// COW implementation at all (v1, ynest, the trait default), so there
    /// is nothing for core to mirror.
    ///
    /// On `Err` core rolls the claim back and answers `BadAlloc`; nothing
    /// durable may have changed.
    ///
    /// Compositors (marco, xfwm4 with compositing on, etc.)
    /// `XSelectInput` on this XID and paint directly into it;
    /// pre-Stage-4d the xid resolved to nothing in v2's
    /// `DrawableStore` so every `render_composite` against it
    /// gap-logged and dropped paint — the load-bearing gate for
    /// compositing WMs (Stage 4 plan §4d).
    ///
    /// Default no-op covers v1 (uses its own per-window mirror
    /// model and never reaches this trait) plus the test
    /// `RecordingBackend` / ynest. v2 (`KmsBackend`) overrides.
    ///
    /// # Errors
    ///
    /// Backend-internal failures on storage allocation or store
    /// insertion.
    fn get_overlay_window(&mut self, origin: Option<OriginContext>) -> io::Result<bool> {
        let _ = origin;
        Ok(false)
    }

    /// Composite Overlay Window teardown, part 1: everything that can fail.
    ///
    /// Core calls this when a destroy plan contains the COW (the last
    /// ReleaseOverlayWindow, `DestroyWindow(COW)`, `DestroySubwindows(root)`),
    /// before anything of the destroy happens, and follows `Ok(true)` with
    /// [`Backend::retire_overlay_window`] in the same request.
    ///
    /// Returns `Ok(false)` when this backend has no materialized COW (v1,
    /// ynest, the trait default): core then gives the COW the ordinary
    /// backend teardown.
    ///
    /// On `Err` nothing changed: the overlay is still up, and core answers
    /// `BadAlloc` or keeps the caller's claim. An `Ok` that is never
    /// followed by the retirement must leave nothing that needs undoing.
    ///
    /// # Errors
    ///
    /// Backend-internal failures — on `KmsBackend`, the unflip shadow
    /// (`materialize_direct_shadow_for_unflip`) that must exist before a
    /// scanned-out buffer can be released.
    fn prepare_overlay_release(&mut self, origin: Option<OriginContext>) -> io::Result<bool> {
        let _ = origin;
        Ok(false)
    }

    /// Composite Overlay Window teardown, part 2: cannot fail.
    ///
    /// Called by the destroy executor in place of `destroy_subwindow` for
    /// the COW, after its children's backend teardown and only after
    /// [`Backend::prepare_overlay_release`] returned `Ok(true)`. Frees the
    /// storage and the `windows` entry, or defers both behind direct
    /// scanout until the composed replacement retires; a
    /// [`Backend::get_overlay_window`] before then re-adopts them.
    fn retire_overlay_window(&mut self, origin: Option<OriginContext>) {
        let _ = origin;
    }

    /// Stage 4e — return the host xid the backend has assigned to the
    /// COW, or `None` if the COW is not currently materialized. The
    /// core handler reads this to populate the resources COW record's
    /// `host_xid` field after `get_overlay_window`'s 0→1 return.
    fn cow_host_xid(&self) -> Option<u32> {
        None
    }

    // ──────────────────────────────────────────────────────────────
    // Resources (pixmap, font, cursor)
    // ──────────────────────────────────────────────────────────────

    fn create_pixmap(
        &mut self,
        origin: Option<OriginContext>,
        depth: u8,
        width: u16,
        height: u16,
    ) -> io::Result<PixmapHandle>;

    fn free_pixmap(&mut self, origin: Option<OriginContext>, host_xid: u32) -> io::Result<()>;

    fn open_font(
        &mut self,
        origin: Option<OriginContext>,
        name: &str,
    ) -> io::Result<(FontHandle, FontMetrics)>;

    /// SetFontPath (opcode 51): validate + install the server font
    /// path. `Err(index)` = the offending element's position (handler
    /// emits BadValue; old path must be kept). Empty list = reset to
    /// the backend's default path.
    ///
    /// Default impl accepts and ignores: host-proxy backends (ynest)
    /// must NOT forward this to the host — the host font path is
    /// global state shared with every other host client.
    fn set_font_path(
        &mut self,
        _origin: Option<OriginContext>,
        _paths: &[String],
    ) -> Result<(), usize> {
        Ok(())
    }

    /// Current font path for GetFontPath (opcode 52).
    fn font_path(&self) -> Vec<String> {
        vec!["built-ins".to_string()]
    }

    /// Paint a window's background (pixel or tile) into a
    /// window-local rect. Used by CopyArea/CopyPlane missing-source
    /// semantics (X11 §CopyArea: when the destination is a window
    /// with bg != None, destination regions corresponding to
    /// unavailable source are tiled with the background, GXcopy +
    /// all-ones plane-mask). Default no-op; KMS implements via its
    /// window bg machinery. TODO(ynest): forward as a host ClearArea
    /// so the host repaints its own bg (we clamp the copy before the
    /// host sees it, so the host no longer bg-tiles on its own).
    fn paint_window_background_rect(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _x: i16,
        _y: i16,
        _width: u16,
        _height: u16,
    ) -> io::Result<()> {
        Ok(())
    }

    fn close_font(&mut self, origin: Option<OriginContext>, host_xid: u32) -> io::Result<()>;

    fn create_cursor(
        &mut self,
        origin: Option<OriginContext>,
        source_pixmap: PixmapHandle,
        mask_pixmap: Option<PixmapHandle>,
        fore: (u16, u16, u16),
        back: (u16, u16, u16),
        hot_x: u16,
        hot_y: u16,
    ) -> io::Result<CursorHandle>;

    /// Free a host cursor. Counterpart to `create_cursor`. Default impl
    /// is a no-op so backends without a real X-server peer (KMS) need
    /// no boilerplate.
    fn free_cursor(&mut self, _origin: Option<OriginContext>, _host_xid: u32) -> io::Result<()> {
        Ok(())
    }

    /// Whether the backend still retains a cursor after the core asked it to
    /// free it. Backends that destroy cursors immediately keep the default.
    fn cursor_alive(&self, _host_xid: u32) -> bool {
        false
    }

    /// Recolor a core monochrome cursor. RENDER/ARGB cursors ignore this
    /// operation, matching Xorg's hardware-cursor path.
    fn recolor_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _fore: (u16, u16, u16),
        _back: (u16, u16, u16),
    ) -> io::Result<()> {
        Ok(())
    }

    /// RENDER `CreateAnimCursor` (opcode 31). `frames` pairs each
    /// sub-cursor's host handle with its delay in milliseconds.
    /// Returns the new animated cursor's handle, or `Ok(None)` when
    /// the backend does not animate — the caller then falls back to
    /// the static degeneration (cursor aliases frame 0's handle).
    /// Spec: `docs/superpowers/specs/2026-06-10-animated-cursors-design.md`.
    fn create_anim_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        _frames: &[(CursorHandle, u32)],
    ) -> io::Result<Option<CursorHandle>> {
        Ok(None)
    }

    /// Create a cursor from two glyph indices in two fonts (X11 core
    /// `CreateGlyphCursor`, opcode 94). The protocol does not carry an
    /// explicit hotspot — the backend computes one from the source
    /// glyph's metrics (origin point of the source glyph in the
    /// rendered cursor pixmap).
    ///
    /// `mask_font` is `None` when the wire request had `mask = None`,
    /// in which case the source glyph doubles as the mask: cursor
    /// pixel is visible iff the source bit is set, and visible pixels
    /// always carry `fore`.
    fn create_glyph_cursor(
        &mut self,
        origin: Option<OriginContext>,
        source_font: FontHandle,
        mask_font: Option<FontHandle>,
        source_char: u16,
        mask_char: u16,
        fore: (u16, u16, u16),
        back: (u16, u16, u16),
    ) -> io::Result<CursorHandle>;

    fn define_cursor(
        &mut self,
        origin: Option<OriginContext>,
        host_window_xid: u32,
        cursor_host_xid: u32,
    ) -> io::Result<()>;

    /// Install (or clear) the active-grab cursor override on the
    /// displayed sprite. Mirrors Xorg `ActivatePointerGrab`, which
    /// forces the sprite to the grab's cursor for the grab's duration
    /// and reverts on `DeactivatePointerGrab`. The override wins over
    /// the per-window cursor chain and the sticky/default fallback.
    ///
    /// `cursor_host_xid = Some(h)` sets the override to host cursor
    /// handle `h`; `None` clears it (X11 `None` cursor on grab, or the
    /// grab ending). Default no-op: only the KMS backend drives a real
    /// sprite; the recording and nested-host backends have nothing to
    /// show.
    fn set_grab_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        _cursor_host_xid: Option<u32>,
    ) -> io::Result<()> {
        Ok(())
    }

    // ──────────────────────────────────────────────────────────────
    // Container background (root-mapped helpers)
    // ──────────────────────────────────────────────────────────────

    fn set_container_background_pixel(
        &mut self,
        origin: Option<OriginContext>,
        pixel: u32,
    ) -> io::Result<()>;

    fn set_container_background_pixmap(
        &mut self,
        origin: Option<OriginContext>,
        host_pixmap_xid: u32,
    ) -> io::Result<()>;

    // ──────────────────────────────────────────────────────────────
    // GC state (sync points feeding the host's shared GC)
    // ──────────────────────────────────────────────────────────────

    fn clear_clip_rectangles(&mut self, origin: Option<OriginContext>) -> io::Result<()>;

    fn set_clip_rectangles(
        &mut self,
        origin: Option<OriginContext>,
        clip: Option<ClipRectangles>,
    ) -> io::Result<()>;

    fn set_clip_pixmap(
        &mut self,
        origin: Option<OriginContext>,
        host_pixmap: u32,
        clip_x_origin: i16,
        clip_y_origin: i16,
    ) -> io::Result<()>;

    fn set_gc_fill_solid(&mut self, origin: Option<OriginContext>) -> io::Result<()>;

    fn set_gc_fill_tiled(
        &mut self,
        origin: Option<OriginContext>,
        host_pixmap: u32,
        tile_x_origin: i16,
        tile_y_origin: i16,
    ) -> io::Result<()>;

    fn apply_clip_state(
        &mut self,
        origin: Option<OriginContext>,
        clip: &ClipState,
    ) -> io::Result<()>;

    fn apply_fill_state(
        &mut self,
        origin: Option<OriginContext>,
        fill: &FillState,
    ) -> io::Result<()>;

    fn apply_draw_state(
        &mut self,
        origin: Option<OriginContext>,
        state: &DrawState,
    ) -> io::Result<()>;

    // ──────────────────────────────────────────────────────────────
    // Drawing primitives
    //
    // These match the existing `HostX11Backend::*` signatures: they
    // take raw `u32` host xids and a foreground colour (the Phase 6.2
    // additive scope adds `&DrawState` propagation through the
    // `apply_draw_state` sync point above; the methods themselves are
    // unchanged). Phase 6.3+ may collapse the surface as the trait
    // grows additional impls, but for now matching the existing shape
    // keeps Step 5 churn-free at every call site.
    // ──────────────────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn copy_area(
        &mut self,
        origin: Option<OriginContext>,
        src_host_xid: u32,
        dst_host_xid: u32,
        src_x: i16,
        src_y: i16,
        dst_x: i16,
        dst_y: i16,
        width: u16,
        height: u16,
    ) -> io::Result<()>;

    #[allow(clippy::too_many_arguments)]
    fn copy_plane(
        &mut self,
        origin: Option<OriginContext>,
        src_host_xid: u32,
        dst_host_xid: u32,
        src_x: i16,
        src_y: i16,
        dst_x: i16,
        dst_y: i16,
        width: u16,
        height: u16,
        plane: u32,
    ) -> io::Result<()>;

    #[allow(clippy::too_many_arguments)]
    fn put_image(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        depth: u8,
        width: u16,
        height: u16,
        dst_x: i16,
        dst_y: i16,
        data: &[u8],
    ) -> io::Result<()>;

    #[allow(clippy::too_many_arguments)]
    fn get_image(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        format: u8,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        plane_mask: u32,
    ) -> io::Result<Option<Vec<u8>>>;

    /// `tile_origin` shifts where the bg tile is sampled — nonzero
    /// for ParentRelative backgrounds, whose pattern aligns to the
    /// OWNING ancestor's origin (X11 §window background).
    #[allow(clippy::too_many_arguments)]
    fn clear_area(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        background_pixel: u32,
        background_pixmap_host_xid: Option<u32>,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        tile_origin: (i32, i32),
    ) -> io::Result<()> {
        self.clear_clip_rectangles(origin)?;
        if let Some(bg_host_xid) = background_pixmap_host_xid {
            let sx = i16::try_from(i32::from(x) + tile_origin.0).unwrap_or(x);
            let sy = i16::try_from(i32::from(y) + tile_origin.1).unwrap_or(y);
            self.copy_area(origin, bg_host_xid, host_xid, sx, sy, x, y, width, height)
        } else {
            self.fill_rectangle(origin, host_xid, background_pixel, x, y, width, height)
        }
    }

    /// Read a depth-1 pixmap's pixels as a tightly packed `(width,
    /// height, bytes)` triple where each byte is non-zero for set
    /// pixels and zero for clear. Used by SHAPE `Mask` to convert a
    /// mask pixmap into YX-banded rectangles. Default impl returns
    /// `None` so backends without bitmap-introspection (host-X11
    /// proxy) can stay best-effort.
    fn read_depth1_pixmap(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
    ) -> io::Result<Option<(u32, u32, Vec<u8>)>> {
        Ok(None)
    }

    fn poly_line(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        coordinate_mode: u8,
        points: &[u8],
    ) -> io::Result<()>;

    fn poly_segment(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        segments: &[u8],
    ) -> io::Result<()>;

    fn poly_rectangle(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        rectangles: &[u8],
    ) -> io::Result<()>;

    fn poly_arc(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        arcs: &[u8],
    ) -> io::Result<()>;

    fn poly_point(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        coordinate_mode: u8,
        points: &[u8],
    ) -> io::Result<()>;

    fn poly_fill_rectangle(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        rectangles: &[u8],
    ) -> io::Result<()>;

    fn poly_fill_arc(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        arcs: &[u8],
    ) -> io::Result<()>;

    fn fill_poly(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        coord_mode: u8,
        points: &[u8],
    ) -> io::Result<()>;

    fn fill_rectangle(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> io::Result<()>;

    fn poly_text8(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        body: &[u8],
    ) -> io::Result<()>;

    fn poly_text16(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        body: &[u8],
    ) -> io::Result<()>;

    fn image_text8(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        background: u32,
        text_len: u8,
        body: &[u8],
    ) -> io::Result<()>;

    fn image_text16(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        background: u32,
        text_len: u8,
        body: &[u8],
    ) -> io::Result<()>;

    // ──────────────────────────────────────────────────────────────
    // RENDER
    // ──────────────────────────────────────────────────────────────

    fn render_create_picture(
        &mut self,
        origin: Option<OriginContext>,
        host_drawable: AnyHandle,
        ynest_format: u32,
        value_mask: u32,
        values: &[u8],
    ) -> io::Result<Option<PictureHandle>>;

    /// Store the drawable-space origin for a picture so that window-backed
    /// pictures can translate external region geometry into picture-local
    /// coordinates. Default no-op for backends that don't track this.
    fn set_picture_drawable_origin(&mut self, _host_pic: u32, _origin: (i16, i16)) {}

    /// Return the client-set clip rectangles for a picture (if any).
    /// Used by `CreateRegionFromPicture`. Default returns `None`.
    fn picture_client_clip_rects(
        &mut self,
        _host_pic: u32,
    ) -> Option<Option<Vec<xfixes::RegionRect>>> {
        None
    }

    /// Whether a Picture's subwindow mode is IncludeInferiors, which
    /// keeps a destination's children inside its clip
    /// (`miValidatePicture`, `render/mipict.c:114-118`).
    fn picture_includes_inferiors(&self, _host_pic: u32) -> bool {
        false
    }

    fn render_change_picture(
        &mut self,
        origin: Option<OriginContext>,
        host_pic: u32,
        body: &[u8],
    ) -> io::Result<()>;

    fn render_free_picture(
        &mut self,
        origin: Option<OriginContext>,
        host_pic: u32,
    ) -> io::Result<()>;

    fn render_create_glyphset(
        &mut self,
        origin: Option<OriginContext>,
        ynest_format: u32,
    ) -> io::Result<Option<GlyphSetHandle>>;

    fn render_free_glyphset(
        &mut self,
        origin: Option<OriginContext>,
        host_gs: u32,
    ) -> io::Result<()>;

    fn render_add_glyphs(
        &mut self,
        origin: Option<OriginContext>,
        host_gs: u32,
        body_tail: &[u8],
    ) -> io::Result<()>;

    fn render_free_glyphs(
        &mut self,
        origin: Option<OriginContext>,
        host_gs: u32,
        glyph_ids: &[u8],
    ) -> io::Result<()>;

    #[allow(clippy::too_many_arguments)]
    fn render_composite(
        &mut self,
        origin: Option<OriginContext>,
        op: u8,
        host_src: u32,
        host_mask: u32,
        host_dst: u32,
        src_x: i16,
        src_y: i16,
        mask_x: i16,
        mask_y: i16,
        dst_x: i16,
        dst_y: i16,
        width: u16,
        height: u16,
    ) -> io::Result<Vec<xfixes::RegionRect>>;

    #[allow(clippy::too_many_arguments)]
    fn render_composite_glyphs(
        &mut self,
        origin: Option<OriginContext>,
        minor: u8,
        op: u8,
        host_src: u32,
        host_dst: u32,
        mask_fmt: u32,
        host_gs: u32,
        src_x: i16,
        src_y: i16,
        items: &[u8],
        x_off: i16,
        y_off: i16,
    ) -> io::Result<Vec<xfixes::RegionRect>>;

    fn render_fill_rectangles(
        &mut self,
        origin: Option<OriginContext>,
        host_dst: u32,
        op: u8,
        color: [u8; 8],
        rects: &[u8],
        x_off: i16,
        y_off: i16,
    ) -> io::Result<()>;

    #[allow(clippy::too_many_arguments)]
    fn render_trapezoids(
        &mut self,
        origin: Option<OriginContext>,
        op: u8,
        host_src: u32,
        host_dst: u32,
        host_mask_format: u32,
        src_x: i16,
        src_y: i16,
        traps: &[u8],
        x_off: i16,
        y_off: i16,
    ) -> io::Result<Vec<xfixes::RegionRect>>;

    /// RENDER `Triangles` (minor 11), `TriStrip` (12), `TriFan` (13).
    /// `primitives` is the wire body after the fixed prefix:
    /// 24-byte `XTriangle`s for minor 11, packed `XPointFixed`s
    /// (8 bytes each) for 12 and 13.
    #[allow(clippy::too_many_arguments)]
    fn render_triangles_op(
        &mut self,
        _origin: Option<OriginContext>,
        _minor: u8,
        _op: u8,
        _host_src: u32,
        _host_dst: u32,
        _host_mask_format: u32,
        _src_x: i16,
        _src_y: i16,
        _primitives: &[u8],
        _x_off: i16,
        _y_off: i16,
    ) -> io::Result<Vec<xfixes::RegionRect>> {
        Ok(Vec::new())
    }

    fn render_create_solid_fill(
        &mut self,
        origin: Option<OriginContext>,
        color: [u8; 8],
    ) -> io::Result<Option<PictureHandle>>;

    fn render_create_linear_gradient(
        &mut self,
        origin: Option<OriginContext>,
        body: &[u8],
    ) -> io::Result<Option<PictureHandle>>;

    fn render_create_radial_gradient(
        &mut self,
        origin: Option<OriginContext>,
        body: &[u8],
    ) -> io::Result<Option<PictureHandle>>;

    fn render_create_cursor(
        &mut self,
        origin: Option<OriginContext>,
        host_src_pic: PictureHandle,
        x: u16,
        y: u16,
    ) -> io::Result<Option<CursorHandle>>;

    fn render_set_picture_clip_rectangles(
        &mut self,
        origin: Option<OriginContext>,
        host_pic: u32,
        body: &[u8],
    ) -> io::Result<()>;

    fn render_set_picture_filter(
        &mut self,
        origin: Option<OriginContext>,
        host_pic: u32,
        body: &[u8],
    ) -> io::Result<()>;

    fn render_set_picture_transform(
        &mut self,
        origin: Option<OriginContext>,
        host_pic: u32,
        body: &[u8],
    ) -> io::Result<()>;

    fn render_query_version(&mut self, origin: Option<OriginContext>) -> io::Result<(u32, u32)>;

    // ──────────────────────────────────────────────────────────────
    // DRI3 (Phase 4.2)
    // ──────────────────────────────────────────────────────────────

    /// Hand the client a render-node fd matching the scanout device.
    /// Default impl: DRI3 unsupported on this backend (HostX11Backend
    /// and `RecordingBackend` keep the default; KmsBackend overrides).
    /// On success the returned fd's ownership transfers to the caller,
    /// which dispatches it to the client via `SCM_RIGHTS`.
    ///
    /// `_drawable` is currently unused (single-GPU only — the fd is
    /// the same regardless of which drawable triggered the request).
    fn dri3_open(&mut self, _drawable: u32) -> io::Result<crate::fd::OwnedFd> {
        Err(io::Error::other("DRI3 unsupported on this backend"))
    }

    /// DRI3 capability surface. The `(0, 0)` sentinel for `version`
    /// signals "DRI3 entirely unsupported"; the dispatcher's
    /// extension-query path filters DRI3 out of `EXTENSIONS` in that
    /// case. `modifiers`, `fence_fd`, `syncobj` are sub-capabilities
    /// that gate individual requests rather than the whole extension
    /// — see the §4 fallback matrix.
    fn dri3_capabilities(&self) -> Dri3Caps {
        Dri3Caps::unsupported()
    }

    /// Whether GLX (indirect, server-synthesised) is advertised. A platform
    /// without a GL client stack to talk to turns it off.
    fn glx_available(&self) -> bool {
        true
    }

    /// Import a client-supplied dma-buf as a server-owned pixmap and
    /// return the host xid the dispatcher should bind. The `fd`
    /// ownership transfers into the backend on success; on Err the
    /// fd is dropped (closed) by the OwnedFd's normal drop path.
    ///
    /// Phase 4.2 only handles single-plane (RGB) imports; the
    /// multi-plane variant of `PixmapFromBuffers` is rejected at the
    /// dispatcher.
    ///
    /// `modifier` distinguishes a layout the client named from one it
    /// did not; see [`Dri3ImportModifier`]. Whatever concrete modifier
    /// an implicit import resolves to is what `BuffersFromPixmap` must
    /// later report back — that round trip is the contract clients
    /// sample by.
    #[allow(clippy::too_many_arguments)]
    fn dri3_import_pixmap(
        &mut self,
        _fd: crate::fd::OwnedFd,
        _width: u16,
        _height: u16,
        _stride: u32,
        _offset: u32,
        _modifier: Dri3ImportModifier,
        _depth: u8,
        _bpp: u8,
    ) -> io::Result<PixmapHandle> {
        Err(io::Error::other("DRI3 import unsupported on this backend"))
    }

    /// Return `(window_modifiers, screen_modifiers)` for the
    /// `(depth, bpp)` X format under the given window. Per design
    /// §3.2: screen list is the full GPU-supported set; window list
    /// is the subset that the window's output can flip-scanout (so
    /// `window_modifiers ⊆ screen_modifiers` always holds).
    ///
    /// Default impl returns `[LINEAR]` for both lists — backends
    /// that lack `VK_EXT_image_drm_format_modifier` end up here per
    /// the design §4 fallback matrix row 1.
    fn dri3_supported_modifiers(&self, _window: u32, _depth: u8, _bpp: u8) -> (Vec<u64>, Vec<u64>) {
        // 0 == DRM_FORMAT_MOD_LINEAR.
        (vec![0], vec![0])
    }

    /// Export an existing pixmap's backing memory as a fresh dma-buf
    /// fd plus the metadata `BufferFromPixmap` reply needs. Phase 4.2
    /// design §3.2. Returns `(size, width, height, stride, depth, bpp,
    /// fd)`. The fd's ownership transfers to the caller.
    ///
    /// Default impl is unsupported.
    fn dri3_export_pixmap(
        &mut self,
        _host_xid: u32,
    ) -> io::Result<(u32, u16, u16, u16, u8, u8, crate::fd::OwnedFd)> {
        Err(io::Error::other("DRI3 export unsupported on this backend"))
    }

    /// Export a pixmap for DRI3 `BuffersFromPixmap` (op 8): the same
    /// dma-buf as [`Self::dri3_export_pixmap`] plus the DRM modifier and
    /// per-plane offset the multi-plane reply carries. Mesa's loader_dri3
    /// uses op 8 (not op 3) whenever the server advertises DRI3 ≥ 1.2, so
    /// a modifier-tiled backing MUST be exported through here.
    ///
    /// Default impl is unsupported.
    fn dri3_export_pixmap_buffers(&mut self, _host_xid: u32) -> io::Result<Dri3PixmapExport> {
        Err(io::Error::other(
            "DRI3 BuffersFromPixmap unsupported on this backend",
        ))
    }

    /// Begin a DRI3 export for `BufferFromPixmap` / `BuffersFromPixmap`.
    /// A backend may defer it while the pixmap is on a CRTC.
    fn dri3_begin_export_pixmap_buffers(&mut self, host_xid: u32) -> io::Result<Dri3ExportBegin> {
        self.dri3_export_pixmap_buffers(host_xid)
            .map(Dri3ExportBegin::Ready)
    }

    /// Deferred DRI3 exports whose result is ready for
    /// [`Backend::finish_dri3_export`].
    fn drain_ready_dri3_exports(&mut self) -> Vec<Dri3ExportToken> {
        Vec::new()
    }

    /// The result of a ready deferred DRI3 export.
    fn finish_dri3_export(&mut self, _token: Dri3ExportToken) -> io::Result<Dri3PixmapExport> {
        Err(io::Error::other("unknown deferred DRI3 export token"))
    }

    /// The core is done with `token`: after its reply or error, or because
    /// its client went away.
    fn release_dri3_export(&mut self, _token: Dri3ExportToken) {}

    /// Import a DRI3 FenceFromFD fd (an xshmfence, or a `sync_file`) as
    /// the backing of an XSync `Fence` resource keyed by `fence_xid`. The
    /// fd ownership transfers into the backend. An error is the client's
    /// BadValue, and no fence is made.
    ///
    /// Default impl is unsupported.
    fn dri3_fence_from_fd(&mut self, _fence_xid: u32, _fd: crate::fd::OwnedFd) -> io::Result<()> {
        Err(io::Error::other("DRI3 FenceFromFD unsupported"))
    }

    /// Export the `VkSemaphore` backing `fence_xid` as a fresh
    /// `sync_file` fd. Returned fd's ownership transfers to the
    /// caller.
    ///
    /// Default impl is unsupported.
    fn dri3_fd_from_fence(&mut self, _fence_xid: u32) -> io::Result<crate::fd::OwnedFd> {
        Err(io::Error::other("DRI3 FDFromFence unsupported"))
    }

    /// Import a `DRM_SYNCOBJ` fd as a timeline `VkSemaphore` keyed by
    /// `syncobj_xid`. fd ownership transfers in. The resource is owned by
    /// `client_id` — only that client may `FreeSyncobj` it.
    ///
    /// Default impl is unsupported.
    fn dri3_import_syncobj(
        &mut self,
        _client_id: yserver_protocol::x11::ClientId,
        _syncobj_xid: u32,
        _fd: crate::fd::OwnedFd,
    ) -> io::Result<()> {
        Err(io::Error::other("DRI3 ImportSyncobj unsupported"))
    }

    /// Drop the timeline `VkSemaphore` keyed by `syncobj_xid`. The
    /// resource is owned by `client_id`; freeing another client's
    /// syncobj is an error.
    fn dri3_free_syncobj(
        &mut self,
        _client_id: yserver_protocol::x11::ClientId,
        _syncobj_xid: u32,
    ) -> io::Result<()> {
        Err(io::Error::other("DRI3 FreeSyncobj unsupported"))
    }

    /// Host-signal the timeline `VkSemaphore` keyed by `syncobj_xid`
    /// to `value`. Used by `PresentPixmapSynced`'s Copy path: when
    /// the synchronous CopyArea completes, signal the client's
    /// `release_syncobj` so Mesa's `vkAcquireNextImage` wakes up.
    /// Phase 4.2 design §3.3.2.
    fn dri3_signal_syncobj(&mut self, _syncobj_xid: u32, _value: u64) -> io::Result<()> {
        Err(io::Error::other("DRI3 SignalSyncobj unsupported"))
    }

    /// Stage 5 Task 6.1: take an Arc clone of the syncobj's
    /// underlying VkSemaphore wrapper, suitable for deferred
    /// completion paths that need to survive an intervening
    /// `FreeSyncobj`.
    fn dri3_syncobj_handle(&self, _syncobj_xid: u32) -> Option<std::sync::Arc<dyn SyncobjHandle>> {
        None
    }

    /// Whether `client_id` owns the syncobj resource `syncobj_xid`.
    /// Gates `PresentPixmapSynced` so one client cannot present
    /// against another client's acquire/release timeline: the syncobj
    /// xid lookup is client-scoped in Xorg, and signalling a
    /// non-owned timeline would advance another client's buffer
    /// reuse out from under it.
    fn dri3_syncobj_owned(
        &self,
        _client_id: yserver_protocol::x11::ClientId,
        _syncobj_xid: u32,
    ) -> bool {
        false
    }

    /// Stage 5 Task 6.1: signal the syncobj timeline point via a held
    /// Arc clone, bypassing xid lookup.
    fn dri3_signal_syncobj_via_handle(
        &mut self,
        handle: &std::sync::Arc<dyn SyncobjHandle>,
        value: u64,
    ) -> std::io::Result<()> {
        handle.signal(value)
    }

    /// Trigger an XSync `Fence` resource imported via DRI3
    /// `FenceFromFD`. For xshmfence-backed fences (Mesa's
    /// loader_dri3) this calls `xshmfence_trigger`, atomically
    /// setting the shared counter and waking any process waiting on
    /// the futex. Used by `PresentPixmap`'s Copy path to signal
    /// `idle_fence` when the GPU finishes reading.
    fn dri3_trigger_fence(&mut self, _fence_xid: u32) -> io::Result<()> {
        Ok(())
    }

    /// Xorg `miSyncShmFenceCheckTriggered`: for a fence whose state lives
    /// in memory shared with the client (a DRI3 `FenceFromFD` xshmfence),
    /// whether that memory says triggered — the client may trigger or
    /// reset it itself, so this, not the server's bit, is the fence's
    /// state. `None` for a fence without shared state.
    fn dri3_fence_triggered(&self, _fence_xid: u32) -> Option<bool> {
        None
    }

    /// Xorg `miSyncShmFenceReset`: SYNC `ResetFence` resets a
    /// shared-memory fence's memory too (`xshmfence_reset`).
    fn dri3_reset_fence(&mut self, _fence_xid: u32) {}

    /// Xorg `miSyncShmScreenDestroyFence`: the fence resource is gone
    /// (DestroyFence, owner disconnect). A shared-memory fence is
    /// triggered — releasing anything the client waits on — and unmapped;
    /// any other backing keyed by the xid is dropped.
    fn dri3_destroy_fence(&mut self, _fence_xid: u32) {}

    /// Stage 5 Task 6.1: take an Arc clone of the xshmfence's
    /// underlying primitive, suitable for deferred completion paths
    /// that need to survive an intervening `XFixesDestroyFence`.
    /// Returns `None` if the xid isn't in the registry at call time.
    fn dri3_xshmfence_handle(
        &self,
        _fence_xid: u32,
    ) -> Option<std::sync::Arc<dyn XshmfenceHandle>> {
        None
    }

    /// Stage 5 Task 6.1: trigger the xshmfence via a held Arc clone,
    /// bypassing xid lookup. Used by the deferred PRESENT completion
    /// drain when the resource id may have been freed mid-flight.
    fn dri3_trigger_fence_via_handle(
        &mut self,
        handle: &std::sync::Arc<dyn XshmfenceHandle>,
    ) -> std::io::Result<()> {
        handle.trigger()
    }

    /// Per-window Present capability surface. Default impl: all-false
    /// (Copy-only, no syncobj). KmsBackend overrides;
    /// `HostX11Backend` and `RecordingBackend` keep the default. Non-KMS
    /// backends ignore `crtc_id`.
    fn present_capabilities(&self, _window: u32, _crtc_id: u32) -> PresentCaps {
        PresentCaps::default()
    }

    /// Stage 5 Task 6.1: enqueue a deferred PRESENT completion. The
    /// backend pins the wake primitive, binds the payload to the GPU
    /// work that makes `dst_host_xid` idle, and returns immediately.
    /// For synced copies the backend may publish the pending GPU fence into
    /// the release timeline immediately; the drain hook later returns the
    /// event payload after the work retires.
    ///
    /// `dst_host_xid` is the backend's drawable-lookup key — server-
    /// internal host xid, NOT the client xid carried by `event.dst_
    /// host_xid` (which is the client-side fan-out match key). The
    /// two arguments are separate so the field semantics inside
    /// `CompletedPresentEvent` stay client-facing for the event
    /// payload.
    ///
    /// Default impl is no-op so non-v2 backends opt out.
    fn enqueue_present_completion(&mut self, _event: CompletedPresentEvent, _dst_host_xid: u32) {
        // no-op
    }

    /// Stage 5 Task 6.1: drain entries whose cow_batch fence has
    /// signalled. The backend retains the Arc-pinned wake handle keyed by
    /// `present_id` until core calls
    /// [`Backend::signal_present_wake`] at the target vblank
    /// (vblank-paced completion, Task 4/7). Caller is responsible for
    /// X11 event fan-out + `state.sync_fences` bookkeeping based on
    /// the returned `PresentWake` variant. Default impl returns empty
    /// so non-v2 backends opt out.
    fn drain_completed_present_events(&mut self) -> Vec<CompletedPresentEvent> {
        Vec::new()
    }

    /// Direct buffers idled by a replacement flip or composed unflip. These
    /// events emit IdleNotify and release their wake, but must not emit a
    /// second CompleteNotify.
    fn drain_retired_present_idle_events(&mut self) -> Vec<CompletedPresentEvent> {
        Vec::new()
    }

    /// Release the pinned wake primitive for a previously drained completion.
    /// Core calls this once the display MSC has reached the request's target,
    /// or during teardown. The backend triggers a retained xshmfence or
    /// fallback syncobj host signal; a syncobj point carrying an already-
    /// published GPU fence only drops its lifetime pin. Unknown / already-
    /// released ids are a no-op. Default no-op so non-v2 backends opt out.
    fn signal_present_wake(&mut self, _present_id: u64) {}

    /// Latest general kernel `(msc, ust_micros)` sample. Drives deferred
    /// `PresentNotifyMSC` completions; KMS updates it from pageflip
    /// retirements and standalone sequence events. Default `(0, 0)` for
    /// backends without real vblanks.
    fn present_get_ust_msc(&self, _crtc_id: u32) -> (u64, u64) {
        (0, 0)
    }

    /// Latest display-clock sample eligible to release a paced Pixmap
    /// completion. KMS distinguishes pageflip retirements from standalone
    /// sequence events; other backends preserve their existing clock.
    fn present_get_completion_clock(&self, crtc_id: u32) -> PresentClockSample {
        let (msc, ust) = self.present_get_ust_msc(crtc_id);
        PresentClockSample {
            msc,
            ust,
            source: PresentClockSource::BackendVblank,
        }
    }

    /// Arm a one-shot kernel vblank event so the run loop's Present clock
    /// keeps advancing while `PresentNotifyMSC` requests are parked but
    /// nothing is flipping (a full-screen compositor produces no pageflips
    /// when idle → MSC never advances → its frame clock deadlocks). Mirrors
    /// Xorg `ms_present_queue_vblank`.
    ///
    /// `target_mscs` are the parked requests' target MSC values (from
    /// `present_pending_msc`). KMS backends dedup against an internal
    /// per-CRTC armed-target map so calling this every run-loop iteration is
    /// safe (no refire storm), pre-gate on scanout permission, and clear the
    /// armed map when scanout is disallowed (master loss drops queued
    /// sequences). Returns the count of CRTCs newly armed; `0` covers the
    /// "nothing pending" / "scanout disallowed" / "already armed" /
    /// "unsupported kernel" cases — callers must not treat zero as an error.
    ///
    /// Default `Ok(0)` keeps backends without real vblanks (`HostX11`,
    /// `Recording`) opted out — they flush parked notifies synchronously.
    fn arm_idle_vblanks(&mut self, _crtc_id: u32, _target_mscs: &[u64]) -> std::io::Result<usize> {
        Ok(0)
    }

    /// Arm a sequence event solely as an idle fallback for parked Pixmap
    /// completions. Unlike NotifyMSC arming, KMS suppresses this while a flip
    /// or visible compose work is pending.
    fn arm_present_completion_idle_vblanks(
        &mut self,
        _crtc_id: u32,
        _target_mscs: &[u64],
    ) -> std::io::Result<usize> {
        Ok(0)
    }

    // ──────────────────────────────────────────────────────────────
    // GLX_EXT_texture_from_pixmap export-lifetime management
    // ──────────────────────────────────────────────────────────────

    /// Increment the GLX-consumer refcount on the exported backing for
    /// `host_xid`. Called when `glXCreatePixmap` (CREATE_PIXMAP) records
    /// a new `GlxDrawable` that wraps an X pixmap. The KMS backend
    /// (`KmsBackend`) routes this to `acquire_glx_pixmap_export` which
    /// calls `ensure_exported_entry` (takes the one-time lifetime ref)
    /// and increments `glx_refs`. Non-KMS backends (host-X11,
    /// `RecordingBackend`) keep the default no-op.
    fn acquire_glx_pixmap_export(&mut self, _host_xid: u32) {
        // no-op for backends without GLX-TFP export tracking
    }

    /// Decrement the GLX-consumer refcount on the exported backing for
    /// `host_xid` and tear it down when `glx_refs` reaches 0. Called
    /// from three sites: `glXDestroyPixmap`, the `DESTROY_PIXMAP`
    /// catch-all, and the per-client disconnect cleanup. Non-KMS backends
    /// keep the default no-op.
    fn release_glx_pixmap_export(&mut self, _host_xid: u32) {
        // no-op for backends without GLX-TFP export tracking
    }

    /// A client fully disconnected. Backends holding per-client transient
    /// state (e.g. the root front-buffer overlay) drop that client's
    /// contribution here. Default no-op.
    fn client_disconnected(&mut self, _client_id: yserver_protocol::x11::ClientId) {}

    /// Retire state held by the old input session immediately before a
    /// server-generation reset destroys its clients and replaces its XI
    /// registry. Backends whose input state lives entirely in `ServerState`
    /// need no extra work; stateful backends can route releases while the old
    /// facets and resources are still present. Default no-op.
    fn reset_input_session(&mut self, _old_state: &mut ServerState) {}

    /// GLX-TFP Task 3.5: promote the backing for `host_xid` to
    /// dma-buf-exportable storage (idempotent) WITHOUT touching the
    /// lifetime refcount (`glx_refs`) or allocating/exporting a dmabuf fd.
    ///
    /// Called from the indirect-context `glXBindTexImageEXT` path. The
    /// GLXPixmap's create-time lifetime ref (taken by
    /// `acquire_glx_pixmap_export` at `glXCreatePixmap`) already keeps the
    /// backing alive until `glXDestroyPixmap`; bind only needs the storage
    /// promoted so indirect sampling reads live content. Crucially this is
    /// SEPARATE from the lifetime refcount: compositors call
    /// `BindTexImageEXT` repeatedly (per-frame / on damage, with implicit
    /// rebind), so coupling it to `glx_refs` would leak the backing.
    ///
    /// Returns `true` if the backing is exportable after the call. The KMS
    /// backend (`KmsBackend`) routes this to the engine's idempotent
    /// `promote_drawable_exportable` (its `is_exportable()` check
    /// short-circuits a no-op rebind). Non-KMS / `RecordingBackend` default
    /// to `false`.
    fn promote_pixmap_exportable(&mut self, _host_xid: u32) -> bool {
        false
    }

    // ──────────────────────────────────────────────────────────────
    // Other extensions
    // ──────────────────────────────────────────────────────────────

    /// `intern_atom` interns an atom name into the server's atom table
    /// and returns its id. Used to populate `VirtualModNames` in the
    /// XKB GetNames reply (the core loop owns the atom table; the
    /// backend builds the reply, so the interner is threaded through).
    fn xkb_proxy(
        &mut self,
        origin: Option<OriginContext>,
        minor: u8,
        body: &[u8],
        intern_atom: &mut dyn FnMut(&str) -> u32,
    ) -> io::Result<Option<Vec<u8>>>;

    /// An XKB Set* request (`minor`, `body` after the 4-byte header) on the
    /// backend's keyboard description, as Xorg's handler does it;
    /// `client_is_ancient` = the client asked XkbUseExtension for 0.65;
    /// `atom_name` resolves an atom of the request (`None`: not a valid
    /// atom, Xorg's `!ValidAtom`; atoms live in the core loop). `None`
    /// when this backend doesn't implement `minor`: the request is accepted
    /// and does nothing.
    fn xkb_set(
        &mut self,
        _minor: u8,
        _body: &[u8],
        _client_is_ancient: bool,
        _atom_name: &dyn Fn(u32) -> Option<String>,
    ) -> Option<XkbSetOutcome> {
        None
    }

    /// Load a multi-group keymap from an XKB `symbols` component string
    /// (e.g. "pc+us+de:2+us:3+inet(evdev)"). Default: backends without a real
    /// keymap can't load → `Failed`.
    fn load_keymap_by_components(&mut self, _symbols: &str) -> KeymapLoad {
        KeymapLoad::Failed
    }

    /// Handle `XkbGetKbdByName` (XKB minor 23). Parses the request `body`
    /// (deviceSpec, want, need, load flag, component-name strings), loads the
    /// requested multi-group keymap when `load` is set, and assembles the full
    /// nested-block reply (header + embedded component replies). Returns the
    /// reply bytes plus, when a load succeeded, the `XkbNewKeyboardInfo` the
    /// core loop must broadcast as `XkbNewKeyboardNotify` to every client.
    ///
    /// The interner is threaded through (atoms live in the core loop) exactly
    /// as for `xkb_proxy`. Default: backends without a real keymap can't build
    /// a meaningful reply → `None`, leaving the proxy's minimal-reply fallback.
    fn xkb_get_kbd_by_name(
        &mut self,
        _body: &[u8],
        _intern_atom: &mut dyn FnMut(&str) -> u32,
    ) -> Option<(Vec<u8>, Option<XkbNewKeyboardInfo>)> {
        None
    }

    /// XFIXES `ChangeCursor` / `ChangeCursorByName` (Xorg `ReplaceCursor`):
    /// every place that displays host cursor `old_host_xid` — window cursor
    /// attributes, the root's default, an active grab's cursor — now uses
    /// `new_host_xid`, and the sprite refreshes if it showed the old one.
    /// The core resolves names and cursor ids; the backend only ever sees
    /// host handles.
    fn replace_cursor(
        &mut self,
        origin: Option<OriginContext>,
        old_host_xid: u32,
        new_host_xid: u32,
    ) -> io::Result<()>;

    /// XFIXES `HideCursor` / `ShowCursor`: blank (`true`) or restore
    /// (`false`) the sprite while leaving the effective cursor, and so
    /// `GetCursorImage` and `CursorNotify`, unchanged. The core only calls
    /// this on the edges: the first hide by any client and the last show.
    /// Default no-op for backends that draw no sprite of their own.
    fn set_cursor_hidden(&mut self, _hidden: bool) {}

    /// Whether the cursor the user sees shows nothing: the `None` cursor,
    /// XFIXES `HideCursor`, or a cursor whose every pixel is transparent.
    /// Rootless mode's pointer lock reads it (`rootless/lock.rs`).
    fn displayed_cursor_hidden(&self) -> bool {
        false
    }

    /// Take the pending "the effective cursor changed" report, if the sprite
    /// switched to a different cursor since the last call. Drained by the
    /// core after every request and loop iteration to send XFIXES
    /// `CursorNotify`. Default `None` for backends that track no sprite.
    fn take_displayed_cursor_change(&mut self) -> Option<DisplayedCursor> {
        None
    }

    /// Stage 5 unblock — XFIXES `GetCursorImage` data source for the
    /// active on-screen cursor. Returns the straight-alpha BGRA
    /// pixels + dimensions + hotspot + monotonic serial of the
    /// currently-effective cursor, plus the pointer position. `None`
    /// when no cursor is registered (test fixtures, pre-init).
    ///
    /// Default returns `None` — pre-Stage-5 backends (`ynest`,
    /// `RecordingBackend`) don't track per-cursor records.
    fn get_active_cursor_image(&self) -> Option<ActiveCursorImage> {
        None
    }

    /// Mirror a window's SHAPE region to the backend's projection of the
    /// core resource tree. The `rects` argument carries shape *presence*
    /// explicitly so the backend never collapses two distinct states into
    /// one (the DRIFT 1 root cause — see
    /// docs/superpowers/findings/2026-06-18-pointer-stacking-dual-authority-diagnosis.md):
    /// - `None` — the window has **no** client shape of this kind (unset).
    ///   The backend drops any entry; the effective region is the live
    ///   window geometry (full window). Load-bearing for the unshaped /
    ///   multi-monitor COW case.
    /// - `Some(&[])` — an **explicit empty** region: click-through for
    ///   input, drawn-as-nothing for bounding. Distinct from unset.
    /// - `Some(rects)` — the concrete region.
    fn set_shape_rectangles(
        &mut self,
        origin: Option<OriginContext>,
        host_xid: u32,
        kind: u8,
        rects: Option<&[xfixes::RegionRect]>,
    ) -> io::Result<()>;

    // ──────────────────────────────────────────────────────────────
    // Misc
    // ──────────────────────────────────────────────────────────────

    fn warp_pointer(
        &mut self,
        origin: Option<OriginContext>,
        dst_host_xid: u32,
        dst_x: i16,
        dst_y: i16,
    ) -> io::Result<()>;

    /// Move the logical pointer to root-absolute coordinates,
    /// generating motion/crossing events exactly as if the user had
    /// instantaneously moved the pointer there (X11 §WarpPointer).
    /// The handler resolves the destination window to root coords
    /// (only `ServerState` knows window positions) and calls this
    /// alongside [`Backend::warp_pointer`]. Backends that forward
    /// WarpPointer to a host server keep the default no-op — the host
    /// echoes the resulting motion back as input events. The KMS
    /// backend implements it through its absolute-motion input path,
    /// which updates the tracked cursor and fans out the events.
    /// Without this, WarpPointer was a silent no-op on KMS and every
    /// xts5 event-delivery test (Xlib11 ButtonPress/MotionNotify/…)
    /// pressed buttons at the never-moved pointer position, missing
    /// its test window ("Expected event not received" en masse).
    fn warp_pointer_root(&mut self, _state: &mut ServerState, _x: i32, _y: i32) {}

    /// The window tree changed under a pointer that did not move: a map,
    /// unmap, configure, restack, reparent, shape change or a destroy (called
    /// before the dying windows leave the tree). Re-resolve the window under
    /// the pointer and fan out the crossings within the request, as Xorg's
    /// `WindowsRestructured` does (`dix/events.c:3269`). Default no-op: a
    /// host-forwarding backend gets these crossings from the host.
    fn windows_restructured(&mut self, _state: &mut ServerState) {}

    /// After the server moved the pointer on its own (XTEST fake motion),
    /// hand the new position to backends that keep a producer-side pointer
    /// position, so the next real motion continues from there. KMS integrates
    /// physical relative deltas from its current cursor and needs no resync.
    /// Default no-op: host-forwarding backends get their position from the
    /// host.
    fn resync_input_position(&mut self) {}

    fn query_pointer(&mut self, origin: Option<OriginContext>) -> io::Result<PointerPosition>;

    fn list_fonts_proxy(
        &mut self,
        origin: Option<OriginContext>,
        max_names: u16,
        pattern: &str,
    ) -> io::Result<Vec<u8>>;

    /// `intern_atom` lets the backend attach font properties whose
    /// values are atoms — most importantly `FONT` (XA_FONT=18)
    /// carrying the resolved XLFD name. libX11's `XCreateFontSet`
    /// resolves non-XLFD base names ("fixed") EXCLUSIVELY through the
    /// first reply's FONT property (`omGeneric.c get_prop_name` →
    /// `XGetFontProperty(fs, XA_FONT)` + `XGetAtomName`); without it
    /// the locale charset reports missing and the fontset is NULL.
    fn list_fonts_with_info_proxy(
        &mut self,
        origin: Option<OriginContext>,
        max_names: u16,
        pattern: &str,
        intern_atom: &mut dyn FnMut(&str) -> u32,
    ) -> io::Result<Vec<Vec<u8>>>;

    fn get_atom_name(
        &mut self,
        origin: Option<OriginContext>,
        atom: u32,
    ) -> io::Result<Option<String>>;

    fn get_keyboard_mapping(
        &mut self,
        origin: Option<OriginContext>,
        first_keycode: u8,
        count: u8,
    ) -> io::Result<(u8, Vec<u32>)>;

    fn get_modifier_mapping(&mut self, origin: Option<OriginContext>) -> io::Result<(u8, Vec<u8>)>;

    /// Apply `ChangeKeyboardMapping` to the backend's XKB keymap as Xorg's
    /// `XkbApplyMappingChange` does. `None` = no XKB keymap here; the core
    /// loop stores the rows itself (`ServerState::keymap_overrides`).
    fn change_keyboard_mapping(
        &mut self,
        _first_keycode: u8,
        _keysyms_per_keycode: u8,
        _keysyms: &[u32],
    ) -> Option<KeyboardMappingChange> {
        None
    }

    /// Apply `SetModifierMapping` (or XI `SetDeviceModifierMapping`) to the
    /// backend's XKB keymap: `modmap[kc]` is the real modifier of each
    /// keycode (Xorg `build_modmap_from_modkeymap`; one bit at most, already
    /// validated, MappingBusy already refused by the core loop). `None` = no
    /// XKB keymap here; the core loop stores the core map in
    /// `ServerState::modifier_mapping_override` and the XI1 map in
    /// `ServerState::xi1_modifier_map`.
    /// This must stay paired with `owns_modifier_mapping`: `Some` claims the shared XKB map.
    fn set_modifier_mapping(&mut self, _modmap: &[u8; 256]) -> Option<KeyboardMappingChange> {
        None
    }

    /// Whether [`set_modifier_mapping`](Self::set_modifier_mapping) writes
    /// the shared modifier map instead of leaving it to the core loop.
    fn owns_modifier_mapping(&self) -> bool {
        false
    }

    /// Per-key auto-repeat bits (keycode N → byte N>>3, bit N&7) the
    /// backend's XKB keymap derives, which seed the core per-key repeat at
    /// startup as Xorg's `XkbFinishInit` does. `None` = no keymap: keep
    /// Xorg's `DEFAULT_AUTOREPEATS`.
    fn keymap_auto_repeats(&self) -> Option<[u8; 32]> {
        None
    }

    /// `(numGroups, enabledControls)` of the backend's XKB keyboard, as its
    /// GetControls reply carries them, for the `XkbControlsNotify` the core
    /// loop sends. `None` = no XKB keymap here.
    fn xkb_controls_base(&self) -> Option<(u8, u32)> {
        None
    }

    /// RANDR per-output identity for the read-only output properties
    /// `EDID` / `EDID_DATA` / `ConnectorType`: returns `(raw EDID blob,
    /// ConnectorType name)` for the given RANDR output id, or `None`
    /// when the backend has no identity for it (default). Only real KMS
    /// outputs carry EDID; nested/host/test backends return `None`, so
    /// their outputs advertise no properties (matching prior behavior).
    fn output_identity(&self, _output_id: u32) -> Option<(Vec<u8>, String)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::BackendFdKind;

    #[test]
    fn completion_kinds_are_distinct_from_existing_kinds() {
        // Sanity: completion variants exist and aren't accidentally aliased
        // to established backend sources or each other.
        assert_ne!(BackendFdKind::PresentCompletion, BackendFdKind::Libinput);
        assert_ne!(BackendFdKind::PresentCompletion, BackendFdKind::Drm);
        assert_ne!(BackendFdKind::PresentCompletion, BackendFdKind::HostX11);
        assert_ne!(BackendFdKind::DrmHotplug, BackendFdKind::Drm);
        assert_ne!(BackendFdKind::DrmHotplug, BackendFdKind::Libinput);
        assert_ne!(BackendFdKind::DrmHotplug, BackendFdKind::HostX11);
        assert_ne!(BackendFdKind::DrmHotplug, BackendFdKind::PresentCompletion);
        assert_ne!(
            BackendFdKind::ScanoutRenderCompletion,
            BackendFdKind::PresentCompletion
        );
        assert_ne!(BackendFdKind::ScanoutRenderCompletion, BackendFdKind::Drm);
        assert_ne!(
            BackendFdKind::ScanoutRenderCompletion,
            BackendFdKind::DrmHotplug
        );
    }
}

// Compile-time assertion that `Backend` is object-safe — the core loop
// dispatches through `&mut dyn Backend` (`run_core`). No `Send`/`Sync`
// assertion: the backend is owned on the single core-loop thread and
// never crosses a thread boundary (issue #86).
const _: fn() = || {
    fn assert_obj_safe(_: &dyn Backend) {}
    let _ = assert_obj_safe;
};

#[cfg(test)]
mod present_completion_trait_tests {
    use super::*;

    // Use the existing RecordingBackend to verify default trait impls
    // compile + behave as expected.

    #[test]
    fn default_drain_completed_present_events_returns_empty() {
        let mut backend = crate::backend::recording::RecordingBackend::new();
        let events = backend.drain_completed_present_events();
        assert!(events.is_empty());
    }

    #[test]
    fn default_enqueue_present_completion_is_noop() {
        let mut backend = crate::backend::recording::RecordingBackend::new();
        backend.enqueue_present_completion(
            CompletedPresentEvent {
                client_id: yserver_protocol::x11::ClientId(0),
                serial: 1,
                host_xid: 0,
                dst_host_xid: 0,
                options: 0,
                present_id: 0,
                window_generation: 0,
                crtc_id: 0,
                crtc_epoch: 0,
                msc_offset: 0,
                completion_clock: None,
                wake: PresentWake::Pixmap { idle_fence_xid: 0 },
                completion_mode: yserver_protocol::x11::present::COMPLETE_MODE_COPY,
                emit_idle: true,
            },
            /* dst_host_xid */ 0,
        );
        // No drain triggered; default impl swallows.
        assert!(backend.drain_completed_present_events().is_empty());
    }
}
