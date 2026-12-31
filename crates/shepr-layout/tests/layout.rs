use std::path::Path;

use shepr_layout::{Axis, Content, Node, Size, Widget, evaluate, limits};

fn run(source: &str, width: u32, height: u32) -> Result<Node, String> {
    evaluate(
        Path::new(env!("CARGO_BIN_EXE_shepr-layout")),
        source,
        width,
        height,
    )
    .map(|layout| layout.root)
    .map_err(|error| match error {
        shepr_layout::Failure::Invalid(message) | shepr_layout::Failure::Unavailable(message) => {
            message
        }
    })
}

#[test]
fn only_a_completed_rejection_marks_the_script_invalid() {
    use shepr_layout::Failure;
    let worker = Path::new(env!("CARGO_BIN_EXE_shepr-layout"));
    assert!(matches!(
        evaluate(worker, "return {", 800, 600),
        Err(Failure::Invalid(_))
    ));
    let missing = worker.with_file_name("missing-layout-worker");
    assert!(matches!(
        evaluate(&missing, "return 'panes'", 800, 600),
        Err(Failure::Unavailable(_))
    ));
}

fn rejects(source: &str, message: &str) {
    let error = run(source, 800, 600).expect_err("invalid layout");
    assert!(error.contains(message), "expected {message:?} in {error:?}");
}

#[test]
fn layout_manual_runs_at_both_sizes() {
    let doc =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/layout.md"))
            .expect("manual");
    let source = doc
        .split_once("```lua")
        .expect("example")
        .1
        .split_once("```")
        .expect("end")
        .0;
    let wide = run(source, 960, 600).expect("wide");
    let Content::Group {
        axis: Axis::Row,
        gap: 4,
        children,
    } = wide.content
    else {
        panic!("{wide:?}")
    };
    assert_eq!(children[0].size, Size::Pixels(240));
    assert_eq!(children[1], run(source, 600, 600).expect("narrow"));
    assert_eq!(children[1], run(source, 960, 320).expect("short"));
    let Content::Group {
        axis: Axis::Column,
        children,
        ..
    } = &children[1].content
    else {
        panic!("main")
    };
    assert_eq!(
        children[0],
        Node {
            size: Size::Weight(1),
            content: Content::Widget(Widget::Panes)
        }
    );
}

#[test]
fn layout_reports_paths_and_shape_errors() {
    for (source, message) in [
        ("return 'panes', nil", "exactly one"),
        ("return 'status'", "include 'panes'"),
        (
            "return {row={'panes','pane'}}",
            "root.row[2]: unknown widget",
        ),
        ("return {row={'panes','panes'}}", "already at root.row[1]"),
        (
            "return {column={'voice','panes','voice'}}",
            "duplicate 'voice'",
        ),
        ("return {row={}}", "at least one"),
        ("return {row={[2]='panes'}}", "root.row[1]: missing"),
        ("return {column={'panes',x=true}}", "numeric keys"),
        ("return {widget='panes',foo=true}", "unknown field"),
        ("return {widget='panes',gap=0}", "only rows"),
        ("return {widget='panes',row={}}", "exactly one"),
        ("return {row={{column={'panes'},px=8}}}", "must stretch"),
        (
            "return {row={{widget='panes',weight=1,px=1}}}",
            "never both",
        ),
        (
            "return {row={{widget='panes',weight=0}}}",
            "root.row[1].weight",
        ),
        ("return {row={'panes'},gap=1.5}", "root.gap"),
        ("return {row={'panes'},gap=0/0}", "root.gap"),
        ("return {row={'panes'},gap='1'}", "root.gap"),
        ("return {row={'panes'},weight=2}", "root: omit"),
        ("return function() end", "got function"),
        ("local t = {} t.row={t} return t", "cycle"),
        (
            "local t = {} for i=1,49 do t[i]='panes' end return {row=t}",
            "48 nodes",
        ),
    ] {
        rejects(source, message);
    }
}

#[test]
fn layout_vm_reports_locations_and_rejects_globals() {
    rejects("return {", "layout.lua");
    rejects(
        "return {row={\n'panes',\n{widget='agents',px=-1}}}",
        "layout.lua:3",
    );
    rejects("return {column={\n'panes',\n'bad'}}", "layout.lua:3");
    rejects(
        "return {widget='panes',style={\ntext='red'}}",
        "layout.lua:2",
    );
    rejects("local x=nil\nreturn x.y", "layout.lua:2");
    rejects("if false then print(1) end", "forbidden global");
    rejects("width = 10", "read-only");
    rejects("return os.getenv('HOME')", "layout.lua:1:8");
    rejects(&" ".repeat(limits::SOURCE_BYTES + 1), "16384 bytes");
}

#[test]
fn layout_limits_do_not_poison_the_next_run() {
    // Grow a single string beyond the worker address space in a few
    // operations, below the instruction limit. A fresh worker must run.
    let doubles = limits::MEMORY_MIB.ilog2() + 20;
    let source = format!("local x='a' for i=1,{doubles} do x=x..x end return 'panes'");
    assert!(run(&source, 800, 600).is_err());
    rejects("local x=0 while true do x=x+1 end", "budget");
    rejects("while true do end", "500ms");
    let root = run(
        "local function p() return {widget='panes',weight=2} end return {row={p()}}",
        800,
        600,
    )
    .expect("fresh");
    let Content::Group { children, .. } = root.content else {
        panic!("group")
    };
    assert_eq!(children[0].size, Size::Weight(2));
}

#[test]
fn shipped_layouts_and_styles() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "crates/shepr-gui/src/default.lua",
        "examples/layout/right.lua",
        "examples/layout/compact.lua",
        "examples/layout/strip.lua",
    ] {
        let source = std::fs::read_to_string(root.join(file)).expect("layout");
        for (w, h) in [(960, 600), (720, 320), (400, 600), (120, 100)] {
            run(&source, w, h).expect(file);
        }
    }
    rejects(
        "return {row={'sidebar','agents','panes'}}",
        "replace sidebar",
    );
    rejects("return {widget='panes', style={font=1}}", "root.style.font");
    rejects("return {widget='panes', style={text='#F00'}}", "RGB");
    rejects("return {widget='panes', style={usage='row'}}", "strip");
}

#[test]
fn explicit_default_sizes_reach_the_window_independently() {
    for (key, normal, small) in [
        ("font=14", true, false),
        ("small=12", false, true),
        ("", false, false),
    ] {
        let source = format!("return {{widget='panes',style={{{key}}}}}");
        let style = evaluate(
            Path::new(env!("CARGO_BIN_EXE_shepr-layout")),
            &source,
            800,
            600,
        )
        .expect("style")
        .style;
        assert_eq!((style.explicit_font, style.explicit_small), (normal, small));
    }
}
