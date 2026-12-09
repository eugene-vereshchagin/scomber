//! Text editing for input lines and the comment editor: cursor, selection
//! (Shift+arrows, mouse, Ctrl+A), cut/copy/paste. Positions are char
//! indices into one string; lines are split on `\n`.

use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Default)]
pub struct Editor {
    text: String,
    /// Cursor as a char index.
    cursor: usize,
    /// Selection anchor; the selection is anchor..cursor (either order).
    anchor: Option<usize>,
    pub multiline: bool,
    /// First visible line / column (char) for scrolling.
    pub scroll_row: usize,
    pub scroll_col: usize,
    /// A password: drawn as dots, never copied, wiped on drop.
    pub masked: bool,
}

impl Drop for Editor {
    fn drop(&mut self) {
        if self.masked {
            zeroize::Zeroize::zeroize(&mut self.text);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    WordLeft,
    WordRight,
    DocStart,
    DocEnd,
}

impl Editor {
    pub fn single(text: &str) -> Self {
        let mut e = Self::default();
        e.multiline = false;
        e.set_text(text);
        e
    }

    pub fn secret() -> Self {
        let mut e = Self::default();
        e.masked = true;
        e
    }

    pub fn multi(text: &str) -> Self {
        let mut e = Self::default();
        e.multiline = true;
        e.set_text(text);
        e.cursor = 0;
        e
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: &str) {
        self.text = if self.multiline {
            text.to_string()
        } else {
            text.replace(['\n', '\r'], " ")
        };
        self.cursor = self.len();
        self.anchor = None;
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_at(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map_or(self.text.len(), |(b, _)| b)
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Selected char range, if any and non-empty.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        (a != self.cursor).then(|| (a.min(self.cursor), a.max(self.cursor)))
    }

    pub fn selected_text(&self) -> Option<String> {
        let (s, e) = self.selection()?;
        Some(self.text[self.byte_at(s)..self.byte_at(e)].to_string())
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.len();
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    fn delete_selection(&mut self) -> bool {
        let Some((s, e)) = self.selection() else { return false };
        let (bs, be) = (self.byte_at(s), self.byte_at(e));
        self.text.replace_range(bs..be, "");
        self.cursor = s;
        self.anchor = None;
        true
    }

    pub fn insert(&mut self, s: &str) {
        let s = if self.multiline {
            s.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            s.replace(['\n', '\r'], " ")
        };
        let s: String = s
            .chars()
            .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
            .collect();
        self.delete_selection();
        let b = self.byte_at(self.cursor);
        self.text.insert_str(b, &s);
        self.cursor += s.chars().count();
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() || self.cursor == 0 {
            return;
        }
        let (bs, be) = (self.byte_at(self.cursor - 1), self.byte_at(self.cursor));
        self.text.replace_range(bs..be, "");
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        if self.delete_selection() || self.cursor >= self.len() {
            return;
        }
        let (bs, be) = (self.byte_at(self.cursor), self.byte_at(self.cursor + 1));
        self.text.replace_range(bs..be, "");
    }

    /// Text for the clipboard and remove it (Ctrl+X). `None` without a selection.
    pub fn cut(&mut self) -> Option<String> {
        let t = self.selected_text()?;
        self.delete_selection();
        Some(t)
    }

    /// (line, column) of a char index.
    pub fn line_col(&self, idx: usize) -> (usize, usize) {
        let mut line = 0;
        let mut col = 0;
        for (i, c) in self.text.chars().enumerate() {
            if i == idx {
                break;
            }
            if c == '\n' {
                line += 1;
                col = 0;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    pub fn lines(&self) -> Vec<&str> {
        self.text.split('\n').collect()
    }

    fn index_of(&self, line: usize, col: usize) -> usize {
        let mut idx = 0;
        for (i, l) in self.text.split('\n').enumerate() {
            let n = l.chars().count();
            if i == line {
                return idx + col.min(n);
            }
            idx += n + 1;
        }
        self.len()
    }

    pub fn move_cursor(&mut self, m: Move, select: bool) {
        if select {
            self.anchor.get_or_insert(self.cursor);
        } else if let Some((s, e)) = self.selection() {
            // Like most editors: an unshifted Left/Right collapses the selection to its edge.
            self.anchor = None;
            match m {
                Move::Left => {
                    self.cursor = s;
                    return;
                }
                Move::Right => {
                    self.cursor = e;
                    return;
                }
                _ => {}
            }
        } else {
            self.anchor = None;
        }
        let (line, col) = self.line_col(self.cursor);
        let chars: Vec<char> = self.text.chars().collect();
        self.cursor = match m {
            Move::Left => self.cursor.saturating_sub(1),
            Move::Right => (self.cursor + 1).min(chars.len()),
            Move::Up if line > 0 => self.index_of(line - 1, col),
            Move::Up => 0,
            Move::Down => {
                if line + 1 < self.lines().len() {
                    self.index_of(line + 1, col)
                } else {
                    chars.len()
                }
            }
            Move::Home => self.index_of(line, 0),
            Move::End => self.index_of(line, usize::MAX),
            Move::DocStart => 0,
            Move::DocEnd => chars.len(),
            Move::WordLeft => {
                let mut i = self.cursor;
                while i > 0 && !chars[i - 1].is_alphanumeric() {
                    i -= 1;
                }
                while i > 0 && chars[i - 1].is_alphanumeric() {
                    i -= 1;
                }
                i
            }
            Move::WordRight => {
                let mut i = self.cursor;
                while i < chars.len() && chars[i].is_alphanumeric() {
                    i += 1;
                }
                while i < chars.len() && !chars[i].is_alphanumeric() {
                    i += 1;
                }
                i
            }
        };
    }

    /// Place the cursor at a visible cell (for mouse clicks); `select` extends the selection.
    pub fn click(&mut self, row: usize, col: usize, select: bool) {
        let line = (self.scroll_row + row).min(self.lines().len().saturating_sub(1));
        let target_w = self.scroll_col + col;
        let text = self.lines()[line];
        let mut w = 0;
        let mut c = 0;
        for ch in text.chars() {
            let cw = UnicodeWidthStr::width(ch.to_string().as_str());
            if w + cw > target_w {
                break;
            }
            w += cw;
            c += 1;
        }
        let idx = self.index_of(line, c);
        if select {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = idx;
    }

    /// Keep the cursor inside a `width` × `height` viewport.
    pub fn scroll_into_view(&mut self, width: usize, height: usize) {
        let (line, col) = self.line_col(self.cursor);
        if line < self.scroll_row {
            self.scroll_row = line;
        } else if height > 0 && line >= self.scroll_row + height {
            self.scroll_row = line + 1 - height;
        }
        if col < self.scroll_col {
            self.scroll_col = col;
        } else if width > 0 && col >= self.scroll_col + width {
            self.scroll_col = col + 1 - width;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_selection_and_clipboard_ops() {
        let mut e = Editor::single("");
        e.insert("root@лаб");
        assert_eq!(e.text(), "root@лаб");
        e.move_cursor(Move::Home, false);
        e.move_cursor(Move::Right, true);
        e.move_cursor(Move::Right, true);
        e.move_cursor(Move::Right, true);
        e.move_cursor(Move::Right, true);
        assert_eq!(e.selected_text().as_deref(), Some("root"));
        assert_eq!(e.cut().as_deref(), Some("root"));
        assert_eq!(e.text(), "@лаб");
        e.insert("admin");
        assert_eq!(e.text(), "admin@лаб");
        e.select_all();
        e.insert("x");
        assert_eq!(e.text(), "x");
    }

    #[test]
    fn single_line_flattens_pasted_newlines() {
        let mut e = Editor::single("");
        e.insert("a\nb\r\nc\u{7}");
        assert_eq!(e.text(), "a b  c");
    }

    #[test]
    fn multiline_navigation() {
        let mut e = Editor::multi("первая\nвторая строка\nx");
        e.move_cursor(Move::End, false);
        assert_eq!(e.line_col(e.cursor()), (0, 6));
        e.move_cursor(Move::Down, false);
        assert_eq!(e.line_col(e.cursor()), (1, 6));
        e.move_cursor(Move::Down, false);
        assert_eq!(e.line_col(e.cursor()), (2, 1), "column clamps to the short line");
        e.move_cursor(Move::DocStart, false);
        e.move_cursor(Move::WordRight, false);
        assert_eq!(e.line_col(e.cursor()), (1, 0));
        e.insert("\n");
        assert_eq!(e.text(), "первая\n\nвторая строка\nx");
    }

    #[test]
    fn unshifted_arrow_collapses_selection() {
        let mut e = Editor::single("abcdef");
        e.move_cursor(Move::Home, false);
        e.move_cursor(Move::WordRight, true);
        e.move_cursor(Move::Left, false);
        assert_eq!((e.cursor(), e.selection()), (0, None));
    }

    #[test]
    fn click_maps_wide_chars() {
        let mut e = Editor::multi("ab\n日本語x");
        e.click(1, 4, false);
        assert_eq!(e.line_col(e.cursor()), (1, 2));
        e.click(0, 1, true);
        assert_eq!(e.selected_text().as_deref(), Some("b\n日本"));
    }
}
