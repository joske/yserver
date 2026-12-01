use crate::kms::render::{
    cursor_save::CursorSaveTarget,
    scene::{
        CursorAssignment, CursorEntry, CursorPlaneMode, CursorRetireResolution, CursorTransition,
        CursorTransitionResult, OutputCursorMode, OutputLayout, OutputSceneState, OutputSink,
        SceneBuild, SceneCompositor,
    },
    store::RegionSet,
};
use ash::vk;
use std::io;

/// Pure classifier driving the steady-state cursor-mode decision —
/// extracted from `SceneCompositor::cursor_mode` so the dual-output
/// case (and any future N-output topology) can be unit-tested with
/// synthetic mode arrays. Callers MUST short-circuit Mixed for
/// pending transitions BEFORE invoking this helper; this fn only
/// looks at last-frame modes.
///
/// Classification rules (load-bearing — see scene.rs:686 docstring):
/// - `Hidden` outputs are neutral when another output has a cursor; if every
///   output is hidden, the result is `Hidden`.
/// - `Hw` outputs vote for the fast path.
/// - `Sw` / `SwPending` outputs need scene-compose updates for cursor position
///   (the sprite is part of the compose draw list).
/// - Any mix of `Hw` and `Sw` is `Mixed` so the SW cursor doesn't
///   desync from the eventual plane bind during a transition.
pub(super) fn classify_cursor_mode_from_per_output(
    modes: impl IntoIterator<Item = OutputCursorMode>,
) -> CursorPlaneMode {
    let mut any_hw = false;
    let mut any_sw_like = false;
    let mut any_output = false;
    for m in modes {
        any_output = true;
        match m {
            OutputCursorMode::Hw => any_hw = true,
            OutputCursorMode::Sw { .. } | OutputCursorMode::SwPending => any_sw_like = true,
            OutputCursorMode::Hidden => {}
        }
    }
    match (any_hw, any_sw_like, any_output) {
        (true, false, _) => CursorPlaneMode::Hw,
        (false, true, _) | (false, false, false) => CursorPlaneMode::Sw,
        (false, false, true) => CursorPlaneMode::Hidden,
        (true, true, _) => CursorPlaneMode::Mixed,
    }
}

pub(super) fn cursor_output_needs_sprite_retry(
    mode: OutputCursorMode,
    pending: impl IntoIterator<Item = Option<CursorTransition>>,
) -> bool {
    matches!(mode, OutputCursorMode::Hw)
        || pending
            .into_iter()
            .any(|transition| matches!(transition, Some(CursorTransition::ShowOnRetire { .. })))
}

impl SceneBuild {
    pub(super) fn omit_software_cursor_for_hide(&mut self) {
        if let Some((draw_index, sampled_index)) = self.software_cursor_tail.take() {
            debug_assert_eq!(self.scene.draws.len(), draw_index + 1);
            debug_assert_eq!(self.sampled_ids.len(), sampled_index + 1);
            let cursor_id = self.sampled_ids[sampled_index];
            self.presented_ids.retain(|id| *id != cursor_id);
            self.pieces_ids.retain(|id| *id != cursor_id);
            self.scene.draws.truncate(draw_index);
            self.sampled_ids.truncate(sampled_index);
        }
        self.new_cursor_rect = None;
        self.cursor_record_version = None;
    }
}

impl SceneCompositor {
    /// Whether any submitted, unretired frame still carries a cursor-plane
    /// action. Tearing entry waits for these actions to retire first.
    pub fn cursor_transition_pending(&self, output_indices: &[usize]) -> bool {
        self.inner.as_ref().is_some_and(|inner| {
            output_indices.iter().any(|&output_idx| {
                inner.outputs.get(output_idx).is_some_and(|output| {
                    output
                        .pending_acks
                        .iter()
                        .any(|ack| ack.cursor_transition.is_some())
                })
            })
        })
    }

    /// Retire the cursor half of a grouped external scene replacement.
    ///
    /// The direct-scanout handoff replaces every CRTC with a retained scene
    /// framebuffer without creating normal per-output scene acknowledgements.
    /// Apply the same cursorless HW→SW phase that a scene acknowledgement would
    /// have applied at this retirement, so the following scene tick can reveal
    /// the software cursor.
    pub fn retire_external_cursor_handoff(
        &mut self,
        output_idx: usize,
        sink: &mut dyn OutputSink,
    ) -> bool {
        let Some(inner) = self.inner.as_mut() else {
            return false;
        };
        if output_idx >= inner.outputs.len() {
            return false;
        }

        let transition = Some(CursorTransition::HideOnRetire {
            reveal_sw_after: true,
        });
        let retained_mode = inner.outputs[output_idx].last_frame_cursor_mode;
        let result =
            apply_cursor_transition_on_retire(inner.cursor.as_ref(), output_idx, sink, transition);
        let desired_mode = OutputCursorMode::SwPending;
        let resolution = resolve_retired_cursor_state(result, desired_mode, retained_mode);
        let state = &mut inner.outputs[output_idx];
        state.force_show_retry_version = update_force_show_retry_version(
            state.force_show_retry_version,
            transition,
            result,
            desired_mode,
        );
        state.last_frame_cursor_mode = resolution.actual_mode;
        if resolution.commit_desired_metadata || resolution.clear_presented_metadata {
            state.cursor_prev_pos = None;
            state.last_present_cursor_rect = None;
            state.last_present_cursor_version = None;
        }
        if resolution.force_repaint {
            force_cursor_retry_repaint(state);
            wake_output_for_cursor_retry(
                &mut self.scene_structure_dirty,
                &mut self.structure_raises,
                state,
                result,
            );
        }
        true
    }

    /// Put the pixels a software cursor covers back into `bytes`, a tight
    /// BGRA8 read of `read` from compose image `image` (`cursor_save`).
    pub fn restore_under_cursor(&self, image: vk::Image, read: vk::Rect2D, bytes: &mut [u8]) {
        if let Some(inner) = self.inner.as_ref() {
            for o in &inner.outputs {
                o.cursor_saves.restore(image, read, bytes);
            }
        }
    }

    /// Stage 3f.8: register the software cursor sprite after the
    /// backend has uploaded its pixel data. Idempotent — a later
    /// `define_cursor` flow (Stage 4) can swap the entry. Drops to
    /// a no-op on the stub fixture.
    pub fn register_cursor(&mut self, entry: CursorEntry) {
        if let Some(inner) = self.inner.as_mut() {
            inner.cursor = Some(entry);
            self.note_structure_change();
        }
    }

    /// Drop the cursor entry (XFIXES `HideCursor`). `build_scene` then
    /// assigns `CursorAssignment::Hidden` on every output, so the next
    /// tick erases a SW sprite and detaches a bound HW plane on retire.
    /// `register_cursor` restores it.
    pub fn clear_cursor(&mut self) {
        if let Some(inner) = self.inner.as_mut()
            && inner.cursor.take().is_some()
        {
            self.note_structure_change();
        }
    }

    /// Stage 5 Phase D — cursor-plane mode aggregate query for the
    /// pointer fast path. Returns `Hw` ONLY when every active
    /// output has retired its Sw→Hw transition AND no PendingAck
    /// carries an in-flight cursor transition. Mixed-state
    /// (transition pending on any output, or a heterogeneous
    /// mix) returns `Mixed`; the fast path falls back to scene
    /// wake until the plane is fully consistent. `Hidden` means
    /// every output is hidden with no transition pending.
    pub fn cursor_mode(&self) -> CursorPlaneMode {
        let Some(inner) = self.inner.as_ref() else {
            return CursorPlaneMode::Sw;
        };
        let outputs: Vec<_> = (0..inner.outputs.len()).collect();
        self.cursor_mode_for_outputs(&outputs)
    }

    /// Classify cursor state for only the outputs participating in a KMS
    /// transaction. A pending transition on an unrelated output must not
    /// block a direct owner on this output.
    pub fn cursor_mode_for_outputs(&self, output_indices: &[usize]) -> CursorPlaneMode {
        let Some(inner) = self.inner.as_ref() else {
            return CursorPlaneMode::Sw;
        };
        for &output_idx in output_indices {
            let Some(output) = inner.outputs.get(output_idx) else {
                continue;
            };
            // Any pending transition on a selected output forces Mixed —
            // the fast path must not move the plane until every
            // ShowOnRetire / HideOnRetire has applied.
            if output
                .pending_acks
                .iter()
                .any(|a| a.cursor_transition.is_some())
            {
                return CursorPlaneMode::Mixed;
            }
            if output.force_show_retry_version.is_some() {
                return CursorPlaneMode::Mixed;
            }
        }
        classify_cursor_mode_from_per_output(output_indices.iter().filter_map(|&output_idx| {
            inner
                .outputs
                .get(output_idx)
                .map(|output| output.last_frame_cursor_mode)
        }))
    }

    /// Record cursor-plane ownership after an external scanout transaction
    /// binds or hides the physical planes without a scene retirement.
    ///
    /// `visible_by_output` is the observed plane state in scene output order.
    /// Pending scene acknowledgements own their own retirement state, so they
    /// must drain before an external observation can become authoritative.
    pub fn record_external_cursor_plane_bindings(
        &mut self,
        visible_by_output: &[bool],
        output_indices: &[usize],
    ) -> bool {
        let Some(inner) = self.inner.as_mut() else {
            return false;
        };
        if visible_by_output.len() != inner.outputs.len()
            || output_indices.iter().any(|&idx| {
                inner
                    .outputs
                    .get(idx)
                    .is_none_or(|output| !output.pending_acks.is_empty())
            })
        {
            return false;
        }
        for &output_idx in output_indices {
            let output = &mut inner.outputs[output_idx];
            let visible = visible_by_output[output_idx];
            output.last_frame_cursor_mode = if visible {
                OutputCursorMode::Hw
            } else {
                OutputCursorMode::Hidden
            };
            output.force_show_retry_version = None;
            output.cursor_prev_pos = None;
        }
        true
    }

    /// Whether a visible cursor footprint was committed by the last retired
    /// scene frame on this output. Test fixtures use this to distinguish a
    /// software cursor draw from a mode-only cursor transition.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn for_tests_cursor_footprint_was_presented(&self, output_idx: usize) -> bool {
        self.inner
            .as_ref()
            .and_then(|inner| inner.outputs.get(output_idx))
            .is_some_and(|output| output.last_present_cursor_rect.is_some())
    }

    /// Set up the already-retired hardware-cursor state needed by direct
    /// Present backend tests. Production never calls this fixture helper.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn for_tests_set_hw_cursor_mode(&mut self) {
        if let Some(inner) = self.inner.as_mut() {
            for output in &mut inner.outputs {
                output.last_frame_cursor_mode = OutputCursorMode::Hw;
                output.force_show_retry_version = None;
            }
        }
    }

    /// Stage 5 Phase D — steady-state HW sprite-change path. Called
    /// synchronously from the backend's `refresh_effective_cursor`.
    /// Marks each output that already has (or is retiring into) a HW
    /// binding for an output-local upload + full ShowOnRetire retry.
    pub fn queue_steady_state_cursor_upload(
        &mut self,
        version: u64,
        output_indices: &[usize],
    ) -> bool {
        let Some(inner) = self.inner.as_mut() else {
            return false;
        };
        // Do not mutate/rebind several cards synchronously as one pseudo-
        // transaction. Each output's next composed retirement performs its
        // own upload+ShowOnRetire on the owning device. That keeps per-device
        // capacities and failures independent and gives the cursor state
        // machine an exact success/failure point for metadata commitment.
        let mut refreshes_hw_binding = false;
        for &output_idx in output_indices {
            let Some(output) = inner.outputs.get_mut(output_idx) else {
                continue;
            };
            if cursor_output_needs_sprite_retry(
                output.last_frame_cursor_mode,
                output.pending_acks.iter().map(|ack| ack.cursor_transition),
            ) {
                output.force_show_retry_version = Some(super::CursorShowRetry {
                    version,
                    deferred: false,
                });
                force_cursor_retry_repaint(output);
                refreshes_hw_binding = true;
            }
        }
        if !output_indices.is_empty() {
            self.note_structure_change();
        }
        refreshes_hw_binding
    }
}

// ────────────────────────────────────────────────────────────────
// Per-output compose tick body
// ────────────────────────────────────────────────────────────────

/// Stage 5 Phase D — pure derivation: combine the previous frame's
/// per-output cursor mode with this frame's `CursorAssignment` to
/// produce the transition to queue and the new prev_pos to write on
/// successful retirement.
///
/// Returns `(transition_to_queue, prev_pos_after_retire)`.
///
/// - `transition_to_queue` is `Some(ShowOnRetire)` only on actual
///   mode transitions into HW (`Hidden→Hw` / `Sw→Hw`);
///   `Some(HideOnRetire)` on transitions out (`Hw→Sw` / `Hw→Hidden`).
///   Steady-state same-mode frames produce `None`.
/// - `prev_pos_after_retire` is `Some(Some(pos))` to set, or
///   `Some(None)` to clear, on successful retire. `None` means
///   "leave `OutputSceneState.cursor_prev_pos` as-is". Hw mode
///   doesn't carry an SW prev_pos so the field always clears on
///   `→ Hw`; `Sw` / `Hidden` carry it.
pub(super) fn cursorless_hide_frame_required(
    prev: OutputCursorMode,
    assignment: CursorAssignment,
) -> bool {
    matches!(prev, OutputCursorMode::Hw)
        && matches!(
            assignment,
            CursorAssignment::Sw { .. } | CursorAssignment::Hidden
        )
}

/// Reconcile transactional scene bookkeeping with the owning device's actual
/// kernel-side cursor binding. Eligibility can change while a failed hide or
/// rollback leaves HW visible. In that case a scene mode of Sw/Hidden must not
/// authorize another SW draw: derive an Hw→Sw/Hidden cursorless hide first.
///
/// An observed live binding only upgrades a non-HW predecessor for a desired
/// SW/Hidden assignment. Desired HW still follows scene state so lifecycle or
/// version changes queue a full Show. Conversely, scene HW with no recorded
/// live binding becomes Hidden so desired HW rebinds.
pub(super) fn effective_cursor_prev_mode(
    scene_prev: OutputCursorMode,
    platform_visible: bool,
    assignment: CursorAssignment,
) -> OutputCursorMode {
    if !platform_visible && matches!(scene_prev, OutputCursorMode::Hw) {
        // A successful fast-path rollback may hide the plane before the scene
        // retires another frame. Do not issue a second hide against an
        // already-unbound CRTC; Hidden→Hw still derives a fresh full Show.
        OutputCursorMode::Hidden
    } else if platform_visible
        && !matches!(scene_prev, OutputCursorMode::Hw)
        && matches!(
            assignment,
            CursorAssignment::Sw { .. } | CursorAssignment::Hidden
        )
    {
        OutputCursorMode::Hw
    } else {
        scene_prev
    }
}

#[allow(clippy::type_complexity)]
pub(super) fn derive_cursor_transition(
    prev: OutputCursorMode,
    assignment: CursorAssignment,
) -> (
    Option<CursorTransition>,
    Option<Option<(i32, i32)>>,
    OutputCursorMode,
) {
    match (prev, assignment) {
        (
            OutputCursorMode::Sw { .. } | OutputCursorMode::SwPending | OutputCursorMode::Hidden,
            CursorAssignment::Hw {
                x,
                y,
                record_version,
                hot_x,
                hot_y,
            },
        ) => (
            Some(CursorTransition::ShowOnRetire {
                upload_version: record_version,
                hot_x,
                hot_y,
                x,
                y,
            }),
            Some(None),
            // Mode advances to Hw only AFTER the retire applies
            // the show; the post-retire mode reflects what's on
            // the screen.
            OutputCursorMode::Hw,
        ),
        (OutputCursorMode::Hw, CursorAssignment::Sw { .. }) => (
            Some(CursorTransition::HideOnRetire {
                reveal_sw_after: true,
            }),
            // Phase one is cursorless. Only after hide retires successfully
            // may a Hidden→Sw frame install the SW position/metadata.
            Some(None),
            OutputCursorMode::SwPending,
        ),
        (OutputCursorMode::Hw, CursorAssignment::Hidden) => (
            Some(CursorTransition::HideOnRetire {
                reveal_sw_after: false,
            }),
            Some(None),
            OutputCursorMode::Hidden,
        ),
        (_, CursorAssignment::Sw { pos }) => {
            // Sw → Sw or Hidden → Sw: no transition; advance the
            // per-output `cursor_prev_pos` to where the SW sprite
            // landed this frame so the NEXT frame damages this
            // rect. The transactional rule (codex v4-pass) means
            // failed submits do NOT advance — the OLD prev rect
            // survives and is re-damaged.
            (
                None,
                Some(Some(pos)),
                OutputCursorMode::Sw { prev: Some(pos) },
            )
        }
        (_, CursorAssignment::Hidden) => (None, Some(None), OutputCursorMode::Hidden),
        (OutputCursorMode::Hw, CursorAssignment::Hw { .. }) => (None, None, OutputCursorMode::Hw),
    }
}

pub(super) fn resolve_retired_cursor_state(
    result: CursorTransitionResult,
    desired_mode: OutputCursorMode,
    retained_mode: OutputCursorMode,
) -> CursorRetireResolution {
    match result {
        CursorTransitionResult::Applied => CursorRetireResolution {
            actual_mode: desired_mode,
            commit_desired_metadata: true,
            clear_presented_metadata: false,
            force_repaint: false,
        },
        CursorTransitionResult::Hidden => CursorRetireResolution {
            actual_mode: OutputCursorMode::Hidden,
            commit_desired_metadata: false,
            clear_presented_metadata: true,
            force_repaint: true,
        },
        CursorTransitionResult::HiddenNeedsRepaint => CursorRetireResolution {
            actual_mode: desired_mode,
            commit_desired_metadata: true,
            clear_presented_metadata: false,
            force_repaint: true,
        },
        CursorTransitionResult::Visible => CursorRetireResolution {
            actual_mode: OutputCursorMode::Hw,
            commit_desired_metadata: false,
            clear_presented_metadata: false,
            force_repaint: true,
        },
        CursorTransitionResult::VisibleNeedsShowRetry => CursorRetireResolution {
            actual_mode: OutputCursorMode::Hw,
            commit_desired_metadata: false,
            clear_presented_metadata: false,
            force_repaint: true,
        },
        CursorTransitionResult::Deferred => CursorRetireResolution {
            actual_mode: retained_mode,
            commit_desired_metadata: false,
            clear_presented_metadata: false,
            force_repaint: true,
        },
    }
}

pub(super) fn update_force_show_retry_version(
    current: Option<super::CursorShowRetry>,
    transition: Option<CursorTransition>,
    result: CursorTransitionResult,
    desired_mode: OutputCursorMode,
) -> Option<super::CursorShowRetry> {
    let attempted = match transition {
        Some(CursorTransition::ShowOnRetire { upload_version, .. }) => Some(upload_version),
        _ => None,
    };
    match (attempted, result) {
        (Some(version), CursorTransitionResult::Deferred) => Some(super::CursorShowRetry {
            version,
            deferred: true,
        }),
        (Some(version), CursorTransitionResult::VisibleNeedsShowRetry) => {
            if current.is_some_and(|pending| pending.version > version) {
                current
            } else {
                Some(super::CursorShowRetry {
                    version,
                    deferred: false,
                })
            }
        }
        (Some(version), CursorTransitionResult::Applied)
            if current.is_some_and(|pending| pending.version == version || pending.deferred) =>
        {
            None
        }
        (Some(version), CursorTransitionResult::Hidden)
            if current.is_some_and(|pending| pending.version == version) =>
        {
            None
        }
        (None, CursorTransitionResult::Applied)
            if !matches!(desired_mode, OutputCursorMode::Hw) =>
        {
            None
        }
        _ => current,
    }
}

/// Whether a retired cursor transition needs another scene pass: a deferred
/// one retries on the next compose of its own output.
pub(super) fn cursor_transition_wakes_scene(result: CursorTransitionResult) -> bool {
    matches!(result, CursorTransitionResult::Deferred)
}

/// Wake only `state`'s output, so its retry is composed even while another
/// output waits for a flip (#388).
#[track_caller]
pub(super) fn wake_output_for_cursor_retry(
    scene_structure_dirty: &mut bool,
    raises: &mut crate::kms::render::telemetry::StructureRaises,
    state: &mut OutputSceneState,
    result: CursorTransitionResult,
) {
    if cursor_transition_wakes_scene(result) {
        raises.raise(scene_structure_dirty);
        state.structure_wake = true;
    }
}

pub(super) fn force_cursor_retry_repaint(state: &mut OutputSceneState) {
    state.scene_structure_damage.add(vk::Rect2D {
        offset: vk::Offset2D { x: 0, y: 0 },
        extent: state.output_extent,
    });
}

pub(super) fn reset_cursor_retry_for_lifecycle(retry: &mut Option<super::CursorShowRetry>) {
    // drain_all also resets the actual mode to Hidden and invalidates every
    // uploaded plane version. The first post-resume/DPMS frame therefore
    // derives a fresh Hidden→Hw Show using the current cursor record; an old
    // pre-suspend generation must not keep the aggregate mode Mixed forever.
    *retry = None;
}

pub(super) fn reset_cursor_mode_for_lifecycle(mode: &mut OutputCursorMode) {
    *mode = OutputCursorMode::Hidden;
}

pub(super) fn resolve_failed_cursor_upload(
    output_idx: usize,
    prior_visible: bool,
    hide_live_binding: impl FnOnce() -> io::Result<()>,
) -> CursorTransitionResult {
    if !prior_visible {
        // The output had no live cursor-plane binding, so there is nothing to
        // detach as a rollback.
        return CursorTransitionResult::Hidden;
    }
    match hide_live_binding() {
        Ok(()) => CursorTransitionResult::Hidden,
        Err(error) => {
            log::warn!(
                "render cursor: upload failed and hide_on_crtc({output_idx}) rollback failed: {error}"
            );
            CursorTransitionResult::VisibleNeedsShowRetry
        }
    }
}

pub(super) fn resolve_cursor_hide_on_retire(
    output_idx: usize,
    reveal_sw_after: bool,
    currently_visible: bool,
    hide_live_binding: impl FnOnce() -> io::Result<()>,
) -> CursorTransitionResult {
    if !currently_visible {
        return if reveal_sw_after {
            // The submitted phase-one frame was cursorless. Preserve the
            // one-frame reveal gap and force phase two even though a fast-path
            // rollback already performed the hide.
            CursorTransitionResult::HiddenNeedsRepaint
        } else {
            CursorTransitionResult::Applied
        };
    }
    match hide_live_binding() {
        Ok(()) if reveal_sw_after => CursorTransitionResult::HiddenNeedsRepaint,
        Ok(()) => CursorTransitionResult::Applied,
        Err(error) => {
            log::warn!("render cursor: hide_on_crtc({output_idx}) failed at retire: {error}");
            CursorTransitionResult::Visible
        }
    }
}

pub(super) fn apply_cursor_transition_on_retire(
    cursor_entry: Option<&CursorEntry>,
    output_idx: usize,
    sink: &mut dyn OutputSink,
    transition: Option<CursorTransition>,
) -> CursorTransitionResult {
    let Some(t) = transition else {
        return CursorTransitionResult::Applied;
    };
    match t {
        CursorTransition::ShowOnRetire { x, y, .. } => {
            let prior_visible = sink.cursor_plane().visible(output_idx);
            // A frame can retire after a cursor animation has registered a
            // newer entry. Bind the newest live image and hotspot rather than
            // hiding the plane because the compose-time version went stale.
            let Some((entry, bytes)) = cursor_entry
                .and_then(|entry| entry.bgra_bytes.as_ref().map(|bytes| (entry, bytes)))
            else {
                return resolve_failed_cursor_upload(output_idx, prior_visible, || {
                    sink.cursor_plane_mut().hide(output_idx)
                });
            };
            let upload_version = entry.record_version;
            let hot_x = entry.hot_x as u16;
            let hot_y = entry.hot_y as u16;
            let upload_ready = if sink.cursor_plane().uploaded_image_matches(
                output_idx,
                upload_version,
                hot_x,
                hot_y,
            ) {
                true
            } else {
                match sink.cursor_plane_mut().upload(
                    output_idx,
                    upload_version,
                    hot_x,
                    hot_y,
                    entry.extent.width,
                    entry.extent.height,
                    bytes,
                ) {
                    Ok(crate::kms::render::scene::CursorUploadOutcome::Ready) => true,
                    Ok(crate::kms::render::scene::CursorUploadOutcome::Deferred) => {
                        return CursorTransitionResult::Deferred;
                    }
                    Err(e) => {
                        log::warn!(
                            "render cursor: retire-time upload (v{upload_version}) failed: {e}"
                        );
                        false
                    }
                }
            };
            if !upload_ready {
                // A steady-HW rebind can fail its per-device upload while an
                // old binding is live. Switch to SW only if detaching that old
                // binding succeeds; otherwise retain actual HW ownership. A
                // never-bound output has nothing to detach and resolves
                // directly to Hidden without probing hide.
                resolve_failed_cursor_upload(output_idx, prior_visible, || {
                    sink.cursor_plane_mut().hide(output_idx)
                })
            } else {
                match sink.cursor_plane_mut().show(output_idx, hot_x, hot_y, x, y) {
                    Ok(()) => CursorTransitionResult::Applied,
                    Err(error) => {
                        let actual = if error.deferred {
                            CursorTransitionResult::Deferred
                        } else if error.remains_visible {
                            CursorTransitionResult::VisibleNeedsShowRetry
                        } else {
                            CursorTransitionResult::Hidden
                        };
                        log::warn!(
                            "render cursor: show_on_crtc({output_idx}) failed at retire: {error}"
                        );
                        actual
                    }
                }
            }
        }
        CursorTransition::HideOnRetire { reveal_sw_after } => {
            let currently_visible = sink.cursor_plane().visible(output_idx);
            resolve_cursor_hide_on_retire(output_idx, reveal_sw_after, currently_visible, || {
                sink.cursor_plane_mut().hide(output_idx)
            })
        }
    }
}

/// Opt-in gate for the per-tick skip/unblock diagnostic. Default OFF:
/// the logging fires on every skip-state transition, which during
/// healthy vsync operation is one line per frame per output — pure
/// noise + CPU unless you're actively chasing a freeze. Set
/// `YSERVER_TICK_SKIP_LOG=1` (or true/yes) to enable it; when unset,
/// `record_tick_skip` / `record_tick_success` are no-ops (no logging,
/// no `last_skip_reason` book-keeping).
/// Xorg refuses the HW cursor while any CRTC is transformed
/// (xf86Cursors.c:569): software on every output, so it scales with the
/// content and never vanishes crossing to an identity output (spec D5).
pub(super) fn hw_cursor_allowed(outputs: &[OutputLayout]) -> bool {
    !outputs.iter().any(|output| output.transform.is_some())
}

pub(super) fn cursor_damage_for_frame(
    last_present_cursor_rect: Option<vk::Rect2D>,
    last_present_cursor_version: Option<u64>,
    new_cursor_rect: Option<vk::Rect2D>,
    new_cursor_version: Option<u64>,
    cursor_transition: Option<CursorTransition>,
) -> RegionSet {
    let mut damage = RegionSet::new();
    let cursor_changed = new_cursor_rect != last_present_cursor_rect
        || cursor_transition.is_some()
        || new_cursor_version != last_present_cursor_version;
    if !cursor_changed {
        return damage;
    }
    if let Some(rect) = last_present_cursor_rect {
        damage.add(rect);
    }
    if let Some(rect) = new_cursor_rect
        && Some(rect) != last_present_cursor_rect
    {
        damage.add(rect);
    }
    damage
}

pub(super) fn cursor_footprint_rect(
    dx: i32,
    dy: i32,
    cursor_w: i32,
    cursor_h: i32,
    layout_w: i32,
    layout_h: i32,
) -> Option<vk::Rect2D> {
    let x0 = dx.max(0);
    let y0 = dy.max(0);
    let x1 = (dx + cursor_w).min(layout_w);
    let y1 = (dy + cursor_h).min(layout_h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(vk::Rect2D {
        offset: vk::Offset2D { x: x0, y: y0 },
        extent: vk::Extent2D {
            width: u32::try_from(x1 - x0).unwrap_or(0),
            height: u32::try_from(y1 - y0).unwrap_or(0),
        },
    })
}

/// Copy the rect under the software cursor out of the just-composed
/// `image` into `save.buffer` for root reads (`cursor_save`), leaving `image`
/// back in `COLOR_ATTACHMENT_OPTIMAL` for the cursor draw.
///
/// # Safety
///
/// `cb` is recording, outside a rendering scope.
pub(super) unsafe fn record_cursor_save(
    vk: &crate::kms::vk::device::VkContext,
    cb: vk::CommandBuffer,
    image: vk::Image,
    save: CursorSaveTarget,
) {
    let device = &vk.device;
    let color = vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1);
    let to_src = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .image(image)
        .subresource_range(color)];
    // The previous frame's copy into the same buffer.
    let buffer_waw = [vk::BufferMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .buffer(save.buffer)
        .size(vk::WHOLE_SIZE)];
    let region = [vk::BufferImageCopy::default()
        .image_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .layer_count(1),
        )
        .image_offset(vk::Offset3D {
            x: save.rect.offset.x,
            y: save.rect.offset.y,
            z: 0,
        })
        .image_extent(vk::Extent3D {
            width: save.rect.extent.width,
            height: save.rect.extent.height,
            depth: 1,
        })];
    let to_color = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .dst_access_mask(
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE | vk::AccessFlags2::COLOR_ATTACHMENT_READ,
        )
        .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .image(image)
        .subresource_range(color)];
    let to_host = [vk::BufferMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::HOST)
        .dst_access_mask(vk::AccessFlags2::HOST_READ)
        .buffer(save.buffer)
        .size(vk::WHOLE_SIZE)];
    unsafe {
        crate::vk_count!(cmd_pipeline_barrier2);
        device.cmd_pipeline_barrier2(
            cb,
            &vk::DependencyInfo::default()
                .image_memory_barriers(&to_src)
                .buffer_memory_barriers(&buffer_waw),
        );
        crate::vk_count!(cmd_copy_image_to_buffer);
        device.cmd_copy_image_to_buffer(
            cb,
            image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            save.buffer,
            &region,
        );
        crate::vk_count!(cmd_pipeline_barrier2);
        device.cmd_pipeline_barrier2(
            cb,
            &vk::DependencyInfo::default()
                .image_memory_barriers(&to_color)
                .buffer_memory_barriers(&to_host),
        );
    }
}
