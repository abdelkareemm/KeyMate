//! UI tree model shared by the AI-seat backends (UI Automation on Windows, AX on macOS) and the MCP layer.
//!
//! A backend builds a raw [`Node`] tree; [`prune`] drops invisible, offscreen and empty structural nodes and caps
//! depth and size; [`assign_keys`] gives every node a content key so refs can stay stable between snapshots;
//! [`render`] prints the compact text the agent reads; [`find`] and [`diff`] serve `find` and the `observe` options.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn centre(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    /// Backend-private index (element handle table slot).
    pub handle: usize,
    /// Lower-case role: button, edit, link, text, ...
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    /// checked, selected, disabled, focused, expanded, collapsed, readonly, password ...
    pub states: Vec<String>,
    pub rect: Rect,
    pub offscreen: bool,
    /// The element can be acted on (gets a ref).
    pub actionable: bool,
    /// Content key (role|name|nth); set by [`assign_keys`].
    pub key: String,
    /// Short ref number; set by the backend after pruning.
    pub ref_id: Option<u32>,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub include_offscreen: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            max_depth: 24,
            max_nodes: 400,
            include_offscreen: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PruneStats {
    pub kept: usize,
    pub hidden_offscreen: usize,
    pub truncated: bool,
}

const STRUCTURAL: [&str; 9] = [
    "group", "pane", "custom", "window", "list", "toolbar", "table", "document", "menu",
];

fn is_structural(n: &Node) -> bool {
    !n.actionable && n.name.is_empty() && n.value.is_none() && STRUCTURAL.contains(&n.role.as_str())
}

/// Prunes the tree. The root is always kept. Unnamed structural containers are flattened into their parent.
pub fn prune(root: Node, opts: &Options) -> (Node, PruneStats) {
    let mut stats = PruneStats::default();
    let mut budget = opts.max_nodes.max(1);
    let mut out = Node {
        children: Vec::new(),
        ..root.clone()
    };
    let kids = collect(root.children, &root.name, opts, 1, &mut budget, &mut stats);
    out.children = kids;
    stats.kept += 1;
    (out, stats)
}

fn collect(
    nodes: Vec<Node>,
    parent_name: &str,
    opts: &Options,
    depth: usize,
    budget: &mut usize,
    stats: &mut PruneStats,
) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
    for mut n in nodes {
        if n.offscreen && !opts.include_offscreen {
            stats.hidden_offscreen += 1;
            continue;
        }
        if (n.rect.w <= 0 || n.rect.h <= 0) && n.role != "window" {
            continue;
        }
        if is_structural(&n) {
            // flatten: children move up one level
            let lifted = collect(
                std::mem::take(&mut n.children),
                parent_name,
                opts,
                depth,
                budget,
                stats,
            );
            out.extend(lifted);
            continue;
        }
        let redundant_text = !n.actionable
            && (n.role == "text" || n.role == "image")
            && (n.name.is_empty() || n.name == parent_name)
            && n.value.is_none();
        if redundant_text {
            continue;
        }
        if depth >= opts.max_depth || *budget == 0 {
            if *budget == 0 || !n.children.is_empty() {
                stats.truncated = true;
            }
            n.children.clear();
            if *budget == 0 {
                continue;
            }
        }
        if out.last().is_some_and(|p| {
            p.role == n.role && p.name == n.name && p.value == n.value && !n.actionable
        }) {
            continue;
        }
        *budget -= 1;
        stats.kept += 1;
        let name = n.name.clone();
        let kids = collect(
            std::mem::take(&mut n.children),
            &name,
            opts,
            depth + 1,
            budget,
            stats,
        );
        n.children = kids;
        // an empty, non-actionable, nameless leaf says nothing
        if !n.actionable && n.name.is_empty() && n.value.is_none() && n.children.is_empty() {
            *budget += 1;
            stats.kept -= 1;
            continue;
        }
        out.push(n);
    }
    out
}

/// Sets `key` = `role|name|nth` (nth counts equal role+name pairs in document order).
pub fn assign_keys(root: &mut Node) {
    let mut seen: HashMap<String, u32> = HashMap::new();
    fn go(n: &mut Node, seen: &mut HashMap<String, u32>) {
        let base = format!("{}|{}", n.role, n.name);
        let c = seen.entry(base.clone()).or_insert(0);
        n.key = format!("{base}|{c}");
        *c += 1;
        for k in &mut n.children {
            go(k, seen);
        }
    }
    go(root, &mut seen);
}

/// Visits every node (document order).
pub fn walk<'a>(n: &'a Node, f: &mut impl FnMut(&'a Node)) {
    f(n);
    for k in &n.children {
        walk(k, f);
    }
}

pub fn walk_mut(n: &mut Node, f: &mut impl FnMut(&mut Node)) {
    f(n);
    for k in &mut n.children {
        walk_mut(k, f);
    }
}

pub fn ref_label(id: u32) -> String {
    format!("e{id}")
}

/// Parses `e12` (or `12`) into 12.
pub fn parse_ref(s: &str) -> Option<u32> {
    let t = s.trim();
    t.strip_prefix('e')
        .or_else(|| t.strip_prefix('E'))
        .unwrap_or(t)
        .parse()
        .ok()
}

fn quote(s: &str) -> String {
    let mut t: String = s.chars().take(120).collect();
    if s.chars().count() > 120 {
        t.push('…');
    }
    format!("{:?}", t.replace(['\n', '\r'], " "))
}

pub fn node_line(n: &Node) -> String {
    let mut l = String::new();
    if let Some(id) = n.ref_id {
        let _ = write!(l, "[{}] ", ref_label(id));
    }
    l.push_str(&n.role);
    if !n.name.is_empty() {
        let _ = write!(l, " {}", quote(&n.name));
    }
    if let Some(v) = &n.value {
        if !v.is_empty() && *v != n.name {
            let _ = write!(l, " value={}", quote(v));
        }
    }
    for s in &n.states {
        let _ = write!(l, " {s}");
    }
    if n.rect.w > 0 {
        let _ = write!(l, " @{},{} {}x{}", n.rect.x, n.rect.y, n.rect.w, n.rect.h);
    }
    l
}

/// Header facts for the first line.
#[derive(Clone, Debug, Default)]
pub struct Header {
    pub title: String,
    pub hwnd: i64,
    pub process: String,
    pub url: Option<String>,
}

pub fn render(h: &Header, root: &Node, stats: &PruneStats) -> String {
    let mut s = format!("window {} hwnd={}", quote(&h.title), h.hwnd);
    if !h.process.is_empty() {
        let _ = write!(s, " process={}", h.process);
    }
    if let Some(u) = &h.url {
        let _ = write!(s, " url={u}");
    }
    s.push('\n');
    fn go(n: &Node, d: usize, out: &mut String) {
        for _ in 0..d {
            out.push(' ');
        }
        out.push_str(&node_line(n));
        out.push('\n');
        for k in &n.children {
            go(k, d + 1, out);
        }
    }
    for k in &root.children {
        go(k, 0, &mut s);
    }
    if stats.hidden_offscreen > 0 {
        let _ = writeln!(
            s,
            "({} offscreen items hidden; scroll_to a ref or snapshot with include_offscreen)",
            stats.hidden_offscreen
        );
    }
    if stats.truncated {
        s.push_str("(truncated: raise max_nodes/max_depth or use find)\n");
    }
    s
}

/// Flat list of nodes matching `name` (case-insensitive substring of name or value) and/or `role`.
pub fn find<'a>(
    root: &'a Node,
    name: Option<&str>,
    role: Option<&str>,
    limit: usize,
) -> Vec<&'a Node> {
    let name = name.map(str::to_lowercase);
    let role = role.map(str::to_lowercase);
    let mut out = Vec::new();
    walk(root, &mut |n| {
        if out.len() >= limit || std::ptr::eq(n, root) {
            return;
        }
        let name_ok = name.as_ref().is_none_or(|q| {
            n.name.to_lowercase().contains(q)
                || n.value
                    .as_ref()
                    .is_some_and(|v| v.to_lowercase().contains(q))
        });
        let role_ok = role.as_ref().is_none_or(|r| n.role == *r);
        if name_ok && role_ok && (name.is_some() || role.is_some()) {
            out.push(n);
        }
    });
    out
}

fn strip_rect(l: &str) -> &str {
    l.rfind(" @").map_or(l, |i| &l[..i])
}

/// Line diff of two rendered snapshots, ignoring position changes. Empty string when nothing changed.
pub fn diff(old: &str, new: &str) -> String {
    let mut oc: HashMap<&str, i32> = HashMap::new();
    for l in old.lines().skip(1) {
        *oc.entry(strip_rect(l.trim_start())).or_insert(0) += 1;
    }
    let mut added = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for l in new.lines().skip(1) {
        let k = strip_rect(l.trim_start());
        match oc.get_mut(k) {
            Some(c) if *c > 0 => *c -= 1,
            _ => added.push(l.trim_start()),
        }
        seen.insert(k);
    }
    let mut nc: HashMap<&str, i32> = HashMap::new();
    for l in new.lines().skip(1) {
        *nc.entry(strip_rect(l.trim_start())).or_insert(0) += 1;
    }
    let mut removed = Vec::new();
    for l in old.lines().skip(1) {
        let k = strip_rect(l.trim_start());
        match nc.get_mut(k) {
            Some(c) if *c > 0 => *c -= 1,
            _ => removed.push(k),
        }
    }
    let mut s = String::new();
    for l in removed.iter().take(40) {
        let _ = writeln!(s, "- {l}");
    }
    for l in added.iter().take(60) {
        let _ = writeln!(s, "+ {l}");
    }
    if removed.len() > 40 || added.len() > 60 {
        s.push_str("(diff truncated)\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(role: &str, name: &str, actionable: bool, kids: Vec<Node>) -> Node {
        Node {
            role: role.into(),
            name: name.into(),
            actionable,
            rect: Rect {
                x: 10,
                y: 20,
                w: 30,
                h: 40,
            },
            children: kids,
            ..Default::default()
        }
    }

    fn sample() -> Node {
        let mut hidden = n("button", "Hidden", true, vec![]);
        hidden.offscreen = true;
        let mut zero = n("button", "Zero", true, vec![]);
        zero.rect.w = 0;
        n(
            "window",
            "App",
            false,
            vec![n(
                "group",
                "",
                false,
                vec![
                    n(
                        "group",
                        "",
                        false,
                        vec![n(
                            "button",
                            "OK",
                            true,
                            vec![n("text", "OK", false, vec![])],
                        )],
                    ),
                    n("text", "Hello", false, vec![]),
                    n("text", "Hello", false, vec![]),
                    n("group", "", false, vec![]),
                    hidden,
                    zero,
                ],
            )],
        )
    }

    #[test]
    fn prunes_and_flattens() {
        let (root, st) = prune(sample(), &Options::default());
        let names: Vec<_> = root
            .children
            .iter()
            .map(|c| (c.role.as_str(), c.name.as_str()))
            .collect();
        assert_eq!(names, vec![("button", "OK"), ("text", "Hello")]);
        assert!(
            root.children[0].children.is_empty(),
            "text equal to parent name dropped"
        );
        assert_eq!(st.hidden_offscreen, 1);
        let (r2, _) = prune(
            sample(),
            &Options {
                include_offscreen: true,
                ..Default::default()
            },
        );
        assert_eq!(r2.children.len(), 3);
    }

    #[test]
    fn caps_nodes() {
        let kids = (0..50)
            .map(|i| n("button", &format!("b{i}"), true, vec![]))
            .collect();
        let (root, st) = prune(
            n("window", "W", false, kids),
            &Options {
                max_nodes: 10,
                ..Default::default()
            },
        );
        assert_eq!(root.children.len(), 10);
        assert!(st.truncated);
    }

    #[test]
    fn keys_refs_render() {
        let (mut root, st) = prune(sample(), &Options::default());
        assign_keys(&mut root);
        assert_eq!(root.children[0].key, "button|OK|0");
        root.children[0].ref_id = Some(3);
        root.children[0].states.push("checked".into());
        let text = render(
            &Header {
                title: "App".into(),
                hwnd: 5,
                process: "a.exe".into(),
                url: Some("https://x".into()),
            },
            &root,
            &st,
        );
        assert!(text.starts_with("window \"App\" hwnd=5 process=a.exe url=https://x\n"));
        assert!(text.contains("[e3] button \"OK\" checked @10,20 30x40"));
        assert!(text.contains("offscreen items hidden"));
        assert_eq!(parse_ref("e3"), Some(3));
        assert_eq!(parse_ref("x"), None);
    }

    #[test]
    fn find_and_diff() {
        let (root, _) = prune(sample(), &Options::default());
        assert_eq!(find(&root, Some("ok"), None, 5).len(), 1);
        assert_eq!(find(&root, None, Some("text"), 5).len(), 1);
        assert!(find(&root, None, None, 5).is_empty());
        let a = "window \"A\"\nbutton \"X\" @1,1 2x2\ntext \"t\"\n";
        let b = "window \"A\"\nbutton \"X\" @9,9 2x2\ntext \"u\"\n";
        assert_eq!(diff(a, b), "- text \"t\"\n+ text \"u\"\n");
        assert_eq!(diff(a, a), "");
    }
}
