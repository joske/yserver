use super::{BackendCapabilities, DpmsState, ServerState};
use crate::{
    properties::{PropertyFormat, PropertyValue},
    randr::{DEFAULT_OUTPUT_DPI, RandrMode, RandrOutput, RandrOutputProperty, RandrState},
    resources::{COMPOSITE_OVERLAY_WINDOW, ROOT_WINDOW},
    xinput::XA_INTEGER,
};

impl ServerState {
    /// Build a `ServerState` seeded with a caller-supplied set of RANDR
    /// outputs (e.g. from `KmsBackend::randr_outputs`). The aggregated
    /// screen extent from `outputs` sets the size of the root window.
    #[must_use]
    pub fn with_randr_outputs(
        width: u16,
        height: u16,
        outputs: Vec<RandrOutput>,
        capabilities: BackendCapabilities,
    ) -> Self {
        let mode_table = RandrState::from_outputs(0, outputs.clone()).mode_table;
        Self::with_randr_outputs_and_modes(width, height, outputs, mode_table, capabilities)
    }

    /// Like [`Self::with_randr_outputs`], with an explicit mode table.
    #[must_use]
    pub fn with_randr_outputs_and_modes(
        width: u16,
        height: u16,
        outputs: Vec<RandrOutput>,
        mode_table: Vec<RandrMode>,
        capabilities: BackendCapabilities,
    ) -> Self {
        Self::with_randr_topology(
            width,
            height,
            outputs,
            mode_table,
            capabilities,
            DEFAULT_OUTPUT_DPI,
        )
    }

    pub(crate) fn with_randr_topology(
        width: u16,
        height: u16,
        outputs: Vec<RandrOutput>,
        mode_table: Vec<RandrMode>,
        capabilities: BackendCapabilities,
        dpi: i32,
    ) -> Self {
        let randr = RandrState::from_outputs_with_modes(0, outputs, mode_table);
        let mut state = Self::with_geometry_and_randr(width, height, randr, dpi);
        state.dpms = DpmsState::new(capabilities.dpms_capable);
        state.glx_tfp_supported = capabilities.glx_tfp_supported;
        state.glx_vendor_names = capabilities.glx_vendor_names;
        for window in [ROOT_WINDOW, COMPOSITE_OVERLAY_WINDOW] {
            if let Some(window) = state.resources.window_mut(window) {
                window.width = state.randr.screen_width;
                window.height = state.randr.screen_height;
            }
        }
        state
    }

    /// Install a fresh topology while keeping properties on surviving output IDs.
    pub fn replace_randr_state(&mut self, randr: RandrState) {
        self.randr = randr;
        self.sync_randr_output_properties();
    }

    pub(super) fn sync_randr_output_properties(&mut self) {
        let outputs = &self.randr.outputs;
        self.randr_output_properties
            .retain(|id, _| outputs.iter().any(|output| output.output_id == *id));
        if outputs.is_empty() {
            return;
        }
        let dpi = self.atoms.intern("DPI", false);
        for output in outputs {
            // An empty list still denotes an existing output. Don't recreate a
            // DPI property a client deleted just because the topology changed.
            self.randr_output_properties
                .entry(output.output_id)
                .or_insert_with(|| {
                    vec![(
                        dpi,
                        RandrOutputProperty {
                            current: Some(PropertyValue {
                                r#type: XA_INTEGER,
                                format: PropertyFormat::F32,
                                data: self.startup_output_dpi.to_le_bytes().to_vec(),
                            }),
                            // Match XLibre's advertised range. RandR range
                            // metadata does not itself clamp property values.
                            range: true,
                            valid_values: vec![0, 960],
                            ..Default::default()
                        },
                    )]
                });
        }
    }
}
