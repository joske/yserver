//! Single-threaded core loop scaffolding.
//!
//! This module is being grown phase-by-phase per
//! `docs/superpowers/plans/2026-05-06-single-threaded-core.md`. In its
//! current form (Phase B) it only exposes the message types; the
//! sender/receiver pair and `run_core` come online in B2/B4.

pub mod auth;
pub mod barriers;
pub mod client_io;
pub mod client_reader;
pub mod clip_list;
pub mod composite_overlay;
pub mod damage_fanout;
pub mod fanout;
pub mod generation;
pub mod host_access;
pub mod input_inventory;
#[cfg(feature = "xit")]
pub mod input_test;
pub mod key_fanout;
pub mod message;
pub mod pointer_fanout;
pub mod poll_tokens;
pub mod process_disconnect;
pub mod process_request;
pub(crate) mod randr_notify;
pub mod record;
pub mod reset;
pub mod run;
pub mod sender;
pub mod setup_thread;
pub mod sync_await;
// The real service, or the inert stub of the same shape — see
// `xdmcp_stub.rs`. Selecting the module here is what keeps `run.rs` free
// of any `cfg`.
#[cfg(feature = "xdmcp")]
pub mod xdmcp;
#[cfg(not(feature = "xdmcp"))]
#[path = "xdmcp_stub.rs"]
pub mod xdmcp;
pub mod xi1_focus;
pub mod xi1_state_notify;
pub mod xkb_controls;
pub mod xkb_layout;
pub mod xkb_select;

pub use generation::{Generation, GenerationCounter};
pub use input_inventory::InputInventory;
pub use message::{
    DeviceInfo, EndpointInstanceKey, HostInputEvent, InputOrigin, Message, SYNTH_SCROLL_DOWN,
    SYNTH_SCROLL_LEFT, SYNTH_SCROLL_RIGHT, SYNTH_SCROLL_UP, SetupAllocateResponse,
};
pub use reset::ResetPolicy;
pub use run::{handle_host_input, host_screen_resized, run_core};
pub use sender::{BoundSender, CoreReceiver, CoreSender, NOTIFY_TOKEN, channel};
pub use xdmcp::XdmcpService;
#[cfg(feature = "xdmcp")]
pub use xdmcp::{XdmcpMode, XdmcpSetup};
