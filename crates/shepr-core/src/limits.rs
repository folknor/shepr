//! Shared geometry, layout and encoding limits owned by the core crate.

/// Bytes in one binary kibibyte, the unit byte budgets are written in. A
/// defined unit, not a tunable.
pub const KIBIBYTE_BYTES: usize = 1024;

/// The one size cap on a single client request, whichever door it comes in
/// by: a pane input payload or the initial line of a JSON API request, hook
/// observations included. A client-shell endpoint command is bounded by the
/// protocol's message size instead.
pub const MAX_CLIENT_REQUEST_BYTES: usize = 1024 * KIBIBYTE_BYTES;

/// Largest drive prompt, in UTF-8 bytes. Leaves space for Claude's
/// notification framing and hook output limits. Here rather than in the API
/// crate, because the installed hook commands carry it too.
pub const MAX_DRIVE_PROMPT_BYTES: usize = 4 * KIBIBYTE_BYTES;

/// Claude offers have the same byte width as Codex turn UUIDs.
pub const DRIVE_OFFER_BYTES: usize = 16;

/// Longest UTF-8 encoding of one Unicode scalar value, in bytes: the stack
/// buffer `char::encode_utf8` needs. Fixed by the encoding, not a tunable.
pub const UTF8_MAX_BYTES_PER_CODEPOINT: usize = 4;

/// Entries in the indexed terminal palette: one for every value its `u8`
/// index can address. Fixed by the xterm palette format, not a tunable.
pub const PALETTE_COLOR_COUNT: usize = 1usize << u8::BITS;

/// Maximum expanded input events accepted in one client pane-input message.
///
/// One configured mouse scroll step also fits this budget because every line
/// expands to one pane input event.
pub const MAX_INPUT_EVENT_BATCH: usize = 4096;

/// Maximum width or height in cells for a terminal grid.
///
/// This bounds both configured headless terminals and client-requested pane
/// surfaces without constraining the raw geometry a host terminal can report.
pub const MAX_TERMINAL_GRID_DIMENSION: u16 = 4096;

/// Largest usable host cell axis in pixels. Raw protocol reports may exceed
/// this so the server can refuse them with a specific reason.
pub const MAX_HOST_CELL_PX: u32 = 4096;

/// Maximum number of cells in a terminal grid.
///
/// This bounds both configured headless terminals and client-requested pane
/// surfaces, independently of the per-axis limit.
pub const MAX_TERMINAL_GRID_CELLS: usize = 1 << 22;

/// Total share represented by both children of a normalized split, covering
/// the full layout area.
pub(crate) const SPLIT_RATIO_TOTAL: f32 = 1.0;
/// Smallest permitted first-child share; this keeps an asymmetric split from
/// collapsing either pane.
pub const MIN_SPLIT_RATIO: f32 = 0.1;
/// Largest permitted first-child share, leaving the minimum share to the
/// second pane.
pub const MAX_SPLIT_RATIO: f32 = SPLIT_RATIO_TOTAL - MIN_SPLIT_RATIO;
/// First-child share used when a split has no explicit ratio; this gives both
/// children equal space.
pub const EVEN_SPLIT: f32 = 0.5;

/// Most splits on one path from root to pane that a new split may reach. Each
/// saved split costs two JSON containers. This reserves 16 of serde_json's 128
/// levels for the session envelope, pane and nested agent metadata.
///
/// Only new splits are limited. A somewhat deeper saved layout still parses, and
/// refusing it at restore would drop a workspace that loads. What remains
/// is that recording an agent session on a pane at the very edge of the
/// parser's limit could make the next save unreadable. Closing panes is the
/// way out. A flat file format is not worth that corner.
pub const MAX_SPLIT_DEPTH: usize = 56;

/// Smallest pane grid width in columns; narrower panes leave too little room
/// for terminal text.
pub(crate) const PANE_MIN_COLS: u16 = 4;
/// Smallest pane grid height in rows.
pub(crate) const PANE_MIN_ROWS: u16 = 2;

/// The first ID the allocator hands out.
pub(crate) const FIRST_PANE_ID: u32 = 1;

/// Divider distance in cells accepted when selecting a split for keyboard
/// resize. This absorbs integer-coordinate edge rounding.
pub(crate) const SPLIT_EDGE_MATCH_TOLERANCE_CELLS: u32 = 1;
/// Minimum number of cells assigned to each child when a split has room for
/// both. This keeps each child representable.
pub(crate) const MIN_SPLIT_CHILD_CELLS: u16 = 1;
/// Axis size needed to give both children their minimum extent, derived from
/// each child's minimum.
pub(crate) const MIN_SPLIT_EXTENT_CELLS: u16 = MIN_SPLIT_CHILD_CELLS + MIN_SPLIT_CHILD_CELLS;
/// Fewest panes a workspace keeps when removing or moving panes.
pub(crate) const MIN_WORKSPACE_PANES: usize = 1;

/// Estimated bytes one terminal cell costs in the emulator's grid. The
/// emulator's cell is a `char`, two colours, a flag word and an optional
/// shared extras pointer; `shepr-vt` tests this estimate against the real size
/// so it cannot drift.
pub const ESTIMATED_CELL_BYTES: usize = 24;

/// Minimum line count retained for any non-zero scrollback budget. This keeps
/// tiny budgets useful for scrolling, even on wide panes.
pub const MIN_HISTORY_LINES: usize = 1_000;

/// Maximum line count produced from a scrollback budget. The byte budget alone
/// does not bound heap-held cell extras or history retained across a widening
/// resize, so this caps the emulator's retained row count.
pub const MAX_HISTORY_LINES: usize = 1_000_000;

/// Growth factor of the shared exponential retry schedule.
pub(crate) const BACKOFF_MULTIPLIER: u32 = 2;
