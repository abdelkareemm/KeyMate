//! Collaboration surface: one shared text where every person has their own caret and types with
//! their own keyboard at the same time. In-memory only; nothing typed here is saved or logged.

use std::collections::BTreeMap;

pub const MAX_CHARS: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Insert(char),
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Up,
    Down,
}

#[derive(Default, Debug, Clone)]
pub struct Surface {
    text: Vec<char>,
    carets: BTreeMap<String, usize>,
}

impl Surface {
    pub fn text(&self) -> String {
        self.text.iter().collect()
    }
    pub fn len(&self) -> usize {
        self.text.len()
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    pub fn caret(&self, user: &str) -> usize {
        self.carets
            .get(user)
            .copied()
            .unwrap_or(self.text.len())
            .min(self.text.len())
    }
    pub fn carets(&self) -> impl Iterator<Item = (&str, usize)> {
        self.carets.iter().map(|(u, c)| (u.as_str(), *c))
    }
    pub fn join(&mut self, user: &str) {
        let end = self.text.len();
        self.carets.entry(user.to_string()).or_insert(end);
    }
    pub fn place(&mut self, user: &str, at: usize) {
        self.carets
            .insert(user.to_string(), at.min(self.text.len()));
    }
    pub fn clear(&mut self) {
        self.text.clear();
        for c in self.carets.values_mut() {
            *c = 0;
        }
    }
    pub fn retain_users(&mut self, users: &[&str]) {
        self.carets.retain(|u, _| users.contains(&u.as_str()));
    }

    fn line_start(&self, at: usize) -> usize {
        self.text[..at]
            .iter()
            .rposition(|&c| c == '\n')
            .map(|i| i + 1)
            .unwrap_or(0)
    }
    fn line_end(&self, at: usize) -> usize {
        self.text[at..]
            .iter()
            .position(|&c| c == '\n')
            .map(|i| at + i)
            .unwrap_or(self.text.len())
    }

    /// Applies one edit for `user`; other people's carets shift so they stay on their text.
    pub fn apply(&mut self, user: &str, edit: Edit) {
        self.join(user);
        let at = self.caret(user);
        match edit {
            Edit::Insert(ch) => {
                if self.text.len() >= MAX_CHARS || (ch.is_control() && ch != '\n' && ch != '\t') {
                    return;
                }
                self.text.insert(at, ch);
                for (u, c) in self.carets.iter_mut() {
                    if u == user || *c > at {
                        *c += 1;
                    }
                }
            }
            Edit::Backspace if at > 0 => self.remove(at - 1),
            Edit::Delete if at < self.text.len() => self.remove(at),
            Edit::Backspace | Edit::Delete => {}
            Edit::Left => self.place(user, at.saturating_sub(1)),
            Edit::Right => self.place(user, at + 1),
            Edit::Home => {
                let s = self.line_start(at);
                self.place(user, s);
            }
            Edit::End => {
                let e = self.line_end(at);
                self.place(user, e);
            }
            Edit::Up | Edit::Down => {
                let start = self.line_start(at);
                let col = at - start;
                let target = if edit == Edit::Up {
                    if start == 0 {
                        return;
                    }
                    self.line_start(start - 1)
                } else {
                    let end = self.line_end(at);
                    if end >= self.text.len() {
                        return;
                    }
                    end + 1
                };
                let end = self.line_end(target);
                self.place(user, (target + col).min(end));
            }
        }
    }

    fn remove(&mut self, i: usize) {
        self.text.remove(i);
        for c in self.carets.values_mut() {
            if *c > i {
                *c -= 1;
            }
        }
    }

    /// (line, column) of a char offset, for drawing carets.
    pub fn line_col(&self, at: usize) -> (usize, usize) {
        let at = at.min(self.text.len());
        let line = self.text[..at].iter().filter(|&&c| c == '\n').count();
        (line, at - self.line_start(at))
    }
}

/// Maps a virtual key from a person's keyboard to an edit (text keys are handled by the caller).
pub fn edit_for_vk(vk: u32) -> Option<Edit> {
    Some(match vk {
        0x08 => Edit::Backspace,
        0x2E => Edit::Delete,
        0x25 => Edit::Left,
        0x27 => Edit::Right,
        0x26 => Edit::Up,
        0x28 => Edit::Down,
        0x24 => Edit::Home,
        0x23 => Edit::End,
        0x0D => Edit::Insert('\n'),
        0x09 => Edit::Insert('\t'),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &mut Surface, user: &str, text: &str) {
        for ch in text.chars() {
            s.apply(user, Edit::Insert(ch));
        }
    }

    #[test]
    fn two_people_type_independently() {
        let mut s = Surface::default();
        typed(&mut s, "a", "hello");
        s.place("b", 0);
        typed(&mut s, "b", ">> ");
        assert_eq!(s.text(), ">> hello");
        assert_eq!(s.caret("a"), 8, "a's caret shifted past b's insert");
        assert_eq!(s.caret("b"), 3);
        typed(&mut s, "a", "!");
        assert_eq!(s.text(), ">> hello!");
    }

    #[test]
    fn deletes_shift_other_carets() {
        let mut s = Surface::default();
        typed(&mut s, "a", "abcdef");
        s.place("b", 6);
        s.place("a", 3);
        s.apply("a", Edit::Backspace);
        assert_eq!(s.text(), "abdef");
        assert_eq!(s.caret("b"), 5);
        s.apply("a", Edit::Delete);
        assert_eq!(s.text(), "abef");
        assert_eq!(s.caret("b"), 4);
        s.apply("b", Edit::Backspace);
        assert_eq!(s.text(), "abe");
        assert_eq!(s.caret("a"), 2);
    }

    #[test]
    fn line_navigation() {
        let mut s = Surface::default();
        typed(&mut s, "a", "one\ntwo three\nx");
        assert_eq!(s.line_col(s.caret("a")), (2, 1));
        s.apply("a", Edit::Up);
        assert_eq!(s.line_col(s.caret("a")), (1, 1));
        s.apply("a", Edit::End);
        assert_eq!(s.line_col(s.caret("a")), (1, 9));
        s.apply("a", Edit::Up);
        assert_eq!(s.line_col(s.caret("a")), (0, 3), "clamped to shorter line");
        s.apply("a", Edit::Home);
        assert_eq!(s.caret("a"), 0);
        s.apply("a", Edit::Left);
        assert_eq!(s.caret("a"), 0);
        s.apply("a", Edit::Down);
        assert_eq!(s.line_col(s.caret("a")), (1, 0));
    }

    #[test]
    fn control_chars_and_limit_are_ignored() {
        let mut s = Surface::default();
        s.apply("a", Edit::Insert('\u{7}'));
        assert!(s.is_empty());
        for _ in 0..MAX_CHARS + 10 {
            s.apply("a", Edit::Insert('x'));
        }
        assert_eq!(s.len(), MAX_CHARS);
        s.clear();
        assert_eq!(s.caret("a"), 0);
    }

    #[test]
    fn vk_mapping() {
        assert_eq!(edit_for_vk(0x08), Some(Edit::Backspace));
        assert_eq!(edit_for_vk(0x0D), Some(Edit::Insert('\n')));
        assert_eq!(edit_for_vk(0x41), None);
    }
}
