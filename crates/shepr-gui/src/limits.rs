//! Provisional terminal sizing and cadence.
use std::time::Duration;

pub(crate) const FONT_SIZE: f32 = 15.;
pub(crate) const LINE_HEIGHT: f32 = 20.;
pub(crate) const BLINK_STEP: Duration = Duration::from_millis(250);
