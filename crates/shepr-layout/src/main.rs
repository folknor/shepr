//! Private one-shot evaluator. Only the supervised parent calls this binary.

mod decode;

use std::io::{self, Read};

use anyhow::{Context, Result, ensure};
use dellingr::{AccessKind, ArgCount, Program, RetCount, State};
use shepr_layout::{Layout, limits};

fn main() -> Result<()> {
    let reply = run().map_err(|e| {
        format!("{e:#}")
            .chars()
            .take(limits::ERROR_CHARS)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
    });
    // stdout-handoff-ok: the worker owns fd 1 for its sole reply to the supervisor.
    serde_json::to_writer(io::stdout().lock(), &reply)?;
    Ok(())
}

fn run() -> Result<Layout> {
    shepr_platform::limit_worker(limits::MEMORY_MIB * 1024 * 1024, limits::CPU_SECONDS)
        .context("setting layout worker limits")?;
    let mut args = std::env::args().skip(1);
    let mut lua = State::raw();
    for name in ["width", "height"] {
        let value: u32 = args
            .next()
            .context("expected window width and height")?
            .parse()?;
        lua.push_number(value.into())?;
        lua.set_global(name)?;
    }
    let mut source = String::new();
    io::stdin()
        .take(u64::try_from(limits::SOURCE_BYTES)? + 1)
        .read_to_string(&mut source)?;
    ensure!(
        source.len() <= limits::SOURCE_BYTES,
        "layout.lua exceeds {} bytes",
        limits::SOURCE_BYTES
    );
    let program = Program::compile(source, Some(b"layout.lua"))?;
    for access in program.globals() {
        ensure!(
            access.kind == AccessKind::Read && matches!(&*access.name, b"width" | b"height"),
            "layout.lua:{}:{}: forbidden global '{}'. Use local variables. Only width and height are available, both read-only",
            access.line,
            access.column,
            String::from_utf8_lossy(&access.name)
        );
    }
    lua.set_cost_budget(limits::COST)?;
    lua.load(&program)?;
    lua.call(ArgCount::Fixed(0), RetCount::All)?;
    ensure!(
        lua.get_top() == 1,
        "layout.lua must return exactly one node, got {}",
        lua.get_top()
    );
    decode::layout(&mut lua)
}
