//! Evaluate a window layout off the UI thread. Only owned data crosses the
//! worker boundary. Keep the last successful tree when evaluation fails.

pub mod limits;

use std::{path::Path, time::Instant};

use serde::{Deserialize, Serialize};
use shepr_platform::supervised::{
    ChildBudget, ChildEnd, ChildStream, Overflow, PreparedChild, StreamSpec, SupervisedRun,
    run_supervised,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    /// Along the parent axis. The root always fills the window.
    pub size: Size,
    pub content: Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    Row,
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Widget {
    Sidebar,
    Tabs,
    Panes,
    Status,
    Usage,
    Master,
    Notices,
}

/// Run a matching, trusted shepr-layout executable by absolute path. Width
/// and height are the entire client area in logical pixels. This blocks.
/// Coalesce edits and size changes before calling. Never call during paint.
pub fn evaluate(worker: &Path, source: &str, width: u32, height: u32) -> Result<Node, String> {
    static BUDGET: ChildBudget = ChildBudget::new("layout", 2);
    if source.len() > limits::SOURCE_BYTES {
        return Err(format!("layout.lua exceeds {} bytes", limits::SOURCE_BYTES));
    }
    if !worker.is_absolute() {
        return Err("expected an absolute path to shepr-layout".into());
    }
    let run = SupervisedRun {
        budget: &BUDGET,
        extra_pipes: 0,
        streams: vec![StreamSpec {
            stream: ChildStream::Stdout,
            cap: limits::REPLY_BYTES,
            overflow: Overflow::Terminate,
        }],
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
            serde_json::from_slice(&report.streams[0].bytes)
                .map_err(|e| format!("invalid shepr-layout reply: {e}"))?
        }
        ChildEnd::Exited(status) => Err(format!(
            "shepr-layout failed ({status}), possible {} MiB memory limit",
            limits::MEMORY_MIB
        )),
        ChildEnd::TimedOut => Err(format!(
            "layout.lua exceeded {:?}, check for loops",
            limits::DEADLINE
        )),
        ChildEnd::Overflowed => Err("oversized shepr-layout reply".into()),
        ChildEnd::Exhausted => Err("layout workers busy, retry the latest layout".into()),
        ChildEnd::Spawn(e) | ChildEnd::Supervision(e) => {
            Err(format!("running {}: {e}", worker.display()))
        }
    }
}
