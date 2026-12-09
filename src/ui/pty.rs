//! A program in a pseudo-terminal, its output kept in a vt100 screen.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::Context;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// What the remote side asks of the terminal besides drawing.
#[derive(Default)]
pub struct Term {
    pub title: Option<String>,
    pub bell: bool,
}

impl vt100::Callbacks for Term {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let t = String::from_utf8_lossy(title)
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>();
        self.title = Some(t).filter(|t| !t.trim().is_empty());
    }
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bell = true;
    }
}

pub type Parser = vt100::Parser<Term>;

pub struct Pty {
    parser: Arc<Mutex<Parser>>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    /// Set by the reader thread on every chunk: something to redraw.
    dirty: Arc<AtomicBool>,
    size: (u16, u16),
    exit: Option<portable_pty::ExitStatus>,
    pid: Option<u32>,
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).expect("non-zero")
}

impl Pty {
    pub fn spawn(
        argv: &[String],
        env: &[(String, String)],
        rows: u16,
        cols: u16,
        scrollback: usize,
    ) -> anyhow::Result<Self> {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .context(t!("не удалось открыть псевдотерминал", "cannot open a pseudo-terminal"))?;
        let mut cmd = CommandBuilder::new(&argv[0]);
        cmd.args(&argv[1..]);
        cmd.env("TERM", "xterm-256color");
        for (k, v) in env {
            cmd.env(k, v);
        }
        if let Ok(dir) = std::env::current_dir() {
            cmd.cwd(dir);
        }
        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| tf!("не удалось запустить {}", "cannot start {}", argv[0]))?;
        drop(pair.slave);
        let pid = child.process_id();
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let parser = Arc::new(Mutex::new(Parser::new_with_callbacks(
            nz(rows),
            nz(cols),
            scrollback,
            Term::default(),
        )));
        let dirty = Arc::new(AtomicBool::new(true));
        {
            let parser = parser.clone();
            let dirty = dirty.clone();
            std::thread::Builder::new().name("scomber-pty".into()).spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            parser.lock().unwrap_or_else(|e| e.into_inner()).process(&buf[..n]);
                            dirty.store(true, Ordering::Release);
                        }
                    }
                }
                dirty.store(true, Ordering::Release);
            })?;
        }
        Ok(Self {
            parser,
            writer,
            master: pair.master,
            child,
            dirty,
            size: (rows, cols),
            exit: None,
            pid,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn screen(&self) -> MutexGuard<'_, Parser> {
        self.parser.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if self.exit.is_none() {
            let _ = self.writer.write_all(bytes).and_then(|_| self.writer.flush());
        }
    }

    /// Show text in the window as if the program printed it.
    pub fn inject(&self, text: &str) {
        self.screen().process(text.as_bytes());
        self.dirty.store(true, Ordering::Release);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == self.size || rows == 0 || cols == 0 {
            return;
        }
        self.size = (rows, cols);
        self.screen().screen_mut().set_size(nz(rows), nz(cols));
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// Checks whether the program has exited. Returns its status once, when it ends.
    pub fn poll_exit(&mut self) -> Option<portable_pty::ExitStatus> {
        if self.exit.is_some() {
            return None;
        }
        match self.child.try_wait() {
            Ok(Some(st)) => {
                self.exit = Some(st.clone());
                Some(st)
            }
            _ => None,
        }
    }

    pub fn alive(&self) -> bool {
        self.exit.is_none()
    }

    pub fn kill(&mut self) {
        if self.exit.is_none() {
            let _ = self.child.kill();
            if let Ok(st) = self.child.wait() {
                self.exit = Some(st);
            }
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for(p: &Pty, what: &str) -> String {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let s = p.screen().screen().contents();
            if s.contains(what) {
                return s;
            }
            assert!(Instant::now() < end, "{what:?} never appeared:\n{s}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn echo_resize_and_exit() {
        let argv: Vec<String> = ["sh", "-c", "stty size; read l; echo got:$l; stty size; exit 3"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut p = Pty::spawn(&argv, &[], 10, 40, 100).unwrap();
        wait_for(&p, "10 40");
        p.resize(12, 50);
        p.write(b"hello\r");
        wait_for(&p, "got:hello");
        wait_for(&p, "12 50");
        let end = Instant::now() + Duration::from_secs(5);
        let st = loop {
            if let Some(st) = p.poll_exit() {
                break st;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(st.exit_code(), 3);
        assert!(!p.alive());
    }

    #[test]
    fn title_and_kill() {
        let argv: Vec<String> = ["sh", "-c", "printf '\\033]0;remote title\\007'; echo ready; exec cat"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut p = Pty::spawn(&argv, &[], 5, 30, 0).unwrap();
        wait_for(&p, "ready");
        assert_eq!(p.screen().callbacks().title.as_deref(), Some("remote title"));
        p.kill();
        assert!(!p.alive());
    }
}
