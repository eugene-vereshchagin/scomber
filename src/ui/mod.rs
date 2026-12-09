//! The Turbo Vision style TUI (`scomber` without arguments).

pub mod app;
pub mod clipboard;
pub mod editor;
pub mod keys;
pub mod link;
pub mod tv;

#[cfg(test)]
mod tests;

use std::io::stdout;
use std::path::PathBuf;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use ratatui::crossterm::execute;

use crate::db::Db;
use crate::paths::Paths;

pub fn run(paths: Paths, library: PathBuf) -> anyhow::Result<()> {
    let db = Db::open(&paths.database_file()).ok();
    let link = Box::new(link::RealLink::new(paths, library.clone()));
    let clipboard = Box::new(clipboard::SystemClipboard::new());
    let mut app = app::App::new(library, db, link, clipboard);

    let mut terminal = ratatui::init();
    execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    let result = (|| -> anyhow::Result<()> {
        while !app.quit {
            app.tick();
            terminal.draw(|f| app.draw(f))?;
            if event::poll(Duration::from_millis(250))? {
                app.on_event(event::read()?);
                // Drain what is queued (fast typing, pastes, mouse moves) before redrawing.
                while event::poll(Duration::ZERO)? {
                    app.on_event(event::read()?);
                    if app.quit {
                        break;
                    }
                }
            }
        }
        Ok(())
    })();
    let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();
    result
}
