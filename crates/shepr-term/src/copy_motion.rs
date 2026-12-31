//! The copy-mode motions and search directions a client asks a pane's server
//! to resolve. They are the wire vocabulary and the terminal's own one: the
//! protocol and the mux both re-export these types under their own names.

use serde::{Deserialize, Serialize};

/// Why a live copy read could not resolve its displayed coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyReadError {
    ScreenReplaced,
    RowUnavailable,
    Unreadable,
}

impl std::fmt::Display for CopyReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ScreenReplaced => "terminal screen was replaced",
            Self::RowUnavailable => "terminal row is unavailable",
            Self::Unreadable => "terminal could not be read",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchDirection {
    Forward,
    Backward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineMotion {
    End,
    FirstNonBlank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WordMotion {
    NextStart,
    PreviousStart,
    NextEnd,
    NextBigStart,
    PreviousBigStart,
    NextBigEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParagraphMotion {
    Previous,
    Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyMotion {
    Line(LineMotion),
    Word(WordMotion),
    Paragraph(ParagraphMotion),
}
