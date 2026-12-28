//! One client loop for the terminal and native windows. Both hosts share
//! attachment, supervision, endpoint choice, command ledger and surface state.
//! The terminal entry points own raw mode, stdin and ANSI output. A window
//! drives [WindowSession] on a worker and reads the model without composing
//! a terminal frame.

mod attach;
mod client_loop;
mod clipboard_forwarding;
mod deadline;
mod endpoint;
mod errors;
mod events;
mod fatal_panic;
mod handshake;
mod host;
mod input;
mod input_wire;
mod launch;
mod limits;
mod logging;
mod loop_config;
mod master_pane;
mod preflight;
mod shell;
mod shell_runtime;
mod startup;
mod state;
mod terminal_geometry;
mod terminal_host;
mod terminal_output;
mod terminal_setup;

pub use errors::{ClientExit, ClientRunError};
pub use preflight::{admitted_connectors, offer_local_restart};
pub use startup::{ensure_local, run_client, run_client_with_connectors};

pub use client_loop::{WindowSession, WindowUpdate};
pub use endpoint::{ClientEndpointId, ClientEndpointStatus};
pub use errors::LoopExit;
pub use master_pane::MasterPane;
pub use shell::{
    AgentView, EndpointView, LocationTarget, MachineAction, MachineState, WindowAction,
    WindowCommand, WindowDestination, WindowFrame, WindowInput, WindowReceipt, WindowTarget,
    WindowView,
};

pub mod usage;

#[cfg(test)]
mod tests;
