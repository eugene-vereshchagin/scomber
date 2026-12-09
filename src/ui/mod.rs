//! The Turbo Vision style TUI (`scomber` without arguments).

pub mod app;
pub mod clipboard;
pub mod editor;
pub mod keys;
pub mod link;
pub mod pty;
pub mod sessions;
pub mod termkeys;
pub mod tv;

#[cfg(test)]
mod tests;

use std::io::stdout;
use std::path::PathBuf;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::{execute, terminal};

use crate::db::Db;
use crate::paths::Paths;
use crate::settings::Settings;

/// Whether the terminal took the kitty keyboard protocol (then Ctrl+Esc is told apart from Esc).
fn enter(kitty: bool) -> std::io::Result<()> {
    execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    if kitty {
        execute!(
            stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    Ok(())
}

fn leave(kitty: bool) {
    if kitty {
        let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
    }
    let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
}

/// A date for listings: "09.12.26 15:31".
pub fn fmt_date(t: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(t, 0)
        .single()
        .map(|d| d.format("%d.%m.%y %H:%M").to_string())
        .unwrap_or_else(|| "?".into())
}

pub fn run(paths: Paths, library: PathBuf) -> anyhow::Result<()> {
    let settings = Settings::load(&paths.settings_file())?;
    let db = Db::open(&paths.database_file()).ok();
    if let Some(db) = &db {
        let _ = db.close_orphan_sessions(crate::daemon::now());
    }
    let log_dir = paths.ssh_log_dir();
    let socket = paths.daemon_socket();
    let link = Box::new(link::RealLink::new(paths, library.clone()));
    let clipboard = Box::new(clipboard::SystemClipboard::new());
    let mut app = app::App::new(library, db, link, clipboard);
    app.settings = settings;
    app.log_dir = Some(log_dir);
    app.socket = Some(socket);
    // Addresses not in the library yet: looked for in the background.
    app.scan_candidates();

    let mut terminal = ratatui::init();
    let kitty = terminal::supports_keyboard_enhancement().unwrap_or(false);
    enter(kitty)?;
    let result = (|| -> anyhow::Result<()> {
        let mut last_draw = std::time::Instant::now();
        while !app.quit {
            app.tick();
            if let Some(ex) = app.take_exec() {
                leave(kitty);
                ratatui::restore();
                println!(
                    "Scomber: {} (после выхода из ssh вернётесь в Scomber)",
                    ex.argv.join(" ")
                );
                let started = crate::daemon::now();
                let res = std::process::Command::new(&ex.argv[0])
                    .args(&ex.argv[1..])
                    .env("SCOMBER_OWN", "1")
                    .spawn();
                let (pid, outcome) = match res {
                    Ok(mut child) => {
                        let pid = child.id();
                        (
                            Some(pid),
                            child
                                .wait()
                                .map(|st| st.code().unwrap_or(-1))
                                .map_err(|e| e.to_string()),
                        )
                    }
                    Err(e) => (None, Err(e.to_string())),
                };
                if !matches!(outcome, Ok(0)) {
                    // Leave ssh's message on screen until the user has read it.
                    println!("\nНажмите Enter, чтобы вернуться в Scomber.");
                    let mut s = String::new();
                    let _ = std::io::stdin().read_line(&mut s);
                }
                terminal = ratatui::init();
                enter(kitty)?;
                terminal.clear()?;
                app.exec_finished(&ex.target, pid, started, outcome);
            }
            // Redraw on input, on session output, and at least every 250 ms for clocks and states.
            if app.dirty || last_draw.elapsed() >= Duration::from_millis(250) {
                terminal.draw(|f| app.draw(f))?;
                last_draw = std::time::Instant::now();
            }
            if event::poll(Duration::from_millis(15))? {
                app.on_event(event::read()?);
                // Drain what is queued (fast typing, pastes, mouse moves) before redrawing.
                while event::poll(Duration::ZERO)? {
                    app.on_event(event::read()?);
                    if app.quit {
                        break;
                    }
                }
                app.dirty = true;
            }
        }
        Ok(())
    })();
    leave(kitty);
    ratatui::restore();
    result
}
