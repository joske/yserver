//! `RecordingBackend` — test double for the `Backend` trait. Records
//! every method call into a per-instance log so unit tests can assert
//! the exact host-side request sequence produced by a `nested.rs`
//! request-handler hot-path.
//!
//! Methods that the existing tests don't exercise are
//! `unimplemented!()` — calling them in a test fails loudly. Adding a
//! new test that drives one is the cheap path: implement the recorder
//! variant + impl block inline.
//!
//! The methods we DO implement are picked to cover the
//! CreateWindow → MapWindow → DestroyWindow lifecycle (Phase 3.6
//! invariant: every InputOutput sub-window goes through host
//! create/map/destroy) plus the helpers needed to make the lifecycle
//! tests run end-to-end (`window_id` so `nested::run` can resolve
//! ROOT_WINDOW's host xid; `set_container_background_pixel` because
//! `nested::handle_request`'s ChangeWindowAttributes path on
//! ROOT_WINDOW pokes the container).

use std::{
    collections::{HashSet, VecDeque},
    io,
    sync::Mutex,
};

use yserver_protocol::x11::{self, ClipRectangles, FontMetrics, ResourceId, glx, xfixes};

use crate::{
    backend::{
        AnyHandle, Backend, ClipState, CompletedPresentEvent, CrtcConfigApply, CrtcConfigToken,
        CursorHandle, DrawState, FillState, FontHandle, GlyphSetHandle, ModeSpec, OriginContext,
        PictureHandle, PixmapHandle, PresentScanoutCandidate, PresentSourceWait, WindowHandle,
    },
    host_x11::{HostSubwindowConfig, HostSubwindowVisual, HostXidMap, PointerPosition},
};

/// Records each method call. Variants are added on demand; tests
/// assert against `Vec<RecordedCall>` snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedCall {
    GetKeyboardMapping {
        first_keycode: u8,
        count: u8,
    },
    GetModifierMapping,
    /// The backend input-session cleanup hook ran at a generation boundary.
    ResetInputSession,
    /// A key event handed to `on_host_input`; `repeat` distinguishes
    /// `HostInputEvent::KeyRepeat` from device `HostInputEvent::Key`.
    HostKey {
        keycode: u8,
        pressed: bool,
        repeat: bool,
    },
    /// Pointer motion or a button handed to `on_host_input`; `button` 0 is
    /// a motion to `(x, y)`.
    HostPointer {
        x: i32,
        y: i32,
        button: u16,
        pressed: bool,
    },
    CreateSubwindow {
        parent: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        border_width: u16,
        background_pixel: Option<u32>,
        background_pixmap: Option<u32>,
    },
    DestroySubwindow(u32),
    MapSubwindow(u32),
    UnmapSubwindow(u32),
    RealizeWindowStorage(u32),
    /// `realize_window_storage` with the background paint inhibited.
    RealizeWindowStorageUnpainted(u32),
    /// `realize_window_storage` with the background paint left to the core.
    RealizeWindowStorageDeferred(u32),
    ReleaseWindowStorage(u32),
    FontPath,
    SetFontPath(Vec<String>),
    ListFontsProxy {
        max_names: u16,
        pattern: String,
    },
    ListFontsWithInfoProxy {
        max_names: u16,
        pattern: String,
    },
    ConfigureSubwindow {
        host_xid: u32,
        config: HostSubwindowConfig,
    },
    ReparentSubwindow {
        host_xid: u32,
        host_parent: u32,
        x: i16,
        y: i16,
    },
    ChangeSubwindowAttributes {
        host_xid: u32,
        value_mask: u32,
        values: Vec<u32>,
    },
    UpdateHostEventMask {
        host_xid: u32,
        mask: u32,
        enabled: bool,
    },
    RegisterTopLevel {
        nested_id: ResourceId,
        host_xid: u32,
    },
    RegisterSubwindow {
        nested_id: ResourceId,
        host_xid: u32,
    },
    UnregisterHostWindow(u32),
    /// `retire_overlay_window`: the COW's backend step of a destroy.
    RetireOverlayWindow,
    CreatePixmap {
        depth: u8,
        width: u16,
        height: u16,
    },
    FreePixmap(u32),
    SetContainerBackgroundPixel(u32),
    SetContainerBackgroundPixmap(u32),
    OpenFont(String),
    CloseFont(u32),
    Ping,
    XkbProxy {
        minor: u8,
    },
    XkbSet {
        minor: u8,
    },
    XkbGetKbdByName,
    SetModifierMapping,
    QueryPointer,
    ReleaseRedirectedBacking(u32),
    RetainBackingStorage(u32),
    DropBackingStorage(u32),
    ReprobeConnectors,
    SetLogicalScreenSize {
        width: u16,
        height: u16,
    },
    PaintWindowBorderRects {
        host_xid: u32,
        rects: Vec<yserver_protocol::x11::xfixes::RegionRect>,
    },
    ReallocateRedirectedBacking {
        host_window: u32,
        old: u32,
        width: u16,
        height: u16,
        depth: u8,
    },
    MoveSubwindowsForGravity {
        moves: Vec<(u32, i16, i16)>,
        carry_from: Option<u32>,
    },
    AllocateRedirectedBacking {
        host_window: u32,
        width: u16,
        height: u16,
        depth: u8,
    },
    SetWindowSceneParticipation {
        host_window: u32,
        participating: bool,
    },
    SetBackingSceneParticipation {
        backing: u32,
        participating: bool,
    },
    CopyArea {
        src_host_xid: u32,
        dst_host_xid: u32,
        src_x: i16,
        src_y: i16,
        dst_x: i16,
        dst_y: i16,
        width: u16,
        height: u16,
    },
    RenderCreatePicture {
        host_drawable: AnyHandle,
        host_pic: u32,
        value_mask: u32,
        values: Vec<u8>,
    },
    RenderChangePicture {
        host_pic: u32,
        body: Vec<u8>,
    },
    RenderCreateGlyphSet {
        ynest_format: u32,
    },
    RenderFreeGlyphSet {
        host_gs: u32,
    },
    RenderAddGlyphs {
        host_gs: u32,
        body_tail: Vec<u8>,
    },
    RenderFreeGlyphs {
        host_gs: u32,
        glyph_ids: Vec<u8>,
    },
    RenderCreateCursor {
        host_src_pic: u32,
        x: u16,
        y: u16,
    },
    CreateAnimCursor {
        frames: Vec<(u32, u32)>,
    },
    RenderCompositeGlyphs {
        minor: u8,
        op: u8,
        host_src: u32,
        host_dst: u32,
        mask_fmt: u32,
        host_gs: u32,
        src_x: i16,
        src_y: i16,
        items: Vec<u8>,
        x_off: i16,
        y_off: i16,
    },
    RenderFreePicture {
        host_pic: u32,
    },
    RenderComposite {
        host_src: u32,
        host_dst: u32,
    },
    RenderFillRectangles {
        host_dst: u32,
    },
    RenderFormatForYnestId {
        format: u32,
    },
    RenderTrapezoids {
        host_src: u32,
        host_dst: u32,
    },
    RenderTriangles {
        minor: u8,
        host_src: u32,
        host_dst: u32,
    },
    RenderCreateSolidFill {
        color: [u8; 8],
    },
    RenderCreateLinearGradient {
        picture: Option<u32>,
    },
    RenderCreateRadialGradient {
        picture: Option<u32>,
    },
    RenderSetPictureClipRectangles {
        host_pic: u32,
    },
    RenderSetPictureFilter {
        host_pic: u32,
    },
    RenderSetPictureTransform {
        host_pic: u32,
    },
    CopyPlane {
        src_host_xid: u32,
        dst_host_xid: u32,
        plane: u32,
    },
    PolyText8 {
        host_xid: u32,
        foreground: u32,
        body: Vec<u8>,
    },
    PaintWindowBackgroundRect {
        host_xid: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    },
    ReplaceCursor {
        old_host_xid: u32,
        new_host_xid: u32,
    },
    SetCursorHidden(bool),
    FreeCursor(u32),
    DefineCursor {
        host_window_xid: u32,
        cursor_host_xid: u32,
    },
    RecolorCursor {
        host_xid: u32,
        fore: (u16, u16, u16),
        back: (u16, u16, u16),
    },
    SetDpmsPower(u8),
    SetProviderOutputSource {
        provider: u32,
        source_provider: Option<u32>,
    },
    Dri3Open {
        drawable: u32,
    },
    Dri3ImportPixmap,
    Dri3ExportPixmapBuffers {
        host_xid: u32,
    },
    Dri3SupportedModifiers {
        window: u32,
    },
    Dri3FenceFromFd {
        fence: u32,
    },
    Dri3FdFromFence {
        fence: u32,
    },
    Dri3ImportSyncobj {
        syncobj: u32,
    },
    Dri3FreeSyncobj {
        syncobj: u32,
    },
    ApplyCrtcConfig {
        output_id: u32,
        connector: String,
        mode: Option<ModeSpec>,
        x: i32,
        y: i32,
    },
    CrtcGammaSize {
        crtc: u32,
    },
    GetCrtcGamma {
        crtc: u32,
    },
    /// GLX-TFP Task 3.4: `acquire_glx_pixmap_export(host_xid)` called.
    AcquireGlxPixmapExport(u32),
    /// GLX-TFP Task 3.4: `release_glx_pixmap_export(host_xid)` called.
    ReleaseGlxPixmapExport(u32),
    /// GLX-TFP Task 3.5: `promote_pixmap_exportable(host_xid)` called
    /// (the lightweight bind hook — does NOT touch the lifetime refcount).
    PromotePixmapExportable(u32),
    /// `set_shape_rectangles(host_xid, kind, rects)` called. `rects`
    /// captures shape *presence*: `None` = unset (backend drops the
    /// entry), `Some(0)` = explicit empty region (distinct from unset),
    /// `Some(n)` = a concrete region of `n` rects. The `None`-vs-`Some(0)`
    /// distinction is the DRIFT 1 fix — tests assert it directly.
    SetShapeRectangles {
        host_xid: u32,
        kind: u8,
        rects: Option<usize>,
    },
    /// `fill_rectangle(host_xid, foreground, x, y, w, h)` called —
    /// including via the trait's default `clear_area`, which is how the
    /// server-reset boundary repaints the root.
    FillRectangle {
        host_xid: u32,
        foreground: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    },
    ApplyClipState(ClipState),
    /// `poly_fill_rectangle(host_xid, ..)` called.
    PolyFillRectangle {
        host_xid: u32,
    },
    /// `poly_point(host_xid, ..)` called.
    PolyPoint {
        host_xid: u32,
    },
    PutImage {
        host_xid: u32,
        depth: u8,
        width: u16,
        height: u16,
        dst_x: i16,
        dst_y: i16,
    },
    /// Task 4: `mark_dirty()` called. Trait default is a no-op
    /// (`trait_def.rs:583`); recorded here so ordering tests (e.g. against
    /// `MaybeComposite`) can read it straight off the shared `calls` log.
    MarkDirty,
    /// `flush_before_damage_notify()` called before externally-observable
    /// damage output may drain.
    FlushBeforeDamageNotify,
    /// Task 4: `maybe_composite()` called. Trait default is a no-op
    /// (`trait_def.rs:603`); recorded so `run_iteration_tail` tests can
    /// assert it runs after the drain that feeds it.
    MaybeComposite,
    /// Task 4: `drain_completed_present_events()` called, before the
    /// queued completions (if any) are handed back.
    DrainCompletedPresentEvents,
    /// Task 4 fix-forward: `arm_present_completion_idle_vblanks()` called.
    /// Trait default is `Ok(0)` (`trait_def.rs:2117`); recorded so a test
    /// can pin this running strictly after `maybe_composite` (the KMS gate
    /// this arm hides behind only clears post-compose).
    ArmPresentCompletionIdleVblanks,
    /// `on_rootless_events()` called with a non-empty batch.
    RootlessEvents(Vec<crate::rootless::RootlessEvent>),
}

type GammaTriplet = (Vec<u16>, Vec<u16>, Vec<u16>);

/// Test double for `Backend`. Auto-allocates host xids from a private
/// counter so create-then-destroy round trips read back the same xid.
pub struct RecordingBackend {
    pub calls: Mutex<Vec<RecordedCall>>,
    pub(crate) sync_floating_keyboard_states_calls: usize,
    /// Count keymap writes so request tests can detect them before denial.
    pub change_keyboard_mapping_calls: usize,
    /// Number of `get_image` calls, kept separate from the general call log
    /// so tests can assert denied readbacks without changing existing log snapshots.
    pub get_image_calls: usize,
    /// Grab-cursor overrides, kept separate from the general call log so
    /// lifecycle tests can observe cursor teardown without changing snapshots.
    pub grab_cursor_calls: Vec<Option<u32>>,
    /// What `get_image` answers (a core GetImage reply: 32-byte header,
    /// then the image). `None` answers no image.
    pub get_image_reply: Option<Vec<u8>>,
    /// Queued "the sprite now shows this cursor" report handed out by
    /// `take_displayed_cursor_change`. Tests set it to stand in for a KMS
    /// sprite change.
    pub displayed_cursor_change: Option<crate::backend::DisplayedCursor>,
    /// Canned active cursor image returned by `get_active_cursor_image`.
    /// Defaults to `None`, matching backends without a sprite snapshot.
    pub active_cursor_image: Option<crate::backend::ActiveCursorImage>,
    /// Cursor handles retained by a test backend after `free_cursor`.
    pub alive_cursors: HashSet<u32>,
    /// What `displayed_cursor_hidden` answers.
    pub displayed_cursor_hidden: bool,
    next_handle: Mutex<u32>,
    fake_window_id: u32,
    fake_root_visual_xid: u32,
    /// Phase 6.3 Step 4: shared `host_xid → ResourceId` map exposed
    /// through `Backend::xid_map`. Tests inspect it via `Backend`'s
    /// trait surface.
    xid_map: HostXidMap,
    /// E3 liveness counter — incremented every time
    /// `on_page_flip_ready` is invoked.
    pub page_flip_count: std::sync::atomic::AtomicU32,
    /// Exact DRM fds delivered to `on_page_flip_ready`. Multi-device
    /// core-loop tests use this to verify same-kind poll sources remain
    /// distinguishable.
    pub page_flip_fds: Mutex<Vec<std::os::fd::RawFd>>,
    /// Number of copied-scanout render-completion readiness callbacks.
    pub scanout_render_completion_count: std::sync::atomic::AtomicU32,
    /// Stable test-owned fd inventory returned by `poll_fds`.
    poll_sources: Vec<(std::os::fd::RawFd, crate::backend::BackendFdKind)>,
    /// A host display connection's output, flushed as a rootless host's is.
    pub host_display_out: Option<HostDisplayOut>,
    /// Optional test notification sent after a DRM fd is dispatched,
    /// allowing a test thread to wait without timing-dependent sleeps.
    page_flip_ready_tx: Option<crossbeam_channel::Sender<std::os::fd::RawFd>>,
    /// Optional notification sent after copied-scanout completion dispatch.
    scanout_render_completion_tx: Option<crossbeam_channel::Sender<()>>,
    /// Counter — incremented every time `before_block` is invoked. Tests
    /// assert the core loop drives per-iteration reclamation even when no
    /// page-flip ever occurs (project_reclamation_starvation_leak).
    pub before_block_count: std::sync::atomic::AtomicU32,
    /// COW: whether the backend currently owns a materialized overlay.
    /// A plain bool, not a count — core owns the claim list. Plain
    /// `bool` not `AtomicBool` — `Backend` methods take `&mut self`, so
    /// the test thread already has exclusive access.
    pub cow_materialized: bool,
    /// Failure injection: `get_overlay_window` returns `Err` instead of
    /// materializing, so tests can drive the claim-rollback path.
    pub cow_materialize_fails: bool,
    /// Failure injection: `prepare_overlay_release` returns `Err` with the
    /// overlay left up, modelling `KmsBackend`'s
    /// `materialize_direct_shadow_for_unflip` failing.
    pub cow_teardown_fails: bool,
    /// `retire_overlay_window` defers, as `KmsBackend` does behind direct
    /// scanout: the COW stays materialized with `cow_release_deferred` set
    /// until a test clears it or `get_overlay_window` re-adopts it.
    pub cow_release_defers: bool,
    /// A retirement deferred by `cow_release_defers` is outstanding.
    pub cow_release_deferred: bool,
    /// Phase 2 (reparent reconciliation): lets tests opt in to
    /// claiming `supports_redirect_activation = true` so the
    /// production reconciliation block in `handle_reparent_window`
    /// (gated on the trait method) actually runs. Default `false`
    /// matches the trait default — v1 / host-X11 semantics.
    pub redirect_activation_supported: bool,
    /// Optional COMPOSITE opcode exposed to request-path tests that need to
    /// exercise `NameWindowPixmap` through the real dispatcher.
    composite_opcode: Option<u8>,
    /// KeyButMask returned by `query_pointer` (lets tests model a held
    /// pointer button — e.g. `Button1Mask = 0x0100` — so the
    /// XIQueryPointer reply's button state can be asserted).
    pub query_pointer_mask: u16,
    /// Root-relative coordinates returned by `query_pointer`; tests can
    /// seed a point over a child window for QueryPointer reply checks.
    pub query_pointer_position: (i16, i16),
    /// Toggled by tests that want to exercise the ynest path
    /// (kms_capable=false) — default true.
    pub dpms_capable: bool,
    /// Virtual-screen extent returned by `fb_dimensions()`. Settable
    /// (rather than a hardcoded constant) so a reset test can prove the
    /// new generation's root geometry was re-derived from the backend
    /// and not carried over from the destroyed state.
    pub fb_size: (u16, u16),
    /// RandR topology returned by `randr_outputs_and_modes()` /
    /// `randr_providers()`. Same reason: a generation boundary is only
    /// provably re-seeding if the value it comes back with is one the
    /// test put on the backend.
    pub randr_outputs: Vec<crate::randr::RandrOutput>,
    pub randr_modes: Vec<crate::randr::RandrMode>,
    pub randr_providers: Vec<crate::randr::RandrProvider>,
    /// Value returned by `glx_vendor_names()`. Defaults to the trait
    /// default (`glx::VENDOR_NAMES`, "mesa"); tests that need to prove
    /// a value actually flows through from the backend (rather than a
    /// coincidental default matching elsewhere) set it to something
    /// else first.
    pub glx_vendor_names: &'static str,
    /// Result returned by `picture_client_clip_rects`, including the
    /// distinction between an unavailable query and an unset clip.
    pub picture_client_clip_rects_result:
        Option<Option<Vec<yserver_protocol::x11::xfixes::RegionRect>>>,
    /// When set, `set_dpms_power` returns Err; tests assert the
    /// transition helper advances state anyway.
    pub dpms_set_returns_err: bool,
    /// Result controls for `set_provider_output_source`. Successful calls
    /// return `provider_output_source_changed`; an error kind takes
    /// precedence and lets request-layer tests pin protocol error mapping.
    pub provider_output_source_changed: bool,
    pub provider_output_source_error: Option<io::ErrorKind>,
    /// Test controls and observations for asynchronous CRTC configuration.
    /// `None` preserves the synchronous `apply_crtc_config` path.
    pub pending_crtc_config: Option<CrtcConfigToken>,
    /// When set, a synchronous `apply_crtc_config` reports a change and the
    /// following `refresh_randr_state_set_time` installs it into
    /// `state.randr`, carrying client-owned state as the KMS rebuild does.
    pub apply_crtc_configs: bool,
    /// [`Backend::programs_user_mode_timings`]. An applied user timing is
    /// reported as the KMS backend does: the programmed timing under a
    /// backend mode id, new unless the table already has that timing.
    pub program_user_mode_timings: bool,
    applied_crtc_config: Option<(u32, Option<ModeSpec>, i32, i32)>,
    pub ready_crtc_configs: Vec<CrtcConfigToken>,
    pub crtc_config_results:
        std::collections::HashMap<CrtcConfigToken, Result<bool, io::ErrorKind>>,
    pub finished_crtc_configs: Vec<CrtcConfigToken>,
    pub cancelled_crtc_configs: Vec<CrtcConfigToken>,
    /// When set, the next DRI3 export begins deferred under this token.
    pub pending_dri3_export: Option<crate::backend::Dri3ExportToken>,
    pub ready_dri3_exports: Vec<crate::backend::Dri3ExportToken>,
    pub finished_dri3_exports: Vec<crate::backend::Dri3ExportToken>,
    pub released_dri3_exports: Vec<crate::backend::Dri3ExportToken>,
    /// Deferred exports that finish with an error.
    pub failed_dri3_exports: Vec<crate::backend::Dri3ExportToken>,
    /// Startup input-probe model. Each inner `Vec` is one "dispatch
    /// round" the fake libinput would yield; `probe_input_devices`
    /// consumes the front round per iteration and seeds the registry,
    /// mirroring the KMS backend's bounded drain (stop after two
    /// consecutive empty rounds or `PROBE_MAX_ROUNDS`). Empty by
    /// default → the override is a no-op returning 0, matching the
    /// trait default for backends with no on-core libinput.
    pub probe_rounds: std::collections::VecDeque<Vec<crate::core_loop::DeviceInfo>>,
    /// Number of dispatch rounds `probe_input_devices` actually ran —
    /// lets tests assert the bounded loop terminated rather than
    /// spinning to the ceiling.
    pub probe_rounds_run: std::cell::Cell<usize>,
    /// Last `warp_pointer_root` call target; `None` if never called.
    /// Tests assert a screen shrink warps a stranded cursor into bounds.
    pub warped_to: Option<(i32, i32)>,
    /// In-memory per-RANDR-CRTC gamma LUT for unit tests (size 256).
    pub gamma: std::cell::RefCell<std::collections::HashMap<u32, GammaTriplet>>,
    /// The VidMode gamma table last handed to `set_vidmode_gamma`.
    pub vidmode_gamma: Option<crate::backend::gamma::VidModeGammaTable>,
    /// Active RMLVO `[rules, model, layout, variant, options]` returned by
    /// `current_xkb_rules_names`. `None` (the default) models a backend
    /// without a real keymap; tests that exercise `_XKB_RULES_NAMES`
    /// publishing set it via `with_xkb_rules_names`.
    pub xkb_rules_names: Option<[String; 5]>,
    /// Live XKB extension `(major opcode, first event, first error)` returned
    /// by `xkb_info`. `None` (the default) keeps XKB unavailable in tests
    /// that do not explicitly model a host XKB extension.
    pub xkb_info_result: Option<(u8, u8, u8)>,
    /// Give modifier-map tests a shared XKB keymap without enabling unrelated
    /// XKB request paths or events.
    modifier_mapping_xkb: bool,
    /// One scripted XKB Set* result returned by `xkb_set`, then consumed.
    pub xkb_set_outcome: Option<crate::backend::XkbSetOutcome>,
    /// Lit and defined XKB indicator masks returned by `xkb_indicators`.
    pub xkb_indicators_result: (u32, u32),
    /// Return value for `set_keymap_rmlvo`. `None` (the default) models
    /// a backend without a real keymap (matches the trait default);
    /// tests that need `apply_rules_names_change` to take its recompile
    /// branch set it via `with_keymap_rmlvo_result`.
    pub keymap_rmlvo_result: Option<(u8, u8)>,
    /// Return value for `xkb_get_kbd_by_name`, seeded via
    /// `with_kbd_by_name_result`. `None` (the default) matches the trait
    /// default for backends without a real keymap.
    pub kbd_by_name_result: Option<(Vec<u8>, Option<crate::backend::XkbNewKeyboardInfo>)>,
    /// Modifier state `(effective, base, latched, locked)` returned by
    /// `current_xkb_mods`. Tests set it to drive `XkbStateNotify` emission.
    pub xkb_mods: (u8, u8, u8, u8),
    /// Locked group returned by `current_group` for XKB state tests.
    pub locked_group: u8,
    per_client_flags_in_core: bool,
    /// Configurable region returned by RENDER paint methods so core
    /// tests can assert exact damage plumbing without a real backend.
    pub render_return_region: Vec<xfixes::RegionRect>,
    /// When true, `render_create_picture` cannot back the Picture (returns `Ok(None)`).
    pub render_create_picture_fails: bool,
    /// Test controls for the asynchronous Present source-wait bridge.
    pub present_source_wait: PresentSourceWait,
    pub present_syncobj_wait: PresentSourceWait,
    pub armed_present_syncobj_waits: Vec<(u32, u32, u64)>,
    pub ready_present_source_waits: Vec<u64>,
    pub finished_present_source_waits: Vec<u64>,
    /// DRI3 fence xids passed to `dri3_trigger_fence`, in call order, so
    /// teardown/lifecycle tests can assert idle-fence release.
    pub triggered_dri3_fences: Vec<u32>,
    /// Shared-memory fences (DRI3 FenceFromFD xshmfences) by xid, with
    /// their in-memory triggered state; tests flip it to model the client
    /// calling `xshmfence_trigger` / `xshmfence_reset` itself.
    pub shm_fences: std::collections::HashMap<u32, bool>,
    /// `(xid, triggered)` of each shared-memory fence `dri3_destroy_fence`
    /// unmapped, with its in-memory state at unmap time.
    pub destroyed_shm_fences: Vec<(u32, bool)>,
    /// `dri3_fence_from_fd` fails, as for a fd that isn't an xshmfence.
    pub refuse_fence_fds: bool,
    /// `(syncobj_xid, value)` passed to `dri3_signal_syncobj`, in call
    /// order — Task 8: lets a `PixmapSynced` supersession/copy-failure
    /// release be asserted the same way `triggered_dri3_fences` covers
    /// the `Pixmap` variant. Unlike the other Present recorders, the
    /// trait default for `dri3_signal_syncobj` returns `Err` (no real
    /// syncobj backing here), so this override also returns `Ok(())`.
    pub signalled_dri3_syncobjs: std::sync::Arc<std::sync::Mutex<Vec<(u32, u64)>>>,
    /// Identity-bearing DRI3 syncobj registry for wire-level lifetime tests.
    pub(crate) dri3_syncobj_owners: std::collections::HashMap<
        u32,
        (
            yserver_protocol::x11::ClientId,
            std::sync::Arc<RecordingSyncobjHandle>,
        ),
    >,
    /// DRI3 capability surface. Defaults to `Dri3Caps::unsupported()` and is
    /// a FIELD, not a hardcoded override: the existing
    /// `dri3_hidden_when_caps_unsupported` test (process_request.rs:37076)
    /// requires the DEFAULT RecordingBackend to stay unsupported (DRI3 absent
    /// from QueryExtension/ListExtensions). The syncobj conformance tests
    /// flip this to a (1, 4)/`syncobj: true` surface so the `IMPORT_SYNCOBJ` /
    /// `FREE_SYNCOBJ` handlers pass their `caps.syncobj` gate.
    pub(crate) dri3_caps: crate::backend::Dri3Caps,
    /// Live host-pixmap accounting: every xid handed out by
    /// [`Backend::create_pixmap`] that has not yet come back through
    /// [`Backend::free_pixmap`]. The call log alone cannot answer "does the
    /// backend still hold storage?" — a create with no matching free leaves
    /// no trace in it — so teardown tests assert against this set.
    pub live_pixmaps: std::collections::BTreeSet<u32>,
    /// Live GLX pixmap-export refcounts, keyed by host xid: incremented by
    /// `acquire_glx_pixmap_export`, decremented by
    /// `release_glx_pixmap_export`, entry dropped at zero. Mirrors the KMS
    /// backend's `glx_refs`, so an unreleased export is visible as a
    /// non-empty map rather than only as a missing call.
    pub glx_pixmap_exports: std::collections::BTreeMap<u32, u32>,
    /// `present_id`s passed to `signal_present_wake`, in call order, so
    /// vblank-pacing tests can assert the deferred wake fired.
    pub signalled_present_wakes: Vec<u64>,
    /// Completions returned (and drained) by `drain_completed_present_events`,
    /// so tests can drive the vblank-pacing park/fire path.
    pub completed_present_events_to_drain: Vec<CompletedPresentEvent>,
    pub retired_present_idle_events_to_drain: Vec<CompletedPresentEvent>,
    /// Monotonic counter backing `pin_present_source`'s returned tokens.
    next_present_source_pin: u64,
    /// `(pin_id, host_xid)` recorded by `pin_present_source`, in call
    /// order, so entry-pin lifecycle tests (Task 5 — unified pending
    /// store) can assert a pin was taken for the right source drawable.
    pub pinned_present_sources: Vec<(u64, u32)>,
    /// `pin_id`s passed to `release_present_source`, in call order, so
    /// tests can assert a pin is released exactly once (never leaked,
    /// never double-released).
    pub released_present_sources: Vec<u64>,
    /// Canned `(msc, ust)` returned by `present_get_ust_msc` (and, absent
    /// `present_completion_clock` below, `present_get_completion_clock`
    /// too via the trait default). Default `(0, 0)` matches a backend with
    /// no real vblank clock; tests that need `fire_due_present_completions`
    /// to actually sweep (its early-return guard bails whenever
    /// `clock.msc == 0`) set this to a nonzero MSC.
    pub present_ust_msc: (u64, u64),
    /// Per-CRTC overrides for `present_ust_msc`; missing domains fall back to
    /// the legacy scalar above so existing single-domain tests stay terse.
    pub present_ust_msc_by_crtc: std::collections::HashMap<u32, (u64, u64)>,
    /// Overrides `present_get_completion_clock` independently of
    /// `present_ust_msc`. `None` (default) falls back to the trait's
    /// derive-from-`present_get_ust_msc` behavior — the two clocks read
    /// identical unless a test sets this, which is what the one-clock-
    /// contract test (Task 7 Step 4 vii) needs: the general clock
    /// (`present_ust_msc`) ahead of a deliberately stale completion clock,
    /// to prove `classify_msc_due`'s caller reads the former only.
    pub present_completion_clock: Option<crate::backend::PresentClockSample>,
    /// Per-CRTC completion-clock overrides; missing domains fall back to the
    /// legacy scalar override/general clock.
    pub present_completion_clock_by_crtc:
        std::collections::HashMap<u32, crate::backend::PresentClockSample>,
    /// Task 7: canned return for `present_flip_in_flight`. Default `false`
    /// matches the trait default.
    pub present_flip_in_flight: bool,
    pub present_flip_in_flight_by_crtc: std::collections::HashMap<u32, bool>,
    /// Task 7: canned return for `present_display_idle`. Default `true`
    /// matches the trait default.
    pub present_display_idle: bool,
    pub present_display_idle_by_crtc: std::collections::HashMap<u32, bool>,
    pub present_crtc_clock_epoch_by_crtc: std::collections::HashMap<u32, u64>,
    /// Task 7: canned return for `present_absolute_vblank_arm_supported`.
    /// Default `false` matches the trait default.
    pub present_absolute_vblank_arm_supported: bool,
    pub present_absolute_vblank_arm_supported_by_crtc: std::collections::HashMap<u32, bool>,
    /// Task 7: canned return for `present_scanout_blackout`. Default
    /// `false` matches the trait default.
    pub present_scanout_blackout: bool,
    /// Controls what `arm_present_shared_wake` returns. `None` (default)
    /// mimics an available tagged next-vblank arm.
    pub arm_present_shared_wake_result: Option<Result<bool, io::ErrorKind>>,
    /// CRTC IDs passed to `arm_present_shared_wake`, in call order.
    pub armed_shared_wake_crtcs: Vec<u32>,
    /// Domain-qualified calls made by the two idle-arm paths.
    pub armed_idle_vblank_targets: Vec<(u32, Vec<u64>)>,
    pub armed_completion_idle_vblank_targets: Vec<(u32, Vec<u64>)>,
    pub arm_idle_vblanks_result: Option<Result<usize, io::ErrorKind>>,
    /// Task 8 (copy-failure reroute): when `true`, `copy_area` still
    /// records the call (so a test can see it was attempted) but returns
    /// `Err` instead of `Ok(())`, driving
    /// `execute_present_pixmap_copy_or_reroute`'s failure arm. Default
    /// `false` matches today's always-succeeds behavior.
    pub fail_copy_area: bool,
    /// When `true`, `fill_rectangle` records the call but returns `Err`.
    pub fail_fill_rectangle: bool,
    /// Failure injection for GLX pbuffer backing allocation tests.
    pub create_pixmap_fails: bool,
    /// Failure injection for the rollback path of MIT-SHM CreatePixmap.
    pub free_pixmap_fails: bool,
    /// The next `open_font` records its call and returns this error kind.
    /// Used to drive reset's fatal default-font reinstall boundary.
    pub fail_open_font: Option<io::ErrorKind>,
    /// Canned direct-Present result plus observed candidates. A successful
    /// result lets request-layer tests prove M2b bypasses Copy entirely.
    pub present_direct_result: bool,
    /// `reallocate_redirected_backing` fails (after recording the call).
    pub reallocate_fails: bool,
    pub present_direct_candidates: Vec<PresentScanoutCandidate>,
    /// `(event, dst_host_xid)` passed to `enqueue_present_completion`, in call order.
    pub enqueued_present_completions: Vec<(CompletedPresentEvent, u32)>,
    /// Adversarial-review fix (arm-before-scrap): when `Some(kind)`,
    /// `arm_present_syncobj_wait` still records the call but returns
    /// `Err(io::Error::from(kind))` instead of `Ok(present_syncobj_wait)`,
    /// letting a test drive the client-reachable failure of a
    /// successor's arm *after* supersession has already scrapped its
    /// covered victims. Default `None` matches today's always-succeeds
    /// behavior.
    pub arm_present_syncobj_wait_result: Option<std::io::ErrorKind>,
    /// Task 10 telemetry: incremented once per `note_present_skip` call —
    /// one per pending Present scrapped by same-target supersession.
    /// Lets a test assert exactly one call per victim.
    pub present_skip_count: u32,
    /// Source/change pairs passed to `start_device_config`, in call order.
    pub started_device_configs: Vec<(
        crate::xinput::InputSourceId,
        crate::xinput::libinput_props::DeviceConfigChange,
    )>,
    /// Shared cancellation handles passed with submitted input commands.
    pub device_config_cancel_tokens: Vec<crate::xinput::libinput_props::DeviceConfigCancelToken>,
    /// Results returned by successive `start_device_config` calls. Empty
    /// means each setting is confirmed synchronously.
    pub device_config_start_results: VecDeque<
        Result<
            crate::xinput::libinput_props::DeviceConfigStart,
            crate::xinput::libinput_props::DeviceConfigError,
        >,
    >,
    /// Whether this recording backend should exercise VT lifecycle dispatch.
    pub vt_switching_armed: bool,
    /// `on_platform_event` calls seen.
    pub platform_events: usize,
    /// The last `note_client_count`, shared so a test can watch a core
    /// loop running on another thread.
    pub client_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Returned by `glx_available`.
    pub glx_available: bool,
    /// Let request-path tests create a glyphset without a host renderer.
    pub render_create_glyphset_returns_handle: bool,
    /// Whether the test backend simulates queueing the input pause barrier.
    pub vt_release_pause_queued: bool,
    /// Set when the release has crossed the test backend's yield boundary.
    pub vt_release_finished: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Test probe: capture output already written when the VT release finishes.
    #[cfg(test)]
    pub vt_release_probe_client: Option<u32>,
    /// Whether the probe client had reply bytes written before release finished.
    #[cfg(test)]
    pub vt_release_wire_visible_before_finish: bool,
    /// Test probe: source whose config inventory value is sampled at release.
    #[cfg(test)]
    pub vt_release_probe_source: Option<crate::xinput::InputSourceId>,
    /// The probe source's inventory accel speed observed at release finish.
    #[cfg(test)]
    pub vt_release_inventory_accel_before_finish: Option<f32>,
}

impl Default for RecordingBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingBackend {
    pub fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            sync_floating_keyboard_states_calls: 0,
            change_keyboard_mapping_calls: 0,
            get_image_calls: 0,
            grab_cursor_calls: Vec::new(),
            get_image_reply: None,
            displayed_cursor_change: None,
            active_cursor_image: None,
            alive_cursors: HashSet::new(),
            displayed_cursor_hidden: false,
            next_handle: Mutex::new(0x0001_0000),
            fake_window_id: 0x0000_0100,
            fake_root_visual_xid: 0x0000_0021,
            xid_map: HostXidMap::new(),
            page_flip_count: std::sync::atomic::AtomicU32::new(0),
            page_flip_fds: Mutex::new(Vec::new()),
            scanout_render_completion_count: std::sync::atomic::AtomicU32::new(0),
            poll_sources: Vec::new(),
            host_display_out: None,
            page_flip_ready_tx: None,
            scanout_render_completion_tx: None,
            before_block_count: std::sync::atomic::AtomicU32::new(0),
            cow_materialized: false,
            cow_materialize_fails: false,
            cow_teardown_fails: false,
            cow_release_defers: false,
            cow_release_deferred: false,
            redirect_activation_supported: false,
            composite_opcode: None,
            query_pointer_mask: 0,
            query_pointer_position: (0, 0),
            dpms_capable: true,
            fb_size: (800, 600),
            randr_outputs: Vec::new(),
            randr_modes: Vec::new(),
            randr_providers: Vec::new(),
            glx_vendor_names: glx::VENDOR_NAMES,
            picture_client_clip_rects_result: None,
            dpms_set_returns_err: false,
            provider_output_source_changed: true,
            provider_output_source_error: None,
            pending_crtc_config: None,
            apply_crtc_configs: false,
            program_user_mode_timings: false,
            applied_crtc_config: None,
            ready_crtc_configs: Vec::new(),
            crtc_config_results: std::collections::HashMap::new(),
            finished_crtc_configs: Vec::new(),
            cancelled_crtc_configs: Vec::new(),
            pending_dri3_export: None,
            ready_dri3_exports: Vec::new(),
            finished_dri3_exports: Vec::new(),
            released_dri3_exports: Vec::new(),
            failed_dri3_exports: Vec::new(),
            probe_rounds: std::collections::VecDeque::new(),
            probe_rounds_run: std::cell::Cell::new(0),
            warped_to: None,
            gamma: std::cell::RefCell::new(std::collections::HashMap::new()),
            vidmode_gamma: None,
            xkb_rules_names: None,
            xkb_info_result: None,
            modifier_mapping_xkb: false,
            xkb_set_outcome: None,
            xkb_indicators_result: (0, 0),
            keymap_rmlvo_result: None,
            kbd_by_name_result: None,
            xkb_mods: (0, 0, 0, 0),
            locked_group: 0,
            per_client_flags_in_core: false,
            render_return_region: Vec::new(),
            render_create_picture_fails: false,
            present_source_wait: PresentSourceWait::Ready,
            present_syncobj_wait: PresentSourceWait::Ready,
            armed_present_syncobj_waits: Vec::new(),
            ready_present_source_waits: Vec::new(),
            finished_present_source_waits: Vec::new(),
            triggered_dri3_fences: Vec::new(),
            shm_fences: std::collections::HashMap::new(),
            destroyed_shm_fences: Vec::new(),
            refuse_fence_fds: false,
            signalled_dri3_syncobjs: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            dri3_syncobj_owners: std::collections::HashMap::new(),
            dri3_caps: crate::backend::Dri3Caps::unsupported(),
            live_pixmaps: std::collections::BTreeSet::new(),
            glx_pixmap_exports: std::collections::BTreeMap::new(),
            signalled_present_wakes: Vec::new(),
            completed_present_events_to_drain: Vec::new(),
            retired_present_idle_events_to_drain: Vec::new(),
            next_present_source_pin: 1,
            pinned_present_sources: Vec::new(),
            released_present_sources: Vec::new(),
            present_ust_msc: (0, 0),
            present_ust_msc_by_crtc: std::collections::HashMap::new(),
            present_completion_clock: None,
            present_completion_clock_by_crtc: std::collections::HashMap::new(),
            present_flip_in_flight: false,
            present_flip_in_flight_by_crtc: std::collections::HashMap::new(),
            present_display_idle: true,
            present_display_idle_by_crtc: std::collections::HashMap::new(),
            present_crtc_clock_epoch_by_crtc: std::collections::HashMap::new(),
            present_absolute_vblank_arm_supported: false,
            present_absolute_vblank_arm_supported_by_crtc: std::collections::HashMap::new(),
            present_scanout_blackout: false,
            arm_present_shared_wake_result: None,
            armed_shared_wake_crtcs: Vec::new(),
            armed_idle_vblank_targets: Vec::new(),
            armed_completion_idle_vblank_targets: Vec::new(),
            arm_idle_vblanks_result: None,
            fail_copy_area: false,
            fail_fill_rectangle: false,
            create_pixmap_fails: false,
            free_pixmap_fails: false,
            fail_open_font: None,
            present_direct_result: false,
            reallocate_fails: false,
            present_direct_candidates: Vec::new(),
            enqueued_present_completions: Vec::new(),
            arm_present_syncobj_wait_result: None,
            present_skip_count: 0,
            started_device_configs: Vec::new(),
            device_config_cancel_tokens: Vec::new(),
            device_config_start_results: VecDeque::new(),
            vt_switching_armed: false,
            platform_events: 0,
            client_count: std::sync::Arc::default(),
            glx_available: true,
            render_create_glyphset_returns_handle: false,
            vt_release_pause_queued: false,
            vt_release_finished: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(test)]
            vt_release_probe_client: None,
            #[cfg(test)]
            vt_release_wire_visible_before_finish: false,
            #[cfg(test)]
            vt_release_probe_source: None,
            #[cfg(test)]
            vt_release_inventory_accel_before_finish: None,
        }
    }

    /// Configure the backend-owned fds exposed to the core poller and a
    /// notification channel for observing DRM readiness dispatch.
    #[must_use]
    pub fn with_poll_sources(
        mut self,
        sources: Vec<(std::os::fd::RawFd, crate::backend::BackendFdKind)>,
        page_flip_ready_tx: crossbeam_channel::Sender<std::os::fd::RawFd>,
    ) -> Self {
        self.poll_sources = sources;
        self.page_flip_ready_tx = Some(page_flip_ready_tx);
        self
    }

    /// Configure a test notification for copied-scanout completion dispatch.
    #[must_use]
    pub fn with_scanout_render_completion_notification(
        mut self,
        tx: crossbeam_channel::Sender<()>,
    ) -> Self {
        self.scanout_render_completion_tx = Some(tx);
        self
    }

    /// Seed the RMLVO returned by `current_xkb_rules_names`, so a test
    /// can drive `_XKB_RULES_NAMES` publishing without a real keymap.
    #[must_use]
    pub fn with_xkb_rules_names(mut self, names: [String; 5]) -> Self {
        self.xkb_rules_names = Some(names);
        self
    }

    /// Seed the value `set_keymap_rmlvo` returns, so a test can drive
    /// `apply_rules_names_change` through its recompile branch without a
    /// real keymap backend.
    #[must_use]
    pub fn with_keymap_rmlvo_result(mut self, result: (u8, u8)) -> Self {
        self.keymap_rmlvo_result = Some(result);
        self
    }

    /// Seed the value `xkb_get_kbd_by_name` returns, so a test can drive
    /// `handle_xkb_request`'s minor==23 (XkbGetKbdByName) branch through
    /// its notify-fanout path without a real keymap backend.
    #[must_use]
    pub fn with_kbd_by_name_result(
        mut self,
        bytes: Vec<u8>,
        notify: Option<crate::backend::XkbNewKeyboardInfo>,
    ) -> Self {
        self.kbd_by_name_result = Some((bytes, notify));
        self
    }

    /// Route XKB PerClientFlags through the core implementation in tests.
    #[must_use]
    pub fn with_per_client_flags_in_core(mut self) -> Self {
        self.per_client_flags_in_core = true;
        self
    }

    /// Script the next XKB Set* outcome, allowing request-path tests to
    /// exercise `send_xkb_set_events` without a real keyboard backend.
    #[must_use]
    pub fn with_xkb_set_outcome(mut self, outcome: crate::backend::XkbSetOutcome) -> Self {
        self.xkb_set_outcome = Some(outcome);
        self
    }

    /// Model the paired shared XKB map hooks for modifier-map access tests.
    #[must_use]
    pub fn with_modifier_mapping_xkb(mut self) -> Self {
        self.modifier_mapping_xkb = true;
        self
    }

    /// Phase 2: opt in to claiming
    /// `supports_redirect_activation = true`. Used by tests that
    /// exercise the reparent-redirect-reconciliation path
    /// (`handle_reparent_window` gates its reconciliation block
    /// on `backend.supports_redirect_activation()`).
    #[must_use]
    pub fn with_redirect_activation(mut self) -> Self {
        self.redirect_activation_supported = true;
        self
    }

    /// Enable the host COMPOSITE capability for request-path tests.
    #[must_use]
    pub fn with_composite_support(mut self) -> Self {
        self.composite_opcode = Some(144);
        self
    }

    pub fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }

    fn record(&self, call: RecordedCall) {
        self.calls.lock().unwrap().push(call);
    }

    fn allocate_handle(&self) -> u32 {
        let mut n = self.next_handle.lock().unwrap();
        let h = *n;
        *n = n.wrapping_add(1);
        h
    }

    pub(crate) fn seed_dri3_syncobj_for_test(
        &mut self,
        xid: u32,
        owner: yserver_protocol::x11::ClientId,
    ) -> std::sync::Arc<dyn crate::backend::SyncobjHandle> {
        let handle = std::sync::Arc::new(RecordingSyncobjHandle {
            xid,
            signals: self.signalled_dri3_syncobjs.clone(),
        });
        self.dri3_syncobj_owners
            .insert(xid, (owner, handle.clone()));
        handle
    }
}

#[derive(Debug)]
pub(crate) struct RecordingSyncobjHandle {
    xid: u32,
    signals: std::sync::Arc<std::sync::Mutex<Vec<(u32, u64)>>>,
}

impl crate::backend::SyncobjHandle for RecordingSyncobjHandle {
    fn signal(&self, value: u64) -> std::io::Result<()> {
        self.signals.lock().unwrap().push((self.xid, value));
        Ok(())
    }
}

impl Backend for RecordingBackend {
    fn sync_floating_keyboard_states(&mut self, _state: &crate::server::ServerState) {
        self.sync_floating_keyboard_states_calls += 1;
    }

    fn set_grab_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        cursor_host_xid: Option<u32>,
    ) -> io::Result<()> {
        self.grab_cursor_calls.push(cursor_host_xid);
        Ok(())
    }

    fn displayed_cursor_hidden(&self) -> bool {
        self.displayed_cursor_hidden
    }

    // State accessors — return fixed sentinels so the call sites that
    // need a real number get a real number; record nothing.

    fn window_id(&self) -> u32 {
        self.fake_window_id
    }

    fn vt_switching_armed(&self) -> bool {
        self.vt_switching_armed
    }

    fn on_platform_event(&mut self, _state: &mut crate::server::ServerState) {
        self.platform_events += 1;
    }

    fn on_rootless_events(
        &mut self,
        _state: &crate::server::ServerState,
        events: &[crate::rootless::RootlessEvent],
    ) {
        self.record(RecordedCall::RootlessEvents(events.to_vec()));
    }

    fn note_client_count(&mut self, count: usize) {
        self.client_count
            .store(count, std::sync::atomic::Ordering::Release);
    }

    fn begin_vt_release(&mut self) -> bool {
        self.vt_release_pause_queued
    }

    fn finish_vt_release(
        &mut self,
        state: &mut crate::server::ServerState,
        input_inventory: &crate::core_loop::input_inventory::InputInventory,
    ) {
        #[cfg(test)]
        {
            self.vt_release_wire_visible_before_finish = self
                .vt_release_probe_client
                .and_then(|client_id| state.clients.get(&client_id))
                .and_then(|client| {
                    let writer = client.writer.lock().ok()?;
                    match &*writer {
                        crate::transport::Transport::Capture(bytes) => {
                            Some(!bytes.lock().ok()?.is_empty())
                        }
                        _ => None,
                    }
                })
                .unwrap_or(false);
            self.vt_release_inventory_accel_before_finish = self
                .vt_release_probe_source
                .and_then(|source| input_inventory.get(source))
                .map(|entry| entry.config.accel.current);
        }
        #[cfg(not(test))]
        let _ = (state, input_inventory);
        self.vt_release_finished
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn root_visual_xid(&self) -> u32 {
        self.fake_root_visual_xid
    }

    fn arm_present_source_wait(
        &mut self,
        _src_pixmap_host_xid: u32,
        _dst_window_host_xid: u32,
    ) -> std::io::Result<PresentSourceWait> {
        Ok(self.present_source_wait)
    }

    fn arm_present_syncobj_wait(
        &mut self,
        src_pixmap_host_xid: u32,
        _dst_window_host_xid: u32,
        acquire_syncobj: u32,
        acquire_value: u64,
    ) -> std::io::Result<PresentSourceWait> {
        self.armed_present_syncobj_waits.push((
            src_pixmap_host_xid,
            acquire_syncobj,
            acquire_value,
        ));
        if let Some(kind) = self.arm_present_syncobj_wait_result {
            return Err(std::io::Error::from(kind));
        }
        Ok(self.present_syncobj_wait)
    }

    fn drain_ready_present_source_waits(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.ready_present_source_waits)
    }

    fn finish_present_source_wait(&mut self, wait_id: u64) {
        self.finished_present_source_waits.push(wait_id);
    }

    fn pin_present_source(&mut self, host_xid: u32) -> Option<u64> {
        let pin_id = self.next_present_source_pin;
        self.next_present_source_pin += 1;
        self.pinned_present_sources.push((pin_id, host_xid));
        Some(pin_id)
    }

    fn release_present_source(&mut self, pin_id: u64) {
        self.released_present_sources.push(pin_id);
    }

    fn dri3_open(&mut self, drawable: u32) -> std::io::Result<crate::fd::OwnedFd> {
        self.record(RecordedCall::Dri3Open { drawable });
        Err(std::io::Error::other("DRI3 unsupported on this backend"))
    }

    fn dri3_import_pixmap(
        &mut self,
        _fd: crate::fd::OwnedFd,
        _width: u16,
        _height: u16,
        _stride: u32,
        _offset: u32,
        _modifier: crate::backend::Dri3ImportModifier,
        _depth: u8,
        _bpp: u8,
    ) -> std::io::Result<PixmapHandle> {
        self.record(RecordedCall::Dri3ImportPixmap);
        Err(std::io::Error::other(
            "DRI3 import unsupported on this backend",
        ))
    }

    fn dri3_supported_modifiers(&self, window: u32, _depth: u8, _bpp: u8) -> (Vec<u64>, Vec<u64>) {
        self.record(RecordedCall::Dri3SupportedModifiers { window });
        (vec![0], vec![0])
    }

    fn dri3_export_pixmap_buffers(
        &mut self,
        host_xid: u32,
    ) -> std::io::Result<crate::backend::Dri3PixmapExport> {
        self.record(RecordedCall::Dri3ExportPixmapBuffers { host_xid });
        Err(std::io::Error::other(
            "DRI3 BuffersFromPixmap unsupported on this backend",
        ))
    }

    fn dri3_fence_from_fd(
        &mut self,
        fence_xid: u32,
        _fd: crate::fd::OwnedFd,
    ) -> std::io::Result<()> {
        self.record(RecordedCall::Dri3FenceFromFd { fence: fence_xid });
        if self.refuse_fence_fds {
            return Err(std::io::Error::other("not an xshmfence"));
        }
        Ok(())
    }

    fn dri3_fd_from_fence(&mut self, fence_xid: u32) -> std::io::Result<crate::fd::OwnedFd> {
        self.record(RecordedCall::Dri3FdFromFence { fence: fence_xid });
        Err(std::io::Error::other("DRI3 FDFromFence unsupported"))
    }

    fn dri3_trigger_fence(&mut self, fence_xid: u32) -> std::io::Result<()> {
        self.triggered_dri3_fences.push(fence_xid);
        if let Some(triggered) = self.shm_fences.get_mut(&fence_xid) {
            *triggered = true;
        }
        Ok(())
    }

    fn dri3_fence_triggered(&self, fence_xid: u32) -> Option<bool> {
        self.shm_fences.get(&fence_xid).copied()
    }

    fn dri3_reset_fence(&mut self, fence_xid: u32) {
        if let Some(triggered) = self.shm_fences.get_mut(&fence_xid) {
            *triggered = false;
        }
    }

    fn dri3_destroy_fence(&mut self, fence_xid: u32) {
        if self.shm_fences.remove(&fence_xid).is_some() {
            self.destroyed_shm_fences.push((fence_xid, true));
        }
    }

    fn dri3_signal_syncobj(&mut self, syncobj_xid: u32, value: u64) -> std::io::Result<()> {
        let handle = self
            .dri3_syncobj_owners
            .get(&syncobj_xid)
            .map(|(_, handle)| handle.clone())
            .ok_or_else(|| std::io::Error::other("unknown recording syncobj"))?;
        crate::backend::SyncobjHandle::signal(handle.as_ref(), value)
    }

    fn dri3_capabilities(&self) -> crate::backend::Dri3Caps {
        self.dri3_caps
    }

    fn glx_available(&self) -> bool {
        self.glx_available
    }

    fn dri3_import_syncobj(
        &mut self,
        client_id: yserver_protocol::x11::ClientId,
        syncobj_xid: u32,
        _fd: std::os::fd::OwnedFd,
    ) -> std::io::Result<()> {
        self.record(RecordedCall::Dri3ImportSyncobj {
            syncobj: syncobj_xid,
        });
        if self.dri3_syncobj_owners.contains_key(&syncobj_xid) {
            return Err(std::io::Error::other(format!(
                "DRI3 ImportSyncobj: syncobj 0x{syncobj_xid:x} already imported"
            )));
        }
        let handle = std::sync::Arc::new(RecordingSyncobjHandle {
            xid: syncobj_xid,
            signals: self.signalled_dri3_syncobjs.clone(),
        });
        self.dri3_syncobj_owners
            .insert(syncobj_xid, (client_id, handle));
        Ok(())
    }

    fn dri3_free_syncobj(
        &mut self,
        client_id: yserver_protocol::x11::ClientId,
        syncobj_xid: u32,
    ) -> std::io::Result<()> {
        self.record(RecordedCall::Dri3FreeSyncobj {
            syncobj: syncobj_xid,
        });
        // Mirror the wire split Xorg gets from dixLookupResourceByType:
        // unknown -> BadValue (io::Error::other), not the owner -> BadAccess
        // (PermissionDenied). The handler maps the error kind to the code.
        let Some(owner) = self.dri3_syncobj_owners.get(&syncobj_xid) else {
            return Err(std::io::Error::other(format!(
                "DRI3 FreeSyncobj: unknown syncobj 0x{syncobj_xid:x}"
            )));
        };
        if owner.0 != client_id {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("DRI3 FreeSyncobj: 0x{syncobj_xid:x} owned by another client"),
            ));
        }
        self.dri3_syncobj_owners.remove(&syncobj_xid);
        Ok(())
    }

    fn dri3_syncobj_handle(
        &self,
        syncobj_xid: u32,
    ) -> Option<std::sync::Arc<dyn crate::backend::SyncobjHandle>> {
        self.dri3_syncobj_owners
            .get(&syncobj_xid)
            .map(|(_, handle)| handle.clone() as std::sync::Arc<dyn crate::backend::SyncobjHandle>)
    }

    fn dri3_syncobj_owned(
        &self,
        client_id: yserver_protocol::x11::ClientId,
        syncobj_xid: u32,
    ) -> bool {
        self.dri3_syncobj_owners
            .get(&syncobj_xid)
            .is_some_and(|(owner, _)| *owner == client_id)
    }

    fn start_device_config(
        &mut self,
        source: crate::xinput::InputSourceId,
        change: crate::xinput::libinput_props::DeviceConfigChange,
        cancel: crate::xinput::libinput_props::DeviceConfigCancelToken,
    ) -> Result<
        crate::xinput::libinput_props::DeviceConfigStart,
        crate::xinput::libinput_props::DeviceConfigError,
    > {
        self.started_device_configs.push((source, change));
        self.device_config_cancel_tokens.push(cancel);
        self.device_config_start_results.pop_front().unwrap_or(Ok(
            crate::xinput::libinput_props::DeviceConfigStart::Applied,
        ))
    }

    fn signal_present_wake(&mut self, present_id: u64) {
        self.signalled_present_wakes.push(present_id);
    }

    fn present_get_ust_msc(&self, crtc_id: u32) -> (u64, u64) {
        self.present_ust_msc_by_crtc
            .get(&crtc_id)
            .copied()
            .unwrap_or(self.present_ust_msc)
    }

    fn present_get_completion_clock(&self, crtc_id: u32) -> crate::backend::PresentClockSample {
        self.present_completion_clock_by_crtc
            .get(&crtc_id)
            .copied()
            .or(self.present_completion_clock)
            .unwrap_or_else(|| {
                let (msc, ust) = self.present_get_ust_msc(crtc_id);
                crate::backend::PresentClockSample {
                    msc,
                    ust,
                    source: crate::backend::PresentClockSource::BackendVblank,
                }
            })
    }

    fn present_flip_in_flight(&self, crtc_id: u32) -> bool {
        self.present_flip_in_flight_by_crtc
            .get(&crtc_id)
            .copied()
            .unwrap_or(self.present_flip_in_flight)
    }

    fn present_display_idle(&self, crtc_id: u32) -> bool {
        self.present_display_idle_by_crtc
            .get(&crtc_id)
            .copied()
            .unwrap_or(self.present_display_idle)
    }

    fn present_crtc_clock_epoch(&self, crtc_id: u32) -> u64 {
        self.present_crtc_clock_epoch_by_crtc
            .get(&crtc_id)
            .copied()
            .unwrap_or(0)
    }

    fn present_absolute_vblank_arm_supported(&self, crtc_id: u32) -> bool {
        self.present_absolute_vblank_arm_supported_by_crtc
            .get(&crtc_id)
            .copied()
            .unwrap_or(self.present_absolute_vblank_arm_supported)
    }

    fn arm_present_shared_wake(&mut self, crtc_id: u32) -> io::Result<bool> {
        self.armed_shared_wake_crtcs.push(crtc_id);
        match self.arm_present_shared_wake_result {
            None => Ok(true),
            Some(Ok(armed)) => Ok(armed),
            Some(Err(kind)) => Err(io::Error::from(kind)),
        }
    }

    fn present_scanout_blackout(&self) -> bool {
        self.present_scanout_blackout
    }

    fn drain_completed_present_events(&mut self) -> Vec<CompletedPresentEvent> {
        self.record(RecordedCall::DrainCompletedPresentEvents);
        std::mem::take(&mut self.completed_present_events_to_drain)
    }

    fn drain_retired_present_idle_events(&mut self) -> Vec<CompletedPresentEvent> {
        std::mem::take(&mut self.retired_present_idle_events_to_drain)
    }

    fn mark_dirty(&mut self) {
        self.record(RecordedCall::MarkDirty);
    }

    fn flush_before_damage_notify(&mut self) {
        self.record(RecordedCall::FlushBeforeDamageNotify);
    }

    fn note_present_skip(&mut self) {
        self.present_skip_count += 1;
    }

    fn enqueue_present_completion(&mut self, event: CompletedPresentEvent, dst_host_xid: u32) {
        self.enqueued_present_completions
            .push((event, dst_host_xid));
    }

    fn try_present_direct(
        &mut self,
        candidate: PresentScanoutCandidate,
        _event: CompletedPresentEvent,
    ) -> io::Result<bool> {
        self.present_direct_candidates.push(candidate);
        Ok(self.present_direct_result)
    }

    fn maybe_composite(&mut self) -> io::Result<()> {
        self.record(RecordedCall::MaybeComposite);
        Ok(())
    }

    fn arm_present_completion_idle_vblanks(
        &mut self,
        crtc_id: u32,
        target_mscs: &[u64],
    ) -> std::io::Result<usize> {
        self.armed_completion_idle_vblank_targets
            .push((crtc_id, target_mscs.to_vec()));
        self.record(RecordedCall::ArmPresentCompletionIdleVblanks);
        Ok(0)
    }

    fn arm_idle_vblanks(&mut self, crtc_id: u32, target_mscs: &[u64]) -> std::io::Result<usize> {
        self.armed_idle_vblank_targets
            .push((crtc_id, target_mscs.to_vec()));
        match self.arm_idle_vblanks_result {
            None => Ok(0),
            Some(Ok(n)) => Ok(n),
            Some(Err(kind)) => Err(std::io::Error::from(kind)),
        }
    }

    fn argb_visual_xid(&self) -> Option<u32> {
        None
    }

    fn argb_colormap_xid(&self) -> Option<u32> {
        None
    }

    fn fb_dimensions(&self) -> (u16, u16) {
        self.fb_size
    }

    fn randr_outputs_and_modes(
        &mut self,
    ) -> (Vec<crate::randr::RandrOutput>, Vec<crate::randr::RandrMode>) {
        (self.randr_outputs.clone(), self.randr_modes.clone())
    }

    fn reprobe_connectors(&mut self, _state: &mut crate::server::ServerState) -> io::Result<()> {
        self.record(RecordedCall::ReprobeConnectors);
        Ok(())
    }

    fn set_logical_screen_size(&mut self, width: u16, height: u16) -> io::Result<()> {
        self.record(RecordedCall::SetLogicalScreenSize { width, height });
        Ok(())
    }

    fn randr_providers(&mut self) -> Vec<crate::randr::RandrProvider> {
        self.randr_providers.clone()
    }

    fn render_opcode(&self) -> Option<u8> {
        None
    }

    fn xkb_opcode(&self) -> Option<u8> {
        self.xkb_info_result
            .map(|(major_opcode, _, _)| major_opcode)
    }

    fn xkb_info(&self) -> Option<(u8, u8, u8)> {
        self.xkb_info_result
    }

    fn xkb_per_client_flags_in_core(&self) -> bool {
        self.per_client_flags_in_core
    }

    fn set_locked_group(&mut self, group: u8) {
        self.locked_group = group;
    }

    fn current_group(&self) -> u8 {
        self.locked_group
    }

    fn set_locked_mods(&mut self, affect: u8, values: u8) {
        let (_, base, latched, locked) = self.xkb_mods;
        let locked = (locked & !affect) | values;
        self.xkb_mods = (base | latched | locked, base, latched, locked);
    }

    fn current_xkb_mods(&self) -> (u8, u8, u8, u8) {
        self.xkb_mods
    }

    fn xkb_indicators(&mut self) -> (u32, u32) {
        self.xkb_indicators_result
    }

    fn xkb_set(
        &mut self,
        minor: u8,
        _body: &[u8],
        _client_is_ancient: bool,
        _atom_name: &dyn Fn(u32) -> Option<String>,
    ) -> Option<crate::backend::XkbSetOutcome> {
        self.record(RecordedCall::XkbSet { minor });
        self.xkb_set_outcome.take()
    }

    fn current_xkb_rules_names(&self) -> Option<[String; 5]> {
        self.xkb_rules_names.clone()
    }

    fn set_keymap_rmlvo(
        &mut self,
        _rules: &str,
        _model: &str,
        _layout: &str,
        _variant: &str,
        _options: Option<&str>,
    ) -> Option<(u8, u8)> {
        self.keymap_rmlvo_result
    }

    fn xkb_get_kbd_by_name(
        &mut self,
        _body: &[u8],
        _intern_atom: &mut dyn FnMut(&str) -> u32,
    ) -> Option<(Vec<u8>, Option<crate::backend::XkbNewKeyboardInfo>)> {
        self.record(RecordedCall::XkbGetKbdByName);
        self.kbd_by_name_result.clone()
    }

    fn composite_opcode(&self) -> Option<u8> {
        self.composite_opcode
    }

    fn supports_redirect_activation(&self) -> bool {
        self.redirect_activation_supported
    }

    fn render_format_for_ynest_id(&self, ynest_fmt: u32) -> Option<u32> {
        self.record(RecordedCall::RenderFormatForYnestId { format: ynest_fmt });
        None
    }

    fn ping(&mut self, _origin: Option<OriginContext>) -> io::Result<()> {
        self.record(RecordedCall::Ping);
        Ok(())
    }

    fn reset_input_session(&mut self, _old_state: &mut crate::server::ServerState) {
        self.record(RecordedCall::ResetInputSession);
    }

    fn on_host_input(
        &mut self,
        _state: &mut crate::server::ServerState,
        ev: crate::core_loop::HostInputEvent,
    ) {
        use crate::core_loop::HostInputEvent;
        let (key, repeat) = match ev {
            HostInputEvent::Key(key) => (key, false),
            HostInputEvent::KeyRepeat(key) => (key, true),
            HostInputEvent::PointerMotion { x, y, .. } => {
                self.record(RecordedCall::HostPointer {
                    x,
                    y,
                    button: 0,
                    pressed: false,
                });
                return;
            }
            HostInputEvent::PointerButton {
                button, pressed, ..
            } => {
                self.record(RecordedCall::HostPointer {
                    x: 0,
                    y: 0,
                    button,
                    pressed,
                });
                return;
            }
            _ => return,
        };
        self.record(RecordedCall::HostKey {
            keycode: key.keycode,
            pressed: key.pressed,
            repeat,
        });
    }

    fn on_page_flip_ready(
        &mut self,
        _state: &mut crate::server::ServerState,
        drm_fd: std::os::fd::RawFd,
    ) {
        self.page_flip_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.page_flip_fds.lock().unwrap().push(drm_fd);
        if let Some(tx) = self.page_flip_ready_tx.as_ref() {
            let _ = tx.send(drm_fd);
        }
    }

    fn on_scanout_render_completion(&mut self, _state: &mut crate::server::ServerState) {
        self.scanout_render_completion_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(tx) = self.scanout_render_completion_tx.as_ref() {
            let _ = tx.send(());
        }
    }

    fn before_block(&mut self) {
        self.before_block_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(out) = self.host_display_out.as_mut() {
            out.flush();
        }
    }

    fn on_host_display_ready(&mut self, _state: &mut crate::server::ServerState) -> bool {
        if let Some(out) = self.host_display_out.as_mut() {
            out.flush();
        }
        true
    }

    fn host_display_wants_writable(&self) -> bool {
        self.host_display_out
            .as_ref()
            .is_some_and(|out| !out.pending.is_empty())
    }

    fn set_provider_output_source(
        &mut self,
        _state: &mut crate::server::ServerState,
        provider: u32,
        source_provider: Option<u32>,
    ) -> io::Result<bool> {
        self.record(RecordedCall::SetProviderOutputSource {
            provider,
            source_provider,
        });
        if let Some(kind) = self.provider_output_source_error {
            return Err(io::Error::from(kind));
        }
        Ok(self.provider_output_source_changed)
    }

    fn crtc_gamma_size(&self, crtc: u32) -> u16 {
        self.record(RecordedCall::CrtcGammaSize { crtc });
        256
    }

    fn programs_user_mode_timings(&self) -> bool {
        self.program_user_mode_timings
    }

    fn apply_crtc_config(
        &mut self,
        output_id: u32,
        connector: &str,
        mode: Option<ModeSpec>,
        x: i32,
        y: i32,
    ) -> io::Result<bool> {
        self.record(RecordedCall::ApplyCrtcConfig {
            output_id,
            connector: connector.to_string(),
            mode,
            x,
            y,
        });
        if self.apply_crtc_configs {
            self.applied_crtc_config = Some((output_id, mode, x, y));
        }
        Ok(self.apply_crtc_configs)
    }

    fn refresh_randr_state_set_time(
        &mut self,
        state: &mut crate::server::ServerState,
        set_time: u32,
    ) {
        let Some((output_id, mode, x, y)) = self.applied_crtc_config.take() else {
            return;
        };
        let prev = &state.randr;
        let mut outputs = prev.outputs.clone();
        let mut mode_table = prev.mode_table.clone();
        if let Some(output) = outputs.iter_mut().find(|o| o.output_id == output_id) {
            let resolved = mode.and_then(|m| match m.user_timing {
                Some(user) => {
                    let existing = mode_table.iter().find(|t| {
                        (t.width, t.height, t.timing)
                            == (user.width, user.height, Some(user.timing))
                    });
                    Some(existing.copied().unwrap_or_else(|| {
                        let programmed = crate::randr::RandrMode {
                            mode_id: mode_table.iter().map(|t| t.mode_id).max().unwrap_or(0) + 1,
                            width: user.width,
                            height: user.height,
                            vrefresh: m.vrefresh,
                            timing: Some(user.timing),
                        };
                        mode_table.push(programmed);
                        programmed
                    }))
                }
                None => prev
                    .mode_table
                    .iter()
                    .find(|t| {
                        output.mode_ids.contains(&t.mode_id)
                            && (t.width, t.height, t.vrefresh) == (m.width, m.height, m.vrefresh)
                    })
                    .copied(),
            });
            // An off KMS output reports mode 0 at 0,0 with no size.
            let (mode_id, width, height, vrefresh) =
                resolved.map_or((0, 0, 0, 0), |m| (m.mode_id, m.width, m.height, m.vrefresh));
            let (x, y) = if resolved.is_some() { (x, y) } else { (0, 0) };
            output.mode_id = mode_id;
            output.width = width;
            output.height = height;
            output.vrefresh = vrefresh;
            output.timing = resolved.and_then(|m| m.timing);
            output.x = i16::try_from(x).unwrap_or(i16::MAX);
            output.y = i16::try_from(y).unwrap_or(i16::MAX);
        }
        let screen = (
            prev.screen_width,
            prev.screen_height,
            prev.width_mm,
            prev.height_mm,
        );
        let transforms = prev.crtc_transforms();
        state.randr =
            crate::randr::RandrState::from_outputs_with_modes(set_time, outputs, mode_table);
        state.randr.restore_crtc_transforms(transforms);
        (
            state.randr.screen_width,
            state.randr.screen_height,
            state.randr.width_mm,
            state.randr.height_mm,
        ) = screen;
    }

    fn begin_crtc_config(
        &mut self,
        output_id: u32,
        connector: &str,
        mode: Option<ModeSpec>,
        x: i32,
        y: i32,
    ) -> io::Result<CrtcConfigApply> {
        let Some(token) = self.pending_crtc_config.take() else {
            return self
                .apply_crtc_config(output_id, connector, mode, x, y)
                .map(CrtcConfigApply::Applied);
        };
        self.record(RecordedCall::ApplyCrtcConfig {
            output_id,
            connector: connector.to_string(),
            mode,
            x,
            y,
        });
        Ok(CrtcConfigApply::Pending(token))
    }

    fn drain_ready_crtc_configs(&mut self) -> Vec<CrtcConfigToken> {
        std::mem::take(&mut self.ready_crtc_configs)
    }

    fn finish_crtc_config(&mut self, token: CrtcConfigToken) -> io::Result<bool> {
        self.finished_crtc_configs.push(token);
        self.crtc_config_results
            .remove(&token)
            .unwrap_or(Ok(false))
            .map_err(io::Error::from)
    }

    fn cancel_crtc_config(&mut self, token: CrtcConfigToken) {
        self.cancelled_crtc_configs.push(token);
        self.crtc_config_results.remove(&token);
    }

    fn dri3_begin_export_pixmap_buffers(
        &mut self,
        host_xid: u32,
    ) -> io::Result<crate::backend::Dri3ExportBegin> {
        match self.pending_dri3_export.take() {
            Some(token) => Ok(crate::backend::Dri3ExportBegin::Pending(token)),
            None => self
                .dri3_export_pixmap_buffers(host_xid)
                .map(crate::backend::Dri3ExportBegin::Ready),
        }
    }

    fn drain_ready_dri3_exports(&mut self) -> Vec<crate::backend::Dri3ExportToken> {
        std::mem::take(&mut self.ready_dri3_exports)
    }

    fn finish_dri3_export(
        &mut self,
        token: crate::backend::Dri3ExportToken,
    ) -> io::Result<crate::backend::Dri3PixmapExport> {
        self.finished_dri3_exports.push(token);
        if self.failed_dri3_exports.contains(&token) {
            return Err(io::Error::other("scripted deferred export failure"));
        }
        Ok(crate::backend::Dri3PixmapExport {
            size: 64 * 4 * 16,
            width: 64,
            height: 16,
            stride: 64 * 4,
            offset: 0,
            depth: 24,
            bpp: 32,
            modifier: 0,
            fd: std::fs::File::open("/dev/null")?.into(),
        })
    }

    fn release_dri3_export(&mut self, token: crate::backend::Dri3ExportToken) {
        self.released_dri3_exports.push(token);
    }

    fn set_crtc_gamma(
        &mut self,
        crtc: u32,
        red: &[u16],
        green: &[u16],
        blue: &[u16],
    ) -> io::Result<()> {
        self.gamma
            .borrow_mut()
            .insert(crtc, (red.to_vec(), green.to_vec(), blue.to_vec()));
        Ok(())
    }

    fn get_crtc_gamma(&self, crtc: u32) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
        self.record(RecordedCall::GetCrtcGamma { crtc });
        if let Some(lut) = self.gamma.borrow().get(&crtc) {
            return lut.clone();
        }
        let ramp = crate::backend::gamma::identity_ramp(256);
        (ramp.clone(), ramp.clone(), ramp)
    }

    fn set_vidmode_gamma(
        &mut self,
        table: Option<&crate::backend::gamma::VidModeGammaTable>,
    ) -> io::Result<()> {
        self.vidmode_gamma = table.cloned();
        Ok(())
    }

    fn probe_input_devices(&mut self, state: &mut crate::server::ServerState) -> usize {
        // Mirror the KMS backend's bounded-drain contract over the
        // test-configured `probe_rounds`: at most `PROBE_MAX_ROUNDS`
        // iterations, stop after two consecutive empty rounds, never
        // block. With no rounds configured this returns 0 immediately,
        // matching the trait default for a backend with no on-core
        // libinput.
        const PROBE_MAX_ROUNDS: usize = 8;
        let mut seeded = 0usize;
        let mut empty_rounds = 0usize;
        let mut rounds_run = 0usize;
        for _ in 0..PROBE_MAX_ROUNDS {
            rounds_run += 1;
            let batch = self.probe_rounds.pop_front().unwrap_or_default();
            if batch.is_empty() {
                empty_rounds += 1;
                if empty_rounds >= 2 {
                    break;
                }
                continue;
            }
            empty_rounds = 0;
            for info in batch {
                seeded += 1;
                state.xi_register_source(&info);
            }
        }
        self.probe_rounds_run.set(rounds_run);
        seeded
    }

    fn poll_fds(&self) -> Vec<(std::os::fd::RawFd, crate::backend::BackendFdKind)> {
        self.poll_sources.clone()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    // Subwindow lifecycle

    fn create_subwindow(
        &mut self,
        _origin: Option<OriginContext>,
        host_parent: WindowHandle,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        border_width: u16,
        _visual: HostSubwindowVisual,
        background_pixel: Option<u32>,
        background_pixmap: Option<u32>,
    ) -> io::Result<WindowHandle> {
        let xid = self.allocate_handle();
        self.record(RecordedCall::CreateSubwindow {
            parent: host_parent.as_raw(),
            x,
            y,
            width,
            height,
            border_width,
            background_pixel,
            background_pixmap,
        });
        Ok(WindowHandle::from_raw_panicking(xid))
    }

    fn destroy_subwindow(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::DestroySubwindow(host_xid));
        Ok(())
    }

    fn map_subwindow(&mut self, _origin: Option<OriginContext>, host_xid: u32) -> io::Result<()> {
        self.record(RecordedCall::MapSubwindow(host_xid));
        Ok(())
    }

    fn unmap_subwindow(&mut self, _origin: Option<OriginContext>, host_xid: u32) -> io::Result<()> {
        self.record(RecordedCall::UnmapSubwindow(host_xid));
        Ok(())
    }

    fn realize_window_storage(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        background: crate::backend::RealizeBackground,
    ) -> io::Result<()> {
        self.record(match background {
            crate::backend::RealizeBackground::Paint => {
                RecordedCall::RealizeWindowStorage(host_xid)
            }
            crate::backend::RealizeBackground::Deferred => {
                RecordedCall::RealizeWindowStorageDeferred(host_xid)
            }
            crate::backend::RealizeBackground::Inhibited => {
                RecordedCall::RealizeWindowStorageUnpainted(host_xid)
            }
        });
        Ok(())
    }

    fn release_window_storage(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::ReleaseWindowStorage(host_xid));
        Ok(())
    }

    fn configure_subwindow(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        config: HostSubwindowConfig,
    ) -> io::Result<()> {
        self.record(RecordedCall::ConfigureSubwindow { host_xid, config });
        Ok(())
    }

    fn reparent_subwindow(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        host_parent: u32,
        x: i16,
        y: i16,
    ) -> io::Result<()> {
        self.record(RecordedCall::ReparentSubwindow {
            host_xid,
            host_parent,
            x,
            y,
        });
        Ok(())
    }

    fn change_subwindow_attributes(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        value_mask: u32,
        values: &[u32],
    ) -> io::Result<()> {
        self.record(RecordedCall::ChangeSubwindowAttributes {
            host_xid,
            value_mask,
            values: values.to_vec(),
        });
        Ok(())
    }

    fn update_host_event_mask(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        mask: u32,
        enabled: bool,
    ) -> io::Result<()> {
        self.record(RecordedCall::UpdateHostEventMask {
            host_xid,
            mask,
            enabled,
        });
        Ok(())
    }

    fn register_top_level(
        &mut self,
        _origin: Option<OriginContext>,
        nested_id: ResourceId,
        host_xid: u32,
    ) -> io::Result<()> {
        self.xid_map.insert(host_xid, nested_id);
        self.record(RecordedCall::RegisterTopLevel {
            nested_id,
            host_xid,
        });
        Ok(())
    }

    fn register_subwindow(
        &mut self,
        _origin: Option<OriginContext>,
        nested_id: ResourceId,
        host_xid: u32,
    ) -> io::Result<()> {
        self.xid_map.insert(host_xid, nested_id);
        self.record(RecordedCall::RegisterSubwindow {
            nested_id,
            host_xid,
        });
        Ok(())
    }

    fn unregister_host_window(&mut self, host_xid: u32) {
        self.xid_map.remove(&host_xid);
        self.record(RecordedCall::UnregisterHostWindow(host_xid));
    }

    fn allocate_redirected_backing(
        &mut self,
        _origin: Option<OriginContext>,
        host_window: WindowHandle,
        width: u16,
        height: u16,
        depth: u8,
    ) -> io::Result<PixmapHandle> {
        let xid = self.allocate_handle();
        self.record(RecordedCall::AllocateRedirectedBacking {
            host_window: host_window.as_raw(),
            width,
            height,
            depth,
        });
        Ok(PixmapHandle::from_raw_panicking(xid))
    }

    fn release_redirected_backing(
        &mut self,
        _origin: Option<OriginContext>,
        backing: PixmapHandle,
    ) -> io::Result<()> {
        self.record(RecordedCall::ReleaseRedirectedBacking(backing.as_raw()));
        Ok(())
    }

    fn reallocate_redirected_backing(
        &mut self,
        _origin: Option<OriginContext>,
        host_window: WindowHandle,
        old: PixmapHandle,
        width: u16,
        height: u16,
        depth: u8,
    ) -> io::Result<PixmapHandle> {
        self.record(RecordedCall::ReallocateRedirectedBacking {
            host_window: host_window.as_raw(),
            old: old.as_raw(),
            width,
            height,
            depth,
        });
        if self.reallocate_fails {
            return Err(io::Error::other("reallocate_fails"));
        }
        let xid = self.allocate_handle();
        Ok(PixmapHandle::from_raw_panicking(xid))
    }

    fn paint_window_border_rects(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        rects: &[yserver_protocol::x11::xfixes::RegionRect],
    ) -> io::Result<()> {
        self.record(RecordedCall::PaintWindowBorderRects {
            host_xid,
            rects: rects.to_vec(),
        });
        Ok(())
    }

    fn move_subwindows_for_gravity(
        &mut self,
        _origin: Option<OriginContext>,
        moves: &[(u32, i16, i16)],
        carry_from: Option<PixmapHandle>,
    ) -> io::Result<()> {
        self.record(RecordedCall::MoveSubwindowsForGravity {
            moves: moves.to_vec(),
            carry_from: carry_from.map(PixmapHandle::as_raw),
        });
        Ok(())
    }

    fn retain_backing_storage(
        &mut self,
        _origin: Option<OriginContext>,
        backing: PixmapHandle,
    ) -> io::Result<()> {
        self.record(RecordedCall::RetainBackingStorage(backing.as_raw()));
        Ok(())
    }

    fn drop_backing_storage(
        &mut self,
        _origin: Option<OriginContext>,
        backing: PixmapHandle,
    ) -> io::Result<()> {
        self.record(RecordedCall::DropBackingStorage(backing.as_raw()));
        Ok(())
    }

    fn set_window_scene_participation(
        &mut self,
        _origin: Option<OriginContext>,
        host_window: WindowHandle,
        participating: bool,
    ) -> io::Result<()> {
        self.record(RecordedCall::SetWindowSceneParticipation {
            host_window: host_window.as_raw(),
            participating,
        });
        Ok(())
    }

    fn set_backing_scene_participation(
        &mut self,
        _origin: Option<OriginContext>,
        backing: PixmapHandle,
        participating: bool,
    ) -> io::Result<()> {
        self.record(RecordedCall::SetBackingSceneParticipation {
            backing: backing.as_raw(),
            participating,
        });
        Ok(())
    }

    fn xid_map(&self) -> &HostXidMap {
        &self.xid_map
    }

    fn name_window_pixmap(
        &mut self,
        _origin: Option<OriginContext>,
        _host_window: WindowHandle,
    ) -> io::Result<PixmapHandle> {
        Ok(PixmapHandle::from_raw_panicking(self.allocate_handle()))
    }

    fn create_pixmap(
        &mut self,
        _origin: Option<OriginContext>,
        depth: u8,
        width: u16,
        height: u16,
    ) -> io::Result<PixmapHandle> {
        self.record(RecordedCall::CreatePixmap {
            depth,
            width,
            height,
        });
        if self.create_pixmap_fails {
            return Err(io::Error::other("create_pixmap failure injected"));
        }
        let xid = self.allocate_handle();
        self.live_pixmaps.insert(xid);
        Ok(PixmapHandle::from_raw_panicking(xid))
    }

    fn free_pixmap(&mut self, _origin: Option<OriginContext>, host_xid: u32) -> io::Result<()> {
        if self.free_pixmap_fails {
            self.record(RecordedCall::FreePixmap(host_xid));
            return Err(io::Error::other("free_pixmap failure injected"));
        }
        self.live_pixmaps.remove(&host_xid);
        self.record(RecordedCall::FreePixmap(host_xid));
        Ok(())
    }

    fn open_font(
        &mut self,
        _origin: Option<OriginContext>,
        name: &str,
    ) -> io::Result<(FontHandle, FontMetrics)> {
        self.record(RecordedCall::OpenFont(name.to_string()));
        if let Some(kind) = self.fail_open_font.take() {
            return Err(io::Error::from(kind));
        }
        let xid = self.allocate_handle();
        // FontMetrics is private to the protocol crate; return a Default-ish
        // value via Default::default(). If FontMetrics has no Default we fall
        // back to a zero-initialised one in the unimplemented branch below.
        Ok((FontHandle::from_raw_panicking(xid), FontMetrics::default()))
    }

    fn close_font(&mut self, _origin: Option<OriginContext>, host_xid: u32) -> io::Result<()> {
        self.record(RecordedCall::CloseFont(host_xid));
        Ok(())
    }

    fn create_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        _source_pixmap: PixmapHandle,
        _mask_pixmap: Option<PixmapHandle>,
        _fore: (u16, u16, u16),
        _back: (u16, u16, u16),
        _hot_x: u16,
        _hot_y: u16,
    ) -> io::Result<CursorHandle> {
        let xid = self.allocate_handle();
        Ok(CursorHandle::from_raw_panicking(xid))
    }

    fn create_anim_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        frames: &[(CursorHandle, u32)],
    ) -> io::Result<Option<CursorHandle>> {
        self.record(RecordedCall::CreateAnimCursor {
            frames: frames
                .iter()
                .map(|(cursor, delay)| (cursor.as_raw(), *delay))
                .collect(),
        });
        Ok(None)
    }

    fn create_glyph_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        _source_font: FontHandle,
        _mask_font: Option<FontHandle>,
        _source_char: u16,
        _mask_char: u16,
        _fore: (u16, u16, u16),
        _back: (u16, u16, u16),
    ) -> io::Result<CursorHandle> {
        let xid = self.allocate_handle();
        Ok(CursorHandle::from_raw_panicking(xid))
    }

    fn recolor_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        fore: (u16, u16, u16),
        back: (u16, u16, u16),
    ) -> io::Result<()> {
        self.record(RecordedCall::RecolorCursor {
            host_xid,
            fore,
            back,
        });
        Ok(())
    }

    fn free_cursor(&mut self, _origin: Option<OriginContext>, host_xid: u32) -> io::Result<()> {
        self.record(RecordedCall::FreeCursor(host_xid));
        Ok(())
    }

    fn cursor_alive(&self, host_xid: u32) -> bool {
        self.alive_cursors.contains(&host_xid)
    }

    fn define_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        host_window_xid: u32,
        cursor_host_xid: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::DefineCursor {
            host_window_xid,
            cursor_host_xid,
        });
        Ok(())
    }

    fn set_container_background_pixel(
        &mut self,
        _origin: Option<OriginContext>,
        pixel: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::SetContainerBackgroundPixel(pixel));
        Ok(())
    }

    fn set_container_background_pixmap(
        &mut self,
        _origin: Option<OriginContext>,
        host_pixmap_xid: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::SetContainerBackgroundPixmap(host_pixmap_xid));
        Ok(())
    }

    // GC state — silently no-op for tests that drive lifecycle paths.

    fn clear_clip_rectangles(&mut self, _origin: Option<OriginContext>) -> io::Result<()> {
        Ok(())
    }

    fn set_clip_rectangles(
        &mut self,
        _origin: Option<OriginContext>,
        _clip: Option<ClipRectangles>,
    ) -> io::Result<()> {
        Ok(())
    }

    fn set_clip_pixmap(
        &mut self,
        _origin: Option<OriginContext>,
        _host_pixmap: u32,
        _clip_x_origin: i16,
        _clip_y_origin: i16,
    ) -> io::Result<()> {
        Ok(())
    }

    fn set_gc_fill_solid(&mut self, _origin: Option<OriginContext>) -> io::Result<()> {
        Ok(())
    }

    fn set_gc_fill_tiled(
        &mut self,
        _origin: Option<OriginContext>,
        _host_pixmap: u32,
        _tile_x_origin: i16,
        _tile_y_origin: i16,
    ) -> io::Result<()> {
        Ok(())
    }

    fn apply_clip_state(
        &mut self,
        _origin: Option<OriginContext>,
        clip: &ClipState,
    ) -> io::Result<()> {
        self.record(RecordedCall::ApplyClipState(clip.clone()));
        Ok(())
    }

    fn apply_fill_state(
        &mut self,
        _origin: Option<OriginContext>,
        _fill: &FillState,
    ) -> io::Result<()> {
        Ok(())
    }

    fn apply_draw_state(
        &mut self,
        _origin: Option<OriginContext>,
        _state: &DrawState,
    ) -> io::Result<()> {
        Ok(())
    }

    // Drawing primitives — `unimplemented!()` so a test that
    // accidentally drives a draw path will surface loudly. Add an
    // implementation when adding a draw-path test.

    fn copy_area(
        &mut self,
        _origin: Option<OriginContext>,
        src_host_xid: u32,
        dst_host_xid: u32,
        src_x: i16,
        src_y: i16,
        dst_x: i16,
        dst_y: i16,
        width: u16,
        height: u16,
    ) -> io::Result<()> {
        self.record(RecordedCall::CopyArea {
            src_host_xid,
            dst_host_xid,
            src_x,
            src_y,
            dst_x,
            dst_y,
            width,
            height,
        });
        if self.fail_copy_area {
            return Err(io::ErrorKind::Other.into());
        }
        Ok(())
    }

    fn paint_window_background_rect(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> io::Result<()> {
        self.record(RecordedCall::PaintWindowBackgroundRect {
            host_xid,
            x,
            y,
            width,
            height,
        });
        Ok(())
    }

    fn copy_plane(
        &mut self,
        _origin: Option<OriginContext>,
        src_host_xid: u32,
        dst_host_xid: u32,
        _src_x: i16,
        _src_y: i16,
        _dst_x: i16,
        _dst_y: i16,
        _width: u16,
        _height: u16,
        plane: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::CopyPlane {
            src_host_xid,
            dst_host_xid,
            plane,
        });
        Ok(())
    }

    fn put_image(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        depth: u8,
        width: u16,
        height: u16,
        dst_x: i16,
        dst_y: i16,
        _data: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::PutImage {
            host_xid,
            depth,
            width,
            height,
            dst_x,
            dst_y,
        });
        Ok(())
    }

    fn get_image(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _format: u8,
        _x: i16,
        _y: i16,
        _width: u16,
        _height: u16,
        _plane_mask: u32,
    ) -> io::Result<Option<Vec<u8>>> {
        self.get_image_calls += 1;
        Ok(self.get_image_reply.clone())
    }

    fn poly_line(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _coordinate_mode: u8,
        _points: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: poly_line")
    }

    fn poly_segment(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _segments: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: poly_segment")
    }

    fn poly_rectangle(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _rectangles: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: poly_rectangle")
    }

    fn poly_arc(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _arcs: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: poly_arc")
    }

    fn poly_point(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        _foreground: u32,
        _coordinate_mode: u8,
        _points: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::PolyPoint { host_xid });
        Ok(())
    }

    fn poly_fill_rectangle(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        _foreground: u32,
        _rectangles: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::PolyFillRectangle { host_xid });
        Ok(())
    }

    fn poly_fill_arc(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _arcs: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: poly_fill_arc")
    }

    fn fill_poly(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _coord_mode: u8,
        _points: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: fill_poly")
    }

    /// Recorded rather than `unimplemented!()` because the trait's
    /// default `clear_area` lands here, and the server-reset boundary
    /// clears the whole root through `clear_area` — its only sandbox
    /// proof is that this call shows up.
    fn fill_rectangle(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> io::Result<()> {
        self.record(RecordedCall::FillRectangle {
            host_xid,
            foreground,
            x,
            y,
            width,
            height,
        });
        if self.fail_fill_rectangle {
            return Err(io::Error::other("fill_rectangle failure injected"));
        }
        Ok(())
    }

    fn poly_text8(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        foreground: u32,
        body: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::PolyText8 {
            host_xid,
            foreground,
            body: body.to_vec(),
        });
        Ok(())
    }

    fn poly_text16(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _body: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: poly_text16")
    }

    fn image_text8(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _background: u32,
        _text_len: u8,
        _body: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: image_text8")
    }

    fn image_text16(
        &mut self,
        _origin: Option<OriginContext>,
        _host_xid: u32,
        _foreground: u32,
        _background: u32,
        _text_len: u8,
        _body: &[u8],
    ) -> io::Result<()> {
        unimplemented!("RecordingBackend: image_text16")
    }

    // RENDER — methods that these request paths use are recorded.

    fn render_create_picture(
        &mut self,
        _origin: Option<OriginContext>,
        host_drawable: AnyHandle,
        _ynest_format: u32,
        value_mask: u32,
        values: &[u8],
    ) -> io::Result<Option<PictureHandle>> {
        if self.render_create_picture_fails {
            return Ok(None);
        }
        let host_pic = self.allocate_handle();
        self.record(RecordedCall::RenderCreatePicture {
            host_drawable,
            host_pic,
            value_mask,
            values: values.to_vec(),
        });
        Ok(PictureHandle::from_raw(host_pic))
    }

    fn render_change_picture(
        &mut self,
        _origin: Option<OriginContext>,
        host_pic: u32,
        body: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderChangePicture {
            host_pic,
            body: body.to_vec(),
        });
        Ok(())
    }

    fn render_free_picture(
        &mut self,
        _origin: Option<OriginContext>,
        host_pic: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderFreePicture { host_pic });
        Ok(())
    }

    fn render_create_glyphset(
        &mut self,
        _origin: Option<OriginContext>,
        ynest_format: u32,
    ) -> io::Result<Option<GlyphSetHandle>> {
        self.record(RecordedCall::RenderCreateGlyphSet { ynest_format });
        Ok(self
            .render_create_glyphset_returns_handle
            .then(|| GlyphSetHandle::from_raw_panicking(self.allocate_handle())))
    }

    fn render_free_glyphset(
        &mut self,
        _origin: Option<OriginContext>,
        host_gs: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderFreeGlyphSet { host_gs });
        Ok(())
    }

    fn render_add_glyphs(
        &mut self,
        _origin: Option<OriginContext>,
        host_gs: u32,
        body_tail: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderAddGlyphs {
            host_gs,
            body_tail: body_tail.to_vec(),
        });
        Ok(())
    }

    fn render_free_glyphs(
        &mut self,
        _origin: Option<OriginContext>,
        host_gs: u32,
        glyph_ids: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderFreeGlyphs {
            host_gs,
            glyph_ids: glyph_ids.to_vec(),
        });
        Ok(())
    }

    fn render_composite(
        &mut self,
        _origin: Option<OriginContext>,
        _op: u8,
        host_src: u32,
        _host_mask: u32,
        host_dst: u32,
        _src_x: i16,
        _src_y: i16,
        _mask_x: i16,
        _mask_y: i16,
        _dst_x: i16,
        _dst_y: i16,
        _width: u16,
        _height: u16,
    ) -> io::Result<Vec<xfixes::RegionRect>> {
        self.record(RecordedCall::RenderComposite { host_src, host_dst });
        Ok(self.render_return_region.clone())
    }

    fn render_composite_glyphs(
        &mut self,
        _origin: Option<OriginContext>,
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
    ) -> io::Result<Vec<xfixes::RegionRect>> {
        self.record(RecordedCall::RenderCompositeGlyphs {
            minor,
            op,
            host_src,
            host_dst,
            mask_fmt,
            host_gs,
            src_x,
            src_y,
            items: items.to_vec(),
            x_off,
            y_off,
        });
        Ok(self.render_return_region.clone())
    }

    fn render_fill_rectangles(
        &mut self,
        _origin: Option<OriginContext>,
        host_dst: u32,
        _op: u8,
        _color: [u8; 8],
        _rects: &[u8],
        _x_off: i16,
        _y_off: i16,
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderFillRectangles { host_dst });
        Ok(())
    }

    fn render_trapezoids(
        &mut self,
        _origin: Option<OriginContext>,
        _op: u8,
        host_src: u32,
        host_dst: u32,
        _host_mask_format: u32,
        _src_x: i16,
        _src_y: i16,
        _traps: &[u8],
        _x_off: i16,
        _y_off: i16,
    ) -> io::Result<Vec<xfixes::RegionRect>> {
        self.record(RecordedCall::RenderTrapezoids { host_src, host_dst });
        Ok(self.render_return_region.clone())
    }

    fn render_triangles_op(
        &mut self,
        _origin: Option<OriginContext>,
        minor: u8,
        _op: u8,
        host_src: u32,
        host_dst: u32,
        _host_mask_format: u32,
        _src_x: i16,
        _src_y: i16,
        _primitives: &[u8],
        _x_off: i16,
        _y_off: i16,
    ) -> io::Result<Vec<xfixes::RegionRect>> {
        self.record(RecordedCall::RenderTriangles {
            minor,
            host_src,
            host_dst,
        });
        Ok(self.render_return_region.clone())
    }

    fn render_create_solid_fill(
        &mut self,
        _origin: Option<OriginContext>,
        color: [u8; 8],
    ) -> io::Result<Option<PictureHandle>> {
        self.record(RecordedCall::RenderCreateSolidFill { color });
        Ok(None)
    }

    fn render_create_linear_gradient(
        &mut self,
        _origin: Option<OriginContext>,
        body: &[u8],
    ) -> io::Result<Option<PictureHandle>> {
        self.record(RecordedCall::RenderCreateLinearGradient {
            picture: body
                .get(..4)
                .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        });
        Ok(None)
    }

    fn render_create_radial_gradient(
        &mut self,
        _origin: Option<OriginContext>,
        body: &[u8],
    ) -> io::Result<Option<PictureHandle>> {
        self.record(RecordedCall::RenderCreateRadialGradient {
            picture: body
                .get(..4)
                .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        });
        Ok(None)
    }

    fn render_create_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        host_src_pic: PictureHandle,
        x: u16,
        y: u16,
    ) -> io::Result<Option<CursorHandle>> {
        self.record(RecordedCall::RenderCreateCursor {
            host_src_pic: host_src_pic.as_raw(),
            x,
            y,
        });
        Ok(None)
    }

    fn render_set_picture_clip_rectangles(
        &mut self,
        _origin: Option<OriginContext>,
        host_pic: u32,
        _body: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderSetPictureClipRectangles { host_pic });
        Ok(())
    }

    #[cfg(test)]
    fn picture_client_clip_rects(
        &mut self,
        _host_pic: u32,
    ) -> Option<Option<Vec<yserver_protocol::x11::xfixes::RegionRect>>> {
        self.picture_client_clip_rects_result.clone()
    }

    fn render_set_picture_filter(
        &mut self,
        _origin: Option<OriginContext>,
        host_pic: u32,
        _body: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderSetPictureFilter { host_pic });
        Ok(())
    }

    fn render_set_picture_transform(
        &mut self,
        _origin: Option<OriginContext>,
        host_pic: u32,
        _body: &[u8],
    ) -> io::Result<()> {
        self.record(RecordedCall::RenderSetPictureTransform { host_pic });
        Ok(())
    }

    fn render_query_version(&mut self, _origin: Option<OriginContext>) -> io::Result<(u32, u32)> {
        Ok((0, 11))
    }

    fn xkb_proxy(
        &mut self,
        _origin: Option<OriginContext>,
        minor: u8,
        _body: &[u8],
        _intern_atom: &mut dyn FnMut(&str) -> u32,
    ) -> io::Result<Option<Vec<u8>>> {
        self.record(RecordedCall::XkbProxy { minor });
        Ok(None)
    }

    fn replace_cursor(
        &mut self,
        _origin: Option<OriginContext>,
        old_host_xid: u32,
        new_host_xid: u32,
    ) -> io::Result<()> {
        self.record(RecordedCall::ReplaceCursor {
            old_host_xid,
            new_host_xid,
        });
        Ok(())
    }

    fn set_cursor_hidden(&mut self, hidden: bool) {
        self.record(RecordedCall::SetCursorHidden(hidden));
    }

    fn take_displayed_cursor_change(&mut self) -> Option<crate::backend::DisplayedCursor> {
        self.displayed_cursor_change.take()
    }

    fn get_active_cursor_image(&self) -> Option<crate::backend::ActiveCursorImage> {
        self.active_cursor_image.clone()
    }

    fn set_shape_rectangles(
        &mut self,
        _origin: Option<OriginContext>,
        host_xid: u32,
        kind: u8,
        rects: Option<&[xfixes::RegionRect]>,
    ) -> io::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall::SetShapeRectangles {
                host_xid,
                kind,
                rects: rects.map(<[_]>::len),
            });
        Ok(())
    }

    fn warp_pointer(
        &mut self,
        _origin: Option<OriginContext>,
        _dst_host_xid: u32,
        _dst_x: i16,
        _dst_y: i16,
    ) -> io::Result<()> {
        Ok(())
    }

    fn warp_pointer_root(&mut self, _state: &mut crate::server::ServerState, x: i32, y: i32) {
        self.warped_to = Some((x, y));
    }

    fn query_pointer(&mut self, _origin: Option<OriginContext>) -> io::Result<PointerPosition> {
        self.record(RecordedCall::QueryPointer);
        Ok(PointerPosition {
            same_screen: true,
            win_x: self.query_pointer_position.0,
            win_y: self.query_pointer_position.1,
            mask: self.query_pointer_mask,
        })
    }

    fn set_font_path(
        &mut self,
        _origin: Option<OriginContext>,
        paths: &[String],
    ) -> Result<(), usize> {
        self.record(RecordedCall::SetFontPath(paths.to_vec()));
        Ok(())
    }

    fn font_path(&self) -> Vec<String> {
        self.record(RecordedCall::FontPath);
        vec!["built-ins".to_string()]
    }

    fn list_fonts_proxy(
        &mut self,
        _origin: Option<OriginContext>,
        max_names: u16,
        pattern: &str,
    ) -> io::Result<Vec<u8>> {
        self.record(RecordedCall::ListFontsProxy {
            max_names,
            pattern: pattern.to_owned(),
        });
        // 32-byte stub reply header that downstream parsers can ignore.
        Ok(vec![0u8; 32])
    }

    fn list_fonts_with_info_proxy(
        &mut self,
        _origin: Option<OriginContext>,
        max_names: u16,
        pattern: &str,
        _intern_atom: &mut dyn FnMut(&str) -> u32,
    ) -> io::Result<Vec<Vec<u8>>> {
        self.record(RecordedCall::ListFontsWithInfoProxy {
            max_names,
            pattern: pattern.to_owned(),
        });
        let mut terminator = Vec::new();
        x11::write_list_fonts_with_info_terminator(
            &mut terminator,
            x11::ClientByteOrder::LittleEndian,
            x11::SequenceNumber(0),
        )?;
        Ok(vec![terminator])
    }

    fn get_atom_name(
        &mut self,
        _origin: Option<OriginContext>,
        _atom: u32,
    ) -> io::Result<Option<String>> {
        Ok(None)
    }

    fn get_keyboard_mapping(
        &mut self,
        _origin: Option<OriginContext>,
        first_keycode: u8,
        count: u8,
    ) -> io::Result<(u8, Vec<u32>)> {
        self.record(RecordedCall::GetKeyboardMapping {
            first_keycode,
            count,
        });
        // Two keysyms per code, all set to NoSymbol.
        Ok((2, vec![0; usize::from(count) * 2]))
    }

    fn change_keyboard_mapping(
        &mut self,
        _first_keycode: u8,
        _keysyms_per_keycode: u8,
        _keysyms: &[u32],
    ) -> Option<crate::backend::KeyboardMappingChange> {
        self.change_keyboard_mapping_calls += 1;
        None
    }

    fn set_modifier_mapping(
        &mut self,
        _modmap: &[u8; 256],
    ) -> Option<crate::backend::KeyboardMappingChange> {
        if !self.modifier_mapping_xkb {
            return None;
        }
        self.record(RecordedCall::SetModifierMapping);
        Some(crate::backend::KeyboardMappingChange {
            map_notify: yserver_protocol::x11::XkbMapNotify {
                changed: 0x0004, // XkbModifierMapMask, xkb_select.rs:30.
                first_mod_map_key: 8,
                n_mod_map_keys: 248,
                ..Default::default()
            },
            num_groups: 0,
            enabled_controls: 0,
            repeats: Vec::new(),
            indicator_map_changed: 0,
            indicator_state: 0,
            compat_changed_groups: 0,
            compat_total_si: 0,
        })
    }

    fn owns_modifier_mapping(&self) -> bool {
        self.modifier_mapping_xkb
    }

    fn get_modifier_mapping(
        &mut self,
        _origin: Option<OriginContext>,
    ) -> io::Result<(u8, Vec<u8>)> {
        self.record(RecordedCall::GetModifierMapping);
        Ok((0, Vec::new()))
    }

    /// COW materialize: core calls this only with no core COW record, so
    /// a live COW here must be a deferred retirement, which is re-adopted.
    fn get_overlay_window(&mut self, _origin: Option<OriginContext>) -> io::Result<bool> {
        if self.cow_materialize_fails {
            return Err(io::Error::other("test-injected COW materialize failure"));
        }
        assert!(
            !self.cow_materialized || self.cow_release_deferred,
            "get_overlay_window with a live, undeferred COW: core and backend drifted"
        );
        self.cow_release_deferred = false;
        self.cow_materialized = true;
        Ok(true)
    }

    /// Stage 4e COW: return the well-known COW host xid while
    /// materialised. The core handler reads this to populate the
    /// resources COW record's `host_xid` after `get_overlay_window`'s
    /// 0→1 return.
    fn cow_host_xid(&self) -> Option<u32> {
        if self.cow_materialized {
            Some(crate::resources::COMPOSITE_OVERLAY_WINDOW.0)
        } else {
            None
        }
    }

    /// The fallible half of the COW teardown. On injected failure the
    /// overlay stays up, as `KmsBackend`'s does when the unflip shadow
    /// cannot be made.
    fn prepare_overlay_release(&mut self, _origin: Option<OriginContext>) -> io::Result<bool> {
        if !self.cow_materialized {
            return Ok(false);
        }
        if self.cow_teardown_fails {
            return Err(io::Error::other("test-injected COW teardown failure"));
        }
        Ok(true)
    }

    /// Retire now (`cow_host_xid` reverts to `None`), or defer when
    /// `cow_release_defers` is set.
    fn retire_overlay_window(&mut self, _origin: Option<OriginContext>) {
        self.record(RecordedCall::RetireOverlayWindow);
        if self.cow_release_defers {
            self.cow_release_deferred = true;
        } else {
            self.cow_materialized = false;
        }
    }

    fn dpms_capable(&self) -> bool {
        // Test default: pretend we can drive DPMS so tests can
        // exercise the wake/transition path. Individual tests
        // override by mutating a field on the backend if they need
        // the ynest path.
        self.dpms_capable
    }

    fn glx_vendor_names(&self) -> &'static str {
        self.glx_vendor_names
    }

    fn set_dpms_power(&mut self, level: u8) -> std::io::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall::SetDpmsPower(level));
        if self.dpms_set_returns_err {
            Err(std::io::Error::other("test-injected dpms error"))
        } else {
            Ok(())
        }
    }

    fn acquire_glx_pixmap_export(&mut self, host_xid: u32) {
        *self.glx_pixmap_exports.entry(host_xid).or_insert(0) += 1;
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall::AcquireGlxPixmapExport(host_xid));
    }

    fn release_glx_pixmap_export(&mut self, host_xid: u32) {
        if let std::collections::btree_map::Entry::Occupied(mut e) =
            self.glx_pixmap_exports.entry(host_xid)
        {
            *e.get_mut() -= 1;
            if *e.get() == 0 {
                e.remove();
            }
        }
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall::ReleaseGlxPixmapExport(host_xid));
    }

    fn promote_pixmap_exportable(&mut self, host_xid: u32) -> bool {
        self.calls
            .lock()
            .unwrap()
            .push(RecordedCall::PromotePixmapExportable(host_xid));
        // RecordingBackend has no real GPU storage; report not-exportable.
        // Tests assert on the recorded call, not the return value.
        false
    }
}

/// A rootless host's display connection, for loop tests: what is `pending`
/// goes to `stream` (non-blocking) as far as it takes at each flush, before
/// the loop blocks and when the connection is ready, as a host's flush does.
#[derive(Debug)]
pub struct HostDisplayOut {
    pub stream: std::os::unix::net::UnixStream,
    pub pending: Vec<u8>,
    /// Flushes so far.
    pub flushes: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

impl HostDisplayOut {
    fn flush(&mut self) {
        use std::io::Write as _;
        self.flushes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        while !self.pending.is_empty() {
            match self.stream.write(&self.pending) {
                Ok(n) => {
                    self.pending.drain(..n);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dyn-coercion smoke test: confirm the recorder can be driven
    /// through `&mut dyn Backend` — exactly the ownership shape the core
    /// loop uses (`run_core` owns one backend by `&mut dyn Backend` on
    /// the single core-loop thread). Existence proof that the trait carve
    /// works for non-HostX11 impls.
    #[test]
    fn recording_backend_is_dyn_safe() {
        let mut rec = RecordingBackend::new();
        // Drive a few methods through the dyn pointer to confirm vtable
        // dispatch works at runtime.
        let g: &mut dyn Backend = &mut rec;
        let parent = WindowHandle::from_raw_panicking(g.window_id());
        let child = g
            .create_subwindow(
                None,
                parent,
                10,
                20,
                100,
                80,
                0,
                HostSubwindowVisual::CopyFromParent,
                None,
                None,
            )
            .unwrap();
        g.map_subwindow(None, child.as_raw()).unwrap();
        g.unmap_subwindow(None, child.as_raw()).unwrap();
        g.destroy_subwindow(None, child.as_raw()).unwrap();
    }

    #[test]
    fn recording_backend_records_basic_lifecycle() {
        let mut rec = RecordingBackend::new();
        let parent = WindowHandle::from_raw_panicking(rec.window_id());
        let a = rec
            .create_subwindow(
                None,
                parent,
                0,
                0,
                50,
                50,
                0,
                HostSubwindowVisual::CopyFromParent,
                None,
                None,
            )
            .unwrap();
        let b = rec
            .create_subwindow(
                None,
                parent,
                0,
                0,
                30,
                30,
                1,
                HostSubwindowVisual::CopyFromParent,
                Some(0xff0000),
                None,
            )
            .unwrap();
        rec.map_subwindow(None, a.as_raw()).unwrap();
        rec.map_subwindow(None, b.as_raw()).unwrap();
        rec.destroy_subwindow(None, a.as_raw()).unwrap();

        assert_ne!(a.as_raw(), b.as_raw(), "fresh handles each create");
        let calls = rec.calls();
        assert_eq!(calls.len(), 5, "5 calls recorded, got {calls:#?}");
        assert!(matches!(
            calls[0],
            RecordedCall::CreateSubwindow {
                width: 50,
                height: 50,
                ..
            }
        ));
        assert!(matches!(
            calls[1],
            RecordedCall::CreateSubwindow {
                background_pixel: Some(0xff0000),
                ..
            }
        ));
        assert!(matches!(calls[2], RecordedCall::MapSubwindow(_)));
        assert!(matches!(calls[3], RecordedCall::MapSubwindow(_)));
        assert!(matches!(calls[4], RecordedCall::DestroySubwindow(_)));
    }

    /// Phase 6.3 Step 4: `register_top_level` records the call AND
    /// inserts into the shared `xid_map` so the dispatcher's sink
    /// sees the new mapping. Replicates the contract `nested::run`
    /// relies on after the merge.
    #[test]
    fn register_top_level_updates_xid_map_and_records() {
        let mut rec = RecordingBackend::new();
        let nested_id = ResourceId(0x100);
        let host_xid = 0xdead_beef;
        rec.register_top_level(None, nested_id, host_xid)
            .expect("register_top_level");
        // xid_map sees the new entry.
        let map = rec.xid_map();
        assert_eq!(map.get(&host_xid).copied(), Some(nested_id));
        // Call is recorded with the same nested_id / host_xid.
        let calls = rec.calls();
        assert!(matches!(
            calls.last().unwrap(),
            RecordedCall::RegisterTopLevel {
                nested_id: r,
                host_xid: h
            } if *r == nested_id && *h == host_xid
        ));
    }

    /// Same shape for sub-windows — separate call variant so tests
    /// can distinguish the top-level vs sub-window path.
    #[test]
    fn register_subwindow_updates_xid_map_and_records() {
        let mut rec = RecordingBackend::new();
        let nested_id = ResourceId(0x200);
        let host_xid = 0xc0ff_eecc;
        rec.register_subwindow(None, nested_id, host_xid)
            .expect("register_subwindow");
        let map = rec.xid_map();
        assert_eq!(map.get(&host_xid).copied(), Some(nested_id));
        let calls = rec.calls();
        assert!(matches!(
            calls.last().unwrap(),
            RecordedCall::RegisterSubwindow {
                nested_id: r,
                host_xid: h
            } if *r == nested_id && *h == host_xid
        ));
    }

    /// `unregister_host_window` clears the xid_map entry — stale
    /// host events on a destroyed xid never resolve to a defunct
    /// ResourceId.
    #[test]
    fn unregister_host_window_clears_xid_map_entry() {
        let mut rec = RecordingBackend::new();
        let nested_id = ResourceId(0x300);
        let host_xid = 0xfeed_face;
        rec.register_top_level(None, nested_id, host_xid).unwrap();
        rec.unregister_host_window(host_xid);
        let map = rec.xid_map();
        assert!(map.get(&host_xid).is_none());
        let calls = rec.calls();
        assert!(matches!(
            calls.last().unwrap(),
            RecordedCall::UnregisterHostWindow(h) if *h == host_xid
        ));
    }

    #[test]
    fn recording_backend_gamma_roundtrip_and_seed() {
        let mut backend = RecordingBackend::new();
        assert_eq!(backend.crtc_gamma_size(2), 256);

        let (red, green, blue) = backend.get_crtc_gamma(2);
        assert_eq!(red.len(), 256);
        assert_eq!(red[0], 0);
        assert_eq!(red[255], 65535);
        assert_eq!((green[255], blue[255]), (65535, 65535));

        let red = vec![1u16; 256];
        let green = vec![2u16; 256];
        let blue = vec![3u16; 256];
        backend
            .set_crtc_gamma(2, &red, &green, &blue)
            .expect("set_crtc_gamma");
        assert_eq!(backend.get_crtc_gamma(2), (red, green, blue));
    }
}
