//! What the last reads of each window of the desktop said, so that an element
//! token can be named and placed later.

use std::collections::{HashMap, VecDeque};

use serde_json::Value;

/// Reads kept per session; tokens of older ones are refused by the driver.
const MAX_READS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Element {
    pub role: String,
    pub name: Option<String>,
    /// Centre, in pixels of the window.
    pub centre: Option<(i64, i64)>,
}

impl Element {
    pub fn is_password(&self) -> bool {
        self.role.to_ascii_lowercase().contains("password")
    }

    /// Reads `[3] button "OK" [actions=[click]] @(126,22) 252x44`.
    fn parse(row: &str) -> Option<(u64, Self)> {
        let (index, rest) = row.trim_start().strip_prefix('[')?.split_once(']')?;
        let index = index.parse().ok()?;
        let rest = rest.trim_start();
        let role_end = [" \"", " [", " =", " @("]
            .iter()
            .filter_map(|mark| rest.find(mark))
            .min()
            .unwrap_or(rest.len());
        let name = rest[role_end..]
            .strip_prefix(" \"")
            .and_then(|text| text.split_once('"'))
            .map(|(name, _)| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        let centre = rest.rfind(" @(").and_then(|at| {
            let (x, tail) = rest[at + 3..].split_once(',')?;
            let (y, _) = tail.split_once(')')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        });
        let role = rest[..role_end].to_owned();
        Some((index, Self { role, name, centre }))
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WindowRead {
    snapshot: String,
    pub window: Option<u64>,
    pub title: Option<String>,
    /// Top left corner of the window on the screen.
    pub origin: Option<(i64, i64)>,
    pub elements: HashMap<u64, Element>,
}

/// What the last reads of the desktop said, by snapshot.
#[derive(Debug, Default)]
pub struct GuiScreen {
    reads: VecDeque<WindowRead>,
}

impl GuiScreen {
    /// Takes in the answer of the driver to `get_window_state`.
    pub(crate) fn learn(&mut self, state: &Value) {
        let text = |key: &str| state.get(key).and_then(Value::as_str);
        let Some(snapshot) = text("snapshot_id") else {
            return;
        };
        let window = state.get("window_id").and_then(Value::as_u64);
        let mut elements = HashMap::new();
        if let Some(tree) = text("tree_markdown") {
            elements.extend(
                tree.lines()
                    .filter_map(|line| Element::parse(line.trim_start().strip_prefix("- ")?)),
            );
        } else if let Some(diff) = text("tree_diff") {
            let base = text("since").unwrap_or_default();
            let Some(old) = self
                .reads
                .iter()
                .rev()
                .find(|read| read.snapshot == base)
                .or_else(|| self.reads.iter().rev().find(|read| read.window == window))
            else {
                return;
            };
            elements = apply_diff(&old.elements, diff);
        }
        let bound = |key: &str| state.get("window_bounds")?.get(key)?.as_i64();
        self.reads.push_back(WindowRead {
            snapshot: snapshot.to_owned(),
            window,
            title: text("window_title").map(str::to_owned),
            origin: bound("x").zip(bound("y")),
            elements,
        });
        while self.reads.len() > MAX_READS {
            self.reads.pop_front();
        }
    }

    pub(crate) fn window(&self, window: Option<u64>) -> Option<&WindowRead> {
        window?;
        self.reads.iter().rev().find(|read| read.window == window)
    }

    pub(crate) fn element(&self, token: &str) -> Option<(&WindowRead, &Element)> {
        let (snapshot, index) = token.split_once(':')?;
        let read = self.reads.iter().rev().find(|r| r.snapshot == snapshot)?;
        Some((read, read.elements.get(&index.parse().ok()?)?))
    }
}

/// Rows of the diff start with `+`, `~` or `-`; a `reindexed:` line moves the
/// numbers of rows it does not list.
fn apply_diff(old: &HashMap<u64, Element>, diff: &str) -> HashMap<u64, Element> {
    let range = |text: &str| -> Option<(u64, u64)> {
        let (from, to) = text
            .trim()
            .strip_prefix('[')?
            .strip_suffix(']')?
            .split_once('-')?;
        Some((from.parse().ok()?, to.parse().ok()?))
    };
    let mut next = old.clone();
    let mut moves = Vec::new();
    for line in diff.lines() {
        if let Some(gone) = line.strip_prefix("- ") {
            if let Some((index, _)) = Element::parse(gone) {
                next.remove(&index);
            }
        } else if let Some((from, to)) = line
            .strip_prefix("reindexed: ")
            .and_then(|rest| rest.split_once(" -> "))
            && let (Some(from), Some(to)) = (range(from), range(to))
        {
            moves.push((from, to.0));
        }
    }
    next = next
        .into_iter()
        .map(|(index, element)| {
            let moved = moves
                .iter()
                .find(|((first, last), _)| (*first..=*last).contains(&index))
                .map_or(index, |((first, _), to)| to + (index - first));
            (moved, element)
        })
        .collect();
    next.extend(diff.lines().filter_map(|line| {
        Element::parse(
            line.strip_prefix("+ ")
                .or_else(|| line.strip_prefix("~ "))?,
        )
    }));
    next
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn state(snapshot: &str, body: Value) -> Value {
        let mut state = json!({
            "snapshot_id": snapshot,
            "window_id": 7,
            "window_title": "Đăng nhập",
            "window_bounds": { "x": 100, "y": 50, "width": 300, "height": 200 },
        });
        for (key, value) in body.as_object().expect("object") {
            state[key] = value.clone();
        }
        state
    }

    const TREE: &str = "- [0] dialog \"Đăng nhập\" @(155,116) 310x233\n    - [1] text \"Tên\" = \"an\" @(60,40) 80x20\n    - label = \"Mật khẩu\" @(10,60) 9x9\n    - [2] password text @(60,70) 80x20\n  - [3] button \"OK\" [actions=[click]] @(126,122) 252x44\n";

    #[test]
    fn rows_give_role_name_and_place() {
        let mut screen = GuiScreen::default();
        screen.learn(&state("s1", json!({ "tree_markdown": TREE })));
        let (read, ok) = screen.element("s1:3").expect("nút OK");
        assert_eq!(read.origin, Some((100, 50)));
        assert_eq!(ok.role, "button");
        assert_eq!(ok.name.as_deref(), Some("OK"));
        assert_eq!(ok.centre, Some((126, 122)));
        let (_, password) = screen.element("s1:2").expect("ô mật khẩu");
        assert!(password.is_password());
        assert_eq!(password.name, None);
        assert!(screen.element("s9:3").is_none());
    }

    #[test]
    fn a_diff_builds_on_the_read_it_names() {
        let mut screen = GuiScreen::default();
        screen.learn(&state("s1", json!({ "tree_markdown": TREE })));
        screen.learn(&state(
            "s2",
            json!({
                "since": "s1",
                "tree_diff": "since s1: 1 added, 1 changed, 0 removed.\n+ [2] check box \"Nhớ tôi\" @(5,5) 1x1\n~ [1] text \"Tên\" = \"bình\" @(60,40) 80x20\nreindexed: [2-3] -> [3-4]",
            }),
        ));
        let name = |token: &str| screen.element(token).and_then(|(_, e)| e.name.clone());
        assert_eq!(name("s2:4").as_deref(), Some("OK"));
        assert_eq!(name("s2:2").as_deref(), Some("Nhớ tôi"));
        assert!(screen.element("s2:3").expect("ô mật khẩu").1.is_password());
        assert_eq!(name("s1:3").as_deref(), Some("OK"));
    }
}
