//! Platform-free whiteboard model: per-user pointers, pens, carets, notes and undo.
//!
//! Coordinates are client pixels of the board window. Every user acts only through their own state; one user's
//! drag, caret or undo never touches another user's.

use std::collections::BTreeMap;

/// Movement (px) before a press becomes a drag that draws.
pub const CLICK_SLOP: f32 = 4.0;
/// Distance (px) within which a stroke point counts as "under the pointer".
pub const STROKE_HIT: f32 = 8.0;
/// Notes are drawn this far above their anchor so the caret sits on the clicked line.
pub const NOTE_RAISE: f32 = 12.0;

pub const VK_BACK: u32 = 0x08;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_Z: u32 = 0x5A;
pub const MOD_CTRL: u32 = 2;
pub const MOD_ALT: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

impl Pt {
    pub fn new(x: f32, y: f32) -> Pt {
        Pt { x, y }
    }
    pub fn dist(self, o: Pt) -> f32 {
        ((self.x - o.x).powi(2) + (self.y - o.y).powi(2)).sqrt()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Stroke(Vec<Pt>),
    /// `size` is measured by the renderer (falls back to an estimate before the first paint).
    Note {
        anchor: Pt,
        text: String,
        size: Option<(f32, f32)>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: u64,
    pub owner: String,
    pub color: u32,
    pub kind: Kind,
}

impl Item {
    /// Top-left and size of a note's text box.
    pub fn note_rect(&self) -> Option<(Pt, f32, f32)> {
        let Kind::Note { anchor, text, size } = &self.kind else {
            return None;
        };
        let (w, h) = size.unwrap_or_else(|| estimate(text));
        Some((
            Pt::new(anchor.x, anchor.y - NOTE_RAISE),
            w.max(8.0),
            h.max(20.0),
        ))
    }

    fn hit(&self, p: Pt) -> bool {
        match &self.kind {
            Kind::Stroke(pts) => pts.iter().any(|q| q.dist(p) <= STROKE_HIT),
            Kind::Note { .. } => {
                let (tl, w, h) = self.note_rect().unwrap_or((p, 0.0, 0.0));
                p.x >= tl.x && p.x <= tl.x + w && p.y >= tl.y && p.y <= tl.y + h
            }
        }
    }
}

fn estimate(text: &str) -> (f32, f32) {
    let lines = text.split('\n').count().max(1) as f32;
    let widest = text
        .split('\n')
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(0) as f32;
    (widest * 10.0, lines * 24.0)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Caret {
    /// Note receiving this user's typing; `None` until the first character creates it.
    pub note: Option<u64>,
    pub anchor: Pt,
}

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub pointer: Option<Pt>,
    pub focused: bool,
    pub caret: Option<Caret>,
    press: Option<Pt>,
    drawing: Option<u64>,
}

impl User {
    pub fn new(id: &str, name: &str, color: u32) -> User {
        User {
            id: id.to_string(),
            name: name.to_string(),
            color,
            pointer: None,
            focused: false,
            caret: None,
            press: None,
            drawing: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Board {
    pub items: Vec<Item>,
    pub users: BTreeMap<String, User>,
    next_id: u64,
}

/// Parses `#rrggbb` into 0x00RRGGBB; `None` for anything else.
pub fn parse_color(s: &str) -> Option<u32> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

pub const DEFAULT_COLOR: u32 = 0x16_8B_FF;

impl Board {
    pub fn new() -> Board {
        Board::default()
    }

    /// Replaces the user list. Known users keep their state; users no longer present are forgotten (their
    /// pointer, pen and caret disappear; items they made stay on the board).
    pub fn set_users(&mut self, users: Vec<(String, String, u32)>) {
        let mut next = BTreeMap::new();
        for (id, name, color) in users {
            let mut u = self
                .users
                .remove(&id)
                .unwrap_or_else(|| User::new(&id, &name, color));
            u.name = name;
            u.color = color;
            next.insert(id, u);
        }
        for gone in std::mem::take(&mut self.users).into_values() {
            self.drop_caret_of(&gone);
        }
        self.users = next;
    }

    fn drop_caret_of(&mut self, u: &User) {
        if let Some(Caret { note: Some(id), .. }) = &u.caret {
            self.remove_if_empty(*id);
        }
    }

    fn remove_if_empty(&mut self, id: u64) {
        self.items.retain(|i| {
            !(i.id == id && matches!(&i.kind, Kind::Note { text, .. } if text.is_empty()))
        });
    }

    fn alloc(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn pointer_move(&mut self, user: &str, p: Pt) {
        let Some(u) = self.users.get_mut(user) else {
            return;
        };
        u.pointer = Some(p);
        if let Some(id) = u.drawing {
            if let Some(Item {
                kind: Kind::Stroke(pts),
                ..
            }) = self.items.iter_mut().find(|i| i.id == id)
            {
                if pts.last() != Some(&p) {
                    pts.push(p);
                }
            }
            return;
        }
        let Some(start) = u.press else { return };
        if start.dist(p) > CLICK_SLOP {
            let (owner, color) = (u.id.clone(), u.color);
            let id = self.alloc();
            self.items.push(Item {
                id,
                owner,
                color,
                kind: Kind::Stroke(vec![start, p]),
            });
            if let Some(u) = self.users.get_mut(user) {
                u.drawing = Some(id);
            }
        }
    }

    pub fn pointer_left(&mut self, user: &str) {
        if let Some(u) = self.users.get_mut(user) {
            u.pointer = None;
            u.press = None;
            u.drawing = None;
        }
    }

    pub fn set_focus(&mut self, user: &str, has: bool) {
        if let Some(u) = self.users.get_mut(user) {
            u.focused = has;
        }
    }

    pub fn button(&mut self, user: &str, b: Btn, down: bool, p: Pt) {
        if !self.users.contains_key(user) {
            return;
        }
        self.pointer_move(user, p);
        match (b, down) {
            (Btn::Left, true) => {
                if let Some(u) = self.users.get_mut(user) {
                    u.press = Some(p);
                    u.drawing = None;
                }
            }
            (Btn::Left, false) => {
                let Some(u) = self.users.get_mut(user) else {
                    return;
                };
                let was_click = u.press.take().is_some() && u.drawing.take().is_none();
                if was_click {
                    self.place_caret(user, p);
                }
            }
            (Btn::Right, true) => self.remove_own_at(user, p),
            _ => {}
        }
    }

    fn place_caret(&mut self, user: &str, p: Pt) {
        let target = self
            .items
            .iter()
            .rev()
            .find(|i| matches!(i.kind, Kind::Note { .. }) && i.hit(p))
            .map(|i| i.id);
        let Some(old) = self.users.get(user).and_then(|u| u.caret.clone()) else {
            self.set_caret(user, target, p);
            return;
        };
        if old.note != target {
            if let Some(id) = old.note {
                self.remove_if_empty(id);
            }
        }
        self.set_caret(user, target, p);
    }

    fn set_caret(&mut self, user: &str, note: Option<u64>, p: Pt) {
        let anchor = note
            .and_then(|id| self.items.iter().find(|i| i.id == id))
            .and_then(|i| {
                if let Kind::Note { anchor, .. } = &i.kind {
                    Some(*anchor)
                } else {
                    None
                }
            })
            .unwrap_or(p);
        if let Some(u) = self.users.get_mut(user) {
            u.caret = Some(Caret { note, anchor });
        }
    }

    fn remove_own_at(&mut self, user: &str, p: Pt) {
        if let Some(pos) = self.items.iter().rposition(|i| i.owner == user && i.hit(p)) {
            let removed = self.items.remove(pos);
            self.forget_item(removed.id);
        }
    }

    fn forget_item(&mut self, id: u64) {
        for u in self.users.values_mut() {
            if u.drawing == Some(id) {
                u.drawing = None;
            }
            if let Some(c) = &mut u.caret {
                if c.note == Some(id) {
                    c.note = None;
                }
            }
        }
    }

    /// One key press for `user`. `text` is what the key types for that user (absent for control keys).
    pub fn key(&mut self, user: &str, vk: u32, text: Option<&str>, mods: u32) {
        if !self.users.contains_key(user) {
            return;
        }
        if vk == VK_Z && mods & MOD_CTRL != 0 && mods & MOD_ALT == 0 {
            self.undo(user);
            return;
        }
        match vk {
            VK_ESCAPE => {
                if let Some(u) = self.users.get_mut(user) {
                    if let Some(Caret { note: Some(id), .. }) = u.caret.take() {
                        self.remove_if_empty(id);
                    }
                }
                return;
            }
            VK_BACK => {
                self.edit_note(user, |s| {
                    s.pop();
                });
                return;
            }
            VK_RETURN => {
                self.type_text(user, "\n");
                return;
            }
            _ => {}
        }
        if let Some(t) = text {
            let clean: String = t.chars().filter(|c| !c.is_control()).collect();
            if !clean.is_empty() {
                self.type_text(user, &clean);
            }
        }
    }

    fn type_text(&mut self, user: &str, s: &str) {
        let Some(u) = self.users.get(user) else {
            return;
        };
        let Some(caret) = u.caret.clone() else { return };
        let (owner, color) = (u.id.clone(), u.color);
        let id = match caret
            .note
            .filter(|id| self.items.iter().any(|i| i.id == *id))
        {
            Some(id) => id,
            None => {
                let id = self.alloc();
                self.items.push(Item {
                    id,
                    owner,
                    color,
                    kind: Kind::Note {
                        anchor: caret.anchor,
                        text: String::new(),
                        size: None,
                    },
                });
                if let Some(u) = self.users.get_mut(user) {
                    u.caret = Some(Caret {
                        note: Some(id),
                        anchor: caret.anchor,
                    });
                }
                id
            }
        };
        self.edit(id, |t| t.push_str(s));
    }

    fn edit_note(&mut self, user: &str, f: impl FnOnce(&mut String)) {
        if let Some(id) = self
            .users
            .get(user)
            .and_then(|u| u.caret.as_ref())
            .and_then(|c| c.note)
        {
            self.edit(id, f);
        }
    }

    fn edit(&mut self, id: u64, f: impl FnOnce(&mut String)) {
        if let Some(Item {
            kind: Kind::Note { text, size, .. },
            ..
        }) = self.items.iter_mut().find(|i| i.id == id)
        {
            f(text);
            *size = None;
        }
    }

    /// Removes `user`'s most recent item (never anyone else's).
    pub fn undo(&mut self, user: &str) {
        if let Some(pos) = self.items.iter().rposition(|i| i.owner == user) {
            let removed = self.items.remove(pos);
            self.forget_item(removed.id);
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        for u in self.users.values_mut() {
            u.drawing = None;
            if let Some(c) = &mut u.caret {
                c.note = None;
            }
        }
    }

    pub fn set_note_size(&mut self, id: u64, w: f32, h: f32) {
        if let Some(Item {
            kind: Kind::Note { size, .. },
            ..
        }) = self.items.iter_mut().find(|i| i.id == id)
        {
            *size = Some((w, h));
        }
    }

    pub fn note_text(&self, id: u64) -> Option<&str> {
        self.items
            .iter()
            .find(|i| i.id == id)
            .and_then(|i| match &i.kind {
                Kind::Note { text, .. } => Some(text.as_str()),
                _ => None,
            })
    }

    pub fn any_caret(&self) -> bool {
        self.users.values().any(|u| u.caret.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Board {
        let mut b = Board::new();
        b.set_users(vec![
            ("a".into(), "Ann".into(), 0xFF0000),
            ("b".into(), "Bo".into(), 0x00FF00),
        ]);
        b
    }

    fn click(b: &mut Board, u: &str, x: f32, y: f32) {
        b.button(u, Btn::Left, true, Pt::new(x, y));
        b.button(u, Btn::Left, false, Pt::new(x, y));
    }

    fn typ(b: &mut Board, u: &str, s: &str) {
        b.key(u, 0, Some(s), 0);
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#168BFF"), Some(0x168BFF));
        assert_eq!(parse_color("168BFF"), None);
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("#GGGGGG"), None);
    }

    #[test]
    fn small_moves_are_clicks_drags_draw() {
        let mut b = two();
        b.button("a", Btn::Left, true, Pt::new(10.0, 10.0));
        b.pointer_move("a", Pt::new(12.0, 11.0));
        b.button("a", Btn::Left, false, Pt::new(12.0, 11.0));
        assert!(b.items.is_empty());
        assert!(b.users["a"].caret.is_some());

        b.button("a", Btn::Left, true, Pt::new(10.0, 10.0));
        b.pointer_move("a", Pt::new(30.0, 10.0));
        b.pointer_move("a", Pt::new(40.0, 20.0));
        b.button("a", Btn::Left, false, Pt::new(40.0, 20.0));
        assert_eq!(b.items.len(), 1);
        let Kind::Stroke(pts) = &b.items[0].kind else {
            panic!()
        };
        assert_eq!(pts.first(), Some(&Pt::new(10.0, 10.0)));
        assert_eq!(pts.last(), Some(&Pt::new(40.0, 20.0)));
        assert_eq!(b.items[0].color, 0xFF0000);
    }

    #[test]
    fn concurrent_users_draw_and_type_independently() {
        let mut b = two();
        click(&mut b, "a", 100.0, 100.0);
        b.button("b", Btn::Left, true, Pt::new(300.0, 300.0));
        typ(&mut b, "a", "hi");
        b.pointer_move("b", Pt::new(350.0, 300.0));
        typ(&mut b, "a", "!");
        b.button("b", Btn::Left, false, Pt::new(360.0, 300.0));
        click(&mut b, "b", 500.0, 100.0);
        typ(&mut b, "b", "yo");
        let notes: Vec<_> = b
            .items
            .iter()
            .filter_map(|i| match &i.kind {
                Kind::Note { text, .. } => Some((i.owner.as_str(), text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(notes, vec![("a", "hi!"), ("b", "yo")]);
        assert_eq!(
            b.items
                .iter()
                .filter(|i| matches!(i.kind, Kind::Stroke(_)))
                .count(),
            1
        );
    }

    #[test]
    fn editing_keys() {
        let mut b = two();
        click(&mut b, "a", 50.0, 50.0);
        typ(&mut b, "a", "ab\u{1F600}");
        b.key("a", VK_BACK, None, 0);
        assert_eq!(b.note_text(b.items[0].id), Some("ab"));
        b.key("a", VK_RETURN, None, 0);
        typ(&mut b, "a", "c\u{7}");
        assert_eq!(b.note_text(b.items[0].id), Some("ab\nc"));
        b.key("a", VK_ESCAPE, None, 0);
        assert!(b.users["a"].caret.is_none());
        typ(&mut b, "a", "ignored");
        assert_eq!(b.note_text(b.items[0].id), Some("ab\nc"));
    }

    #[test]
    fn escape_on_empty_note_removes_it_and_click_reuses_note() {
        let mut b = two();
        click(&mut b, "a", 50.0, 50.0);
        typ(&mut b, "a", "x");
        b.key("a", VK_BACK, None, 0);
        assert_eq!(b.items.len(), 1);
        b.key("a", VK_ESCAPE, None, 0);
        assert!(b.items.is_empty());

        click(&mut b, "a", 50.0, 50.0);
        typ(&mut b, "a", "note");
        click(&mut b, "b", 52.0, 45.0); // inside a's note
        typ(&mut b, "b", "+");
        assert_eq!(b.items.len(), 1);
        assert_eq!(b.note_text(b.items[0].id), Some("note+"));
    }

    #[test]
    fn undo_and_right_click_only_touch_own_items() {
        let mut b = two();
        click(&mut b, "a", 10.0, 50.0);
        typ(&mut b, "a", "A");
        click(&mut b, "b", 200.0, 50.0);
        typ(&mut b, "b", "B");
        b.key("a", VK_Z, None, MOD_CTRL);
        assert_eq!(b.items.len(), 1);
        assert_eq!(b.items[0].owner, "b");
        b.key("a", VK_Z, None, MOD_CTRL);
        assert_eq!(b.items.len(), 1);
        // AltGr (Ctrl+Alt) + Z is text, not undo.
        b.key("b", VK_Z, None, MOD_CTRL | MOD_ALT);
        assert_eq!(b.items.len(), 1);
        b.button("a", Btn::Right, true, Pt::new(202.0, 45.0));
        assert_eq!(b.items.len(), 1);
        b.button("b", Btn::Right, true, Pt::new(202.0, 45.0));
        assert!(b.items.is_empty());
        typ(&mut b, "b", "again"); // caret survives removal: a fresh note is created
        assert_eq!(b.note_text(b.items[0].id), Some("again"));
    }

    #[test]
    fn stroke_hit_test() {
        let mut b = two();
        b.button("a", Btn::Left, true, Pt::new(0.0, 0.0));
        b.pointer_move("a", Pt::new(20.0, 0.0));
        b.button("a", Btn::Left, false, Pt::new(20.0, 0.0));
        b.button("a", Btn::Right, true, Pt::new(20.0, 30.0));
        assert_eq!(b.items.len(), 1);
        b.button("a", Btn::Right, true, Pt::new(21.0, 7.0));
        assert!(b.items.is_empty());
    }

    #[test]
    fn removed_users_are_forgotten_but_items_stay() {
        let mut b = two();
        click(&mut b, "a", 10.0, 10.0);
        typ(&mut b, "a", "keep");
        click(&mut b, "b", 300.0, 300.0); // caret without a note yet
        b.set_users(vec![("a".into(), "Ann".into(), 0x123456)]);
        assert!(!b.users.contains_key("b"));
        assert_eq!(b.users["a"].color, 0x123456);
        assert!(b.users["a"].caret.is_some());
        assert_eq!(b.items.len(), 1);
        b.pointer_move("b", Pt::new(1.0, 1.0));
        typ(&mut b, "b", "x");
        assert_eq!(b.items.len(), 1);
    }

    #[test]
    fn clear_keeps_carets_but_detaches_notes() {
        let mut b = two();
        click(&mut b, "a", 10.0, 10.0);
        typ(&mut b, "a", "1");
        b.clear();
        assert!(b.items.is_empty());
        typ(&mut b, "a", "2");
        assert_eq!(b.note_text(b.items[0].id), Some("2"));
    }

    #[test]
    fn pointer_left_cancels_a_drag() {
        let mut b = two();
        b.button("a", Btn::Left, true, Pt::new(0.0, 0.0));
        b.pointer_left("a");
        b.pointer_move("a", Pt::new(50.0, 50.0));
        assert!(b.items.is_empty());
        assert_eq!(b.users["a"].pointer, Some(Pt::new(50.0, 50.0)));
    }
}
