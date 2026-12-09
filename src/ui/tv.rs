//! Turbo Vision look on a ratatui buffer: desktop, windows with shadows,
//! dialogs, buttons, menu bar and status line. Labels mark their hotkey
//! with `~`, as in Turbo Vision: `~F~ile`.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

pub mod pal {
    use super::*;
    pub const DESKTOP: Style = Style::new().fg(Color::Blue).bg(Color::Gray);
    pub const MENU: Style = Style::new().fg(Color::Black).bg(Color::Gray);
    pub const MENU_HOT: Style = Style::new().fg(Color::Red).bg(Color::Gray);
    pub const MENU_SEL: Style = Style::new().fg(Color::Black).bg(Color::Green);
    pub const MENU_SEL_HOT: Style = Style::new().fg(Color::Red).bg(Color::Green);
    pub const MENU_OFF: Style = Style::new().fg(Color::DarkGray).bg(Color::Gray);
    pub const WIN: Style = Style::new().fg(Color::Yellow).bg(Color::Blue);
    pub const WIN_TEXT: Style = Style::new().fg(Color::White).bg(Color::Blue);
    pub const WIN_FRAME: Style = Style::new()
        .fg(Color::White)
        .bg(Color::Blue)
        .add_modifier(Modifier::BOLD);
    pub const WIN_FRAME_OFF: Style = Style::new().fg(Color::Gray).bg(Color::Blue);
    pub const WIN_ICON: Style = Style::new().fg(Color::LightGreen).bg(Color::Blue);
    pub const LIST: Style = Style::new().fg(Color::Black).bg(Color::Cyan);
    pub const LIST_SEL: Style = Style::new()
        .fg(Color::White)
        .bg(Color::Green)
        .add_modifier(Modifier::BOLD);
    pub const LIST_SEL_OFF: Style = Style::new().fg(Color::Black).bg(Color::Gray);
    pub const DLG: Style = Style::new().fg(Color::Black).bg(Color::Gray);
    pub const DLG_FRAME: Style = Style::new()
        .fg(Color::White)
        .bg(Color::Gray)
        .add_modifier(Modifier::BOLD);
    pub const DLG_LABEL_HOT: Style = Style::new()
        .fg(Color::Yellow)
        .bg(Color::Gray)
        .add_modifier(Modifier::BOLD);
    pub const DLG_ERROR: Style = Style::new().fg(Color::Red).bg(Color::Gray);
    pub const INPUT: Style = Style::new().fg(Color::White).bg(Color::Blue);
    pub const INPUT_SEL: Style = Style::new().fg(Color::Black).bg(Color::Green);
    pub const BUTTON: Style = Style::new().fg(Color::Black).bg(Color::Green);
    pub const BUTTON_FOCUS: Style = Style::new()
        .fg(Color::White)
        .bg(Color::Green)
        .add_modifier(Modifier::BOLD);
    pub const BUTTON_HOT: Style = Style::new().fg(Color::Yellow).bg(Color::Green);
    pub const SHADOW_BG: Color = Color::Black;
    pub const SHADOW_FG: Color = Color::DarkGray;
    pub const STATUS: Style = Style::new().fg(Color::Black).bg(Color::Gray);
    pub const STATUS_HOT: Style = Style::new().fg(Color::Red).bg(Color::Gray);
    pub const OK: Style = Style::new().fg(Color::LightGreen).bg(Color::Blue);
    pub const BAD: Style = Style::new().fg(Color::LightRed).bg(Color::Blue);
    pub const BUSY: Style = Style::new().fg(Color::Yellow).bg(Color::Blue);
    pub const DIM: Style = Style::new().fg(Color::Gray).bg(Color::Blue);
}

pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

pub fn fill(buf: &mut Buffer, r: Rect, ch: &str, style: Style) {
    let r = r.intersection(buf.area);
    for y in r.top()..r.bottom() {
        for x in r.left()..r.right() {
            buf[(x, y)].set_symbol(ch).set_style(style);
        }
    }
}

/// Write `s` clipped to `max` columns; returns the next x.
pub fn text(buf: &mut Buffer, x: u16, y: u16, s: &str, max: u16, style: Style) -> u16 {
    if y >= buf.area.bottom() || x >= buf.area.right() || max == 0 {
        return x;
    }
    let max = max.min(buf.area.right() - x);
    buf.set_stringn(x, y, s, max as usize, style).0
}

/// Write a `~hot~` label; returns the next x.
pub fn hot_text(buf: &mut Buffer, x: u16, y: u16, s: &str, max: u16, normal: Style, hot: Style) -> u16 {
    let mut cx = x;
    let end = x.saturating_add(max);
    for (i, part) in s.split('~').enumerate() {
        if cx >= end {
            break;
        }
        cx = text(buf, cx, y, part, end - cx, if i % 2 == 1 { hot } else { normal });
    }
    cx
}

pub fn hot_width(s: &str) -> usize {
    width(&s.replace('~', ""))
}

/// The hotkey letter of a `~X~` label, lower-cased.
pub fn hotkey(s: &str) -> Option<char> {
    s.split('~')
        .nth(1)
        .and_then(|h| h.chars().next())
        .map(|c| c.to_lowercase().next().unwrap_or(c))
}

pub fn desktop(buf: &mut Buffer, r: Rect) {
    fill(buf, r, "░", pal::DESKTOP);
}

/// Darken the cells right of and below `r`, as Turbo Vision's shadow.
pub fn shadow(buf: &mut Buffer, r: Rect) {
    let area = buf.area;
    let cells = (r.top() + 1..=r.bottom())
        .flat_map(|y| [(r.right(), y), (r.right() + 1, y)])
        .chain((r.left() + 2..r.right() + 2).map(|x| (x, r.bottom())));
    for (x, y) in cells {
        if x < area.right() && y < area.bottom() && y >= area.top() {
            let c = &mut buf[(x, y)];
            c.set_bg(pal::SHADOW_BG).set_fg(pal::SHADOW_FG);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Window { active: bool },
    Dialog,
}

/// Frame + title + icons. Returns the inner rectangle.
pub fn frame(buf: &mut Buffer, r: Rect, title: &str, kind: FrameKind, number: Option<u8>, zoomable: bool) -> Rect {
    if r.width < 4 || r.height < 2 {
        return Rect::default();
    }
    let (style, body, double) = match kind {
        FrameKind::Window { active: true } => (pal::WIN_FRAME, pal::WIN, true),
        FrameKind::Window { active: false } => (pal::WIN_FRAME_OFF, pal::WIN, false),
        FrameKind::Dialog => (pal::DLG_FRAME, pal::DLG, true),
    };
    fill(buf, r, " ", body);
    let (h, v, tl, tr, bl, br) = if double {
        ("═", "║", "╔", "╗", "╚", "╝")
    } else {
        ("─", "│", "┌", "┐", "└", "┘")
    };
    for x in r.left() + 1..r.right() - 1 {
        text(buf, x, r.top(), h, 1, style);
        text(buf, x, r.bottom() - 1, h, 1, style);
    }
    for y in r.top() + 1..r.bottom() - 1 {
        text(buf, r.left(), y, v, 1, style);
        text(buf, r.right() - 1, y, v, 1, style);
    }
    text(buf, r.left(), r.top(), tl, 1, style);
    text(buf, r.right() - 1, r.top(), tr, 1, style);
    text(buf, r.left(), r.bottom() - 1, bl, 1, style);
    text(buf, r.right() - 1, r.bottom() - 1, br, 1, style);

    let active = matches!(kind, FrameKind::Window { active: true } | FrameKind::Dialog);
    if active && r.width > 10 {
        let icon = if matches!(kind, FrameKind::Dialog) {
            pal::DLG_FRAME
        } else {
            pal::WIN_ICON
        };
        text(buf, r.left() + 2, r.top(), "[", 1, style);
        text(buf, r.left() + 3, r.top(), "■", 1, icon);
        text(buf, r.left() + 4, r.top(), "]", 1, style);
        if zoomable {
            text(buf, r.right() - 5, r.top(), "[", 1, style);
            text(buf, r.right() - 4, r.top(), "↑", 1, icon);
            text(buf, r.right() - 3, r.top(), "]", 1, style);
        }
    }
    if let Some(n) = number {
        let x = r.right().saturating_sub(if zoomable && active { 7 } else { 4 });
        text(buf, x, r.top(), &n.to_string(), 2, style);
    }
    let t = format!(" {title} ");
    let tw = width(&t) as u16;
    let room = r.width.saturating_sub(16);
    let tx = r.left() + (r.width.saturating_sub(tw.min(room))) / 2;
    text(buf, tx, r.top(), &t, room, style);

    Rect::new(r.left() + 1, r.top() + 1, r.width - 2, r.height - 2)
}

/// `[ OK ]`-style button with its half-block shadow. Returns its rectangle.
pub fn button(buf: &mut Buffer, x: u16, y: u16, label: &str, focused: bool) -> Rect {
    let w = hot_width(label) as u16 + 4;
    let style = if focused { pal::BUTTON_FOCUS } else { pal::BUTTON };
    let r = Rect::new(x, y, w, 1);
    fill(buf, r, " ", style);
    let inner = hot_width(label) as u16;
    let lx = x + (w - inner) / 2;
    hot_text(buf, lx, y, label, inner, style, pal::BUTTON_HOT);
    if focused {
        text(buf, x, y, "►", 1, style);
        text(buf, x + w - 1, y, "◄", 1, style);
    }
    let sh = Style::new().fg(Color::Black).bg(pal::DLG.bg.unwrap_or(Color::Gray));
    text(buf, x + w, y, "▄", 1, sh);
    for sx in x + 1..=x + w {
        text(buf, sx, y + 1, "▀", 1, sh);
    }
    r
}

/// Grey menu bar; returns the x range of each item for mouse hits.
pub fn menu_bar(buf: &mut Buffer, r: Rect, items: &[&str], open: Option<usize>) -> Vec<(u16, u16)> {
    fill(buf, Rect::new(r.x, r.y, r.width, 1), " ", pal::MENU);
    let mut x = r.x + 1;
    let mut spans = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let w = hot_width(item) as u16 + 2;
        let (n, h) = if open == Some(i) {
            (pal::MENU_SEL, pal::MENU_SEL_HOT)
        } else {
            (pal::MENU, pal::MENU_HOT)
        };
        fill(buf, Rect::new(x, r.y, w, 1), " ", n);
        hot_text(buf, x + 1, r.y, item, w - 2, n, h);
        spans.push((x, x + w));
        x += w;
    }
    spans
}

/// Status line: `~F1~ Помощь  ~Alt+X~ Выход` and a right-aligned note.
pub fn status_line(buf: &mut Buffer, r: Rect, items: &[&str], note: &str, note_style: Style) {
    let line = Rect::new(r.x, r.bottom() - 1, r.width, 1);
    fill(buf, line, " ", pal::STATUS);
    let mut x = line.x + 1;
    for item in items {
        // A hint that does not fit is left out whole, not cut in the middle.
        if x + hot_width(item) as u16 > line.right() {
            break;
        }
        x = hot_text(
            buf,
            x,
            line.y,
            item,
            line.right().saturating_sub(x),
            pal::STATUS,
            pal::STATUS_HOT,
        ) + 2;
    }
    // The note goes to the right; a long one is cut to the space the hints leave.
    let nw = width(note) as u16;
    let room = line.right().saturating_sub(x + 1);
    if nw <= room {
        text(buf, line.right() - nw - 1, line.y, note, nw, note_style);
    } else if room > 3 {
        let cut: String = note
            .chars()
            .scan(0usize, |w, c| {
                *w += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
                (*w < room as usize).then_some(c)
            })
            .collect();
        text(buf, x, line.y, &format!("{cut}…"), room, note_style);
    }
}

/// Centre a `w`×`h` rectangle in `area`.
pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(buf: &Buffer, y: u16) -> String {
        (buf.area.left()..buf.area.right())
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect()
    }

    #[test]
    fn window_frame_has_tv_icons_and_title() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 30, 6));
        let inner = frame(
            &mut buf,
            Rect::new(0, 0, 28, 5),
            "Библиотека",
            FrameKind::Window { active: true },
            Some(1),
            true,
        );
        assert_eq!(inner, Rect::new(1, 1, 26, 3));
        let top = row(&buf, 0);
        assert!(top.starts_with("╔═[■]"), "{top}");
        assert!(top.contains(" Библиотека "), "{top}");
        assert!(top.ends_with("1═[↑]═╗  "), "{top}");
        shadow(&mut buf, Rect::new(0, 0, 28, 5));
        assert_eq!(buf[(28, 1)].bg, pal::SHADOW_BG);
        assert_eq!(buf[(2, 5)].bg, pal::SHADOW_BG);
        assert_ne!(buf[(1, 5)].bg, pal::SHADOW_BG, "TV shadow starts two columns in");
    }

    #[test]
    fn hotkeys() {
        assert_eq!(hotkey("~Ц~ели"), Some('ц'));
        assert_eq!(hot_width("~Ц~ели"), 4);
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 2));
        let area = buf.area;
        let spans = menu_bar(&mut buf, area, &["~Ф~айл", "~Ц~ели"], Some(1));
        assert_eq!(spans, vec![(1, 7), (7, 13)]);
        assert_eq!(buf[(2, 0)].fg, Color::Red);
        assert_eq!(buf[(8, 0)].bg, Color::Green);
    }
}
