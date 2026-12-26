//! Presentation callbacks. Only admitted messages can reach these hooks.
use crate::errors::LoopExit;
use crate::events::ParsedHostInput;
use crate::shell;
use shepr_term::mouse::HostMouseCapture;
use std::time::Instant;

pub(crate) enum HostEffect {
    Clipboard(Vec<u8>),
    Copy(Vec<u8>),
    Mouse(HostMouseCapture),
    Keyboard(bool),
    Clear,
    Resize,
}

pub(crate) trait Host {
    fn surface_size(
        shell: &shell::ClientShellState,
        geometry: shepr_core::geometry::HostGeometry,
    ) -> shepr_protocol::ClientSurfaceSize;
    fn mouse_capture(&self) -> bool;
    fn effect(&mut self, effect: HostEffect) -> Result<(), LoopExit>;
    fn present(&mut self);
    fn update_pending(&self) -> bool {
        false
    }
    fn before_dispatch(&mut self, _input: &shell::ClientShellInput) -> Result<(), LoopExit> {
        Ok(())
    }
    fn after_event(&mut self) -> Result<(), LoopExit> {
        Ok(())
    }
    fn retry_deadline(&self) -> Option<Instant> {
        None
    }
    fn retry(&mut self, _now: Instant) {}
    fn stdin(&mut self, inputs: Vec<ParsedHostInput>, now: Instant) -> shell::ClientShellInput;
}
