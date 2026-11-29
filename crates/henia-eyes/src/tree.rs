//! The element tree every native driver gives: one shape for Android, iOS, macOS, Windows,
//! Linux and Flutter, with boxes in the pixels of the driver's shot. The outline the model
//! reads, the selectors it acts with and the native layout rules all work on this tree.
//!
//! # Selectors
//!
//! A selector finds one element of the tree and stays the same from one look to the next as
//! long as the element does. It is one or more steps joined by ` > `, each step searching
//! below the element the step before found:
//!
//! - `id=VALUE`: the element's platform identifier (Android `resource-id`, Windows
//!   `AutomationId`, macOS and iOS accessibility identifier, Flutter `Key`).
//! - `ROLE "LABEL"`: a role (see [`ROLES`]) and the element's label, its accessible name or
//!   else its text. `"LABEL"` alone matches any role, `ROLE` alone any label.
//! - `text=VALUE`: an element whose label or text contains VALUE, ignoring case.
//!
//! Each step may end with `[N]`: the Nth match (from 1) in tree order, the first when left out.
//! Every outline line ends with the selector Henia made for that element.

use std::collections::HashMap;

use henia_protocol::UiRect;
use serde::{Deserialize, Serialize};

/// The roles of a native tree, the same on every platform.
pub const ROLES: [&str; 27] = [
    "window",
    "dialog",
    "button",
    "link",
    "textbox",
    "checkbox",
    "radio",
    "switch",
    "combobox",
    "slider",
    "tab",
    "tablist",
    "menu",
    "menuitem",
    "list",
    "listitem",
    "table",
    "cell",
    "tree",
    "treeitem",
    "image",
    "text",
    "heading",
    "toolbar",
    "progressbar",
    "scroll",
    "group",
];

/// The unit a platform measures its controls in: the size rules use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    /// Android density-independent pixels: 48dp for a touch target.
    Dp,
    /// Apple points: 44pt for a touch target.
    Pt,
    /// Desktop pixels at 100% scaling: 24px for a control.
    #[default]
    Px,
}

impl Unit {
    pub fn name(self) -> &'static str {
        match self {
            Unit::Dp => "dp",
            Unit::Pt => "pt",
            Unit::Px => "px",
        }
    }
}

/// One element.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// One of [`ROLES`], or `other`.
    pub role: String,
    /// What the platform calls it: `android.widget.Button`, `Button` (UIA) and its class,
    /// `AXButton`, `push button`, a Flutter widget type.
    pub kind: String,
    /// The accessible name: content description, UIA name, AX title or description.
    pub name: String,
    /// The text it shows, or the value of a field (never of a password field).
    pub text: String,
    /// The platform identifier a selector prefers.
    pub id: Option<String>,
    /// The box in shot pixels, when the platform gives one.
    pub rect: Option<UiRect>,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub enabled: bool,
    /// Shown: not off screen, not hidden.
    pub visible: bool,
    pub focused: bool,
    pub selected: bool,
    pub checked: Option<bool>,
    /// Takes a tap or a click.
    pub clickable: bool,
    pub editable: bool,
    pub scrollable: bool,
    /// A password or code field.
    pub secret: bool,
    /// The platform says the text does not fit and is cut; `None` when it cannot tell.
    pub truncated: Option<bool>,
    /// How the driver finds the element again to act on it (a child index path for UIA).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<u32>,
}

impl Node {
    /// The label a selector and the outline use: the name, else the text (not the value
    /// of a field, which changes as the user types).
    pub fn label(&self) -> &str {
        if !self.name.trim().is_empty() {
            self.name.trim()
        } else if self.editable {
            ""
        } else {
            self.text.trim()
        }
    }

    pub fn interactive(&self) -> bool {
        self.clickable || self.editable
    }
}

/// A tree of elements, the root first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tree {
    pub nodes: Vec<Node>,
    /// The size of the shot the boxes are in, in pixels.
    pub width: f64,
    pub height: f64,
    /// Shot pixels per unit: 2.625 on a 420 dpi phone, 3 on an iPhone, 1.5 at 150%.
    pub scale: f64,
    pub unit: Unit,
    /// Where the tree came from: `uiautomator`, `uia`, `ax`, `idb`, `atspi`, `flutter`.
    pub source: String,
    /// More elements than were kept.
    pub cut: bool,
    /// A parent cuts what reaches past its edge (Android views do; UI Automation, AX and
    /// UIKit boxes do not have to hold their children).
    #[serde(default)]
    pub clips: bool,
}

/// One node as a converter hands it over, with its parent's index.
pub struct Flat {
    pub parent: Option<usize>,
    pub node: Node,
}

impl Tree {
    /// Builds a tree from nodes listed parent before child. Nodes whose parent is missing
    /// hang from the root.
    pub fn from_flat(flat: Vec<Flat>, width: f64, height: f64, scale: f64, unit: Unit) -> Tree {
        let mut nodes: Vec<Node> = Vec::with_capacity(flat.len());
        for (i, f) in flat.into_iter().enumerate() {
            let mut node = f.node;
            node.children.clear();
            node.parent = match f.parent {
                Some(p) if p < i => Some(p),
                _ if i == 0 => None,
                _ => Some(0),
            };
            if let Some(p) = node.parent {
                nodes[p].children.push(i);
            }
            nodes.push(node);
        }
        Tree {
            nodes,
            width,
            height,
            scale: if scale > 0.0 { scale } else { 1.0 },
            unit,
            source: String::new(),
            cut: false,
            clips: false,
        }
    }

    pub fn ancestors(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.nodes.get(i).and_then(|n| n.parent), move |&p| {
            self.nodes.get(p).and_then(|n| n.parent)
        })
    }

    pub fn is_ancestor(&self, ancestor: usize, of: usize) -> bool {
        self.ancestors(of).any(|a| a == ancestor)
    }

    /// The node and everything below it, in tree order.
    pub fn subtree(&self, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![i];
        while let Some(n) = stack.pop() {
            out.push(n);
            if let Some(node) = self.nodes.get(n) {
                stack.extend(node.children.iter().rev());
            }
        }
        out
    }

    /// Shown, with ancestors shown too.
    pub fn shown(&self, i: usize) -> bool {
        self.nodes[i].visible && self.ancestors(i).all(|a| self.nodes[a].visible)
    }

    /// Enabled, with ancestors enabled too.
    pub fn active(&self, i: usize) -> bool {
        self.nodes[i].enabled && self.ancestors(i).all(|a| self.nodes[a].enabled)
    }

    /// The nearest ancestor that scrolls.
    pub fn scroller(&self, i: usize) -> Option<usize> {
        self.ancestors(i).find(|&a| self.nodes[a].scrollable)
    }

    /// The selector of every node, see the module docs.
    pub fn selectors(&self) -> Vec<String> {
        let n = self.nodes.len();
        let mut by_id: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut by_label: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if let Some(id) = node.id.as_deref().filter(|s| !s.is_empty()) {
                by_id.entry(id).or_default().push(i);
            }
            let label = node.label();
            if !label.is_empty() {
                by_label.entry((&node.role, label)).or_default().push(i);
            }
        }
        let mut out: Vec<String> = vec![String::new(); n];
        // Parents first: a step under an ancestor needs the ancestor's selector.
        for i in 0..n {
            let node = &self.nodes[i];
            if let Some(id) = node.id.as_deref().filter(|s| !s.is_empty()) {
                let all = &by_id[id];
                out[i] = with_index(format!("id={}", quote_id(id)), all, i);
                continue;
            }
            let label = node.label();
            if !label.is_empty() {
                let all = &by_label[&(node.role.as_str(), label)];
                out[i] = with_index(format!("{} {}", node.role, quote(label)), all, i);
                continue;
            }
            // Under the nearest ancestor that has an id or a label.
            let anchor = self.ancestors(i).find(|&a| {
                let an = &self.nodes[a];
                an.id.as_deref().is_some_and(|s| !s.is_empty()) || !an.label().is_empty()
            });
            let scope: Vec<usize> = match anchor {
                Some(a) => self.subtree(a).into_iter().skip(1).collect(),
                None => (0..n).collect(),
            };
            let same: Vec<usize> = scope
                .into_iter()
                .filter(|&j| self.nodes[j].role == node.role)
                .collect();
            let step = with_index(node.role.clone(), &same, i);
            out[i] = match anchor {
                Some(a) => format!("{} > {step}", out[a]),
                None => step,
            };
        }
        out
    }

    /// The node a selector finds.
    pub fn find(&self, selector: &str) -> Result<usize, String> {
        let steps = parse_selector(selector)?;
        let mut scope: Vec<usize> = (0..self.nodes.len()).collect();
        let mut found = None;
        for step in &steps {
            let matches: Vec<usize> = scope
                .iter()
                .copied()
                .filter(|&i| step.matches(&self.nodes[i]))
                .collect();
            let at = step.nth.unwrap_or(1).max(1) - 1;
            let Some(&hit) = matches.get(at) else {
                return Err(format!("Nothing in the app matches `{selector}`."));
            };
            found = Some(hit);
            scope = self.subtree(hit).into_iter().skip(1).collect();
        }
        found.ok_or_else(|| format!("`{selector}` is not a selector."))
    }

    /// The middle of the node a selector finds, in shot pixels.
    pub fn center_of(&self, selector: &str) -> Result<(f64, f64), String> {
        let i = self.find(selector)?;
        let r = self.nodes[i]
            .rect
            .ok_or_else(|| format!("`{selector}` has no box on the screen."))?;
        Ok((r.x + r.width / 2.0, r.y + r.height / 2.0))
    }

    /// The deepest shown node whose box holds a point.
    pub fn at_point(&self, x: f64, y: f64) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (i, node) in self.nodes.iter().enumerate() {
            let Some(r) = node.rect else { continue };
            if x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height && self.shown(i) {
                let depth = self.ancestors(i).count();
                if best.is_none_or(|(_, d)| depth >= d) {
                    best = Some((i, depth));
                }
            }
        }
        best.map(|(i, _)| i)
    }

    /// What the model reads: the shown elements worth naming, nested, each with its
    /// state, selector and box (`role "label" [state] selector @x,y widthxheight`).
    pub fn outline(&self, under: Option<usize>, limit: usize) -> String {
        let selectors = self.selectors();
        let mut lines = Vec::new();
        let (mut more, mut outside) = (0usize, 0usize);
        let root = under.unwrap_or(0);
        if self.nodes.is_empty() {
            return "(the app shows no elements)".into();
        }
        let mut stack = vec![(root, 0usize)];
        while let Some((i, depth)) = stack.pop() {
            let node = &self.nodes[i];
            if !node.visible {
                continue;
            }
            let mut next = depth;
            if self.worth_naming(i) {
                match node.rect {
                    Some(r) if r.width > 0.0 && r.height > 0.0 => {
                        let inside = r.x + r.width > 0.0
                            && r.y + r.height > 0.0
                            && r.x < self.width
                            && r.y < self.height;
                        if !inside {
                            outside += 1;
                        } else if lines.len() >= limit {
                            more += 1;
                        } else {
                            // The selector is left out when it is the role and label.
                            let plain = format!("{} {}", node.role, quote(node.label()));
                            lines.push(format!(
                                "{}{} {}@{:.0},{:.0} {:.0}x{:.0}",
                                "  ".repeat(depth.min(8)),
                                self.describe(i),
                                if selectors[i].is_empty() || selectors[i] == plain {
                                    String::new()
                                } else {
                                    format!("{} ", selectors[i])
                                },
                                r.x,
                                r.y,
                                r.width,
                                r.height
                            ));
                        }
                        next = depth + 1;
                    }
                    _ => {}
                }
            }
            for &c in node.children.iter().rev() {
                stack.push((c, next));
            }
        }
        if more > 0 {
            lines.push(format!("({more} more elements in the window not listed)"));
        }
        if outside > 0 {
            lines.push(format!(
                "({outside} elements outside the window: scroll to see them)"
            ));
        }
        if self.cut {
            lines.push("(the app has more elements than Henia reads at once)".into());
        }
        lines.join("\n")
    }

    fn worth_naming(&self, i: usize) -> bool {
        let n = &self.nodes[i];
        n.interactive()
            || n.scrollable
            || n.checked.is_some()
            || !n.label().is_empty()
            || matches!(
                n.role.as_str(),
                "window" | "dialog" | "list" | "table" | "tablist" | "toolbar" | "menu" | "tree"
            )
    }

    /// `button "Sign in" [disabled, focused]`.
    fn describe(&self, i: usize) -> String {
        let n = &self.nodes[i];
        let mut out = n.role.clone();
        let label = n.label();
        if !label.is_empty() {
            out.push_str(&format!(" \"{}\"", cut(label, 70)));
        }
        let mut state: Vec<String> = Vec::new();
        if !n.enabled {
            state.push("disabled".into());
        }
        match n.checked {
            Some(true) => state.push("checked".into()),
            Some(false) if matches!(n.role.as_str(), "checkbox" | "switch" | "radio") => {
                state.push("unchecked".into())
            }
            _ => {}
        }
        if n.selected {
            state.push("selected".into());
        }
        if n.focused {
            state.push("focused".into());
        }
        if n.scrollable {
            state.push("scrolls".into());
        }
        if n.secret {
            state.push("password".into());
        } else if n.editable && !n.text.is_empty() && n.text != n.name {
            state.push(format!("value=\"{}\"", cut(&n.text, 40)));
        }
        if !state.is_empty() {
            out.push_str(&format!(" [{}]", state.join(", ")));
        }
        out
    }
}

fn cut(text: &str, max: usize) -> String {
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > max {
        let mut s: String = text.chars().take(max - 1).collect();
        s.push('…');
        s
    } else {
        text
    }
}

fn with_index(step: String, all: &[usize], i: usize) -> String {
    if all.len() <= 1 {
        return step;
    }
    match all.iter().position(|&j| j == i) {
        Some(0) | None => step,
        Some(k) => format!("{step}[{}]", k + 1),
    }
}

/// A label in a selector: quoted, with `"` and `\` escaped.
fn quote(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn quote_id(id: &str) -> String {
    if id
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '[' | ']' | '>'))
    {
        quote(id)
    } else {
        id.to_string()
    }
}

#[derive(Debug, PartialEq)]
struct Step {
    id: Option<String>,
    role: Option<String>,
    label: Option<String>,
    contains: Option<String>,
    nth: Option<usize>,
}

impl Step {
    fn matches(&self, n: &Node) -> bool {
        if let Some(id) = &self.id {
            if n.id.as_deref() != Some(id.as_str()) {
                return false;
            }
        }
        if let Some(role) = &self.role {
            if &n.role != role {
                return false;
            }
        }
        if let Some(label) = &self.label {
            if n.label() != label {
                return false;
            }
        }
        if let Some(part) = &self.contains {
            let part = part.to_lowercase();
            if !n.label().to_lowercase().contains(&part) && !n.text.to_lowercase().contains(&part) {
                return false;
            }
        }
        true
    }
}

/// Reads a quoted string at the start of `s`: the text and what follows it.
fn read_quoted(s: &str) -> Option<(String, &str)> {
    let mut chars = s.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for (i, c) in chars {
        if escaped {
            out.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return Some((out, &s[i + 1..]));
        } else {
            out.push(c);
        }
    }
    None
}

/// Splits on ` > ` outside quotes.
fn split_steps(selector: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    let bytes = selector.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if escaped {
            escaped = false;
        } else if c == b'\\' && quoted {
            escaped = true;
        } else if c == b'"' {
            quoted = !quoted;
        } else if !quoted && c == b'>' {
            out.push(selector[start..i].trim());
            start = i + 1;
        }
        i += 1;
    }
    out.push(selector[start..].trim());
    out
}

fn parse_selector(selector: &str) -> Result<Vec<Step>, String> {
    let bad = || {
        format!("`{selector}` is not a selector: use id=VALUE, ROLE \"LABEL\", \"LABEL\" or text=VALUE, with [N] for the Nth match.")
    };
    let mut steps = Vec::new();
    for raw in split_steps(selector.trim()) {
        if raw.is_empty() {
            return Err(bad());
        }
        let mut step = Step {
            id: None,
            role: None,
            label: None,
            contains: None,
            nth: None,
        };
        let mut rest = raw;
        // A state list copied from an outline line (`[focused, checked]`) is not part of it.
        if let Some(open) = rest.rfind(" [") {
            let tail = &rest[open + 2..];
            if tail.ends_with(']')
                && tail[..tail.len() - 1]
                    .chars()
                    .any(|c| c.is_ascii_alphabetic())
                && rest[..open].matches('"').count() % 2 == 0
            {
                rest = rest[..open].trim_end();
            }
        }
        // A trailing [N].
        if let Some(open) = rest.rfind('[') {
            let tail = &rest[open..];
            if tail.ends_with(']') && tail.len() > 2 {
                if let Ok(n) = tail[1..tail.len() - 1].trim().parse::<usize>() {
                    let before = &rest[..open];
                    // Not inside a quoted label.
                    if before.matches('"').count() % 2 == 0 {
                        step.nth = Some(n);
                        rest = before.trim_end();
                    }
                }
            }
        }
        if let Some(value) = rest.strip_prefix("id=") {
            step.id = Some(match read_quoted(value) {
                Some((v, tail)) if tail.trim().is_empty() => v,
                _ => value.trim().to_string(),
            });
        } else if let Some(value) = rest.strip_prefix("text=") {
            step.contains = Some(match read_quoted(value) {
                Some((v, tail)) if tail.trim().is_empty() => v,
                _ => value.trim().to_string(),
            });
        } else if rest.starts_with('"') {
            let (label, tail) = read_quoted(rest).ok_or_else(bad)?;
            if !tail.trim().is_empty() {
                return Err(bad());
            }
            step.label = Some(label);
        } else {
            let (role, tail) = rest.split_once(' ').unwrap_or((rest, ""));
            if role.is_empty() || !role.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err(bad());
            }
            step.role = Some(role.to_string());
            let tail = tail.trim();
            if !tail.is_empty() {
                let (label, after) = read_quoted(tail).ok_or_else(bad)?;
                if !after.trim().is_empty() {
                    return Err(bad());
                }
                step.label = Some(label);
            }
        }
        steps.push(step);
    }
    if steps.is_empty() {
        return Err(bad());
    }
    Ok(steps)
}

/// Whether a selector is a native one rather than CSS: the web driver passes CSS on.
pub fn is_native_selector(selector: &str) -> bool {
    parse_selector(selector).is_ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn rect(x: f64, y: f64, w: f64, h: f64) -> Option<UiRect> {
        Some(UiRect {
            x,
            y,
            width: w,
            height: h,
        })
    }

    pub fn node(role: &str, name: &str, r: Option<UiRect>) -> Node {
        Node {
            role: role.into(),
            name: name.into(),
            rect: r,
            enabled: true,
            visible: true,
            ..Default::default()
        }
    }

    fn sample() -> Tree {
        let mut b1 = node("button", "OK", rect(10.0, 10.0, 80.0, 40.0));
        b1.clickable = true;
        let mut b2 = node("button", "OK", rect(10.0, 60.0, 80.0, 40.0));
        b2.clickable = true;
        let mut field = node("textbox", "", rect(10.0, 110.0, 200.0, 40.0));
        field.id = Some("com.app:id/email".into());
        field.editable = true;
        field.text = "a@b.c".into();
        let mut list = node("list", "", rect(0.0, 160.0, 300.0, 200.0));
        list.id = Some("com.app:id/list".into());
        list.scrollable = true;
        let row1 = node("group", "", rect(0.0, 160.0, 300.0, 50.0));
        let row2 = node("group", "", rect(0.0, 210.0, 300.0, 50.0));
        let flat = vec![
            Flat {
                parent: None,
                node: node("window", "", rect(0.0, 0.0, 300.0, 400.0)),
            },
            Flat {
                parent: Some(0),
                node: b1,
            },
            Flat {
                parent: Some(0),
                node: b2,
            },
            Flat {
                parent: Some(0),
                node: field,
            },
            Flat {
                parent: Some(0),
                node: list,
            },
            Flat {
                parent: Some(4),
                node: row1,
            },
            Flat {
                parent: Some(4),
                node: row2,
            },
        ];
        Tree::from_flat(flat, 300.0, 400.0, 1.0, Unit::Px)
    }

    #[test]
    fn every_selector_finds_its_own_node() {
        let tree = sample();
        let selectors = tree.selectors();
        assert_eq!(selectors[1], "button \"OK\"");
        assert_eq!(selectors[2], "button \"OK\"[2]");
        assert_eq!(selectors[3], "id=com.app:id/email");
        assert_eq!(selectors[5], "id=com.app:id/list > group");
        assert_eq!(selectors[6], "id=com.app:id/list > group[2]");
        assert_eq!(selectors[0], "window");
        for (i, s) in selectors.iter().enumerate() {
            assert_eq!(tree.find(s), Ok(i), "{s}");
        }
    }

    #[test]
    fn selectors_by_hand() {
        let tree = sample();
        assert_eq!(tree.find("\"OK\"[2]"), Ok(2));
        // As copied from an outline line, with its state.
        assert_eq!(tree.find("button \"OK\" [focused, checked]"), Ok(1));
        assert_eq!(tree.find("button \"OK\"[2] [disabled]"), Ok(2));
        assert_eq!(tree.find("text=a@B"), Ok(3));
        assert_eq!(tree.find("id=\"com.app:id/email\""), Ok(3));
        assert!(tree.find("button \"Cancel\"").is_err());
        assert!(tree.find("div.x > span").is_err());
        assert!(!is_native_selector("#login .btn"));
        assert!(is_native_selector("button \"A > B\"[2]"));
        assert_eq!(tree.center_of("button \"OK\"[2]"), Ok((50.0, 80.0)));
        assert_eq!(tree.at_point(15.0, 65.0), Some(2));
    }

    #[test]
    fn the_outline_names_what_is_worth_naming() {
        let text = sample().outline(None, 250);
        assert!(text.contains("window window @0,0 300x400"), "{text}");
        assert!(text.contains("  button \"OK\" @10,10 80x40"), "{text}");
        assert!(
            text.contains("  button \"OK\" button \"OK\"[2] @10,60 80x40"),
            "{text}"
        );
        assert!(
            text.contains("  textbox [value=\"a@b.c\"] id=com.app:id/email @10,110 200x40"),
            "{text}"
        );
        assert!(text.contains("list [scrolls] id=com.app:id/list"), "{text}");
        // Rows with nothing to say are not listed.
        assert!(!text.contains("group"), "{text}");
    }
}
