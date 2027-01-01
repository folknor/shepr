//! Bounds of the terminal colour query.

use std::time::Duration;

/// One budget for sending the query and waiting for replies, including DA1.
pub(crate) const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
/// Includes unrelated input and opaque strings as well as colour replies.
pub(crate) const QUERY_INPUT_BYTES: usize = 64 * 1024;
