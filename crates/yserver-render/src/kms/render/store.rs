//! `DrawableStore` — drawable storage + lifetime + damage.
//!
//! Per rendering-model-v2 spec § "DrawableStore — drawable storage +
//! lifetime" and Stage 2 plan substage 2b. Owns every drawable's
//! storage handle, refcount, retirement-generation against I6a
//! [`FenceTicket`]s, image-layout state, and the **two damage lists**
//! per I5 (presentation damage with snapshot/ack semantics + protocol
//! damage for the DAMAGE extension).
//!
//! Stage 2b lands the structure + tests. KmsBackend wires a
//! handful of allocation paths through; full wiring (every
//! allocation method on the Backend trait) arrives across
//! Stages 2c–2d as those substages need the metadata side of
//! the drawables they paint into.
//!
//! Storage allocation is **split** from the metadata layer:
//! `GpuCore` creates the Vk handles ([`Storage`]) and
//! hands them to `DrawableStore::allocate`. This keeps the
//! store's allocation path uniform across production (real
//! VkContext) and tests (synthesised null handles) — both go
//! through the same metadata bookkeeping.

#![allow(
    dead_code,
    reason = "DrawableStore primitives are consumed by Stages 2c–2e"
)]

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use yserver_protocol::fd::OwnedFd;

use ash::vk;

use super::gpu::{FenceTicket, GpuCore};

// ────────────────────────────────────────────────────────────────
// Identity + classification
// ────────────────────────────────────────────────────────────────

/// Opaque per-drawable handle. Stable across resize (the
/// `vk::Image` may change but the id doesn't).
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct DrawableId(u64);

impl DrawableId {
    /// Raw value for diagnostic logging (`YSERVER_SUBMIT_TRACE`).
    /// Do not use to build new ids — that's [`DrawableStore`]'s
    /// job.
    #[must_use]
    pub fn as_u64(self) -> u64 {
        self.0
    }

    /// Test-only constructor. Production callers must allocate via
    /// `DrawableStore::allocate(...)` so the store's bookkeeping stays
    /// consistent.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(raw: u64) -> Self {
        Self(raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawableKind {
    /// Single root storage covering the full virtual-screen
    /// extent. Always scene-participating.
    Root,
    /// One per InputOutput window (after `map_subwindow`).
    /// Scene-participation toggles with map state.
    Window,
    /// One per X11 Pixmap. Never scene-participating.
    Pixmap,
    /// One per server-allocated cursor (Cursor / GlyphCursor /
    /// RenderCreateCursor). Scene-participating when active.
    Cursor,
    /// COMPOSITE `NameWindowPixmap` / `AllocateRedirectedBacking`
    /// target. Per I4, never scene-participating in v2 Stage 2
    /// (Stage 4 connects them to the visible scene path).
    RedirectedBacking,
    // COW deferred to Stage 4.
}

/// The last write to a scanout-fenced drawable, as a direct plane commit
/// must wait for it (D8).
#[derive(Debug, Clone)]
pub enum ScanoutWriteFence {
    /// No write since promotion: its copy waited on the CPU.
    NoPendingWrite,
    /// The sync_file of the last submit that wrote it.
    Fence(Arc<OwnedFd>),
    /// The last writing submit produced no sync_file.
    ExportFailed,
}

/// Immutable dma-buf layout supplied by the DRI3 client at import time.
/// Vulkan consumes this information while importing the image, but retaining
/// it here lets later Present/scanout policy prove KMS compatibility without
/// querying or mutating the buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedDmabufMetadata {
    pub fourcc: u32,
    pub vk_format: vk::Format,
    pub modifier: u64,
    /// True when the import came from the legacy no-modifier
    /// `PixmapFromBuffer` request. `modifier` may have been resolved from
    /// the kernel GEM metadata for composition, but direct scanout still
    /// treats the layout as unvalidated and must refuse it.
    pub implicit_layout: bool,
    pub planes: Vec<ImportedDmabufPlane>,
    pub width: u16,
    pub height: u16,
    pub depth: u8,
    pub bpp: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportedDmabufPlane {
    pub offset: u64,
    pub pitch: u32,
}

// ────────────────────────────────────────────────────────────────
// Storage handles — the Vk side of a drawable.
// GpuCore creates these; DrawableStore borrows them.
// ────────────────────────────────────────────────────────────────

/// The Vk resources backing one drawable. Created via
/// [`GpuCore::allocate_drawable_storage`] (production)
/// or [`Storage::for_tests_null`] (unit tests that exercise
/// metadata bookkeeping without touching Vk).
pub struct Storage {
    pub image: vk::Image,
    pub memory: vk::DeviceMemory,
    /// IDENTITY-swizzle view. Used as a colour attachment
    /// (VUID-VkFramebufferCreateInfo-pAttachments-00891 requires
    /// IDENTITY on attachment views) and as the default sample
    /// source inside the engine's view cache for cases where the
    /// format-aware swizzle would be IDENTITY anyway. The scene
    /// compositor MUST NOT bind this view as a sampler input — see
    /// `sample_view`.
    pub image_view: vk::ImageView,
    /// Format-and-depth-aware view used by the scene compositor for
    /// sampling. For BGRA8 storage of an X11 depth-24 drawable the
    /// swizzle pins `α=ONE`, matching the X11 RENDER `PictFormat`
    /// `alpha_mask=0` invariant (depth-24 / xRGB samples must read
    /// α=1.0). For BGRA8 depth-32 the swizzle is identity. For R8
    /// storage the swizzle reads as alpha-only (R→a, rest=0). Always
    /// a distinct `VkImageView` from `image_view`; both views alias
    /// the same `image` so paint writes through `image_view` are
    /// readable through `sample_view`.
    pub sample_view: vk::ImageView,
    pub extent: vk::Extent2D,
    pub format: vk::Format,
    /// X11 drawable depth (1/8/24/32). Recorded so `Storage::destroy`
    /// can reason about format/depth-specific cleanup and so test
    /// helpers can introspect without re-deriving from format alone
    /// (BGRA8 covers both 24 and 32).
    pub(crate) depth: u8,
    /// Current layout tracked outside the Vk driver — see
    /// [`Drawable::record_layout_transition`] for the central
    /// mutation point. Single source of truth for what the
    /// next op's barrier `srcLayout` should be.
    pub current_layout: vk::ImageLayout,
    /// Set when the storage was made via `for_tests_null`. The
    /// `Drop` path skips destroying null handles.
    pub(crate) is_test_stub: bool,
    /// When `Some`, the Vk handles in `image`/`memory`/`image_view`
    /// above are **borrowed from** this `DrawableImage` (the DRI3
    /// import path — Stage 4d / Phase 4.2 §3.2). `Storage::destroy`
    /// skips its own destroy path in this case; the inner
    /// `DrawableImage`'s own `Drop` releases the handles + the
    /// imported dma-buf fd. Pool-return is also skipped because
    /// imported memory isn't pool-eligible. `sample_view` is still
    /// owned by `Storage` (we build it fresh against the borrowed
    /// image) and is destroyed explicitly in `Storage::destroy`.
    pub imported_drawable: Option<crate::kms::vk::target::DrawableImage>,
    pub imported_dmabuf: Option<ImportedDmabufMetadata>,
    /// GLX-TFP (Task 1.2): set once this server-owned storage has been
    /// migrated onto dma-buf-exportable memory via
    /// [`Self::adopt_exportable`]. Distinct from
    /// `imported_drawable.is_some()` (which is the DRI3-import case):
    /// a promoted image owns server-allocated, export-capable memory
    /// outright. A promoted image MUST NOT be returned to the
    /// `PixmapPool` (pool images are OPTIMAL/non-exportable) — see the
    /// `!self.promoted_exportable` guard in [`Self::destroy`].
    pub(crate) promoted_exportable: bool,
    /// GLX-TFP (Task 1.2): row stride (bytes) of the exportable image,
    /// captured from `vkGetImageSubresourceLayout` at allocation time
    /// so the DRI3 export reply (Task 1.3) never has to re-query it.
    /// `0` for non-promoted storage.
    pub export_stride: u32,
    /// GLX-TFP (Task 1.2): total memory size (bytes) of the exportable
    /// image, captured at allocation time. `0` for non-promoted
    /// storage.
    pub export_size: u64,
    /// Plane-0 byte offset of the exportable image, from the same
    /// allocation-time layout query. `0` for non-promoted storage.
    pub export_offset: u64,
    /// GLX-TFP (Phase 1): DRM format modifier of the exportable image,
    /// read back from `vkGetImageDrmFormatModifierPropertiesEXT` at
    /// promotion time. `DRM_FORMAT_MOD_LINEAR` (0) for the LINEAR path or
    /// non-promoted storage. Carried into the `BuffersFromPixmap` (op 8)
    /// reply — a modifier-tiled buffer is unusable by the client without it.
    pub export_modifier: u64,
}

/// Old Vk handles displaced by promotion ([`Storage::adopt_exportable`]).
/// Destroyed by the engine only once the fence guarding the old image's
/// last render has signaled.
pub(crate) struct RetiredImage {
    pub image: vk::Image,
    pub memory: vk::DeviceMemory,
    pub image_view: vk::ImageView,
    pub sample_view: vk::ImageView,
}

impl Storage {
    /// Production constructor — Vk handles owned by `GpuCore::
    /// allocate_drawable_storage`. Initial layout is `UNDEFINED`;
    /// transitions tracked thereafter via
    /// [`Drawable::record_layout_transition`].
    pub(crate) fn new_server_owned(
        image: vk::Image,
        memory: vk::DeviceMemory,
        image_view: vk::ImageView,
        sample_view: vk::ImageView,
        extent: vk::Extent2D,
        format: vk::Format,
        depth: u8,
    ) -> Self {
        Self {
            image,
            memory,
            image_view,
            sample_view,
            extent,
            format,
            depth,
            current_layout: vk::ImageLayout::UNDEFINED,
            is_test_stub: false,
            imported_drawable: None,
            imported_dmabuf: None,
            promoted_exportable: false,
            export_stride: 0,
            export_size: 0,
            export_offset: 0,
            export_modifier: 0,
        }
    }

    /// Wrap a DRI3-imported [`DrawableImage`](crate::kms::vk::target::DrawableImage)
    /// as a v2 `Storage`. The handles in `image`/`memory`/`image_view`
    /// alias the inner `DrawableImage`; the inner `Drop` owns the
    /// release of those handles + the imported dma-buf fd.
    /// `current_layout` starts at `GENERAL`, not `UNDEFINED`: the
    /// client has already written the dma-buf, so the first server-side
    /// copy/sample must preserve its contents. A first transition from
    /// `UNDEFINED` lets the driver discard or re-tile them, which shows
    /// up as banding in GPU-composited clients. Used by
    /// `dri3_import_pixmap`.
    pub fn from_imported_drawable_image(
        drawable: crate::kms::vk::target::DrawableImage,
        sample_view: vk::ImageView,
        depth: u8,
        imported_dmabuf: ImportedDmabufMetadata,
    ) -> Self {
        let image = drawable.vk_image;
        let image_view = drawable.vk_image_view;
        let memory = drawable.backing_memory();
        let extent = drawable.extent;
        let format = drawable.format;
        Self {
            image,
            memory,
            image_view,
            sample_view,
            extent,
            format,
            depth,
            current_layout: vk::ImageLayout::GENERAL,
            is_test_stub: false,
            imported_drawable: Some(drawable),
            imported_dmabuf: Some(imported_dmabuf),
            promoted_exportable: false,
            export_stride: 0,
            export_size: 0,
            export_offset: 0,
            export_modifier: 0,
        }
    }

    /// Stage 3f.10: pool-take constructor. Reuses a recycled
    /// `PooledPixmapImage` triple (image + memory + view) +
    /// inherits the pool entry's tracked layout so subsequent
    /// ops transition from the right source state.
    pub(crate) fn from_pooled(
        pooled: crate::kms::vk::pixmap_pool::PooledPixmapImage,
        sample_view: vk::ImageView,
        extent: vk::Extent2D,
        format: vk::Format,
        depth: u8,
    ) -> Self {
        Self {
            image: pooled.image,
            memory: pooled.memory,
            image_view: pooled.view,
            sample_view,
            extent,
            format,
            depth,
            current_layout: pooled.current_layout,
            is_test_stub: false,
            imported_drawable: None,
            imported_dmabuf: None,
            promoted_exportable: false,
            export_stride: 0,
            export_size: 0,
            export_offset: 0,
            export_modifier: 0,
        }
    }

    /// Test-only constructor with null Vk handles. Used by
    /// unit tests that exercise refcount / damage / snapshot
    /// logic without needing a live VkContext.
    #[doc(hidden)]
    pub fn for_tests_null(extent: vk::Extent2D, format: vk::Format) -> Self {
        // Match the production depth→format pairing so tests that
        // inspect `Storage::depth` see a sensible default — but
        // never build real Vk views (this is the null-stub path).
        let depth = match format {
            vk::Format::R8_UNORM => 8,
            _ => 32,
        };
        Self {
            image: vk::Image::null(),
            memory: vk::DeviceMemory::null(),
            image_view: vk::ImageView::null(),
            sample_view: vk::ImageView::null(),
            depth,
            extent,
            format,
            current_layout: vk::ImageLayout::UNDEFINED,
            is_test_stub: true,
            imported_drawable: None,
            imported_dmabuf: None,
            promoted_exportable: false,
            export_stride: 0,
            export_size: 0,
            export_offset: 0,
            export_modifier: 0,
        }
    }

    /// True when this storage's memory is already dma-buf-exportable
    /// (DRI3-imported, or previously promoted). Used to avoid
    /// re-promoting an already-exportable drawable.
    pub fn is_exportable(&self) -> bool {
        self.imported_drawable.is_some() || self.promoted_exportable
    }

    /// Adopt a freshly-allocated exportable image as this drawable's
    /// permanent backing. Caller MUST have copied old→new content and
    /// invalidated the view cache, and MUST destroy the returned old
    /// handles only after the old image's last render fence has
    /// signaled (see `RenderEngine::retire_image_after`).
    ///
    /// `export_stride`/`export_size`/`export_offset` come from the exportable image's
    /// `vkGetImageSubresourceLayout` at allocation time and are stored
    /// so the DRI3 export reply (Task 1.3) never has to re-query them.
    pub(crate) fn adopt_exportable(
        &mut self,
        new_image: vk::Image,
        new_memory: vk::DeviceMemory,
        new_sample_view: vk::ImageView,
        new_image_view: vk::ImageView,
        new_layout: vk::ImageLayout,
        export_stride: u32,
        export_size: u64,
        export_offset: u64,
        export_modifier: u64,
    ) -> RetiredImage {
        // One swap per drawable: the M1 probe cache keys on `DrawableId` alone.
        debug_assert!(!self.promoted_exportable, "storage already promoted");
        let retired = RetiredImage {
            image: self.image,
            memory: self.memory,
            image_view: self.image_view,
            sample_view: self.sample_view,
        };
        self.image = new_image;
        self.memory = new_memory;
        self.image_view = new_image_view;
        self.sample_view = new_sample_view;
        self.current_layout = new_layout;
        self.promoted_exportable = true;
        self.export_stride = export_stride;
        self.export_size = export_size;
        self.export_offset = export_offset;
        self.export_modifier = export_modifier;
        retired
    }

    /// Destroy the underlying Vk handles. Called by
    /// `DrawableStore` after the last consumer has released
    /// the drawable AND its `FenceTicket` is signaled. No-op
    /// for test stubs.
    ///
    /// Stage 3f.10: try the pixmap pool first. Eligible-size
    /// entries (`PixmapPool::eligible(key)` — typically ≤128×128)
    /// are returned for recycle; ineligible or pool-full entries
    /// fall through to synchronous destroy.
    fn destroy(&mut self, gpu: &GpuCore) {
        if self.is_test_stub {
            return;
        }
        // DRI3-imported storage: the DrawableImage owns its own Vk
        // handles + dma-buf fd; its Drop releases the
        // image/view/memory borrowed below. But `sample_view` was
        // built by us against the borrowed image — we own it and
        // must destroy it explicitly before the inner Drop fires.
        if self.imported_drawable.is_some() {
            if let Some(vk) = gpu.vk.as_ref()
                && self.sample_view != vk::ImageView::null()
            {
                unsafe { vk.device.destroy_image_view(self.sample_view, None) };
            }
            self.sample_view = vk::ImageView::null();
            // Null out the aliasing handles before the inner Drop
            // runs to avoid any chance of pool-return or other
            // observers seeing live handles after the underlying
            // memory has been freed.
            self.image = vk::Image::null();
            self.image_view = vk::ImageView::null();
            self.memory = vk::DeviceMemory::null();
            // Dropping `self.imported_drawable` triggers
            // DrawableImage::drop which destroys the real handles.
            self.imported_drawable = None;
            return;
        }
        let Some(vk) = gpu.vk.as_ref() else {
            // No VkContext — happens only in malformed test
            // fixtures. Log + leak.
            log::error!(
                "Storage::destroy: no VkContext available for image {:?}",
                self.image,
            );
            return;
        };
        // Destroy sample_view first. It's always owned by Storage
        // (the pool stores only the attachment-side view) and its
        // swizzle is depth-specific, so we never recycle it — a
        // pool-take rebuilds a fresh sample_view for whatever depth
        // the new allocation requests.
        if self.sample_view != vk::ImageView::null() {
            unsafe { vk.device.destroy_image_view(self.sample_view, None) };
            self.sample_view = vk::ImageView::null();
        }
        // Pool-return path: only attempt for non-null handles and
        // when the platform has a pool wired (production path).
        // Promoted (exportable) images are NEVER pool-eligible — the
        // pool only holds OPTIMAL-tiled, non-exportable images; a
        // LINEAR exportable image returned here would corrupt the
        // pool's size/format buckets and silently hand out
        // export-capable memory to ordinary pixmaps.
        if !self.promoted_exportable
            && self.image != vk::Image::null()
            && self.image_view != vk::ImageView::null()
            && self.memory != vk::DeviceMemory::null()
            && let Some(pool) = gpu.pixmap_pool.as_ref()
        {
            let key = crate::kms::vk::pixmap_pool::PixmapPoolKey {
                width: self.extent.width,
                height: self.extent.height,
                format: self.format,
            };
            let entry = crate::kms::vk::pixmap_pool::PooledPixmapImage {
                image: self.image,
                view: self.image_view,
                memory: self.memory,
                current_layout: self.current_layout,
            };
            match pool.try_return(key, entry) {
                Ok(()) => {
                    // Pool adopted the handles. Null them so the
                    // fallthrough destroy below skips this entry.
                    self.image = vk::Image::null();
                    self.image_view = vk::ImageView::null();
                    self.memory = vk::DeviceMemory::null();
                    return;
                }
                Err(returned) => {
                    // Bucket full / ineligible — restore handles
                    // from the entry that was rejected (try_return
                    // gives them back) and fall through to destroy.
                    self.image = returned.image;
                    self.image_view = returned.view;
                    self.memory = returned.memory;
                }
            }
        }
        unsafe {
            if self.image_view != vk::ImageView::null() {
                vk.device.destroy_image_view(self.image_view, None);
            }
            if self.image != vk::Image::null() {
                vk.device.destroy_image(self.image, None);
            }
            if self.memory != vk::DeviceMemory::null() {
                crate::kms::vk::mem_accounting::free_memory(&vk.device, self.memory);
            }
        }
    }
}

// ────────────────────────────────────────────────────────────────
// RegionSet — minimal Vec<Rect2D> with union / subtract.
//
// Stage 2 regions are typically <= a handful of rects per
// drawable, so a Vec-backed set is fast enough. Full pixman-
// style region algebra arrives later if profiling shows it.
// ────────────────────────────────────────────────────────────────

#[derive(Debug, Default, Clone)]
pub struct RegionSet {
    rects: Vec<vk::Rect2D>,
}

impl RegionSet {
    pub fn new() -> Self {
        Self { rects: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn rects(&self) -> &[vk::Rect2D] {
        &self.rects
    }

    /// Cap on the number of rects a `RegionSet` retains. Past this the
    /// set collapses to its bounding rect (a safe superset — worst case
    /// is over-paint, never lost damage). Without a cap, a client that
    /// damages faster than page-flips drain the region (Window Maker's
    /// restack/draw storm) grows the set unbounded, and the O(n·m)
    /// [`RegionSet::subtract`] in the page-flip-complete handler then
    /// wedges the single-threaded core loop — the machine stops
    /// responding to input, ZAP included. Capping both operands keeps
    /// `subtract` at O(MAX_RECTS²) ≈ constant.
    const MAX_RECTS: usize = 256;

    /// Add a rect, coalescing to the bounding rect once the set exceeds
    /// [`Self::MAX_RECTS`] so the region stays bounded (see the const's
    /// note for why this is load-bearing, not just an optimization).
    pub fn add(&mut self, rect: vk::Rect2D) {
        if rect.extent.width == 0 || rect.extent.height == 0 {
            return;
        }
        self.rects.push(rect);
        if self.rects.len() > Self::MAX_RECTS
            && let Some(bounds) = self.bounding_rect()
        {
            self.rects.clear();
            self.rects.push(bounds);
        }
    }

    /// Union with another set. O(n) — for Stage 2's small
    /// region counts this is fine.
    pub fn union_with(&mut self, other: &RegionSet) {
        for &r in &other.rects {
            self.add(r);
        }
    }

    /// Remove one matching occurrence for each rect in `other`.
    ///
    /// Snapshot/ack users may receive a second identical damage rect while
    /// the first snapshot is in flight. Treating this as set subtraction
    /// would discard both occurrences at retirement and lose the newer
    /// damage; multiset subtraction retains it. Overlapping, non-identical
    /// rectangles remain deliberately conservative until full region algebra
    /// is needed.
    pub fn subtract(&mut self, other: &RegionSet) {
        if other.rects.is_empty() {
            return;
        }
        let mut pending = other.rects.clone();
        self.rects.retain(|r| {
            if let Some(pos) = pending
                .iter()
                .position(|o| o.offset == r.offset && o.extent == r.extent)
            {
                let _ = pending.swap_remove(pos);
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn clear(&mut self) {
        self.rects.clear();
    }

    /// Bounding rect over every rect in the set. Returns `None`
    /// if the set is empty. Stage 2e uses this for the
    /// buffer-age repaint scissor — we don't yet split the
    /// scissor per-rect; Stage 5 may tighten if profiling shows
    /// over-paint matters.
    pub fn bounding_rect(&self) -> Option<vk::Rect2D> {
        let mut iter = self.rects.iter().copied();
        let first = iter.next()?;
        let mut x0 = first.offset.x;
        let mut y0 = first.offset.y;
        let mut x1 = first.offset.x.saturating_add_unsigned(first.extent.width);
        let mut y1 = first.offset.y.saturating_add_unsigned(first.extent.height);
        for r in iter {
            x0 = x0.min(r.offset.x);
            y0 = y0.min(r.offset.y);
            x1 = x1.max(r.offset.x.saturating_add_unsigned(r.extent.width));
            y1 = y1.max(r.offset.y.saturating_add_unsigned(r.extent.height));
        }
        Some(vk::Rect2D {
            offset: vk::Offset2D { x: x0, y: y0 },
            extent: vk::Extent2D {
                width: u32::try_from((x1 - x0).max(0)).unwrap_or(0),
                height: u32::try_from((y1 - y0).max(0)).unwrap_or(0),
            },
        })
    }

    /// Clone — used by snapshot/ack capture paths. The
    /// `derive(Clone)` already covers this; this method is just
    /// a name for readability at call sites.
    #[must_use]
    pub fn snapshot(&self) -> RegionSet {
        self.clone()
    }
}

// ────────────────────────────────────────────────────────────────
// DamageSnapshot — peek/ack token for the I5 snapshot/ack rule.
// ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct DamageSnapshot {
    pub id: DrawableId,
    pub epoch: u64,
    pub region: RegionSet,
}

// ────────────────────────────────────────────────────────────────
// Drawable — one entry in DrawableStore.
// ────────────────────────────────────────────────────────────────

/// Why a scene-participating drawable with pending presentation damage is not
/// arming the compose scheduler. Two reasons, two re-arm rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DormantReason {
    /// The walk emitted no piece of it on any output: fully covered,
    /// off-output, or an empty bounding shape. No paint can become visible
    /// without a structural change, and every structural change wakes the
    /// tick, so this stays dormant across paints — an off-screen window
    /// painting at 60 fps must not cost 60 walks/s (cut 2b).
    NoPieces,
    /// The walk emitted pieces of it, but its captured damage lay entirely
    /// under a cover on every output. The NEXT paint may land in the visible
    /// part, so `DrawableStore::damage` clears this reason: one walk per paint
    /// for such a window (mpv half under a terminal: ~26 walks/s, not the ~1850
    /// of a scheduler that never went dormant), re-flagged if that paint is
    /// hidden again.
    HiddenDamage,
}

pub struct Drawable {
    pub id: DrawableId,
    pub xid: u32,
    pub kind: DrawableKind,
    pub depth: u8,
    pub refcount: u32,
    pub scene_participating: bool,
    pub storage: Storage,

    /// I6a: latest render-completion ticket for which this
    /// drawable was a consumer (read or written) in flight. None
    /// = no GPU work has touched it since the last retirement.
    /// Coalesces — overwritten by the newest touch. Per cross-
    /// cutting §5 the underlying Arc keeps prior consumers
    /// alive via their own clones.
    pub last_render_ticket: Option<FenceTicket>,

    /// Presentation damage — region the scene needs to re-blit.
    /// Accumulates only when `scene_participating` is true.
    /// Drained via [`peek_presentation_damage`] +
    /// [`ack_presentation_damage`].
    pub presentation_damage: RegionSet,
    pub presentation_damage_epoch: u64,
    /// Per rect of `presentation_damage`, the epoch that added it, so an ack
    /// removes exactly the rects its snapshot saw. Subtracting the snapshot's
    /// rects instead removed a newer paint of the same rect whenever two
    /// outputs acked overlapping snapshots: both carried the one rect, and the
    /// second ack took the next paint's copy with it.
    presentation_damage_epochs: Vec<u64>,

    /// Idle free-run fix (cut 2b): set when this drawable is
    /// scene-participating and holds presentation damage but was NOT
    /// drawn by `build_scene` on ANY output last tick — i.e. it clips
    /// to an empty visible box (mapped but off-screen / empty bounding
    /// shape). Such damage can never be composed/ack'd, so it must not
    /// keep arming the compose scheduler (`has_pending_presentation_
    /// damage`) — that busy-spins the core loop at idle. The damage
    /// itself is PRESERVED (not cleared): when a structural change
    /// (map/move/restack/configure/shape/RandR — all mark
    /// `scene_structure_dirty`) brings the drawable on-screen, the
    /// forced full recompose draws it from storage and the ack drains
    /// it, clearing this flag. Reconciled only when every output walked
    /// this tick (see `SceneCompositor::tick`).
    pub(crate) dormant: Option<DormantReason>,

    /// Ungated monotonic content-write counter. Bumped (saturating) on EVERY
    /// write to this drawable's pixels — the eight engine paint entry points —
    /// regardless of `scene_participating`, unlike `presentation_damage_epoch`
    /// which is gated and so misses offscreen clip-mask writes. The clip-mask
    /// cache compares this to detect a genuine mask mutation vs a cheap
    /// clip-install re-toggle. `saturating_add` matters only at `u64::MAX`
    /// (unreachable in practice): it freezes rather than wrapping, which avoids
    /// aliasing a fresh version onto an old cached one.
    pub content_version: u64,

    /// #133 step 3 — the CONTENT OFFSET this storage was ALLOCATED
    /// with: the client-visible content starts this many pixels inside
    /// it, because a window's storage is the bordered extent placed at
    /// the window's OUTER origin (`compAllocPixmap`,
    /// `composite/compalloc.c:610`).
    ///
    /// Recorded at allocation and never derived from the window's
    /// current `border_width`. Deriving the layout from the live
    /// geometry would move the coordinate system without moving the
    /// pixels, displacing everything already drawn (the xts5 Xlib9
    /// `IncludeInferiors` regression — see
    /// `KmsBackend::storage_content_offset`). It also cannot be
    /// inferred from the extent: a redirect backing may be legitimately
    /// larger than its window.
    ///
    /// #133 step 6 (P8) re-bases this in exactly ONE place —
    /// `KmsBackend::relayout_window_leaf_storage_for_border_change` —
    /// and only together with the pixels, by reallocating and copying
    /// the old content forward or by relocating it inside the storage
    /// it already has. A re-base without that copy is the bug this
    /// field exists to prevent.
    ///
    /// `0` for every pixmap, for the root, and for every `bw == 0`
    /// window — i.e. everything before #133.
    pub content_offset: i32,

    /// Stage 4a — COMPOSITE redirect routing. When `Some(B_id)`,
    /// paint that resolves through this drawable's xid lands in
    /// `B_id` instead. Pure storage-side state; side effects on
    /// damage / refcount / `scene_participating` are the caller's
    /// responsibility (4c sets those via the dedicated Backend
    /// methods). Default `None` — no redirect.
    pub(crate) redirected_target: Option<DrawableId>,
}

impl Drawable {
    /// Record an image-layout transition on `cb` with full
    /// producer/consumer access masks. Updates
    /// `storage.current_layout` so subsequent ops see the
    /// correct old-layout in their barrier.
    ///
    /// **Single source of truth** for what the current layout
    /// is. Reading or writing `current_layout` outside this
    /// method is a layered correctness hazard — see Risk 11
    /// in the Stage 2 plan.
    pub(crate) fn record_layout_transition(
        &mut self,
        vk: &crate::kms::vk::device::VkContext,
        cb: vk::CommandBuffer,
        target_layout: vk::ImageLayout,
        src_stage: vk::PipelineStageFlags2,
        src_access: vk::AccessFlags2,
        dst_stage: vk::PipelineStageFlags2,
        dst_access: vk::AccessFlags2,
    ) {
        if self.storage.is_test_stub {
            // Tests don't issue real Vk; just update the
            // tracker so logic-side assertions can verify.
            self.storage.current_layout = target_layout;
            return;
        }
        let barrier = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(src_stage)
            .src_access_mask(src_access)
            .dst_stage_mask(dst_stage)
            .dst_access_mask(dst_access)
            .old_layout(self.storage.current_layout)
            .new_layout(target_layout)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.storage.image)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        let dep =
            vk::DependencyInfo::default().image_memory_barriers(std::slice::from_ref(&barrier));
        unsafe { vk.device.cmd_pipeline_barrier2(cb, &dep) };
        self.storage.current_layout = target_layout;
    }
}

impl DrawableStore {
    /// Transition `id` to `TRANSFER_SRC_OPTIMAL` after all prior writes, on a
    /// caller's command buffer; returns its image and extent.
    pub fn begin_external_read(
        &mut self,
        id: DrawableId,
        vk: &crate::kms::vk::device::VkContext,
        cb: vk::CommandBuffer,
    ) -> Option<(vk::Image, vk::Extent2D)> {
        let d = self.entries.get_mut(&id)?;
        d.record_layout_transition(
            vk,
            cb,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::PipelineStageFlags2::ALL_COMMANDS,
            vk::AccessFlags2::SHADER_SAMPLED_READ
                | vk::AccessFlags2::TRANSFER_WRITE
                | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT,
            vk::AccessFlags2::TRANSFER_READ,
        );
        Some((d.storage.image, d.storage.extent))
    }

    /// Back to `SHADER_READ_ONLY_OPTIMAL` for the scene and paint paths.
    pub fn end_external_read(
        &mut self,
        id: DrawableId,
        vk: &crate::kms::vk::device::VkContext,
        cb: vk::CommandBuffer,
    ) {
        if let Some(d) = self.entries.get_mut(&id) {
            d.record_layout_transition(
                vk,
                cb,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT,
                vk::AccessFlags2::TRANSFER_READ,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
            );
        }
    }
}

// ────────────────────────────────────────────────────────────────
// Errors + retirement decision
// ────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub enum AllocError {
    /// Two allocations collided on the same xid; caller is
    /// responsible for picking a fresh one (`KmsCore::next_host_xid`).
    XidInUse,
    /// Caller passed an unsupported `(depth, format)` combo.
    UnsupportedFormat,
    /// VkContext / pool allocation failure.
    Vk(vk::Result),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetireDecision {
    /// Refcount > 0 after decref; storage stays.
    StillReferenced,
    /// Refcount hit zero AND no fence ticket attached (or it
    /// was already signaled). Vk handles destroyed; entry
    /// removed from the map.
    Destroyed,
    /// Refcount hit zero but a fence ticket is still
    /// unsignaled. Entry parked in `pending_retire`; future
    /// `poll_pending_retire` calls will sweep it once the
    /// fence fires.
    PendingFence,
}

// ────────────────────────────────────────────────────────────────
// DrawableStore — the map + accessors.
// ────────────────────────────────────────────────────────────────

pub struct DrawableStore {
    next_id: u64,
    entries: HashMap<DrawableId, Drawable>,
    by_xid: HashMap<u32, DrawableId>,
    /// Drawables that hit refcount-zero but whose ticket isn't
    /// signaled yet. `poll_pending_retire` drains.
    pending_retire: Vec<DrawableId>,
    /// GLX-TFP (Task 2.3): dma-buf fds for drawables that have been
    /// exported to a GL consumer, indexed by `DrawableId`. The backend
    /// (`KmsBackend::exported_dmabufs`) owns the canonical lifetime
    /// record; this map is a parallel sync-only dup the backend keeps in
    /// lockstep so the engine's flush chokepoint (which sees `store` +
    /// `platform` but NOT the backend) can resolve fds for bidirectional
    /// implicit sync. `Arc` so the engine can cheaply collect borrows
    /// across the `&mut self` flush.
    exported_sync: HashMap<DrawableId, Arc<OwnedFd>>,
    /// GLX-TFP (Task 2.3): exported `DrawableId`s written since the last
    /// flush. `touch_render_fence` pushes here when the stamped id is in
    /// `exported_sync`; `take_exported_writes` drains it at flush.
    exported_writes: Vec<DrawableId>,
    /// Exported destination whose external-reader fence was already awaited
    /// by the deferred Present gate. Consumed by the next flush containing a
    /// write to that drawable; the flush still publishes its new WRITE fence.
    prewaited_exported_writes: std::collections::HashSet<DrawableId>,
    /// Drawables promoted to scanout storage whose writes are fenced for
    /// direct plane commits (D7). Separate from `exported_sync`: no client
    /// holds their fd.
    scanout_fenced: std::collections::HashSet<DrawableId>,
    /// The last-write fence of each `scanout_fenced` drawable (D8).
    scanout_write_fence: HashMap<DrawableId, ScanoutWriteFence>,
    /// `scanout_fenced` drawables written since their last submit.
    scanout_writes: Vec<DrawableId>,
    /// Counts the paints the scene composites (presentation damage) and
    /// scene-participation changes: whether a composed root readback is
    /// still current (`SceneCompositor::root_readback`).
    scene_damage_generation: u64,
    /// Counts the binding and routing changes visibility reads: a
    /// `Window` or `Root` xid binding being allocated, detached, rebound,
    /// retired or destroyed; redirect routing; scene participation; and a
    /// content-offset change on any drawable. Pixmap and cursor bindings
    /// do not bump it. The shared-backing clip cache
    /// (`portable/clip.rs`) reads only window-side state, so a pixmap
    /// churn does not invalidate it.
    topology_generation: u64,
}

impl DrawableStore {
    #[allow(
        clippy::new_without_default,
        reason = "fires once the store is public API of yserver-render"
    )]
    pub fn new() -> Self {
        Self {
            next_id: 1,
            entries: HashMap::new(),
            by_xid: HashMap::new(),
            pending_retire: Vec::new(),
            exported_sync: HashMap::new(),
            exported_writes: Vec::new(),
            prewaited_exported_writes: std::collections::HashSet::new(),
            scanout_fenced: std::collections::HashSet::new(),
            scanout_write_fence: HashMap::new(),
            scanout_writes: Vec::new(),
            scene_damage_generation: 0,
            topology_generation: 0,
        }
    }

    /// See the field.
    pub fn topology_generation(&self) -> u64 {
        self.topology_generation
    }

    /// See the field: bumped by every paint the scene would show.
    pub fn scene_damage_generation(&self) -> u64 {
        self.scene_damage_generation
    }

    /// GLX-TFP (Task 2.3): register/replace the sync-only dma-buf fd dup
    /// for an exported drawable. Called by the backend when an
    /// `ExportedBacking` first gains its fd.
    pub fn set_exported_sync_fd(&mut self, id: DrawableId, fd: Arc<OwnedFd>) {
        self.exported_sync.insert(id, fd);
    }

    /// Fence `id`'s writes for direct scanout; it was just promoted and its
    /// copy waited on the CPU, so no write is pending.
    pub fn track_scanout_writes(&mut self, id: DrawableId) {
        self.scanout_fenced.insert(id);
        self.scanout_write_fence
            .insert(id, ScanoutWriteFence::NoPendingWrite);
        self.scanout_writes.retain(|&w| w != id);
    }

    /// Stop fencing `id`'s writes (retired, or handed to a client).
    pub fn untrack_scanout_writes(&mut self, id: DrawableId) {
        self.scanout_fenced.remove(&id);
        self.scanout_write_fence.remove(&id);
        self.scanout_writes.retain(|&w| w != id);
    }

    pub fn is_scanout_fenced(&self, id: DrawableId) -> bool {
        self.scanout_fenced.contains(&id)
    }

    /// Whether a write to scanout-fenced `id` is recorded but not submitted.
    pub fn has_unsubmitted_scanout_write(&self, id: DrawableId) -> bool {
        self.scanout_writes.contains(&id)
    }

    /// The last-write fence of scanout-fenced `id`.
    pub fn scanout_write_fence(&self, id: DrawableId) -> Option<&ScanoutWriteFence> {
        self.scanout_write_fence.get(&id)
    }

    /// Drain the unsubmitted scanout writes, except `held` (written by work
    /// not yet in the submit group).
    pub(crate) fn take_scanout_writes(
        &mut self,
        held: &std::collections::HashSet<DrawableId>,
    ) -> Vec<DrawableId> {
        let (kept, taken) = std::mem::take(&mut self.scanout_writes)
            .into_iter()
            .partition(|id| held.contains(id));
        self.scanout_writes = kept;
        taken
    }

    /// Record the fence of the submit that wrote `ids`.
    pub(crate) fn set_scanout_write_fence(
        &mut self,
        ids: &[DrawableId],
        fence: &ScanoutWriteFence,
    ) {
        for id in ids {
            if self.scanout_fenced.contains(id) {
                self.scanout_write_fence.insert(*id, fence.clone());
            }
        }
    }

    /// GLX-TFP (Task 2.3): drop the sync-only fd dup for `id`. Called by
    /// the backend at export teardown. Also purges any pending
    /// `exported_writes` entry so a torn-down export can't be waited on.
    pub fn clear_exported_sync_fd(&mut self, id: DrawableId) {
        self.exported_sync.remove(&id);
        self.exported_writes.retain(|&w| w != id);
        self.prewaited_exported_writes.remove(&id);
    }

    /// GLX-TFP (Task 2.3): true iff `id` currently has a sync-only dma-buf
    /// fd registered (i.e. is live-exported to a GL consumer).
    pub fn is_exported(&self, id: DrawableId) -> bool {
        self.exported_sync.contains_key(&id)
    }

    pub fn exported_sync_fd(&self, id: DrawableId) -> Option<Arc<OwnedFd>> {
        self.exported_sync.get(&id).cloned()
    }

    /// GLX-TFP (Task 2.3): drain the exported-writes accumulator and
    /// resolve each id to its sync fd `Arc`, deduped. Returned at the
    /// flush chokepoint so the platform can wait/publish around the
    /// `vkQueueSubmit2`. Entries whose fd was cleared between stamp and
    /// flush are skipped.
    pub(crate) fn take_exported_writes(&mut self) -> Vec<(Arc<OwnedFd>, bool)> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for id in self.exported_writes.drain(..) {
            if seen.insert(id)
                && let Some(fd) = self.exported_sync.get(&id)
            {
                out.push((Arc::clone(fd), self.prewaited_exported_writes.remove(&id)));
            }
        }
        out
    }

    /// Authorize one exported write to bypass the queue-level old-reader
    /// wait. Refuse when an earlier write to the same backing is already
    /// pending in the current submit group: that older write was not covered
    /// by the Present gate's fence snapshot.
    pub fn begin_prewaited_exported_write(&mut self, id: DrawableId) {
        if self.exported_sync.contains_key(&id) && !self.exported_writes.contains(&id) {
            self.prewaited_exported_writes.insert(id);
        }
    }

    /// Revoke an unused authorization (for example, a fully clipped Present).
    pub fn end_prewaited_exported_write(&mut self, id: DrawableId) {
        if !self.exported_writes.contains(&id) {
            self.prewaited_exported_writes.remove(&id);
        }
    }

    /// Bump `topology_generation` only for a binding of `kind` that
    /// visibility reads: a `Window` or `Root` drawable.
    fn bump_topology_for(&mut self, kind: DrawableKind) {
        if matches!(kind, DrawableKind::Window | DrawableKind::Root) {
            self.topology_generation = self.topology_generation.wrapping_add(1);
        }
    }

    /// Allocate a fresh drawable. The caller has already built
    /// the `Storage` (via GpuCore in production, or
    /// `Storage::for_tests_null` in unit tests). Refcount
    /// starts at 1; layout is `UNDEFINED`; both damage lists
    /// empty.
    ///
    /// # Errors
    ///
    /// - `XidInUse` if `xid` already maps to a drawable.
    pub fn allocate(
        &mut self,
        xid: u32,
        kind: DrawableKind,
        depth: u8,
        scene_participating: bool,
        storage: Storage,
    ) -> Result<DrawableId, AllocError> {
        if self.by_xid.contains_key(&xid) {
            return Err(AllocError::XidInUse);
        }
        let id = DrawableId(self.next_id);
        self.next_id = self.next_id.checked_add(1).expect("DrawableId overflow");
        let drawable = Drawable {
            id,
            xid,
            kind,
            depth,
            refcount: 1,
            scene_participating,
            storage,
            last_render_ticket: None,
            presentation_damage: RegionSet::new(),
            presentation_damage_epoch: 0,
            presentation_damage_epochs: Vec::new(),
            dormant: None,
            content_version: 0,
            content_offset: 0,
            redirected_target: None,
        };
        self.entries.insert(id, drawable);
        self.by_xid.insert(xid, id);
        self.bump_topology_for(kind);
        Ok(id)
    }

    pub fn lookup(&self, xid: u32) -> Option<DrawableId> {
        self.by_xid.get(&xid).copied()
    }

    /// #133 step 3 — record the content offset this storage was
    /// allocated with. Called right after allocating a window's storage
    /// or a redirect backing, with the border width in force at that
    /// moment; see [`Drawable::content_offset`].
    pub fn set_content_offset(&mut self, id: DrawableId, offset: i32) {
        let mut changed = false;
        if let Some(d) = self.entries.get_mut(&id) {
            changed = d.content_offset != offset;
            d.content_offset = offset;
        }
        if changed {
            self.topology_generation = self.topology_generation.wrapping_add(1);
        }
    }

    /// Diagnostic-only: iterate every `(host_xid, DrawableId)` pair
    /// currently registered. Used by the Ctrl-Alt-F12 drawables dump to
    /// sweep pixmaps that aren't reachable through `windows` /
    /// backings (e.g. e16's menu-item background pixmaps).
    pub fn xid_entries(&self) -> impl Iterator<Item = (u32, DrawableId)> + '_ {
        self.by_xid.iter().map(|(&xid, &id)| (xid, id))
    }

    /// Diagnostic-only: every live drawable, including ones detached from their xid.
    pub fn drawables(&self) -> impl Iterator<Item = &Drawable> + '_ {
        self.entries.values()
    }

    /// Diagnostic-only: whether `id` is parked waiting for its fence.
    pub fn is_pending_retire(&self, id: DrawableId) -> bool {
        self.pending_retire.contains(&id)
    }

    /// Shutdown-only: destroy every remaining drawable's Vk
    /// storage. The runtime release path (`destroy_now`) walks
    /// from `decref` → `poll_pending_retire`, so any drawable
    /// still in `entries` at shutdown was alive at SIGTERM (e.g.
    /// MATE's resident pixmaps when the session quit). Without
    /// this call the entries are dropped silently and their
    /// `VkImage` / `VkImageView` / `VkDeviceMemory` handles leak
    /// to `vkDestroyDevice`'s `has N leaked objects` warning
    /// (948 VkDeviceMemory observed on bee/MATE 2026-05-31 after
    /// the FenceTicket fix). Idempotent: `Storage::destroy`
    /// nulls handles after pool-return and the direct-destroy
    /// path is null-guarded throughout, so re-calling is safe.
    /// Caller is `KmsBackend::shutdown_destroy_drawables` from
    /// `lib.rs`'s explicit shutdown block.
    pub fn shutdown_destroy_all(&mut self, gpu: &GpuCore) {
        self.by_xid.clear();
        self.pending_retire.clear();
        for (_, mut drawable) in self.entries.drain() {
            drawable.storage.destroy(gpu);
        }
    }

    pub fn get(&self, id: DrawableId) -> Option<&Drawable> {
        self.entries.get(&id)
    }

    pub(crate) fn get_mut(&mut self, id: DrawableId) -> Option<&mut Drawable> {
        self.entries.get_mut(&id)
    }

    pub fn get_by_xid(&self, xid: u32) -> Option<&Drawable> {
        self.lookup(xid).and_then(|id| self.get(id))
    }

    pub(crate) fn get_by_xid_mut(&mut self, xid: u32) -> Option<&mut Drawable> {
        let id = self.lookup(xid)?;
        self.entries.get_mut(&id)
    }

    /// `id`'s dormancy reason, if it is dormant. For tests that observe the
    /// dormancy outcome of a paint or a structural change.
    #[cfg(any(test, feature = "test-support"))]
    pub fn dormant_for_tests(&self, id: DrawableId) -> Option<DormantReason> {
        self.entries.get(&id).and_then(|d| d.dormant)
    }

    /// Set scanout-fenced `id`'s last-write fence directly.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests_set_scanout_write_fence(&mut self, id: DrawableId, fence: ScanoutWriteFence) {
        self.set_scanout_write_fence(&[id], &fence);
    }

    /// Mark `id` as an imported dma-buf for tests that model one.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests_set_imported_dmabuf(&mut self, id: DrawableId, meta: ImportedDmabufMetadata) {
        if let Some(d) = self.entries.get_mut(&id) {
            d.storage.imported_dmabuf = Some(meta);
        }
    }

    pub fn incref(&mut self, id: DrawableId) {
        if let Some(d) = self.entries.get_mut(&id) {
            d.refcount = d.refcount.saturating_add(1);
        }
    }

    /// Detach the xid → DrawableId mapping for `xid`, without
    /// touching the drawable's refcount. The drawable stays alive
    /// in `entries` for any holders that captured the id (Pictures,
    /// in-flight compose ops). Used by `configure_subwindow`'s
    /// resize path: the window's storage is being replaced with a
    /// fresh allocation, so the xid map needs to retarget, but
    /// existing Picture refcounts on the old storage must not be
    /// dropped (the picture's next `store.lookup(xid)` will return
    /// the new id — which is what the caller installs next).
    ///
    /// Idempotent: missing mappings are silently ignored.
    pub fn detach_xid(&mut self, xid: u32) {
        if let Some(kind) = self
            .by_xid
            .remove(&xid)
            .and_then(|id| self.entries.get(&id).map(|d| d.kind))
        {
            self.bump_topology_for(kind);
        }
    }

    /// Move drawable `id` from its xid to the free `xid`: storage prepared
    /// under a placeholder xid is published by a swap.
    ///
    /// # Errors
    ///
    /// `XidInUse` if `xid` maps to a drawable; nothing changes then (an
    /// unknown `id` is ignored).
    pub fn rebind_xid(&mut self, id: DrawableId, xid: u32) -> Result<(), AllocError> {
        if self.by_xid.contains_key(&xid) {
            return Err(AllocError::XidInUse);
        }
        let Some(drawable) = self.entries.get_mut(&id) else {
            return Ok(());
        };
        if self.by_xid.get(&drawable.xid).copied() == Some(id) {
            self.by_xid.remove(&drawable.xid);
        }
        drawable.xid = xid;
        let kind = drawable.kind;
        self.by_xid.insert(xid, id);
        self.bump_topology_for(kind);
        Ok(())
    }

    /// Drop one reference. If refcount hits zero, decide
    /// retirement: synchronous-destroy if no fence is
    /// pending; otherwise park in `pending_retire`.
    ///
    /// **xid detachment on PendingFence**: when the storage parks
    /// because of an in-flight GPU ticket, the `by_xid` mapping is
    /// removed immediately. The drawable stays alive in `entries`
    /// (and `pending_retire`) until the ticket signals, but the
    /// xid is now free for re-allocation — needed by, e.g.,
    /// `configure_subwindow`'s resize path which calls
    /// `decref` then `allocate(same_xid, …)`. Without this
    /// detachment the re-allocate would fail with `XidInUse` and
    /// the caller would silently keep the old (now-orphaned) storage.
    /// Id-based access stays valid (any in-flight op captured the id
    /// before this point), so this only affects xid-based lookups.
    pub fn decref<F>(
        &mut self,
        gpu: &mut GpuCore,
        id: DrawableId,
        on_destroyed: F,
    ) -> RetireDecision
    where
        F: FnOnce(DrawableId),
    {
        let Some(drawable) = self.entries.get_mut(&id) else {
            return RetireDecision::Destroyed;
        };
        if drawable.refcount > 1 {
            drawable.refcount -= 1;
            return RetireDecision::StillReferenced;
        }
        drawable.refcount = 0;
        let ticket_ready = match drawable.last_render_ticket.as_ref() {
            None => true,
            Some(t) => match gpu.vk.as_ref() {
                Some(vk) => t.poll_signaled(vk),
                None => true, // no Vk (tests) — treat as signaled
            },
        };
        if ticket_ready {
            // Engine-cache invalidation must fire BEFORE
            // `destroy_now` so cached `VkImageView`s are
            // destroyed while their underlying `VkImage` is still
            // alive (the Vulkan-spec-clean ordering — view
            // destruction is technically independent of the image
            // but VUID-best-practice + most validation layers
            // expect view-first). Caller threads the closure
            // through to bridge `&mut DrawableStore` with
            // `&mut RenderEngine` (disjoint sibling fields on
            // `KmsBackend`).
            on_destroyed(id);
            self.destroy_now(gpu, id);
            RetireDecision::Destroyed
        } else {
            // Detach from xid map so the xid is free for re-alloc
            // (configure_subwindow resize). entries[id] persists for
            // pending_retire poll.
            //
            // Only when the mapping still points at THIS drawable —
            // the same guard `destroy_now` carries, and for the same
            // reason. #133 step 6 (P8) retains the old storage ACROSS
            // the re-allocate so a border-width change can copy the
            // content forward, so by the time this decref runs the xid
            // already resolves to the NEW drawable; a blanket remove
            // here orphaned the window (`storage_extent_for_tests`
            // came back `None` and nothing sampled it again).
            let xid = drawable.xid;
            let kind = drawable.kind;
            if self.by_xid.get(&xid).copied() == Some(id) {
                self.by_xid.remove(&xid);
                self.bump_topology_for(kind);
            }
            self.pending_retire.push(id);
            RetireDecision::PendingFence
        }
    }

    /// Internal: destroy storage and remove from maps.
    ///
    /// Only removes the `by_xid[xid]` mapping if it currently
    /// points to **this** DrawableId. Necessary because
    /// `decref → PendingFence` already detaches the xid map and
    /// the same xid may have been re-allocated (e.g.
    /// `configure_subwindow`'s resize: decref → alloc with same
    /// xid → new DrawableId installed). When the parked old
    /// drawable's fence eventually signals and destroy_now runs,
    /// a blanket `by_xid.remove(xid)` would nuke the NEW
    /// drawable's lookup, "orphaning" the resized window.
    fn destroy_now(&mut self, gpu: &mut GpuCore, id: DrawableId) {
        let Some(mut drawable) = self.entries.remove(&id) else {
            return;
        };
        self.untrack_scanout_writes(id);
        if self.by_xid.get(&drawable.xid).copied() == Some(id) {
            self.by_xid.remove(&drawable.xid);
            self.bump_topology_for(drawable.kind);
        }
        drawable.storage.destroy(gpu);
        // last_render_ticket drops here; its Rc inner refcount
        // ensures the underlying fence handle stays alive until
        // every consumer that cloned it has also dropped.
    }

    /// Flip scene-participation. When set to false, **clears
    /// unpresented presentation damage and bumps the epoch**
    /// (per codex round 1 point 5): an unmap means the scene
    /// shouldn't repaint from this storage; any in-flight
    /// snapshot that ack's against the new epoch will become
    /// a no-op subtract against an empty set. Protocol damage
    /// unaffected.
    pub fn set_scene_participating(&mut self, id: DrawableId, v: bool) {
        let Some(d) = self.entries.get_mut(&id) else {
            return;
        };
        let was = d.scene_participating;
        d.scene_participating = v;
        if was != v {
            self.scene_damage_generation = self.scene_damage_generation.wrapping_add(1);
            self.topology_generation = self.topology_generation.wrapping_add(1);
        }
        if was && !v {
            d.presentation_damage.clear();
            d.presentation_damage_epochs.clear();
            d.presentation_damage_epoch = d.presentation_damage_epoch.checked_add(1).unwrap_or(0);
        }
    }

    /// Accumulate presentation damage. No-op on non-scene-
    /// participating drawables (pixmaps, Manual-redirected
    /// backings). Bumps `presentation_damage_epoch` whenever
    /// damage was actually appended.
    ///
    /// Protocol-side `DamageNotify` fanout is handled by
    /// `yserver-core::core_loop::damage_fanout` at the request
    /// layer (see spec §I5 amendment), independent of this
    /// store.
    pub fn damage(&mut self, id: DrawableId, rect: vk::Rect2D) {
        let Some(d) = self.entries.get_mut(&id) else {
            return;
        };
        if d.scene_participating {
            self.scene_damage_generation = self.scene_damage_generation.wrapping_add(1);
            let before = d.presentation_damage.rects().len();
            d.presentation_damage.add(rect);
            d.presentation_damage_epoch = d.presentation_damage_epoch.checked_add(1).unwrap_or(0);
            let after = d.presentation_damage.rects().len();
            if after == before + 1 {
                d.presentation_damage_epochs
                    .push(d.presentation_damage_epoch);
            } else if after != before {
                // Collapsed to the bounding box: it holds this paint too.
                d.presentation_damage_epochs = vec![d.presentation_damage_epoch; after];
            }
            // A window whose last paint was under a cover may be painting its
            // visible part now: re-arm. A window nothing of which is drawn
            // cannot become visible by painting, so it stays dormant.
            if d.dormant == Some(DormantReason::HiddenDamage) {
                d.dormant = None;
            }
        }
    }

    /// True if any scene-participating drawable has undrained
    /// presentation damage — i.e. a client painted a visible window
    /// and the SceneCompositor has not composed it yet. `next_wakeup`
    /// / `maybe_composite` consult this so that *content* paint arms a
    /// compose, not only structural map/unmap/restack changes
    /// (`scene_structure_dirty`). Without it, a window painted after
    /// its map-compose already ran is stranded until an unrelated
    /// event pokes the loop (the xfce submenu bug). Cheap: short-
    /// circuits on the first match, no allocation.
    pub fn has_pending_presentation_damage(&self) -> bool {
        self.entries.values().any(|d| {
            d.scene_participating && !d.presentation_damage.is_empty() && d.dormant.is_none()
        })
    }

    /// The drawables [`Self::has_pending_presentation_damage`] counts, by id —
    /// armed, scene-participating, with damage waiting. The tick's pre-walk
    /// predicate tests these against each output's retained set of drawables
    /// that emitted pieces there, so an output the damaged window is not on
    /// need not walk. Small in practice: at most the windows that painted since
    /// the last compose.
    pub fn armed_damaged_ids(&self) -> Vec<DrawableId> {
        self.entries
            .iter()
            .filter(|(_, d)| {
                d.scene_participating && !d.presentation_damage.is_empty() && d.dormant.is_none()
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// Reconcile dormancy from what the walk did on ALL outputs this tick.
    ///
    /// `presented`: sampled sources whose pending damage reached the screen on
    /// some output (projected `Visible`), was off-output (forces a compose that
    /// acks it), or had no damage. `had_pieces`: sources that emitted at least
    /// one piece on some output. A scene-participating drawable with undrained
    /// damage that is in neither set is `NoPieces`; one that emitted pieces but
    /// presented none of its damage is `HiddenDamage` — see [`DormantReason`]
    /// for the two re-arm rules. The damage itself is PRESERVED. MUST be called
    /// only when every output walked (`build_scene` ran), so a drawable visible
    /// only on a mid-flip output isn't mis-flagged. Ids are *sampled source*
    /// ids (a redirected Automatic window is sampled via its backing).
    ///
    /// 2026-09-04: `presented` is really "presented by a walked output, OR
    /// possibly presentable by an output that did not walk this tick" and
    /// `had_pieces` is "has pieces on some output, retained" — the tick builds
    /// both with `scene::dormancy_inputs`, so this runs on any tick where at
    /// least one output walked, not only when all did.
    /// Returns the drawables whose dormancy CHANGED, so the caller can log the
    /// transitions. A stranded window — damage pending, dormancy wrong — shows
    /// on screen as content that only heals where something else happens to
    /// compose, and the reason (`NoPieces` never re-arms on paint,
    /// `HiddenDamage` does) is what separates a correct verdict from a bug.
    pub fn reconcile_offscreen_no_draw(
        &mut self,
        presented: &HashSet<DrawableId>,
        had_pieces: &HashSet<DrawableId>,
    ) -> Vec<(DrawableId, Option<DormantReason>)> {
        let mut changed = Vec::new();
        for (id, d) in &mut self.entries {
            let before = d.dormant;
            if !d.scene_participating || d.presentation_damage.is_empty() || presented.contains(id)
            {
                d.dormant = None;
            } else if had_pieces.contains(id) {
                d.dormant = Some(DormantReason::HiddenDamage);
            } else {
                d.dormant = Some(DormantReason::NoPieces);
            }
            if before != d.dormant {
                changed.push((*id, d.dormant));
            }
        }
        changed
    }

    /// Snapshot for the SceneCompositor to ack later.
    /// Returns `None` if the drawable doesn't exist or isn't
    /// scene-participating (no presentation damage to peek).
    pub fn peek_presentation_damage(&self, id: DrawableId) -> Option<DamageSnapshot> {
        let d = self.entries.get(&id)?;
        if !d.scene_participating {
            return None;
        }
        Some(DamageSnapshot {
            id,
            epoch: d.presentation_damage_epoch,
            region: d.presentation_damage.clone(),
        })
    }

    /// Ack: if `snap.epoch == current_epoch`, clear live
    /// damage. If `snap.epoch < current_epoch`, paint arrived
    /// between peek and ack — drop only the rects added at or
    /// before `snap.epoch`, so post-peek damage survives however
    /// many outputs ack overlapping snapshots.
    ///
    /// Per codex round 1 point 5: if scene_participating
    /// flipped to false since the snapshot, the live damage
    /// is already empty and the ack is a no-op.
    pub fn ack_presentation_damage(&mut self, snap: DamageSnapshot) {
        let Some(d) = self.entries.get_mut(&snap.id) else {
            return;
        };
        if snap.epoch == d.presentation_damage_epoch {
            d.presentation_damage.clear();
            d.presentation_damage_epochs.clear();
        } else {
            let mut kept = RegionSet::new();
            let mut epochs = Vec::new();
            for (rect, epoch) in d
                .presentation_damage
                .rects()
                .iter()
                .zip(&d.presentation_damage_epochs)
            {
                if *epoch > snap.epoch {
                    kept.add(*rect);
                    epochs.push(*epoch);
                }
            }
            d.presentation_damage = kept;
            d.presentation_damage_epochs = epochs;
        }
    }

    /// Stage 4a — set or clear a window's COMPOSITE redirect
    /// routing. `Some(backing_id)` routes future paint resolution
    /// against `window_id`'s xid (or any descendant whose nearest
    /// redirected ancestor is this drawable) into `backing_id`;
    /// `None` un-redirects. No side effects on damage / refcount /
    /// `scene_participating` — those flips belong to the protocol
    /// handler in 4c via the dedicated Backend methods.
    pub fn set_redirected_target(&mut self, window_id: DrawableId, backing_id: Option<DrawableId>) {
        self.topology_generation = self.topology_generation.wrapping_add(1);
        // Diagnostic trace (TEMP — Stage 4d "opaque black backing"
        // investigation). Every redirect-route mutation matters
        // because clearing the route makes future paints land on
        // W's own storage instead of B. Volume is bounded by the
        // small number of redirected windows per session, so the
        // trace is left at log::trace! and gated by the
        // `yserver::kms::render::store` target.
        if log::log_enabled!(target: "yserver::kms::render::store", log::Level::Trace) {
            let old = self
                .entries
                .get(&window_id)
                .and_then(|d| d.redirected_target);
            log::trace!(
                target: "yserver::kms::render::store",
                "set_redirected_target window={window_id:?} old={old:?} new={backing_id:?}",
            );
        }
        if let Some(d) = self.entries.get_mut(&window_id) {
            d.redirected_target = backing_id;
        }
    }

    /// Stage 4a — leaf accessor returning the per-drawable
    /// `redirected_target`. Returns `None` if the drawable
    /// doesn't exist or isn't redirected. The full ancestor walk
    /// lives on `KmsBackend::resolve_paint_target` because it
    /// needs window-geometry metadata (`windows`) that isn't
    /// in the store.
    pub fn redirected_target(&self, id: DrawableId) -> Option<DrawableId> {
        self.entries.get(&id)?.redirected_target
    }

    /// True when some live window drawable currently routes paint into
    /// `candidate` via `set_redirected_target(..., Some(candidate))`.
    /// This captures real redirected-backing identity even when the
    /// backing was allocated through the generic pixmap path.
    pub(crate) fn is_active_redirect_target(&self, candidate: DrawableId) -> bool {
        self.entries
            .values()
            .any(|d| d.redirected_target == Some(candidate))
    }

    /// Record an in-flight ticket. Coalesces: replaces any
    /// prior ticket. The Rc inner stays alive in other
    /// holders (e.g. SceneCompositor's pending-ack list) per
    /// cross-cutting §5.
    pub fn touch_render_fence(&mut self, id: DrawableId, ticket: FenceTicket) {
        if let Some(d) = self.entries.get_mut(&id) {
            d.last_render_ticket = Some(ticket);
        }
        // GLX-TFP (Task 2.3): every write stamps its destination here, so
        // this is the single point that catches ALL mutation paths
        // (fills/clears/copies/composite/uploads). Record exported
        // destinations for the bidirectional implicit-sync wait/publish
        // at the flush chokepoint.
        if self.exported_sync.contains_key(&id) {
            self.exported_writes.push(id);
        }
    }

    /// Stamp `id` as WRITTEN by `ticket`. Unlike [`Self::touch_render_fence`],
    /// which read sources share, this queues a scanout-fenced drawable for
    /// its write fence (D7).
    pub fn touch_render_write(&mut self, id: DrawableId, ticket: FenceTicket) {
        self.touch_render_fence(id, ticket);
        if self.scanout_fenced.contains(&id) && !self.scanout_writes.contains(&id) {
            self.scanout_writes.push(id);
        }
    }

    /// Sweep `pending_retire`. Drawables whose ticket has
    /// signaled (or never had one) get destroyed and removed.
    /// `on_destroyed` is invoked per drawable BEFORE its storage
    /// is destroyed, so engine-side caches keyed on `DrawableId`
    /// (e.g. `RenderEngine::drawable_view_cache`) can drop their
    /// `VkImageView`s while the underlying `VkImage` is still
    /// alive.
    pub fn poll_pending_retire<F>(&mut self, gpu: &mut GpuCore, mut on_destroyed: F)
    where
        F: FnMut(DrawableId),
    {
        let mut survivors = Vec::with_capacity(self.pending_retire.len());
        let mut to_destroy = Vec::new();
        for id in std::mem::take(&mut self.pending_retire) {
            let ready = match self.entries.get(&id) {
                None => true, // already gone
                Some(d) => match d.last_render_ticket.as_ref() {
                    None => true,
                    Some(t) => match gpu.vk.as_ref() {
                        Some(vk) => t.poll_signaled(vk),
                        None => true,
                    },
                },
            };
            if ready {
                to_destroy.push(id);
            } else {
                survivors.push(id);
            }
        }
        for id in to_destroy {
            on_destroyed(id);
            self.destroy_now(gpu, id);
        }
        self.pending_retire = survivors;
    }

    /// Number of live entries (test introspection).
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Number of entries pending retirement.
    pub fn pending_retire_count(&self) -> usize {
        self.pending_retire.len()
    }

    /// Bump a drawable's `content_version` (saturating). Call on every
    /// successful pixel write. No-op for an unknown id.
    pub fn mark_contents_modified(&mut self, id: DrawableId) {
        if let Some(d) = self.get_mut(id) {
            d.content_version = d.content_version.saturating_add(1);
        }
    }

    /// Stage-1b-era compatibility constructor (was `stub()`).
    /// Kept so existing callers in `kms::render::backend` continue
    /// to compile until they're updated to call `new()`.
    pub(crate) fn stub() -> Self {
        Self::new()
    }
}

// ────────────────────────────────────────────────────────────────
// Tests
// ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_storage() -> Storage {
        Storage::for_tests_null(
            vk::Extent2D {
                width: 16,
                height: 16,
            },
            vk::Format::B8G8R8A8_UNORM,
        )
    }

    fn rect(x: i32, y: i32, w: u32, h: u32) -> vk::Rect2D {
        vk::Rect2D {
            offset: vk::Offset2D { x, y },
            extent: vk::Extent2D {
                width: w,
                height: h,
            },
        }
    }

    #[test]
    fn region_set_add_stays_bounded_and_covers_all_damage() {
        // Regression (wmaker restack/draw storm → machine lock-up, no ZAP):
        // presentation damage accumulated unbounded, and O(n·m)
        // RegionSet::subtract in the page-flip handler then wedged the
        // single-threaded core loop. `add` must keep the set bounded
        // (coalescing to the bounding rect past a cap) while never losing
        // damage — the bounding rect must still cover everything added.
        let mut rs = RegionSet::new();
        for i in 0..10_000i32 {
            rs.add(rect(i, 0, 1, 1));
        }
        assert!(
            rs.rects().len() <= 256,
            "RegionSet must stay bounded under heavy add, got {}",
            rs.rects().len(),
        );
        let b = rs.bounding_rect().expect("non-empty");
        assert_eq!(b.offset.x, 0, "bounding rect starts at first damage");
        assert!(
            b.offset.x.saturating_add_unsigned(b.extent.width) >= 10_000,
            "bounding rect must still cover ALL added damage (no lost repaint)",
        );
    }

    #[test]
    fn region_set_subtract_still_removes_exact_matches_under_cap() {
        // Guard: the common small-set path (exact-match removal) is intact.
        let mut a = RegionSet::new();
        a.add(rect(0, 0, 10, 10));
        a.add(rect(20, 0, 10, 10));
        let mut b = RegionSet::new();
        b.add(rect(0, 0, 10, 10));
        a.subtract(&b);
        assert_eq!(a.rects().len(), 1);
        assert_eq!(a.rects()[0], rect(20, 0, 10, 10));
    }

    #[test]
    fn region_set_subtract_preserves_damage_added_after_snapshot() {
        let mut live = RegionSet::new();
        let full = rect(0, 0, 1920, 1080);
        live.add(full);
        let submitted = live.snapshot();
        // A second Configure/Map arrives while the first flip is pending.
        live.add(full);

        live.subtract(&submitted);

        assert_eq!(live.rects(), &[full]);
    }

    #[test]
    fn allocate_and_lookup() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1234, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect("allocate");
        assert_eq!(s.lookup(0x1234), Some(id));
        let d = s.get(id).expect("get");
        assert_eq!(d.xid, 0x1234);
        assert_eq!(d.kind, DrawableKind::Pixmap);
        assert_eq!(d.depth, 32);
        assert_eq!(d.refcount, 1);
        assert!(!d.scene_participating);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prewait_authorization_is_one_shot_and_rejects_earlier_writes() {
        use nix::sys::eventfd::{EfdFlags, EventFd};

        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1234, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect("allocate");
        let fd: OwnedFd =
            EventFd::from_value_and_flags(0, EfdFlags::EFD_NONBLOCK | EfdFlags::EFD_CLOEXEC)
                .expect("eventfd")
                .into();
        s.set_exported_sync_fd(id, Arc::new(fd));

        s.begin_prewaited_exported_write(id);
        s.exported_writes.push(id);
        s.end_prewaited_exported_write(id);
        let first = s.take_exported_writes();
        assert_eq!(first.len(), 1);
        assert!(first[0].1, "authorization survives until the write flush");

        s.exported_writes.push(id);
        s.begin_prewaited_exported_write(id);
        let second = s.take_exported_writes();
        assert_eq!(second.len(), 1);
        assert!(!second[0].1, "an earlier pending write cannot be covered");
    }

    #[test]
    fn allocate_rejects_xid_collision() {
        let mut s = DrawableStore::new();
        s.allocate(0x1, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect("first");
        let err = s
            .allocate(0x1, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect_err("collision");
        assert!(matches!(err, AllocError::XidInUse));
    }

    #[test]
    fn decref_destroys_immediately_when_no_ticket() {
        let mut s = DrawableStore::new();
        let mut gpu = GpuCore::for_tests();
        let id = s
            .allocate(0x1, DrawableKind::Pixmap, 32, false, stub_storage())
            .unwrap();
        assert_eq!(s.decref(&mut gpu, id, |_| {}), RetireDecision::Destroyed);
        assert!(s.lookup(0x1).is_none());
        assert_eq!(s.len(), 0);
    }

    #[test]
    fn incref_then_decref_keeps_alive() {
        let mut s = DrawableStore::new();
        let mut gpu = GpuCore::for_tests();
        let id = s
            .allocate(0x1, DrawableKind::Pixmap, 32, false, stub_storage())
            .unwrap();
        s.incref(id);
        assert_eq!(
            s.decref(&mut gpu, id, |_| {}),
            RetireDecision::StillReferenced
        );
        assert!(s.lookup(0x1).is_some());
        assert_eq!(s.decref(&mut gpu, id, |_| {}), RetireDecision::Destroyed);
        assert!(s.lookup(0x1).is_none());
    }

    #[test]
    fn damage_pixmap_is_no_op() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Pixmap, 32, false, stub_storage())
            .unwrap();
        s.damage(id, rect(0, 0, 4, 4));
        let d = s.get(id).unwrap();
        assert!(d.presentation_damage.is_empty());
        assert_eq!(d.presentation_damage_epoch, 0);
    }

    #[test]
    fn damage_window_accumulates_presentation_and_bumps_epoch() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.damage(id, rect(0, 0, 4, 4));
        let d = s.get(id).unwrap();
        assert_eq!(d.presentation_damage.rects().len(), 1);
        assert_eq!(d.presentation_damage_epoch, 1);
        s.damage(id, rect(8, 8, 2, 2));
        assert_eq!(s.get(id).unwrap().presentation_damage_epoch, 2);
    }

    #[test]
    fn peek_and_ack_clears_when_epoch_matches() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.damage(id, rect(0, 0, 4, 4));
        let snap = s.peek_presentation_damage(id).expect("snap");
        assert_eq!(snap.epoch, 1);
        s.ack_presentation_damage(snap);
        assert!(s.get(id).unwrap().presentation_damage.is_empty());
    }

    #[test]
    fn paint_between_peek_and_ack_survives() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.damage(id, rect(0, 0, 4, 4));
        let snap = s.peek_presentation_damage(id).unwrap();
        // Paint arrives between peek and ack.
        s.damage(id, rect(8, 8, 2, 2));
        s.ack_presentation_damage(snap);
        // The post-peek paint survives.
        let live = &s.get(id).unwrap().presentation_damage;
        assert_eq!(live.rects().len(), 1);
        assert_eq!(live.rects()[0].offset, vk::Offset2D { x: 8, y: 8 });
    }

    /// Two outputs carried overlapping snapshots of one full-window paint
    /// rect; the second ack must not take the next paint of that rect with it
    /// (vng two-output span-paint: both outputs left one fill behind).
    #[test]
    fn overlapping_acks_keep_a_newer_paint_of_the_same_rect() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        let r = rect(0, 0, 64, 64);
        s.damage(id, r);
        let out1 = s.peek_presentation_damage(id).unwrap();
        s.damage(id, r);
        let out0 = s.peek_presentation_damage(id).unwrap();
        s.ack_presentation_damage(out1);
        s.damage(id, r);
        s.ack_presentation_damage(out0);
        let d = s.get(id).unwrap();
        assert_eq!(
            d.presentation_damage.rects(),
            &[r],
            "the third paint is unpresented"
        );
        let last = s.peek_presentation_damage(id).unwrap();
        s.ack_presentation_damage(last);
        assert!(s.get(id).unwrap().presentation_damage.is_empty());
    }

    #[test]
    fn set_scene_participating_false_clears_unpresented_damage() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.damage(id, rect(0, 0, 4, 4));
        assert_eq!(s.get(id).unwrap().presentation_damage.rects().len(), 1);
        let epoch_before = s.get(id).unwrap().presentation_damage_epoch;
        s.set_scene_participating(id, false);
        let d = s.get(id).unwrap();
        assert!(d.presentation_damage.is_empty());
        assert!(d.presentation_damage_epoch > epoch_before);
    }

    /// Idle free-run fix (cut 2b): a scene-participating window with
    /// damage that `build_scene` did NOT draw (not in the `drawn` set)
    /// is flagged out of the compose scheduler — but its damage is
    /// PRESERVED, and being drawn again re-includes it.
    #[test]
    fn reconcile_offscreen_no_draw_gates_scheduler_but_preserves_damage() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.damage(id, rect(0, 0, 4, 4));
        assert!(
            s.has_pending_presentation_damage(),
            "fresh damage on a scene window arms the scheduler",
        );

        // Not drawn on any output this tick → flag off-screen.
        s.reconcile_offscreen_no_draw(&HashSet::new(), &HashSet::new());
        assert!(
            !s.has_pending_presentation_damage(),
            "un-drawable off-screen damage must not arm the scheduler (idle spin)",
        );
        assert_eq!(s.get(id).unwrap().dormant, Some(DormantReason::NoPieces));
        assert_eq!(
            s.get(id).unwrap().presentation_damage.rects().len(),
            1,
            "damage must be PRESERVED, not cleared",
        );

        // Drawn this tick (e.g. it came on-screen) → flag cleared →
        // counted again so its damage composes + drains.
        let drawn: HashSet<DrawableId> = std::iter::once(id).collect();
        s.reconcile_offscreen_no_draw(&drawn, &drawn);
        assert!(
            s.has_pending_presentation_damage(),
            "a drawn window's damage re-arms the scheduler",
        );
    }

    /// Two drawables with pending damage, only one presented: the other is
    /// flagged, and the scheduler stays armed for the presented one alone.
    #[test]
    fn reconcile_flags_only_the_drawables_left_out_of_the_presented_set() {
        let mut s = DrawableStore::new();
        let shown = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        let hidden = s
            .allocate(0x2, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.damage(shown, rect(0, 0, 4, 4));
        s.damage(hidden, rect(0, 0, 4, 4));
        let presented: HashSet<DrawableId> = std::iter::once(shown).collect();
        s.reconcile_offscreen_no_draw(&presented, &presented);
        assert!(s.get(shown).unwrap().dormant.is_none());
        assert_eq!(
            s.get(hidden).unwrap().dormant,
            Some(DormantReason::NoPieces)
        );
        assert!(
            s.has_pending_presentation_damage(),
            "the presented drawable still arms the scheduler"
        );
        s.reconcile_offscreen_no_draw(&HashSet::new(), &HashSet::new());
        assert!(!s.has_pending_presentation_damage());
        assert_eq!(s.get(hidden).unwrap().presentation_damage.rects().len(), 1);
    }

    /// Coordinator review of fix 1 (2026-09-04): a partially covered window
    /// whose paint was hidden once must re-arm on its NEXT paint, which may
    /// land in the visible part. A fully un-drawable window must not.
    #[test]
    fn a_paint_rearms_hidden_damage_dormancy_but_not_no_pieces() {
        let mut s = DrawableStore::new();
        let half = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        let gone = s
            .allocate(0x2, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.damage(half, rect(0, 0, 4, 4));
        s.damage(gone, rect(0, 0, 4, 4));
        // `half` emitted pieces but presented none of its damage; `gone`
        // emitted nothing at all.
        let pieces: HashSet<DrawableId> = std::iter::once(half).collect();
        s.reconcile_offscreen_no_draw(&HashSet::new(), &pieces);
        assert_eq!(
            s.get(half).unwrap().dormant,
            Some(DormantReason::HiddenDamage)
        );
        assert_eq!(s.get(gone).unwrap().dormant, Some(DormantReason::NoPieces));
        assert!(!s.has_pending_presentation_damage());
        // A new paint into the hidden-damage window re-arms it …
        s.damage(half, rect(1, 1, 2, 2));
        assert!(s.get(half).unwrap().dormant.is_none());
        assert!(
            s.has_pending_presentation_damage(),
            "the next paint may be visible: it must wake the tick"
        );
        // … and a new paint into the no-pieces window does not.
        s.reconcile_offscreen_no_draw(&HashSet::new(), &HashSet::new());
        assert!(!s.has_pending_presentation_damage());
        s.damage(gone, rect(1, 1, 2, 2));
        assert_eq!(s.get(gone).unwrap().dormant, Some(DormantReason::NoPieces));
        assert!(
            !s.has_pending_presentation_damage(),
            "nothing of it can appear without a structural change; stay dormant"
        );
    }

    /// Only a write stamp queues a scanout-fenced drawable for its write
    /// fence; read stamps and untracked drawables never do.
    #[test]
    fn touch_render_write_queues_only_fenced_destinations() {
        let mut s = DrawableStore::new();
        let fenced = s
            .allocate(0x1, DrawableKind::Pixmap, 24, false, stub_storage())
            .unwrap();
        let plain = s
            .allocate(0x2, DrawableKind::Pixmap, 24, false, stub_storage())
            .unwrap();
        s.track_scanout_writes(fenced);
        assert!(matches!(
            s.scanout_write_fence(fenced),
            Some(ScanoutWriteFence::NoPendingWrite)
        ));

        s.touch_render_fence(fenced, FenceTicket::for_tests_stub());
        assert!(
            !s.has_unsubmitted_scanout_write(fenced),
            "a read is no write"
        );
        s.touch_render_write(plain, FenceTicket::for_tests_stub());
        assert!(!s.has_unsubmitted_scanout_write(plain));
        assert!(s.get(plain).unwrap().last_render_ticket.is_some());

        s.touch_render_write(fenced, FenceTicket::for_tests_stub());
        s.touch_render_write(fenced, FenceTicket::for_tests_stub());
        assert!(s.has_unsubmitted_scanout_write(fenced));
        let held = HashSet::from([fenced]);
        assert!(s.take_scanout_writes(&held).is_empty());
        assert!(s.has_unsubmitted_scanout_write(fenced), "held writes stay");
        assert_eq!(s.take_scanout_writes(&HashSet::new()), [fenced]);
        assert!(!s.has_unsubmitted_scanout_write(fenced));

        s.untrack_scanout_writes(fenced);
        s.touch_render_write(fenced, FenceTicket::for_tests_stub());
        assert!(!s.has_unsubmitted_scanout_write(fenced));
        assert!(s.scanout_write_fence(fenced).is_none());
    }

    #[test]
    fn ack_after_unmap_is_noop_against_empty_live_damage() {
        // Codex round 1 point 5: peek; unmap; ack against the
        // stale snapshot. Live damage is already empty; the
        // subtract-by-snapshot is a no-op. No corruption.
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.damage(id, rect(0, 0, 4, 4));
        let snap = s.peek_presentation_damage(id).unwrap();
        s.set_scene_participating(id, false);
        s.ack_presentation_damage(snap);
        let d = s.get(id).unwrap();
        assert!(d.presentation_damage.is_empty());
        assert!(!d.scene_participating);
    }

    #[test]
    fn poll_pending_retire_with_no_ticket_destroys() {
        let mut s = DrawableStore::new();
        let mut gpu = GpuCore::for_tests();
        let id = s
            .allocate(0x1, DrawableKind::Pixmap, 32, false, stub_storage())
            .unwrap();
        // Force into pending_retire by simulating a never-
        // signaled ticket (here we just push id manually since
        // we can't easily construct a FenceTicket in tests).
        s.entries.get_mut(&id).unwrap().refcount = 0;
        s.pending_retire.push(id);
        s.poll_pending_retire(&mut gpu, |_| {});
        // No ticket attached → treated as signaled → destroyed.
        assert!(s.lookup(0x1).is_none());
        assert_eq!(s.pending_retire_count(), 0);
    }

    /// xeyes resize bug: decref → PendingFence + re-allocate the
    /// same xid + later destroy_now of the old drawable MUST NOT
    /// remove `by_xid[xid]` (which now maps to the NEW drawable).
    /// Pre-fix: blanket `by_xid.remove(drawable.xid)` in destroy_now
    /// orphaned the new storage when the old fence eventually
    /// signaled.
    #[test]
    fn decref_then_realloc_then_retire_keeps_new_xid_mapping() {
        let mut s = DrawableStore::new();
        let mut gpu = GpuCore::for_tests();
        // Allocate old; force into pending_retire (simulates an
        // unsignaled ticket). We can't construct a real FenceTicket
        // in the test fixture, so we manually push.
        let old_id = s
            .allocate(0x42, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        s.entries.get_mut(&old_id).unwrap().refcount = 0;
        // Mimic decref → PendingFence: park + detach xid.
        s.pending_retire.push(old_id);
        s.by_xid.remove(&0x42);
        // Re-allocate the SAME xid with fresh storage.
        let new_id = s
            .allocate(0x42, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        assert_ne!(old_id, new_id, "store mints a fresh DrawableId");
        assert_eq!(
            s.lookup(0x42),
            Some(new_id),
            "by_xid now points to the new drawable",
        );
        // Now retire the old drawable. No real ticket attached, so
        // poll_pending_retire treats it as signaled → destroy_now.
        s.poll_pending_retire(&mut gpu, |_| {});
        // The new drawable's xid mapping MUST survive.
        assert_eq!(
            s.lookup(0x42),
            Some(new_id),
            "destroy_now of old drawable preserves new xid mapping",
        );
        assert!(
            s.get(new_id).is_some(),
            "new drawable still alive in entries",
        );
        assert!(s.get(old_id).is_none(), "old drawable destroyed",);
    }

    /// xeyes resize regression with Picture refs: a Picture
    /// wrapping a window increfs the drawable. Pre-fix:
    /// `configure_subwindow`'s `decref(old) → StillReferenced`
    /// kept by_xid mapped to old → `allocate(xid, new)` failed
    /// `XidInUse` → window stayed at old size (heavy visible
    /// artifact). Now: `detach_xid` runs unconditionally,
    /// re-allocate succeeds, old drawable lingers for the
    /// picture's lifetime.
    #[test]
    fn detach_xid_lets_realloc_succeed_even_with_picture_refcount() {
        let mut s = DrawableStore::new();
        let mut gpu = GpuCore::for_tests();
        let id = s
            .allocate(0x42, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        // Simulate a Picture wrapping the window: bump refcount.
        s.incref(id);
        assert_eq!(s.get(id).unwrap().refcount, 2);
        // Simulate configure_subwindow resize sequence:
        s.detach_xid(0x42);
        let r = s.decref(&mut gpu, id, |_| {});
        assert_eq!(
            r,
            RetireDecision::StillReferenced,
            "picture still references the old drawable",
        );
        // Old drawable survives in entries (picture still has it),
        // but its xid mapping is gone.
        assert!(s.get(id).is_some(), "old drawable kept alive by picture");
        assert!(s.lookup(0x42).is_none(), "xid map free for re-alloc");
        // Re-allocate the same xid — pre-fix: XidInUse.
        let new_id = s
            .allocate(0x42, DrawableKind::Window, 24, true, stub_storage())
            .expect("re-alloc must succeed after detach_xid");
        assert_ne!(new_id, id);
        assert_eq!(s.lookup(0x42), Some(new_id));
    }

    /// Stage 4a — `set_redirected_target(Some(B))` makes
    /// `redirected_target(W)` return `Some(B)`. Pure storage-side
    /// state; the full ancestor walk + paint dispatch lives on
    /// `KmsBackend::resolve_paint_target`.
    #[test]
    fn set_redirected_target_stores_backing_id() {
        let mut s = DrawableStore::new();
        let w_id = s
            .allocate(0x100, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        let b_id = s
            .allocate(0x200, DrawableKind::Pixmap, 24, false, stub_storage())
            .unwrap();
        assert_eq!(s.redirected_target(w_id), None);
        s.set_redirected_target(w_id, Some(b_id));
        assert_eq!(s.redirected_target(w_id), Some(b_id));
    }

    /// Stage 4a — `set_redirected_target(None)` clears the route.
    #[test]
    fn set_redirected_target_none_clears_route() {
        let mut s = DrawableStore::new();
        let w_id = s
            .allocate(0x100, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        let b_id = s
            .allocate(0x200, DrawableKind::Pixmap, 24, false, stub_storage())
            .unwrap();
        s.set_redirected_target(w_id, Some(b_id));
        s.set_redirected_target(w_id, None);
        assert_eq!(s.redirected_target(w_id), None);
    }

    /// Stage 4a — flipping `set_redirected_target` does NOT touch
    /// damage / refcount / `scene_participating`. Those flips are
    /// 4c's responsibility via the dedicated Backend methods.
    #[test]
    fn set_redirected_target_has_no_side_effects() {
        let mut s = DrawableStore::new();
        let w_id = s
            .allocate(0x100, DrawableKind::Window, 24, true, stub_storage())
            .unwrap();
        let b_id = s
            .allocate(0x200, DrawableKind::Pixmap, 24, false, stub_storage())
            .unwrap();
        s.damage(w_id, rect(0, 0, 4, 4));
        let epoch_before = s.get(w_id).unwrap().presentation_damage_epoch;
        let refcount_before = s.get(w_id).unwrap().refcount;
        let participating_before = s.get(w_id).unwrap().scene_participating;
        s.set_redirected_target(w_id, Some(b_id));
        let d = s.get(w_id).unwrap();
        assert_eq!(d.presentation_damage.rects().len(), 1);
        assert_eq!(d.presentation_damage_epoch, epoch_before);
        assert_eq!(d.refcount, refcount_before);
        assert_eq!(d.scene_participating, participating_before);
    }

    #[test]
    fn redirected_target_unknown_id_returns_none() {
        let s = DrawableStore::new();
        // Construct a fresh DrawableId that doesn't exist in the store.
        assert_eq!(s.redirected_target(DrawableId(999)), None);
    }

    #[test]
    fn region_set_subtract_exact_match_only() {
        let mut r = RegionSet::new();
        r.add(rect(0, 0, 4, 4));
        r.add(rect(8, 8, 2, 2));
        let mut sub = RegionSet::new();
        sub.add(rect(0, 0, 4, 4));
        r.subtract(&sub);
        assert_eq!(r.rects().len(), 1);
        assert_eq!(r.rects()[0].offset, vk::Offset2D { x: 8, y: 8 });
    }

    #[test]
    fn region_set_zero_extent_ignored() {
        let mut r = RegionSet::new();
        r.add(vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: vk::Extent2D {
                width: 0,
                height: 4,
            },
        });
        r.add(vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: vk::Extent2D {
                width: 4,
                height: 0,
            },
        });
        assert!(r.is_empty());
    }

    /// Stage 3f.10: `Storage::from_pooled` inherits the pool
    /// entry's tracked layout so the next `record_layout_transition`
    /// issues a correct `old_layout` barrier (not the
    /// `UNDEFINED` that a fresh allocate would imply). Pool entries
    /// also keep the size + format the key was built for.
    #[test]
    fn storage_from_pooled_inherits_layout_and_dims() {
        use crate::kms::vk::pixmap_pool::PooledPixmapImage;
        // Sentinel non-null handles — Storage::from_pooled just
        // copies them; nothing dereferences a real Vk image here.
        let pooled = PooledPixmapImage {
            image: ash::vk::Handle::from_raw(0x1000_0001),
            view: ash::vk::Handle::from_raw(0x1000_0002),
            memory: ash::vk::Handle::from_raw(0x1000_0003),
            current_layout: ash::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        };
        let extent = ash::vk::Extent2D {
            width: 32,
            height: 64,
        };
        let format = ash::vk::Format::B8G8R8A8_UNORM;
        let sample_view: ash::vk::ImageView = ash::vk::Handle::from_raw(0x1000_0004);
        let s = Storage::from_pooled(pooled, sample_view, extent, format, 32);
        assert_eq!(s.extent.width, 32);
        assert_eq!(s.extent.height, 64);
        assert_eq!(s.format, format);
        assert_eq!(
            s.current_layout,
            ash::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
        );
        assert!(!s.is_test_stub);
    }

    /// `shutdown_destroy_all` on an empty store is a clean no-op:
    /// no entries, no by_xid lookups, no pending retires.
    #[test]
    fn shutdown_destroy_all_on_empty_store_is_noop() {
        let mut s = DrawableStore::new();
        let gpu = GpuCore::for_tests();
        s.shutdown_destroy_all(&gpu);
        assert!(s.entries.is_empty());
        assert!(s.by_xid.is_empty());
        assert!(s.pending_retire.is_empty());
    }

    /// Regression: pre-fix `DrawableStore` had no `Drop`, so
    /// stub drawables still in `entries` at SIGTERM had their
    /// `Storage` dropped silently — production drawables would
    /// leak their real Vk handles. Verify `shutdown_destroy_all`
    /// drains every entry and clears the xid lookup. Stub
    /// storage's `destroy` is a no-op (early-returns on
    /// `is_test_stub`), so this only proves the iteration +
    /// drain logic; live-Vk leak verification is via the smoke
    /// recipe with `VK_LAYER_KHRONOS_validation`.
    #[test]
    fn shutdown_destroy_all_drains_every_entry() {
        let mut s = DrawableStore::new();
        let gpu = GpuCore::for_tests();
        let id1 = s
            .allocate(0x100_0001, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect("allocate 1");
        let id2 = s
            .allocate(0x100_0002, DrawableKind::Window, 24, true, stub_storage())
            .expect("allocate 2");
        assert_eq!(s.entries.len(), 2);
        assert_eq!(s.by_xid.len(), 2);
        // Park one in pending_retire to verify it's cleared too
        // (would otherwise hold a stale DrawableId past the drain).
        s.pending_retire.push(id1);
        s.pending_retire.push(id2);

        s.shutdown_destroy_all(&gpu);

        assert!(s.entries.is_empty(), "shutdown must drain entries");
        assert!(s.by_xid.is_empty(), "shutdown must clear xid lookup");
        assert!(
            s.pending_retire.is_empty(),
            "shutdown must clear pending_retire so a redrop attempt finds no DrawableId",
        );
    }

    /// `decref` invokes `on_destroyed` exactly when it actually
    /// destroys the drawable's storage (refcount→0 + ticket
    /// signaled). The callback is the bridge that lets
    /// `KmsBackend` invalidate `RenderEngine::drawable_view_cache`
    /// entries keyed on the destroyed `DrawableId` before
    /// `Storage::destroy` runs. Pre-fix the callback parameter
    /// didn't exist; the engine's cached views accumulated for
    /// every `DestroyPixmap` / `DestroyWindow` across the session
    /// and only got swept at engine `Drop`.
    #[test]
    fn decref_invokes_invalidation_callback_on_destroy() {
        let mut s = DrawableStore::new();
        let mut gpu = GpuCore::for_tests();
        let id = s
            .allocate(0x100_0001, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect("allocate");
        let mut invalidated = Vec::new();
        let decision = s.decref(&mut gpu, id, |dropped| invalidated.push(dropped));
        assert_eq!(decision, RetireDecision::Destroyed);
        assert_eq!(
            invalidated,
            vec![id],
            "decref must invoke `on_destroyed(id)` BEFORE Storage::destroy \
             so engine view cache invalidates while the underlying VkImage \
             is still alive (the Vulkan view-before-image idiom)",
        );
    }

    /// Companion to the test above: when `decref` parks the
    /// drawable in `pending_retire` (ticket not yet signaled),
    /// the invalidation callback must NOT fire — the drawable's
    /// storage is still alive and its cached views are still
    /// valid. The callback fires later, when `poll_pending_retire`
    /// finally destroys it. Pre-fix this distinction was moot
    /// (no callback); post-fix it's load-bearing because firing
    /// early would invalidate views the engine may still be
    /// sampling from in-flight ops.
    #[test]
    fn decref_does_not_invalidate_when_still_referenced() {
        let mut s = DrawableStore::new();
        let mut gpu = GpuCore::for_tests();
        let id = s
            .allocate(0x100_0002, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect("allocate");
        s.incref(id);
        let mut invalidated = Vec::new();
        let decision = s.decref(&mut gpu, id, |dropped| invalidated.push(dropped));
        assert_eq!(decision, RetireDecision::StillReferenced);
        assert!(
            invalidated.is_empty(),
            "decref with refcount > 1 must NOT invalidate — drawable storage \
             is still alive and engine cache entries are still valid",
        );
    }

    /// `poll_pending_retire` invokes `on_destroyed` per drawable
    /// that gets destroyed during the sweep (one callback per
    /// id, BEFORE `Storage::destroy`).
    #[test]
    fn poll_pending_retire_invokes_invalidation_callback_per_destroyed_id() {
        let mut s = DrawableStore::new();
        let mut gpu = GpuCore::for_tests();
        // Stash two drawables in pending_retire by setting
        // refcount=1 + a (stub) ticket and decref'ing. Stub
        // storage has no real ticket so decref goes synchronous;
        // park them directly via the internal list.
        let id_a = s
            .allocate(0x100_0003, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect("allocate a");
        let id_b = s
            .allocate(0x100_0004, DrawableKind::Pixmap, 32, false, stub_storage())
            .expect("allocate b");
        s.pending_retire.push(id_a);
        s.pending_retire.push(id_b);
        let mut invalidated = Vec::new();
        s.poll_pending_retire(&mut gpu, |dropped| invalidated.push(dropped));
        assert_eq!(invalidated.len(), 2);
        assert!(invalidated.contains(&id_a));
        assert!(invalidated.contains(&id_b));
        assert!(s.entries.is_empty(), "both entries destroyed");
        assert!(s.pending_retire.is_empty(), "pending_retire drained");
    }

    #[test]
    fn mark_contents_modified_bumps_content_version() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Pixmap, 32, false, stub_storage())
            .unwrap();
        assert_eq!(s.get(id).unwrap().content_version, 0);
        s.mark_contents_modified(id);
        s.mark_contents_modified(id);
        assert_eq!(s.get(id).unwrap().content_version, 2);
        // Unknown id is a silent no-op (never panics).
        s.mark_contents_modified(DrawableId::for_tests(u64::MAX));
    }

    /// `mark_contents_modified` uses `saturating_add`, so at `u64::MAX` the
    /// counter freezes rather than wrapping to 0. Wrapping would alias a fresh
    /// version onto the sentinel "nothing cached yet" value and cause the
    /// clip-mask cache to treat a new mask as unchanged. Freezing is
    /// preferable: the cache conservatively re-reads while the counter stays
    /// saturated, which is correct (if extremely rare in practice).
    #[test]
    fn mark_contents_modified_saturates_at_max() {
        let mut s = DrawableStore::new();
        let id = s
            .allocate(0x1, DrawableKind::Pixmap, 32, false, stub_storage())
            .unwrap();
        s.get_mut(id).unwrap().content_version = u64::MAX;
        s.mark_contents_modified(id);
        assert_eq!(s.get(id).unwrap().content_version, u64::MAX);
    }

    #[test]
    fn imported_dmabuf_metadata_preserves_layout_exactly() {
        let metadata = ImportedDmabufMetadata {
            implicit_layout: false,
            fourcc: u32::from_le_bytes(*b"XR24"),
            vk_format: vk::Format::B8G8R8A8_UNORM,
            modifier: 0x0100_0000_0000_0002,
            planes: vec![ImportedDmabufPlane {
                offset: 4096,
                pitch: 8192,
            }],
            width: 1920,
            height: 1080,
            depth: 24,
            bpp: 32,
        };
        assert_eq!(metadata.fourcc, u32::from_le_bytes(*b"XR24"));
        assert_eq!(metadata.vk_format, vk::Format::B8G8R8A8_UNORM);
        assert_eq!(metadata.modifier, 0x0100_0000_0000_0002);
        assert_eq!(metadata.planes[0].offset, 4096);
        assert_eq!(metadata.planes[0].pitch, 8192);
        assert_eq!((metadata.width, metadata.height), (1920, 1080));
        assert_eq!(metadata.depth, 24);
        assert_eq!(metadata.bpp, 32);
        assert!(stub_storage().imported_dmabuf.is_none());
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "storage already promoted")]
    fn adopt_exportable_twice_panics() {
        let mut storage = stub_storage();
        let null = || {
            (
                vk::Image::null(),
                vk::DeviceMemory::null(),
                vk::ImageView::null(),
            )
        };
        for _ in 0..2 {
            let (image, memory, view) = null();
            let _ = storage.adopt_exportable(
                image,
                memory,
                view,
                view,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                256,
                4096,
                0,
                0,
            );
        }
    }
}
