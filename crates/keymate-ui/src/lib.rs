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
    /// The backend never fetched offscreen elements (so there is no count to report).
    pub offscreen_filtered: bool,
}

const STRUCTURAL: [&str; 9] = [
    "group", "pane", "custom", "window", "list", "toolbar", "table", "document", "menu",
];

fn is_structural(n: &Node) -> bool {
    !n.actionable && n.name.is_empty() && n.value.is_none() && STRUCTURAL.contains(&n.role.as_str())
}

/// Prunes the tree. The root is always kept. Unnamed structural containers are flattened into their parent, and
/// runs of adjacent text siblings (per-letter spans, split words) are merged into one text node per row.
pub fn prune(root: Node, opts: &Options) -> (Node, PruneStats) {
    let mut stats = PruneStats::default();
    let mut budget = opts.max_nodes.max(1);
    let mut out = Node {
        children: Vec::new(),
        ..root.clone()
    };
    // the window name already sits in the header line, so nothing is compared against it
    let kids = collect(root.children, "", opts, 1, &mut budget, &mut stats);
    out.children = kids;
    stats.kept += 1;
    (out, stats)
}

/// Private-use code points are icon-font glyphs ("\u{f564}"): meaningless as text, costly as tokens.
fn is_icon_glyph(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

fn strip_icons(s: &mut String) {
    if s.chars().any(is_icon_glyph) {
        *s = s.chars().filter(|c| !is_icon_glyph(*c)).collect::<String>();
        let t = s.trim();
        if t.len() != s.len() {
            *s = t.to_string();
        }
    }
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Lifts the children of unnamed structural containers and drops invisible nodes (no budget involved).
fn flatten(nodes: Vec<Node>, opts: &Options, stats: &mut PruneStats, out: &mut Vec<Node>) {
    for mut n in nodes {
        if n.offscreen && !opts.include_offscreen {
            stats.hidden_offscreen += 1;
            continue;
        }
        if (n.rect.w <= 0 || n.rect.h <= 0) && n.role != "window" {
            continue;
        }
        strip_icons(&mut n.name);
        if let Some(v) = n.value.as_mut() {
            strip_icons(v);
        }
        if is_structural(&n) {
            flatten(std::mem::take(&mut n.children), opts, stats, out);
            continue;
        }
        out.push(n);
    }
}

fn is_plain_text(n: &Node) -> bool {
    n.role == "text"
        && !n.actionable
        && n.children.is_empty()
        && n.value.is_none()
        && n.states.is_empty()
        && !n.name.is_empty()
}

fn union(a: &Rect, b: &Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        w: (a.x + a.w).max(b.x + b.w) - x,
        h: (a.y + a.h).max(b.y + b.h) - y,
    }
}

fn same_row(p: &Rect, q: &Rect) -> bool {
    let row_h = p.h.min(q.h).max(1);
    ((q.y + q.h / 2) - (p.y + p.h / 2)).abs() * 2 <= row_h && q.x + q.w > p.x
}

fn char_w(n: &Node) -> f32 {
    n.rect.w as f32 / n.name.chars().count().max(1) as f32
}

/// Joins one row of plain text nodes into a single node, putting a space at every word gap. A gap counts as a word
/// gap when it is wider than the row's tightest gap by almost half a character; for rows made of single-character
/// spans the tightest gap is the letter spacing, otherwise it is zero.
fn join_row(row: Vec<Node>) -> Node {
    let gap = |p: &Node, q: &Node| (q.rect.x - (p.rect.x + p.rect.w)) as f32;
    let chars: usize = row.iter().map(|n| n.name.chars().count()).sum();
    let base = if chars <= row.len() * 3 / 2 {
        row.windows(2)
            .map(|w| gap(&w[0], &w[1]))
            .fold(f32::MAX, f32::min)
            .clamp(0.0, f32::MAX / 2.0)
    } else {
        0.0
    };
    let mut it = row.into_iter();
    let mut acc = it.next().expect("rows are never empty");
    for n in it {
        let tight = acc.name.ends_with(char::is_whitespace)
            || n.name.starts_with(char::is_whitespace)
            || gap(&acc, &n) - base <= (char_w(&acc) + char_w(&n)) / 2.0 * 0.45;
        if !tight {
            acc.name.push(' ');
        }
        acc.name.push_str(&n.name);
        acc.rect = union(&acc.rect, &n.rect);
    }
    acc
}

/// Merges runs of adjacent plain text siblings into one text node per row.
fn merge_text_runs(nodes: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::with_capacity(nodes.len());
    let mut row: Vec<Node> = Vec::new();
    for n in nodes {
        if is_plain_text(&n) {
            if let Some(last) = row.last() {
                if last.rect == n.rect && last.name == n.name {
                    continue; // the same element reported twice
                }
                if !same_row(&last.rect, &n.rect) {
                    out.push(join_row(std::mem::take(&mut row)));
                }
            }
            row.push(n);
        } else {
            if !row.is_empty() {
                out.push(join_row(std::mem::take(&mut row)));
            }
            out.push(n);
        }
    }
    if !row.is_empty() {
        out.push(join_row(row));
    }
    out
}

fn collect(
    nodes: Vec<Node>,
    parent_name: &str,
    opts: &Options,
    depth: usize,
    budget: &mut usize,
    stats: &mut PruneStats,
) -> Vec<Node> {
    let mut flat = Vec::with_capacity(nodes.len());
    flatten(nodes, opts, stats, &mut flat);
    let parent_sq = squash(parent_name);
    let mut out: Vec<Node> = Vec::new();
    for mut n in merge_text_runs(flat) {
        // a text/image that only repeats its (kept) parent's name adds nothing; text is never dropped otherwise
        let redundant_text = !n.actionable
            && (n.role == "text" || n.role == "image")
            && (n.name.is_empty() || (!parent_sq.is_empty() && squash(&n.name) == parent_sq))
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
        // an exact duplicate (same place, same content) is one element reported twice
        if out.last().is_some_and(|p| {
            p.role == n.role
                && p.name == n.name
                && p.value == n.value
                && p.rect == n.rect
                && !n.actionable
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
        // a container whose name only repeats its children's names (a list item "Item 0Btn 0") needs no name
        if !n.actionable
            && !n.name.is_empty()
            && !n.children.is_empty()
            && squash(&n.name)
                == n.children
                    .iter()
                    .map(|c| squash(&c.name))
                    .collect::<String>()
        {
            n.name.clear();
        }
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

/// Shortens link targets that start with the page's own origin ("https://x.com/a" becomes "/a").
pub fn shorten_links(root: &mut Node, page_url: &str) {
    let Some(i) = page_url.find("://") else {
        return;
    };
    if !page_url.starts_with("http") {
        return;
    }
    let origin_end = page_url[i + 3..]
        .find('/')
        .map_or(page_url.len(), |j| i + 3 + j);
    let origin = &page_url[..origin_end];
    walk_mut(root, &mut |n| {
        if n.role == "link" {
            if let Some(v) = n.value.as_mut() {
                if let Some(rest) = v.strip_prefix(origin) {
                    *v = if rest.is_empty() {
                        "/".into()
                    } else {
                        rest.to_string()
                    };
                }
            }
        }
    });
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
    node_line_with(n, true)
}

/// One node as text; `bounds` appends ` @x,y wxh`.
pub fn node_line_with(n: &Node, bounds: bool) -> String {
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
    if bounds && n.rect.w > 0 {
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
    render_with(h, root, stats, true)
}

/// Like [`render`]; `bounds: false` leaves out the ` @x,y wxh` suffix of every line (fewer tokens).
pub fn render_with(h: &Header, root: &Node, stats: &PruneStats, bounds: bool) -> String {
    let mut s = format!("window {} hwnd={}", quote(&h.title), h.hwnd);
    if !h.process.is_empty() {
        let _ = write!(s, " process={}", h.process);
    }
    if let Some(u) = &h.url {
        let _ = write!(s, " url={u}");
    }
    s.push('\n');
    fn go(n: &Node, d: usize, bounds: bool, out: &mut String) {
        for _ in 0..d {
            out.push(' ');
        }
        out.push_str(&node_line_with(n, bounds));
        out.push('\n');
        for k in &n.children {
            go(k, d + 1, bounds, out);
        }
    }
    for k in &root.children {
        go(k, 0, bounds, &mut s);
    }
    if stats.offscreen_filtered {
        s.push_str(
            "(offscreen items not listed; scroll_to a ref or snapshot with include_offscreen)\n",
        );
    } else if stats.hidden_offscreen > 0 {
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

    fn leaf(name: &str, x: i32, y: i32, w: i32) -> Node {
        Node {
            role: "text".into(),
            name: name.into(),
            rect: Rect { x, y, w, h: 40 },
            ..Default::default()
        }
    }

    /// Letters laid out like monkeytype: pitch 48 px, a missing slot (gap of 96) is a space.
    fn typing_row(text: &str, x0: i32, y: i32) -> Vec<Node> {
        text.chars()
            .enumerate()
            .filter(|(_, c)| *c != ' ')
            .map(|(i, c)| leaf(&c.to_string(), x0 + 48 * i as i32, y, 48))
            .collect()
    }

    fn texts(root: &Node) -> Vec<String> {
        root.children.iter().map(|c| c.name.clone()).collect()
    }

    #[test]
    fn repeated_and_single_letters_survive() {
        // "small" has two equal neighbours (the old sibling dedupe dropped one), and "a" is a single letter
        let mut kids = typing_row("small a word", 331, 100);
        kids.extend(typing_row("hello", 331, 160));
        let (root, _) = prune(n("window", "W", false, kids), &Options::default());
        assert_eq!(texts(&root), vec!["small a word", "hello"]);
        let r = &root.children[0].rect;
        assert_eq!((r.x, r.w), (331, 48 * 12));
    }

    #[test]
    fn per_letter_spans_in_nested_word_groups() {
        // each word in its own unnamed group, as Chrome exposes it
        let word = |t: &str, x: i32| n("group", "", false, typing_row(t, x, 100));
        let kids = vec![
            word("small", 331),
            word("a", 331 + 48 * 6),
            word("cat", 331 + 48 * 8),
        ];
        let (root, st) = prune(n("window", "W", false, kids), &Options::default());
        assert_eq!(texts(&root), vec!["small a cat"]);
        assert_eq!(st.kept, 2);
    }

    #[test]
    fn named_word_keeps_its_letters_out() {
        let word = n("text", "small", false, typing_row("small", 10, 100));
        let (root, _) = prune(n("window", "W", false, vec![word]), &Options::default());
        assert_eq!(texts(&root), vec!["small"]);
        assert!(root.children[0].children.is_empty());
    }

    #[test]
    fn text_equal_to_window_title_is_kept() {
        let (root, _) = prune(
            n("window", "a", false, vec![leaf("a", 0, 0, 10)]),
            &Options::default(),
        );
        assert_eq!(texts(&root), vec!["a"]);
    }

    #[test]
    fn narrow_spans_do_not_split_words() {
        // glyph boxes narrower than the pitch (36 of 48) still read as one word
        let kids: Vec<Node> = "hello"
            .chars()
            .enumerate()
            .map(|(i, c)| leaf(&c.to_string(), 100 + 48 * i as i32, 10, 36))
            .collect();
        let (root, _) = prune(n("window", "W", false, kids), &Options::default());
        assert_eq!(texts(&root), vec!["hello"]);
    }

    #[test]
    fn icon_font_glyphs_are_dropped() {
        let kids = vec![
            n("button", "\u{f564}", true, vec![]),
            n("text", "\u{e001}", false, vec![]),
            n("button", "Save \u{f564}", true, vec![]),
        ];
        let (root, _) = prune(n("window", "W", false, kids), &Options::default());
        assert_eq!(texts(&root), vec!["", "Save"]);
    }

    #[test]
    fn spaced_words_as_separate_nodes_keep_their_gaps() {
        // proportional text: whole words as nodes, gap = a space
        let kids = vec![leaf("hello", 0, 0, 100), leaf("world", 120, 0, 100)];
        let (root, _) = prune(n("window", "W", false, kids), &Options::default());
        assert_eq!(texts(&root), vec!["hello world"]);
    }

    #[test]
    fn container_named_after_children_loses_the_name() {
        let kids = vec![
            n("link", "Item 0", true, vec![]),
            n("button", "Btn 0", true, vec![]),
        ];
        let li = n("listitem", "Item 0Btn 0", false, kids);
        let (root, _) = prune(n("window", "W", false, vec![li]), &Options::default());
        assert_eq!(root.children[0].name, "");
        assert_eq!(root.children[0].children.len(), 2);
    }

    #[test]
    fn links_lose_the_page_origin() {
        let mut l = n("link", "x", true, vec![]);
        l.value = Some("https://a.com/p?q=1".into());
        let mut w = n("window", "W", false, vec![l]);
        shorten_links(&mut w, "https://a.com/home");
        assert_eq!(w.children[0].value.as_deref(), Some("/p?q=1"));
    }

    #[test]
    fn bounds_are_optional() {
        let b = n("button", "OK", true, vec![]);
        assert!(node_line(&b).ends_with("@10,20 30x40"));
        assert_eq!(node_line_with(&b, false), "button \"OK\"");
    }
}
