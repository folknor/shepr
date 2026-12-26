//! Bounds for one script and the short-lived process evaluating it.

use std::time::Duration;

/// Also cap reads of a user layout at this many bytes plus one.
pub const SOURCE_BYTES: usize = 16 * 1024;
/// Includes startup and compilation. Even a loop of free instructions ends.
pub const DEADLINE: Duration = Duration::from_millis(500);
/// Whole worker address space, including compiler, stack and VM.
pub const MEMORY_MIB: u64 = 128;
/// Stop even if the supervisor itself disappears.
pub const CPU_SECONDS: u64 = 1;
/// Default dellingr charge model. Layout construction takes tens of units.
pub const COST: i64 = 10_000;
/// Bound diagnostics even when the VM quotes a script string.
pub const ERROR_CHARS: usize = 1024;
/// Fits the largest tree or a fully escaped diagnostic.
pub const REPLY_BYTES: usize = 16 * 1024;
/// Root counts as level one. Stops cycles before native stack pressure.
pub const DEPTH: usize = 12;
/// Includes containers and counts shared subtrees at every occurrence.
pub const NODES: usize = 48;
/// Sizing in logical pixels and relative shares.
pub const PIXELS: u16 = 4096;
pub const WEIGHT: u16 = 100;
pub const GAP: u16 = 64;
/// JSON edits may contain both the escaped old and new scripts.
pub const EDIT_BYTES: u64 = 256 * 1024;
