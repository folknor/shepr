//! Each reader inspects the top value and leaves the stack unchanged on
//! success. Failure abandons the entire state. A raw VM gives scripts no
//! metatables, host functions or libraries.

use anyhow::{Result, bail, ensure};
use dellingr::{LuaType, State};
use shepr_layout::{Axis, Content, Node, Size, Widget, limits};

pub(super) fn layout(lua: &mut State) -> Result<Node> {
    let mut tree = Tree::default();
    let root = tree.node(lua, "root", 1)?;
    ensure!(
        tree.has_panes_since(0),
        "root: include 'panes' exactly once"
    );
    Ok(root)
}

#[derive(Default)]
struct Tree {
    count: usize,
    seen: Vec<(Widget, String)>,
}

impl Tree {
    fn has_panes_since(&self, start: usize) -> bool {
        self.seen[start..]
            .iter()
            .any(|(widget, _)| *widget == Widget::Panes)
    }

    fn node(&mut self, lua: &mut State, path: &str, depth: usize) -> Result<Node> {
        ensure!(
            depth <= limits::DEPTH,
            "{path}: exceeds {} levels, check for a cycle",
            limits::DEPTH
        );
        self.count += 1;
        ensure!(
            self.count <= limits::NODES,
            "{path}: exceeds {} nodes",
            limits::NODES
        );
        let fill = Size::Weight(1);
        if lua.typ(-1) == LuaType::String {
            return Ok(Node {
                size: fill,
                content: self.widget(lua, path)?,
            });
        }
        ensure!(
            lua.typ(-1) == LuaType::Table,
            "{path}: expected a widget name or a table with widget, row or column, got {}",
            lua.typ(-1).as_str()
        );
        let mut kind = None;
        let mut size = None;
        let mut gap = None;
        lua.push_nil()?;
        while lua.table_next(-2)? {
            ensure!(
                lua.typ(-2) == LuaType::String,
                "{path}: expected named fields, put children inside row or column"
            );
            match lua.to_bytes(-2)? {
                key @ (b"widget" | b"row" | b"column") => {
                    ensure!(
                        kind.is_none(),
                        "{path}: choose exactly one of widget, row or column"
                    );
                    kind = Some(std::str::from_utf8(key)?.to_owned());
                }
                key @ (b"px" | b"weight") => {
                    ensure!(
                        depth > 1,
                        "root: omit px and weight, the root fills the window"
                    );
                    ensure!(size.is_none(), "{path}: choose px or weight, never both");
                    size = Some(if key == b"px" {
                        Size::Pixels(integer(lua, &format!("{path}.px"), 1, limits::PIXELS)?)
                    } else {
                        Size::Weight(integer(lua, &format!("{path}.weight"), 1, limits::WEIGHT)?)
                    });
                }
                b"gap" => gap = Some(integer(lua, &format!("{path}.gap"), 0, limits::GAP)?),
                key => bail!(
                    "{path}: unknown field '{}', expected widget, row, column, px, weight or gap",
                    label(key)
                ),
            }
            lua.pop(1)?;
        }
        lua.pop(1)?;
        let Some(kind) = kind else {
            bail!("{path}: expected widget, row or column")
        };
        lua.push_string(&kind)?;
        lua.get_table_raw(-2)?;
        let first_widget = self.seen.len();
        let content = if kind == "widget" {
            ensure!(gap.is_none(), "{path}.gap: only rows and columns have gaps");
            self.widget(lua, path)?
        } else {
            let axis = if kind == "row" {
                Axis::Row
            } else {
                Axis::Column
            };
            let children = self.children(lua, &format!("{path}.{kind}"), depth)?;
            Content::Group {
                axis,
                gap: gap.unwrap_or(0),
                children,
            }
        };
        lua.pop(1)?;
        ensure!(
            !matches!(size, Some(Size::Pixels(_))) || !self.has_panes_since(first_widget),
            "{path}.px: panes and its ancestors must stretch, use weight or omit px"
        );
        Ok(Node {
            size: size.unwrap_or(fill),
            content,
        })
    }

    fn widget(&mut self, lua: &State, path: &str) -> Result<Content> {
        ensure!(
            lua.typ(-1) == LuaType::String,
            "{path}.widget: expected a widget name string"
        );
        let name = lua.to_bytes(-1)?;
        let widget = match name {
            b"sidebar" => Widget::Sidebar,
            b"tabs" => Widget::Tabs,
            b"panes" => Widget::Panes,
            b"status" => Widget::Status,
            b"usage" => Widget::Usage,
            b"master" => Widget::Master,
            b"notices" => Widget::Notices,
            _ => bail!(
                "{path}: unknown widget '{}', expected sidebar, tabs, panes, status, usage, master or notices",
                label(name)
            ),
        };
        if let Some((_, first)) = self.seen.iter().find(|(w, _)| *w == widget) {
            bail!("{path}: duplicate '{}', already at {first}", label(name));
        }
        self.seen.push((widget, path.to_owned()));
        Ok(Content::Widget(widget))
    }

    fn children(&mut self, lua: &mut State, path: &str, depth: usize) -> Result<Vec<Node>> {
        ensure!(
            lua.typ(-1) == LuaType::Table,
            "{path}: expected a nonempty list of nodes"
        );
        // Lua's length operator can miss holes and ignores named fields.
        // Count every key, then require an entry for each index in 1..=n.
        let mut count = 0u16;
        lua.push_nil()?;
        while lua.table_next(-2)? {
            ensure!(
                lua.typ(-2) == LuaType::Number,
                "{path}: expected only numeric keys starting at 1"
            );
            count += 1;
            ensure!(
                usize::from(count) <= limits::NODES - self.count,
                "{path}: exceeds {} nodes",
                limits::NODES
            );
            lua.pop(1)?;
        }
        lua.pop(1)?;
        ensure!(count > 0, "{path}: include at least one child");
        let mut children = Vec::new();
        for index in 1..=count {
            lua.push_number(index.into())?;
            lua.get_table_raw(-2)?;
            let child = format!("{path}[{index}]");
            ensure!(
                lua.typ(-1) != LuaType::Nil,
                "{child}: missing child, number children from 1 without gaps"
            );
            children.push(self.node(lua, &child, depth + 1)?);
            lua.pop(1)?;
        }
        Ok(children)
    }
}

fn label(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&bytes[..bytes.len().min(64)]).into_owned()
}

fn integer(lua: &State, path: &str, min: u16, max: u16) -> Result<u16> {
    if lua.typ(-1) == LuaType::Number {
        let n = lua.to_number(-1)?;
        if n.fract() == 0.0 && (f64::from(min)..=f64::from(max)).contains(&n) {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "integral and within the u16 bounds above"
            )]
            return Ok(n as u16);
        }
    }
    bail!("{path}: expected an integer from {min} to {max}")
}
