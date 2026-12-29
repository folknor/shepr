//! Private one-shot evaluator. Only the supervised parent calls this binary.

mod decode;

use std::io::{self, Read, Write};

use anyhow::{Context, Result, ensure};
use dellingr::{AccessKind, ArgCount, Program, RetCount, State};
use shepr_layout::{Layout, limits};

include!(concat!(env!("OUT_DIR"), "/build_identity.rs"));

fn main() -> Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        // stdout-handoff-ok: only the standalone version probe uses this branch.
        writeln!(
            io::stdout().lock(),
            "shepr-layout {}+{BUILD_ID}",
            env!("CARGO_PKG_VERSION")
        )?;
        return Ok(());
    }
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
    // Only a completed script check can reject a history entry. Setup
    // and input failures exit the worker without a rejection reply.
    let reply = run(&mut lua, &source).map_err(|e| {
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

fn run(lua: &mut State, source: &str) -> Result<Layout> {
    let program = Program::compile(source, Some(b"layout.lua"))
        .map_err(|e| anyhow::anyhow!("{e}. Check commas, quotes, closing braces and end"))?;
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
    lua.call(ArgCount::Fixed(0), RetCount::All)
        .map_err(|e| anyhow::anyhow!("{e}. Check value types and loop bounds"))?;
    ensure!(
        lua.get_top() == 1,
        "layout.lua:{}: must return exactly one node, got {}",
        source.lines().count().max(1),
        lua.get_top()
    );
    decode::layout(lua).map_err(|e| anyhow::anyhow!(diagnostic(source, &e.to_string())))
}

// Dellingr gives exact positions for syntax, globals and runtime faults.
// Returned values have no source map. Point to literal candidates and keep
// the structural path authoritative for generated nodes and repeated keys.
fn diagnostic(source: &str, message: &str) -> String {
    let path = message.split(':').next().unwrap_or_default();
    let field = path.rsplit('.').next().unwrap_or_default();
    let quoted = message
        .split_once('\'')
        .and_then(|(_, rest)| rest.split_once('\''))
        .map(|(word, _)| word);
    let literal = if message.contains("unknown widget")
        || message.contains("duplicate '")
        || message.contains("unknown field")
    {
        quoted
    } else if field == "root" || field.contains('[') {
        None
    } else {
        Some(field)
    };
    let mut lines = Vec::new();
    let mut fallback = 1;
    for (index, line) in source.lines().enumerate() {
        let code = line.split("--").next().unwrap_or_default();
        if code.contains("return") {
            fallback = index + 1;
        }
        if let Some(name) = literal
            && !name.is_empty()
            && code
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|s| s == name)
        {
            lines.push(index + 1);
        }
    }
    if lines.is_empty() {
        lines.push(fallback);
    }
    let mut at = format!("layout.lua:{}", lines[0]);
    for line in lines.iter().skip(1).take(5) {
        at.push_str(&format!(", {line}"));
    }
    format!("{at} (possible source) {message}")
}
