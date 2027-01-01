//! Evaluate a window layout off the UI thread. Only owned data crosses the
//! worker boundary. Keep the last successful tree when evaluation fails.

pub mod limits;

use std::{path::Path, time::Instant};

use serde::{Deserialize, Serialize};
use shepr_platform::supervised::{
    ChildBudget, ChildEnd, Overflow, PreparedChild, StreamSpec, Streams, SupervisedRun,
    run_supervised,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    /// Along the parent axis. The root always fills the window.
    pub size: Size,
    pub content: Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Size {
    Pixels(u16),
    Weight(u16),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
    Widget(Widget),
    Group {
        axis: Axis,
        gap: u16,
        children: Vec<Node>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Axis {
    Row,
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Widget {
    Sidebar,
    Machines,
    Workspaces,
    Agents,
    Tabs,
    Panes,
    Status,
    Usage,
    Master,
    Notices,
}

#[derive(Debug)]
pub enum Failure {
    Invalid(String),
    Unavailable(String),
}

/// Run a matching, trusted shepr-layout executable by absolute path. Width
/// and height are the entire client area in logical pixels. This blocks.
/// Coalesce edits and size changes before calling. Never call during paint.
pub fn evaluate(worker: &Path, source: &str, width: u32, height: u32) -> Result<Layout, Failure> {
    static BUDGET: ChildBudget = ChildBudget::new("layout", 2);
    if source.len() > limits::SOURCE_BYTES {
        return Err(Failure::Invalid(format!(
            "layout.lua exceeds {} bytes",
            limits::SOURCE_BYTES
        )));
    }
    if !worker.is_absolute() {
        return Err(Failure::Unavailable(
            "expected an absolute path to shepr-layout".into(),
        ));
    }
    let run = SupervisedRun {
        budget: &BUDGET,
        streams: Streams::stdout(StreamSpec {
            cap: limits::REPLY_BYTES,
            overflow: Overflow::Terminate,
        }),
        deadline: Instant::now() + limits::DEADLINE,
    };
    let path = worker.to_owned();
    let input = source.as_bytes().to_vec();
    let report = run_supervised(run, move |_| {
        let mut command = shepr_platform::child_command(path, Path::new("/"));
        command
            .env_clear()
            .arg(width.to_string())
            .arg(height.to_string());
        PreparedChild {
            command,
            stdin: Some(input),
        }
    });
    match report.end {
        ChildEnd::Exited(status) if status.success() => {
            let bytes = report
                .streams
                .complete_stdout()
                .ok_or_else(|| Failure::Unavailable("incomplete shepr-layout reply".into()))?;
            serde_json::from_slice::<Result<Layout, String>>(bytes)
                .map_err(|e| Failure::Unavailable(format!("invalid shepr-layout reply: {e}")))?
                .map_err(Failure::Invalid)
        }
        ChildEnd::Exited(status) => Err(Failure::Unavailable(format!(
            "shepr-layout failed ({status}), possible {} MiB memory limit",
            limits::MEMORY_MIB
        ))),
        ChildEnd::TimedOut => {
            let line = source
                .lines()
                .position(|line| {
                    line.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|s| matches!(s, "while" | "repeat" | "for"))
                })
                .map_or(1, |i| i + 1);
            Err(Failure::Unavailable(format!(
                "layout.lua:{line} (possible source) exceeded {:?}, check loop termination or simplify the script",
                limits::DEADLINE
            )))
        }
        ChildEnd::Overflowed => Err(Failure::Unavailable("oversized shepr-layout reply".into())),
        ChildEnd::Exhausted => Err(Failure::Unavailable(
            "layout workers busy, retry the latest layout".into(),
        )),
        ChildEnd::Spawn(e) | ChildEnd::Supervision(e) => Err(Failure::Unavailable(format!(
            "running {}: {e}",
            worker.display()
        ))),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub root: Node,
    pub style: Style,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Style {
    pub chrome: u32,
    pub text: u32,
    pub muted: u32,
    pub selected: u32,
    pub hover: u32,
    pub accent: Option<u32>,
    pub idle: u32,
    pub working: u32,
    pub blocked: u32,
    pub explicit_font: bool,
    pub explicit_small: bool,
    pub font: u16,
    pub small: u16,
    pub padding: u16,
    pub spacing: u16,
    pub strip: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            chrome: 0x19212b,
            text: 0xdce5ef,
            muted: 0x9baec2,
            selected: 0x293747,
            hover: 0x334253,
            accent: None,
            idle: 0x8bce9d,
            working: 0xe7be7e,
            blocked: 0xf18486,
            explicit_font: false,
            explicit_small: false,
            font: 14,
            small: 12,
            padding: 5,
            spacing: 2,
            strip: false,
        }
    }
}
