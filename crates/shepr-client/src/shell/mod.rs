mod config;
mod copy;
mod input;
mod master;
mod navigation;
mod notices;
mod overlays;
mod palette;
mod presentation;
mod sidebar;
mod view;

mod endpoints;
pub use endpoints::{MachineAction, MachineState};
pub(crate) use navigation::location::Location;
pub use navigation::location::LocationTarget;
mod ledger;
pub(crate) use ledger::{ClientShellEndpointRequest, DropReason};
mod mode;

mod restore_choice;
mod state;
mod transitions;

pub(crate) use config::ClientShellConfig;
pub(crate) use notices::cards::{EndpointNotice, EndpointNoticeKind};
pub(crate) use presentation::surface_patch::{
    ClientComposedSurfacePatch, ClientPaneSurfacePatchOutcome, PatchPresentation,
};
pub(crate) use state::ClientShellState;
pub(crate) use state::{
    ClientPresentationLogContext, ClientShellAction, ClientShellEndpointError, ClientShellInput,
    ClientShellRequest, Repaint,
};
pub(crate) use view::ComposedFrame;

mod window;
pub use window::{
    AgentView, EndpointView, WindowAction, WindowCommand, WindowDestination, WindowFrame,
    WindowInput, WindowReceipt, WindowTarget, WindowView,
};

#[cfg(test)]
pub(crate) mod tests;
