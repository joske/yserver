#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::CursorAssignment;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::DamageAuditTarget;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::OutputSink;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::Repaint;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::ScalePass;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::SceneBuild;
use crate::kms::render::scene::SceneCompositor;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::SceneInput;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::Visibility;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::build::build_scene;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::build::build_scene_with;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::compose::record_and_submit_render;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::cursor::hw_cursor_allowed;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::damage::clip_rect_to_output_extent;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::damage_audit::create_audit_descriptor_pool;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::output_transform;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::scene::repaint::draw_dst_rect_inward;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::store::DrawableStore;
#[cfg(any(test, feature = "test-support"))]
use crate::kms::render::telemetry::BuildKind;
#[cfg(any(test, feature = "test-support"))]
use ash::vk;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;

impl SceneCompositor {
    /// Test-only snapshot of the version currently forcing a per-output
    /// cursor show retry.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests_cursor_retry_version(&self, output_idx: usize) -> Option<u64> {
        self.inner
            .as_ref()
            .and_then(|inner| inner.outputs.get(output_idx))
            .and_then(|output| output.force_show_retry_version)
            .map(|retry| retry.version)
    }

    /// Test-only count of descriptor-pool slots still waiting for their
    /// compose fences to signal.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_pool_release_count_for_tests(&self) -> usize {
        self.inner
            .as_ref()
            .map(|inner| {
                inner
                    .outputs
                    .iter()
                    .map(|output| output.pending_pool_releases.len())
                    .sum()
            })
            .unwrap_or_default()
    }

    /// Test-only read-only dump of what scene retirement would consume or
    /// leave behind for one output: every pending acknowledgment (stage, BO,
    /// generation, drawable damage snapshots, submitted output damage), the
    /// output-level damage that survives, the descriptor-pool slots and the
    /// failed-submit BOs. Equal dumps mean retirement touched nothing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn retirement_observation_for_tests(&self, output_idx: usize) -> String {
        let Some(output) = self
            .inner
            .as_ref()
            .and_then(|inner| inner.outputs.get(output_idx))
        else {
            return String::from("no output");
        };
        let acks: Vec<String> = output
            .pending_acks
            .iter()
            .map(|ack| {
                format!(
                    "stage={:?} bo={} generation={} snapshots={:?} output_damage={:?}",
                    ack.stage,
                    ack.bo_idx,
                    ack.generation,
                    ack.drawable_snapshots,
                    ack.submitted_output_damage,
                )
            })
            .collect();
        format!(
            "acks={acks:?} structure_damage={:?} failed_repaint={:?} pool_slots={:?} \
             pending_pool_releases={} failed_submit_bos={} prev_presented={} \
             scanout_damage={:?}",
            output.scene_structure_damage,
            output.pending_repaint_after_failed_submit,
            output.pool_slots,
            output.pending_pool_releases.len(),
            output.failed_submit_bos.len(),
            output.prev_presented.len(),
            output.damage,
        )
    }

    /// Test-only snapshot of the per-output submit retry deadline and the
    /// number of BOs retained after a failed submit.
    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_retry_state_for_tests(&self) -> Vec<(usize, Option<std::time::Instant>, usize)> {
        self.inner
            .as_ref()
            .map(|inner| {
                inner
                    .outputs
                    .iter()
                    .map(|output| {
                        (
                            output.output_idx,
                            output.next_submit_retry_at,
                            output.failed_submit_bos.len(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Test-only: make every compose of `output_idx` report at most `limit`
    /// draws recorded, as an exhausted descriptor pool does.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_compose_descriptor_limit_for_tests(
        &mut self,
        output_idx: usize,
        limit: Option<usize>,
    ) {
        if let Some(output) = self
            .inner
            .as_mut()
            .and_then(|inner| inner.outputs.get_mut(output_idx))
        {
            output.test_compose_descriptor_sets = limit;
        }
    }

    /// Test-only: force [`has_pending_page_flips`](Self::has_pending_page_flips)
    /// without a live output/`PendingAck` queue.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_set_flip_in_flight(&mut self, value: bool) {
        self.test_flip_in_flight_override = Some(value);
    }
}

impl SceneCompositor {
    /// Test-only: the cursor assignment the production tick would make for
    /// `output_idx`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn cursor_assignment_for_tests(
        &self,
        input: &SceneInput,
        store: &mut DrawableStore,
        sink: &dyn OutputSink,
        output_idx: usize,
    ) -> CursorAssignment {
        let cursor = self.inner.as_ref().and_then(|inner| inner.cursor.clone());
        build_scene(
            input,
            store,
            output_idx,
            sink,
            cursor,
            None,
            None,
            hw_cursor_allowed(input.outputs)
                && !input
                    .hw_cursor_suppressed
                    .get(output_idx)
                    .copied()
                    .unwrap_or(false),
            Visibility::On,
        )
        .cursor_assignment
    }

    /// Test-only: output `output_idx`'s intermediate memory and extent.
    #[cfg(any(test, feature = "test-support"))]
    pub fn intermediate_for_tests(
        &self,
        output_idx: usize,
    ) -> Option<(vk::DeviceMemory, vk::Extent2D)> {
        let im = self
            .inner
            .as_ref()?
            .outputs
            .get(output_idx)?
            .intermediate
            .as_ref()?;
        Some((im.memory(), im.extent))
    }

    /// Test-only: compose `output_idx` exactly as `tick_one_output` does for a
    /// transformed output — the scene walk into its live intermediate, then
    /// the scale pass — with a plain offscreen image standing in for the
    /// scanout BO (lavapipe cannot allocate one). Returns that image's BGRA
    /// bytes, mode-sized.
    #[cfg(any(test, feature = "test-support"))]
    pub fn compose_transformed_for_tests(
        &mut self,
        input: &SceneInput,
        store: &mut DrawableStore,
        sink: &dyn OutputSink,
        output_idx: usize,
    ) -> Vec<u8> {
        self.compose_for_tests(input, store, sink, output_idx).0
    }

    /// Test-only: compose identity output `output_idx` as `tick_one_output`
    /// does, into an offscreen stand-in for its scanout BO. Returns the BO's
    /// bytes and the same bytes as a root read of the BO sees them.
    #[cfg(any(test, feature = "test-support"))]
    pub fn compose_identity_for_tests(
        &mut self,
        input: &SceneInput,
        store: &mut DrawableStore,
        sink: &dyn OutputSink,
        output_idx: usize,
    ) -> (Vec<u8>, Vec<u8>) {
        let (bytes, image, extent) = self.compose_for_tests(input, store, sink, output_idx);
        let mut read = bytes.clone();
        self.restore_under_cursor(
            image,
            vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent,
            },
            &mut read,
        );
        (bytes, read)
    }

    /// The shared body of the two helpers above: the compose target's bytes,
    /// the image the cursor save is keyed by, and the target extent.
    #[cfg(any(test, feature = "test-support"))]
    fn compose_for_tests(
        &mut self,
        input: &SceneInput,
        store: &mut DrawableStore,
        sink: &dyn OutputSink,
        output_idx: usize,
    ) -> (Vec<u8>, vk::Image, vk::Extent2D) {
        let inner = self.inner.as_mut().expect("live scene");
        let transform = output_transform(input.outputs, output_idx).cloned();
        let cursor = inner.cursor.clone();
        let built = build_scene(
            input,
            store,
            output_idx,
            sink,
            cursor,
            None,
            None,
            false,
            Visibility::On,
        );
        let layout = &input.outputs[output_idx];
        let mode = vk::Extent2D {
            width: u32::from(layout.mode.0),
            height: u32::from(layout.mode.1),
        };
        let mut target = DamageAuditTarget::new(Arc::clone(&inner.vk), mode).expect("target");
        let state = &mut inner.outputs[output_idx];
        let scale = transform.as_ref().map(|transform| {
            ScalePass::new(
                state.intermediate.as_ref().expect("intermediate"),
                inner.scale_pipeline.as_ref().expect("scale pipeline"),
                transform,
                layout.root_rect,
                (u32::from(input.fb_size.0), u32::from(input.fb_size.1)),
            )
        });
        let (compose_image, compose_extent) =
            scale.map_or((target.image, mode), |sp| (sp.image, sp.extent));
        let cursor_rect = built
            .software_cursor_tail
            .and(built.scene.draws.last())
            .and_then(draw_dst_rect_inward)
            .and_then(|rect| clip_rect_to_output_extent(rect, compose_extent));
        let vk = &inner.vk;
        let cursor_save = state.cursor_saves.prepare(vk, compose_image, cursor_rect);
        let pool = create_audit_descriptor_pool(vk, built.scene.draws.len()).expect("pool");
        let ticket = sink.gpu().acquire_fence_ticket().expect("fence");
        let mut submitted = false;
        record_and_submit_render(
            vk,
            &mut target,
            &inner.pipeline,
            pool,
            &built.scene,
            Repaint::Full(compose_extent),
            &[],
            ticket.fence(),
            &mut submitted,
            &[],
            vk::Pipeline::null(),
            vk::PipelineLayout::null(),
            scale.as_ref(),
            cursor_save,
        )
        .expect("compose");
        ticket.wait(vk).expect("compose fence");
        state
            .cursor_saves
            .finish(compose_image, cursor_save, Some(&ticket));
        if let Some(intermediate) = state.intermediate.as_mut() {
            intermediate.has_content = true;
        }
        unsafe { vk.device.destroy_descriptor_pool(pool, None) };
        (
            read_general_image_for_tests(vk, sink, target.image, mode),
            target.image,
            mode,
        )
    }
}

/// Test-only: the BGRA bytes of a `GENERAL`-layout colour image.
#[cfg(any(test, feature = "test-support"))]
fn read_general_image_for_tests(
    vk: &Arc<crate::kms::vk::device::VkContext>,
    sink: &dyn OutputSink,
    image: vk::Image,
    extent: vk::Extent2D,
) -> Vec<u8> {
    let bytes = u64::from(extent.width) * u64::from(extent.height) * 4;
    let staging =
        crate::kms::render::engine::StagingBuffer::new_for_readback(Arc::clone(vk), bytes)
            .expect("staging");
    let mut op = crate::kms::vk::ops::ReusableOneShot::new(
        Arc::clone(vk),
        sink.gpu().ops_command_pool_handle().expect("ops pool"),
    )
    .expect("one-shot");
    let buffer = staging.buffer();
    op.run(|vk, cb| {
        let color = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let barrier = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COPY)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
            .old_layout(vk::ImageLayout::GENERAL)
            .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .image(image)
            .subresource_range(color)];
        let region = [vk::BufferImageCopy::default()
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            )
            .image_extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            })];
        unsafe {
            vk.device.cmd_pipeline_barrier2(
                cb,
                &vk::DependencyInfo::default().image_memory_barriers(&barrier),
            );
            vk.device.cmd_copy_image_to_buffer(
                cb,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buffer,
                &region,
            );
        }
        Ok(())
    })
    .map_err(|e| e.result)
    .expect("readback");
    staging.invalidate_for_read().expect("invalidate");
    let len = usize::try_from(bytes).expect("size");
    // SAFETY: mapped for `bytes`, the copy's fence has signalled.
    unsafe { std::slice::from_raw_parts(staging.mapped().as_ptr(), len) }.to_vec()
}

// ── #388 plan 2: validated visibility, observed through the tick ──────

/// Test-only: what one scene build drew and reported, for the validation tests.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug)]
pub struct SceneBuildObservation {
    /// The participants, in painter's order.
    pub participants: Vec<crate::kms::render::scene_diff::ParticipantId>,
    /// The sampled view of every draw, in draw order.
    pub draw_views: Vec<ash::vk::ImageView>,
    pub content_hidden: u64,
    pub content_off_output: u64,
    pub content_other_output: u64,
    /// The destination rect of the software-cursor draw, if the cursor is one.
    pub software_cursor_rect: Option<ash::vk::Rect2D>,
    /// The clipped cursor footprint of this build, whichever plane it uses.
    pub new_cursor_rect: Option<ash::vk::Rect2D>,
    /// The damage this build carried into its pending acknowledgement.
    pub carried: usize,
}

#[cfg(any(test, feature = "test-support"))]
impl SceneBuildObservation {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(super) fn of(build: &SceneBuild) -> Self {
        let software_cursor_rect = build.software_cursor_tail.and_then(|(draw, _)| {
            let d = build.scene.draws.get(draw)?;
            Some(ash::vk::Rect2D {
                offset: ash::vk::Offset2D {
                    x: d.dst_origin[0] as i32,
                    y: d.dst_origin[1] as i32,
                },
                extent: ash::vk::Extent2D {
                    width: d.dst_size[0] as u32,
                    height: d.dst_size[1] as u32,
                },
            })
        });
        Self {
            participants: build.participants.iter().map(|p| p.id).collect(),
            draw_views: build.scene.draws.iter().map(|d| d.image_view).collect(),
            content_hidden: build.stats.content_hidden,
            content_off_output: build.stats.content_off_output,
            content_other_output: build.stats.content_other_output,
            software_cursor_rect,
            new_cursor_rect: build.new_cursor_rect,
            carried: build.carried.len(),
        }
    }
}

/// Test-only: one scene build, opaque to the test except for its observation
/// and its diff against another build.
#[cfg(any(test, feature = "test-support"))]
pub struct SceneBuildProbe(SceneBuild);

#[cfg(any(test, feature = "test-support"))]
impl SceneBuildProbe {
    /// What the build drew and reported.
    #[must_use]
    pub fn observe(&self) -> SceneBuildObservation {
        SceneBuildObservation::of(&self.0)
    }

    /// The first field that differs from `other`, named, or `None` when the
    /// two builds agree on every field.
    #[must_use]
    pub fn diff(&self, other: &SceneBuildProbe) -> Option<String> {
        scene_build_diff(&self.0, &other.0)
    }
}

/// The first differing field of two builds, by name, cursor results first.
/// Covers the complete pre-repaint build: the audit check (#388 plan 2) uses the
/// same comparison.
pub(super) fn scene_build_diff(a: &SceneBuild, b: &SceneBuild) -> Option<String> {
    if a.cursor_assignment != b.cursor_assignment {
        return Some("cursor_assignment".to_string());
    }
    if a.new_cursor_rect != b.new_cursor_rect {
        return Some("new_cursor_rect".to_string());
    }
    if a.cursor_record_version != b.cursor_record_version {
        return Some("cursor_record_version".to_string());
    }
    if a.software_cursor_tail != b.software_cursor_tail {
        return Some("software_cursor_tail".to_string());
    }
    if format!("{:?}", a.scene.draws) != format!("{:?}", b.scene.draws) {
        return Some("draws".to_string());
    }
    if a.participants != b.participants {
        return Some("participants".to_string());
    }
    if a.sampled_ids != b.sampled_ids {
        return Some("sampled_ids".to_string());
    }
    if a.pieces_ids != b.pieces_ids {
        return Some("pieces_ids".to_string());
    }
    if a.presented_ids != b.presented_ids {
        return Some("presented_ids".to_string());
    }
    if format!("{:?}", a.snapshots) != format!("{:?}", b.snapshots) {
        return Some("snapshots".to_string());
    }
    if format!("{:?}", a.carried) != format!("{:?}", b.carried) {
        return Some("carried".to_string());
    }
    if format!("{:?}", a.projected_damage) != format!("{:?}", b.projected_damage) {
        return Some("projected_damage".to_string());
    }
    if a.stats != b.stats {
        return Some("stats".to_string());
    }
    None
}

/// Test-only (#388 plan 2): how to damage an output's kept visibility, so a test
/// can drive the audit and the fallback.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug)]
pub enum KeptCorruption {
    /// Drop the root's node from the kept geometry.
    DropRootNode,
    /// Point the first kept node at a drawable that does not exist.
    DeadSource,
}

#[cfg(any(test, feature = "test-support"))]
impl SceneCompositor {
    /// Test-only (#388 plan 2): damages output `output_idx`'s kept geometry.
    pub fn corrupt_kept_visibility_for_tests(&mut self, output_idx: usize, how: KeptCorruption) {
        let Some(output) = self
            .inner
            .as_mut()
            .and_then(|inner| inner.outputs.get_mut(output_idx))
        else {
            return;
        };
        match how {
            KeptCorruption::DropRootNode => output.kept.nodes.retain(|node| {
                node.participant.role != crate::kms::render::scene_diff::SceneRole::Root
            }),
            KeptCorruption::DeadSource => {
                if let Some(node) = output.kept.nodes.first_mut() {
                    node.source_id = crate::kms::render::store::DrawableId::for_tests(u64::MAX);
                }
            }
        }
    }

    /// Test-only (#388 plan 2): validation mismatches the damage audit has
    /// counted so far.
    #[must_use]
    pub fn validation_mismatches_for_tests(&self) -> u64 {
        self.inner
            .as_ref()
            .map_or(0, |inner| inner.validation_mismatches)
    }

    /// Test-only (#388 plan 2): the valid-path build and a fresh `On` build of
    /// `output_idx` over the same live state, both through the tick's own build
    /// function, with the damage and `elsewhere` the tick computes. `None` when
    /// the output has no kept state matching `input`. The kept state is left as
    /// it was. Both builds use `cursor_prev_pos = None` and
    /// `hw_strategy_active = false` (the same for both, so the diff is fair).
    pub fn scene_build_pair_for_tests(
        &mut self,
        input: &SceneInput,
        store: &mut DrawableStore,
        sink: &dyn OutputSink,
        output_idx: usize,
        cow_host_xid: Option<u32>,
    ) -> Option<(SceneBuildProbe, SceneBuildProbe)> {
        let inner = self.inner.as_mut()?;
        let layout = input.outputs.get(output_idx)?;
        let topology = store.topology_generation();
        if !inner
            .outputs
            .get(output_idx)?
            .kept
            .matches(input, layout, cow_host_xid, topology)
        {
            return None;
        }
        let elsewhere: std::collections::HashSet<crate::kms::render::store::DrawableId> = inner
            .outputs
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != output_idx)
            .flat_map(|(_, o)| o.last_pieces.iter().copied())
            .collect();
        let cursor = inner.cursor.clone();
        // Both builds run on a copy, so the output's kept state is untouched even
        // when the replay falls back to a walk.
        let mut kept = inner.outputs[output_idx].kept.clone();
        let (valid, kind) = build_scene_with(
            input,
            store,
            output_idx,
            sink,
            cursor.clone(),
            None,
            cow_host_xid,
            false,
            Visibility::On,
            &elsewhere,
            Some(&mut kept),
        );
        if kind != BuildKind::Valid {
            return None;
        }
        let (fresh, _) = build_scene_with(
            input,
            store,
            output_idx,
            sink,
            cursor,
            None,
            cow_host_xid,
            false,
            Visibility::On,
            &elsewhere,
            None,
        );
        Some((SceneBuildProbe(valid), SceneBuildProbe(fresh)))
    }

    /// Test-only (#388 plan 2): what `output_idx`'s last tick built, after any
    /// fallback, before submission.
    #[must_use]
    pub fn last_tick_build_for_tests(&self, output_idx: usize) -> Option<SceneBuildObservation> {
        self.inner
            .as_ref()?
            .outputs
            .get(output_idx)?
            .last_tick_build
            .clone()
    }
}
