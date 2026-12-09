//! An interactive ssh session in a Scomber window.

use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};

use super::pty::Pty;
use crate::db::Db;
use crate::model::TargetKey;
use crate::sshlog::{AuthInfo, AuthTracker, LogEvent, parse_line};

/// A selection in screen cells, both ends inclusive, in reading order once normalised.
pub type Sel = ((u16, u16), (u16, u16));

pub struct Session {
    pub id: u32,
    pub target: TargetKey,
    pub pty: Pty,
    log: Option<PathBuf>,
    log_pos: u64,
    log_partial: String,
    tracker: AuthTracker,
    /// ssh's own messages (not debug lines): warnings, errors.
    pub messages: Vec<String>,
    pub auth: Option<AuthInfo>,
    /// Why it ended, once it has.
    pub ended: Option<String>,
    journal: Option<i64>,
    pub started: i64,
    pub sel: Option<Sel>,
    /// Mouse selection in progress (anchor).
    pub selecting: Option<(u16, u16)>,
    /// askpass token registered with the daemon.
    pub token: Option<String>,
}

impl Session {
    pub fn new(id: u32, target: TargetKey, pty: Pty, log: Option<PathBuf>, db: Option<&Db>) -> Self {
        let started = crate::daemon::now();
        let journal = db.and_then(|db| db.session_open(&target.to_string(), "shell", pty.pid(), started).ok());
        Self {
            id,
            target,
            pty,
            log,
            log_pos: 0,
            log_partial: String::new(),
            tracker: AuthTracker::default(),
            messages: Vec::new(),
            auth: None,
            ended: None,
            journal,
            started,
            sel: None,
            selecting: None,
            token: None,
        }
    }

    pub fn alive(&self) -> bool {
        self.ended.is_none()
    }

    /// Read new log lines and notice the end. Returns messages for the Scomber log.
    pub fn poll(&mut self, db: Option<&Db>) -> Vec<String> {
        let mut out = Vec::new();
        self.read_log(db, &mut out);
        if self.ended.is_none()
            && let Some(st) = self.pty.poll_exit()
        {
            self.read_log(db, &mut out);
            let reason = if st.success() {
                t!("сессия завершена", "session ended").to_string()
            } else if let Some(sig) = st.signal() {
                tf!("ssh прерван сигналом {sig}", "ssh killed by signal {sig}")
            } else {
                let why = crate::sshlog::failure_reason(self.messages.iter());
                match (st.exit_code(), why) {
                    (255, Some(w)) => tf!("ошибка ssh: {w}", "ssh error: {w}"),
                    (255, None) => t!("ошибка ssh (код 255)", "ssh error (code 255)").into(),
                    (c, _) => tf!("сессия завершена с кодом {c}", "session ended with code {c}"),
                }
            };
            let color = if st.success() { "2" } else { "1;31" };
            self.pty.inject(&tf!(
                "\r\n\x1b[0;{color}m[Scomber] {reason}. Esc — закрыть окно.\x1b[0m",
                "\r\n\x1b[0;{color}m[Scomber] {reason}. Esc closes the window.\x1b[0m"
            ));
            if let (Some(db), Some(row)) = (db, self.journal) {
                let _ = db.session_close(row, crate::daemon::now(), &reason, !st.success());
            }
            out.push(format!("{}: {reason}", self.target));
            self.ended = Some(reason);
            if let Some(log) = self.log.take() {
                let _ = std::fs::remove_file(log);
            }
        }
        out
    }

    fn read_log(&mut self, db: Option<&Db>, out: &mut Vec<String>) {
        let Some(path) = &self.log else { return };
        let Ok(mut f) = File::open(path) else { return };
        if f.seek(SeekFrom::Start(self.log_pos)).is_err() {
            return;
        }
        let mut r = BufReader::new(f);
        let mut line = String::new();
        loop {
            line.clear();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    self.log_pos += n as u64;
                    if !line.ends_with('\n') {
                        self.log_partial.push_str(&line);
                        continue;
                    }
                    let full = std::mem::take(&mut self.log_partial) + line.trim_end();
                    let ev = parse_line(&full);
                    self.tracker.feed(&ev);
                    if let LogEvent::Message(m) = &ev
                        && !crate::sshlog::is_noise(m)
                    {
                        self.messages.push(m.clone());
                        if self.messages.len() > 50 {
                            self.messages.remove(0);
                        }
                    }
                }
            }
        }
        if self.auth.is_none()
            && let Some(a) = self.tracker.result.clone()
        {
            out.push(tf!("{}: вход: {}", "{}: login: {}", self.target, a.describe()));
            if let (Some(db), Some(row)) = (db, self.journal) {
                let _ = db.session_auth(row, &a);
            }
            self.auth = Some(a);
        }
    }

    pub fn title(&self) -> String {
        let mut t = self.target.to_string();
        if let Some(a) = &self.auth {
            // The title is short on room: the key's file name is enough here.
            let mut short = a.clone();
            if !a.from_agent
                && let Some(k) = &a.key
                && let Some(name) = std::path::Path::new(k).file_name()
            {
                short.key = Some(name.to_string_lossy().into_owned());
            }
            t += &format!(" · {}", short.describe());
        }
        if let Some(rt) = self.pty.screen().callbacks().title.clone() {
            t += &format!(" — {rt}");
        }
        if self.ended.is_some() {
            t += t!(" [завершена]", " [ended]");
        }
        t
    }

    /// Scroll back (`delta` > 0) or forward through history.
    pub fn scroll(&mut self, delta: isize) {
        let mut p = self.pty.screen();
        let s = p.screen_mut();
        let cur = s.scrollback() as isize;
        s.set_scrollback((cur + delta).max(0) as usize);
        self.sel = None;
    }

    pub fn scrolled(&self) -> usize {
        self.pty.screen().screen().scrollback()
    }

    pub fn selected_text(&self) -> Option<String> {
        let ((r1, c1), (r2, c2)) = normalise(self.sel?);
        let p = self.pty.screen();
        let t = p.screen().contents_between(r1, c1, r2, c2 + 1);
        Some(t).filter(|t| !t.is_empty())
    }

    /// Draw the screen into `r`; returns where the cursor is, if shown.
    pub fn render(&self, buf: &mut Buffer, r: Rect, show_cursor: bool) -> Option<Position> {
        let p = self.pty.screen();
        let s = p.screen();
        let sel = self.sel.map(normalise);
        let base = Style::new().fg(Color::Gray).bg(Color::Black);
        for y in 0..r.height {
            let mut x = 0u16;
            while x < r.width {
                let pos_x = r.x + x;
                let pos_y = r.y + y;
                let cell = s.cell(y, x);
                let (text, mut st, wide) = match cell {
                    Some(c) if c.is_wide_continuation() => {
                        x += 1;
                        continue;
                    }
                    Some(c) => {
                        let mut st = base;
                        if let Some(fg) = color(c.fgcolor()) {
                            st = st.fg(fg);
                        }
                        if let Some(bg) = color(c.bgcolor()) {
                            st = st.bg(bg);
                        }
                        let mut m = Modifier::empty();
                        if c.bold() {
                            m |= Modifier::BOLD;
                        }
                        if c.dim() {
                            m |= Modifier::DIM;
                        }
                        if c.italic() {
                            m |= Modifier::ITALIC;
                        }
                        if c.underline() {
                            m |= Modifier::UNDERLINED;
                        }
                        if c.inverse() {
                            m |= Modifier::REVERSED;
                        }
                        let t = if c.has_contents() { c.contents() } else { " " };
                        (t, st.add_modifier(m), c.is_wide())
                    }
                    None => (" ", base, false),
                };
                if sel.is_some_and(|sel| inside(sel, y, x)) {
                    st = st.add_modifier(Modifier::REVERSED);
                }
                let w = if wide { 2 } else { 1 };
                if x + w > r.width {
                    buf[(pos_x, pos_y)].set_symbol(" ").set_style(base);
                    break;
                }
                buf.set_stringn(pos_x, pos_y, text, w as usize, st);
                x += w;
            }
        }
        if show_cursor && !s.hide_cursor() && s.scrollback() == 0 && self.alive() {
            let (cy, cx) = s.cursor_position();
            if cy < r.height && cx < r.width {
                return Some(Position::new(r.x + cx, r.y + cy));
            }
        }
        None
    }

    /// The password for this session came from the vault or was typed.
    pub fn set_password_from(&self, db: Option<&Db>, source: &str) {
        if let (Some(db), Some(row)) = (db, self.journal) {
            let _ = db.conn().execute(
                "UPDATE sessions SET password_from = ?1 WHERE id = ?2",
                rusqlite::params![source, row],
            );
        }
    }

    pub fn close(&mut self, db: Option<&Db>, reason: &str) {
        if self.ended.is_none() {
            self.pty.kill();
            if let (Some(db), Some(row)) = (db, self.journal) {
                let _ = db.session_close(row, crate::daemon::now(), reason, false);
            }
            self.ended = Some(reason.into());
        }
        if let Some(log) = self.log.take() {
            let _ = std::fs::remove_file(log);
        }
    }
}

fn color(c: vt100::Color) -> Option<Color> {
    match c {
        vt100::Color::Default => None,
        vt100::Color::Idx(i) => Some(Color::Indexed(i)),
        vt100::Color::Rgb(r, g, b) => Some(Color::Rgb(r, g, b)),
    }
}

pub fn normalise(((r1, c1), (r2, c2)): Sel) -> Sel {
    if (r1, c1) <= (r2, c2) {
        ((r1, c1), (r2, c2))
    } else {
        ((r2, c2), (r1, c1))
    }
}

fn inside(((r1, c1), (r2, c2)): Sel, r: u16, c: u16) -> bool {
    (r, c) >= (r1, c1) && (r, c) <= (r2, c2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn auth_from_log_is_journaled_and_failure_explained() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.log");
        std::fs::write(
            &log,
            "debug1: Server accepts key: /k/laba ED25519 SHA256:abc explicit\n\
             Authenticated to lab ([10.0.0.1]:22) using \"publickey\".\n",
        )
        .unwrap();
        let db = Db::open(&dir.path().join("db.sqlite")).unwrap();
        let argv: Vec<String> = ["sh", "-c", "echo hi; exit 255"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let pty = Pty::spawn(&argv, &[], 5, 60, 0).unwrap();
        let key: TargetKey = "root@lab".parse().unwrap();
        let mut s = Session::new(1, key, pty, Some(log.clone()), Some(&db));
        let end = Instant::now() + Duration::from_secs(5);
        let mut msgs = Vec::new();
        while s.alive() {
            if s.auth.is_none() {
                // ssh's own error arrives in the log before the exit.
                let _ = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&log)
                    .and_then(|mut f| std::io::Write::write_all(&mut f, b"Connection closed by 10.0.0.1 port 22\n"));
            }
            msgs.extend(s.poll(Some(&db)));
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            msgs.iter().any(|m| m == "root@lab: вход: ключ /k/laba (ED25519)"),
            "{msgs:?}"
        );
        assert_eq!(
            s.ended.as_deref(),
            Some("ошибка ssh: Connection closed by 10.0.0.1 port 22")
        );
        assert!(
            s.title().contains("ключ laba (ED25519)") && s.title().ends_with("[завершена]"),
            "{}",
            s.title()
        );
        assert!(s.pty.screen().screen().contents().contains("[Scomber] ошибка ssh"));
        assert!(!log.exists(), "log removed after the session");
        let (method, reason): (String, String) = db
            .conn()
            .query_row(
                "SELECT auth_method, exit_reason FROM sessions WHERE kind='shell'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(method, "publickey");
        assert!(reason.starts_with("ошибка ssh"));
    }
}
