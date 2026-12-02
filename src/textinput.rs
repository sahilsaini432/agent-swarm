//! A small text editor for inline input: a text and a cursor.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Debug, Default)]
pub struct TextInput {
    pub text: String,
    /// Byte index of the cursor. It is always on a character boundary.
    pub cursor: usize,
    /// True: the text cannot have new lines.
    pub single_line: bool,
}

fn cw(c: char) -> usize {
    c.width().unwrap_or(0)
}

impl TextInput {
    pub fn new(text: &str, single_line: bool) -> Self {
        let mut t = Self { text: String::new(), cursor: 0, single_line };
        t.insert_str(text);
        t
    }

    pub fn insert_char(&mut self, c: char) {
        let c = if self.single_line && (c == '\n' || c == '\r') { ' ' } else { c };
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    /// Inserts a text at the cursor. A single line input replaces each new
    /// line with a space. A multi-line input keeps `\n` and drops `\r`.
    pub fn insert_str(&mut self, s: &str) {
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                self.insert_char('\n');
            } else {
                self.insert_char(c);
            }
        }
    }

    pub fn backspace(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
            self.text.remove(self.cursor);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
        }
    }

    pub fn right(&mut self) {
        if let Some(c) = self.text[self.cursor..].chars().next() {
            self.cursor += c.len_utf8();
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.text.len();
    }

    /// Handles an editing key. Returns true if the key changed the input.
    /// Enter without a modifier and Esc are not handled. The caller decides.
    pub fn handle_key(&mut self, k: &KeyEvent) -> bool {
        let mods = k.modifiers;
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        let alt = mods.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Left => self.left(),
            KeyCode::Right => self.right(),
            KeyCode::Home => self.home(),
            KeyCode::End => self.end(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Enter if !self.single_line && mods.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => {
                self.insert_char('\n')
            }
            KeyCode::Char('j') if !self.single_line && ctrl => self.insert_char('\n'),
            // Ctrl+Alt is how some layouts send AltGr.
            KeyCode::Char(c) if !ctrl || alt => self.insert_char(c),
            _ => return false,
        }
        true
    }

    /// Splits the text into rows of at most `width` columns. Returns the
    /// rows and the cursor cell as (row, col). The cursor is never in the
    /// column `width`: at the end of a full row it moves to the next row.
    pub fn wrap(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut rows: Vec<String> = Vec::new();
        let mut row = String::new();
        let mut col = 0;
        let mut cell = None;
        for (i, c) in self.text.char_indices() {
            if c == '\n' {
                if i == self.cursor {
                    cell = Some((rows.len(), col));
                }
                rows.push(std::mem::take(&mut row));
                col = 0;
                continue;
            }
            let w = cw(c);
            if col + w > width && col > 0 {
                rows.push(std::mem::take(&mut row));
                col = 0;
            }
            if i == self.cursor {
                cell = Some((rows.len(), col));
            }
            row.push(c);
            col += w;
        }
        if col >= width {
            rows.push(std::mem::take(&mut row));
            col = 0;
        }
        let cell = cell.unwrap_or((rows.len(), col));
        rows.push(row);
        (rows, cell)
    }

    /// Returns the visible part of a single line of `width` columns and the
    /// cursor column. The line scrolls so that the cursor stays visible.
    pub fn view(&self, width: usize) -> (String, usize) {
        let width = width.max(1);
        let before: Vec<char> = self.text[..self.cursor].chars().collect();
        // Keep one column free for the cursor cell.
        let mut start = 0;
        let mut used: usize = before.iter().map(|c| cw(*c)).sum();
        while used + 1 > width && start < before.len() {
            used -= cw(before[start]);
            start += 1;
        }
        let mut out = String::new();
        let mut cols = 0;
        for c in before[start..].iter().copied().chain(self.text[self.cursor..].chars()) {
            if cols + cw(c) > width {
                break;
            }
            out.push(c);
            cols += cw(c);
        }
        (out, used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn inserts_and_deletes_in_the_middle() {
        let mut t = TextInput::new("ac", true);
        t.left();
        t.insert_char('b');
        assert_eq!(t.text, "abc");
        t.backspace();
        assert_eq!(t.text, "ac");
        t.delete();
        assert_eq!(t.text, "a");
        t.home();
        t.backspace();
        assert_eq!(t.text, "a");
        t.end();
        assert_eq!(t.cursor, 1);
    }

    #[test]
    fn handles_multibyte_characters() {
        let mut t = TextInput::new("aé日", true);
        assert_eq!(t.cursor, t.text.len());
        t.left();
        t.left();
        assert_eq!(t.cursor, 1);
        t.delete();
        assert_eq!(t.text, "a日");
        t.right();
        t.backspace();
        assert_eq!(t.text, "a");
    }

    #[test]
    fn single_line_replaces_new_lines() {
        let mut t = TextInput::new("a\r\nb\nc", true);
        assert_eq!(t.text, "a b c");
        t.single_line = false;
        t.insert_str("\r\nx");
        assert_eq!(t.text, "a b c\nx");
    }

    #[test]
    fn keys_edit_the_text() {
        let mut t = TextInput::new("", false);
        assert!(t.handle_key(&key(KeyCode::Char('a'), KeyModifiers::NONE)));
        assert!(t.handle_key(&key(KeyCode::Enter, KeyModifiers::ALT)));
        assert!(t.handle_key(&key(KeyCode::Char('j'), KeyModifiers::CONTROL)));
        assert_eq!(t.text, "a\n\n");
        assert!(!t.handle_key(&key(KeyCode::Enter, KeyModifiers::NONE)));
        assert!(!t.handle_key(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        let mut s = TextInput::new("", true);
        assert!(!s.handle_key(&key(KeyCode::Enter, KeyModifiers::ALT)));
    }

    #[test]
    fn wraps_and_finds_the_cursor_cell() {
        let t = TextInput::new("abcdef", false);
        let (rows, cell) = t.wrap(4);
        assert_eq!(rows, vec!["abcd", "ef"]);
        assert_eq!(cell, (1, 2));
        // The cursor at the end of a full row moves to the next row.
        let t = TextInput::new("abcd", false);
        let (rows, cell) = t.wrap(4);
        assert_eq!(rows, vec!["abcd", ""]);
        assert_eq!(cell, (1, 0));
        // A new line and a cursor in the middle.
        let mut t = TextInput::new("ab\ncd", false);
        t.left();
        t.left();
        let (rows, cell) = t.wrap(10);
        assert_eq!(rows, vec!["ab", "cd"]);
        assert_eq!(cell, (1, 0));
        // A wide character that does not fit goes to the next row.
        let t = TextInput::new("a日", false);
        let (rows, _) = t.wrap(2);
        assert_eq!(rows, vec!["a", "日", ""]);
    }

    #[test]
    fn empty_text_has_one_row() {
        let t = TextInput::new("", false);
        assert_eq!(t.wrap(5), (vec![String::new()], (0, 0)));
    }

    #[test]
    fn view_scrolls_to_the_cursor() {
        let t = TextInput::new("abcdefghij", true);
        let (s, col) = t.view(5);
        assert_eq!(s, "ghij");
        assert_eq!(col, 4);
        let mut t = t;
        t.home();
        let (s, col) = t.view(5);
        assert_eq!(s, "abcde");
        assert_eq!(col, 0);
    }
}
