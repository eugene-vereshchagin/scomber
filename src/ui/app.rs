//! The Turbo Vision style application: desktop, windows, menus, dialogs.
//!
//! Exit is an Esc cascade (the user's design): Esc closes the top dialog,
//! then the top window; on an empty desktop it asks whether to quit.
//! Alt+X asks at once. Ctrl+C/Ctrl+V/Ctrl+X are the clipboard everywhere.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use ratatui::Frame;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;

use super::clipboard::Clipboard;
use super::editor::{Editor, Move};
use super::keys::latin;
use super::link::{DaemonLink, Update};
use super::tv::{self, FrameKind, pal};
use crate::db::Db;
use crate::ipc::{Event as DEvent, Request, Response, TunnelStatus};
use crate::library::{Library, LibraryError};
use crate::model::{Endpoint, Target, TargetKey, Tunnel, TunnelKind};
use crate::tunnel::{Phase, TunnelId};

// ---- commands & menus -------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Quit,
    ReloadLibrary,
    ImportHint,
    NewTarget,
    NewTunnel,
    Edit,
    Delete,
    CopyAddress,
    CopySshCommand,
    Toggle,
    Restart,
    StopDaemon,
    ShowLibrary,
    ShowLog,
    NextWindow,
    Zoom,
    CloseWindow,
    Help,
    About,
}

struct MenuItem {
    label: &'static str,
    keys: &'static str,
    cmd: Option<Cmd>,
}

const fn item(label: &'static str, keys: &'static str, cmd: Cmd) -> MenuItem {
    MenuItem {
        label,
        keys,
        cmd: Some(cmd),
    }
}
const SEP: MenuItem = MenuItem {
    label: "",
    keys: "",
    cmd: None,
};

struct Menu {
    title: &'static str,
    items: &'static [MenuItem],
}

static MENUS: &[Menu] = &[
    Menu {
        title: "~Ф~айл",
        items: &[
            item("~П~еречитать библиотеку", "Ctrl+L", Cmd::ReloadLibrary),
            item("~И~мпорт из Tynec…", "", Cmd::ImportHint),
            SEP,
            item("~В~ыход", "Alt+X", Cmd::Quit),
        ],
    },
    Menu {
        title: "~Ц~ели",
        items: &[
            item("~Н~овая цель…", "F7", Cmd::NewTarget),
            item("Новый ~т~уннель…", "Ins", Cmd::NewTunnel),
            item("~И~зменить, комментарий…", "F4", Cmd::Edit),
            item("~У~далить…", "Del", Cmd::Delete),
            SEP,
            item("~К~опировать user@host", "Ctrl+C", Cmd::CopyAddress),
            item("Копировать ~к~оманду ssh", "Alt+C", Cmd::CopySshCommand),
        ],
    },
    Menu {
        title: "~Т~уннели",
        items: &[
            item("~П~однять / остановить", "Space", Cmd::Toggle),
            item("П~е~резапустить", "Ctrl+R", Cmd::Restart),
            SEP,
            item("~О~становить демон и все туннели", "", Cmd::StopDaemon),
        ],
    },
    Menu {
        title: "~О~кна",
        items: &[
            item("~Б~иблиотека", "Alt+1", Cmd::ShowLibrary),
            item("~Ж~урнал", "Alt+2", Cmd::ShowLog),
            SEP,
            item("~С~ледующее", "F6", Cmd::NextWindow),
            item("~Р~азвернуть", "F5", Cmd::Zoom),
            item("~З~акрыть", "Esc", Cmd::CloseWindow),
        ],
    },
    Menu {
        title: "~С~правка",
        items: &[
            item("~К~лавиши", "F1", Cmd::Help),
            item("~О~ программе", "", Cmd::About),
        ],
    },
];

#[derive(Debug, Clone, Copy)]
struct MenuState {
    menu: usize,
    item: usize,
}

// ---- windows ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinKind {
    Library,
    Log,
    Help,
}

#[derive(Debug, Clone)]
struct Window {
    kind: WinKind,
    /// `None`: placed automatically for the current terminal size; set once the user drags it.
    rect: Option<Rect>,
    zoomed: bool,
    /// Library: selected row; Log/Help: first visible line.
    sel: usize,
    scroll: usize,
}

impl Window {
    fn number(&self) -> u8 {
        match self.kind {
            WinKind::Library => 1,
            WinKind::Log => 2,
            WinKind::Help => 3,
        }
    }
    fn title(&self) -> &'static str {
        match self.kind {
            WinKind::Library => "Библиотека",
            WinKind::Log => "Журнал",
            WinKind::Help => "Клавиши",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Target(usize),
    Tunnel(usize, usize),
}

// ---- dialogs ------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Field {
    Input {
        label: &'static str,
        ed: Editor,
    },
    Area {
        label: &'static str,
        ed: Editor,
        height: u16,
    },
    Check {
        label: &'static str,
        on: bool,
    },
    Choice {
        label: &'static str,
        options: &'static [&'static str],
        idx: usize,
    },
    Note(String),
}

impl Field {
    fn focusable(&self) -> bool {
        !matches!(self, Field::Note(_))
    }
    fn height(&self) -> u16 {
        match self {
            Field::Area { height, .. } => height + 1,
            Field::Input { .. } => 2,
            _ => 1,
        }
    }
    fn editor(&mut self) -> Option<&mut Editor> {
        match self {
            Field::Input { ed, .. } | Field::Area { ed, .. } => Some(ed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
enum FormKind {
    NewTarget,
    EditTarget(TargetKey),
    NewTunnel(TargetKey),
    EditTunnel(TargetKey, Endpoint),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Quit,
    QuitAndStop,
    StopDaemon,
    Delete,
    Cancel,
    Ok,
}

#[derive(Debug, Clone)]
enum Dialog {
    Form {
        kind: FormKind,
        title: String,
        fields: Vec<Field>,
        /// Index into fields, or fields.len() + button index.
        focus: usize,
        error: Option<String>,
    },
    Ask {
        title: String,
        text: String,
        buttons: Vec<(&'static str, Choice)>,
        focus: usize,
        /// What a Delete choice deletes.
        target: Option<Row>,
    },
}

const FORM_BUTTONS: [(&str, Choice); 2] = [("~O~K", Choice::Ok), ("Отмена", Choice::Cancel)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    MenuTitle(usize),
    MenuItem(usize),
    WinClose(usize),
    WinZoom(usize),
    WinTitle(usize),
    WinBody(usize),
    ListRow(usize, usize),
    DlgField(usize),
    DlgButton(usize),
    DlgOutside,
}

// ---- the app --------------------------------------------------------------------

pub struct App {
    library_path: PathBuf,
    library: Library,
    library_mtime: Option<SystemTime>,
    db: Option<Db>,
    link: Box<dyn DaemonLink>,
    clipboard: Box<dyn Clipboard>,
    tunnels: HashMap<TunnelId, TunnelStatus>,
    daemon_library_error: Option<String>,
    windows: Vec<Window>,
    dialogs: Vec<Dialog>,
    menu: Option<MenuState>,
    log: Vec<String>,
    flash: Option<(String, Instant)>,
    pub quit: bool,
    area: Rect,
    hits: Vec<(Rect, Hit)>,
    drag: Option<(usize, u16, u16)>,
    last_click: Option<(Instant, u16, u16)>,
    /// Where the terminal cursor goes (focused editor).
    cursor: Option<Position>,
}

impl App {
    pub fn new(
        library_path: PathBuf,
        db: Option<Db>,
        link: Box<dyn DaemonLink>,
        clipboard: Box<dyn Clipboard>,
    ) -> Self {
        let (library, err) = match Library::load(&library_path) {
            Ok(l) => (l, None),
            // Show the error and keep the file untouched: saving is refused while
            // `on_disk` differs, so an empty library can never overwrite it.
            Err(e) => (Library::empty(&library_path), Some(e)),
        };
        let mut app = Self {
            library_mtime: mtime(&library_path),
            library_path,
            library,
            db,
            link,
            clipboard,
            tunnels: HashMap::new(),
            daemon_library_error: None,
            windows: Vec::new(),
            dialogs: Vec::new(),
            menu: None,
            log: Vec::new(),
            flash: None,
            quit: false,
            area: Rect::new(0, 0, 80, 25),
            hits: Vec::new(),
            drag: None,
            last_click: None,
            cursor: None,
        };
        app.open_window(WinKind::Log);
        app.open_window(WinKind::Library);
        if let Some(e) = err {
            app.say(format!("ОШИБКА: {e}"));
            app.alert("Библиотека не загружена", &e.to_string());
        }
        app
    }

    // ---- small helpers ----

    fn say(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        let t = chrono_hms();
        self.log.push(format!("[{t}] {msg}"));
        if self.log.len() > 1000 {
            self.log.drain(..200);
        }
        self.flash = Some((msg, Instant::now()));
    }

    fn alert(&mut self, title: &str, text: &str) {
        self.dialogs.push(Dialog::Ask {
            title: title.into(),
            text: text.into(),
            buttons: vec![("~O~K", Choice::Ok)],
            focus: 0,
            target: None,
        });
    }

    fn desktop(&self) -> Rect {
        Rect::new(
            self.area.x,
            self.area.y + 1,
            self.area.width,
            self.area.height.saturating_sub(2),
        )
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (i, t) in self.library.targets().iter().enumerate() {
            rows.push(Row::Target(i));
            for j in 0..t.tunnels.len() {
                rows.push(Row::Tunnel(i, j));
            }
        }
        rows
    }

    fn library_window(&self) -> Option<usize> {
        self.windows.iter().position(|w| w.kind == WinKind::Library)
    }

    fn selected_row(&self) -> Option<Row> {
        let w = &self.windows[self.library_window()?];
        self.rows().get(w.sel).copied()
    }

    fn select_row(&mut self, row: Row) {
        if let Some(i) = self.library_window()
            && let Some(pos) = self.rows().iter().position(|r| *r == row)
        {
            self.windows[i].sel = pos;
        }
    }

    fn tunnel_status(&self, key: &TargetKey, t: &Tunnel) -> Option<&TunnelStatus> {
        self.tunnels.get(&TunnelId::of(key, t))
    }

    fn open_window(&mut self, kind: WinKind) {
        if let Some(i) = self.windows.iter().position(|w| w.kind == kind) {
            let w = self.windows.remove(i);
            self.windows.push(w);
            return;
        }
        self.windows.push(Window {
            kind,
            rect: None,
            zoomed: false,
            sel: 0,
            scroll: 0,
        });
    }

    fn win_rect(&self, w: &Window) -> Rect {
        let d = self.desktop();
        if w.zoomed {
            return d;
        }
        if let Some(r) = w.rect {
            return r.intersection(d);
        }
        let log_open = self.windows.iter().any(|x| x.kind == WinKind::Log && x.rect.is_none());
        let log_h = (d.height / 4).clamp(5, 10).min(d.height);
        match w.kind {
            WinKind::Library if log_open => Rect::new(d.x, d.y, d.width, d.height.saturating_sub(log_h)),
            WinKind::Library => d,
            WinKind::Log => Rect::new(d.x, d.bottom().saturating_sub(log_h), d.width, log_h),
            WinKind::Help => tv::centered(d, 64, 26),
        }
    }

    // ---- daemon & library sync ----

    /// Called on every loop turn: daemon events, outside edits of library.toml.
    pub fn tick(&mut self) {
        for u in self.link.poll() {
            match u {
                Update::Snapshot(s) => {
                    self.tunnels = s.tunnels.into_iter().map(|t| (t.id.clone(), t)).collect();
                    self.daemon_library_error = s.library_error;
                }
                Update::Event(DEvent::Tunnel(t)) => {
                    self.tunnels.insert(t.id.clone(), t);
                }
                Update::Event(DEvent::Log { level, message, .. }) => {
                    let prefix = if level == "error" { "ОШИБКА: " } else { "" };
                    self.say(format!("{prefix}{message}"));
                }
                Update::Disconnected => {
                    self.tunnels.clear();
                    self.say("связь с демоном потеряна");
                }
            }
        }
        let m = mtime(&self.library_path);
        if m != self.library_mtime {
            self.library_mtime = m;
            match Library::load(&self.library_path) {
                Ok(l) => {
                    self.library = l;
                    self.say("library.toml изменён снаружи — перечитан");
                    self.notify_daemon();
                }
                Err(e) => {
                    self.say(format!("ОШИБКА: library.toml изменён снаружи и содержит ошибки: {e}"));
                }
            }
            self.clamp_selection();
        }
        if self
            .flash
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(6))
        {
            self.flash = None;
        }
    }

    fn clamp_selection(&mut self) {
        let n = self.rows().len();
        for w in &mut self.windows {
            if w.kind == WinKind::Library {
                w.sel = w.sel.min(n.saturating_sub(1));
            }
        }
    }

    fn notify_daemon(&mut self) {
        if self.link.connected() {
            match self.link.request(Request::Reload, false) {
                Ok(Response::Error { message }) => self.say(format!("ОШИБКА демона: {message}")),
                Err(e) => self.say(format!("ОШИБКА: {e}")),
                _ => {}
            }
        }
    }

    /// Apply an edit to the library and save it. On a conflict with outside
    /// edits nothing is lost: the file stays as the user left it.
    fn edit_library(&mut self, f: impl FnOnce(&mut Library) -> Result<(), LibraryError>) -> Result<(), String> {
        f(&mut self.library).map_err(|e| e.to_string())?;
        match self.library.save() {
            Ok(()) => {
                self.library_mtime = mtime(&self.library_path);
                self.notify_daemon();
                Ok(())
            }
            Err(e @ LibraryError::ChangedOnDisk(_)) => {
                // Drop our change, show theirs.
                if let Ok(l) = Library::load(&self.library_path) {
                    self.library = l;
                    self.library_mtime = mtime(&self.library_path);
                }
                Err(format!("{e}. Файл перечитан, повторите действие."))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    // ---- commands ----

    fn run(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Quit => self.ask_quit(),
            Cmd::ReloadLibrary => match Library::load(&self.library_path) {
                Ok(l) => {
                    self.library = l;
                    self.library_mtime = mtime(&self.library_path);
                    self.clamp_selection();
                    self.say("библиотека перечитана");
                    self.notify_daemon();
                }
                Err(e) => self.alert("Ошибка в библиотеке", &e.to_string()),
            },
            Cmd::ImportHint => self.alert(
                "Импорт из Tynec",
                "Выполните в терминале:\n\n  scomber import-tynec --dry-run\n  scomber import-tynec\n\nScomber перечитает библиотеку сам.",
            ),
            Cmd::NewTarget => self.open_form(FormKind::NewTarget),
            Cmd::NewTunnel => match self.selected_row() {
                Some(Row::Target(i) | Row::Tunnel(i, _)) => {
                    let key = self.library.targets()[i].key.clone();
                    self.open_form(FormKind::NewTunnel(key));
                }
                None => self.say("сначала создайте цель (F7)"),
            },
            Cmd::Edit => match self.selected_row() {
                Some(Row::Target(i)) => {
                    let key = self.library.targets()[i].key.clone();
                    self.open_form(FormKind::EditTarget(key));
                }
                Some(Row::Tunnel(i, j)) => {
                    let t = &self.library.targets()[i];
                    let (key, bind) = (t.key.clone(), t.tunnels[j].bind.clone());
                    self.open_form(FormKind::EditTunnel(key, bind));
                }
                None => {}
            },
            Cmd::Delete => self.ask_delete(),
            Cmd::CopyAddress => {
                if let Some(text) = self.copy_text(false) {
                    self.copy(&text);
                }
            }
            Cmd::CopySshCommand => {
                if let Some(text) = self.copy_text(true) {
                    self.copy(&text);
                }
            }
            Cmd::Toggle => self.toggle(),
            Cmd::Restart => {
                if let Some(Row::Tunnel(i, j)) = self.selected_row() {
                    let t = &self.library.targets()[i];
                    let id = TunnelId::of(&t.key, &t.tunnels[j]);
                    self.daemon(Request::Restart { selector: id.0 }, true);
                }
            }
            Cmd::StopDaemon => self.dialogs.push(Dialog::Ask {
                title: "Остановить демон".into(),
                text: "Все туннели будут закрыты. Остановить демон?".into(),
                buttons: vec![("~О~становить", Choice::StopDaemon), ("Отмена", Choice::Cancel)],
                focus: 1,
                target: None,
            }),
            Cmd::ShowLibrary => self.open_window(WinKind::Library),
            Cmd::ShowLog => self.open_window(WinKind::Log),
            Cmd::NextWindow => {
                if self.windows.len() > 1 {
                    let w = self.windows.remove(0);
                    self.windows.push(w);
                }
            }
            Cmd::Zoom => {
                if let Some(w) = self.windows.last_mut() {
                    w.zoomed = !w.zoomed;
                }
            }
            Cmd::CloseWindow => {
                self.windows.pop();
            }
            Cmd::Help => self.open_window(WinKind::Help),
            Cmd::About => self.alert(
                "О программе",
                &format!(
                    "Scomber {}\nМенеджер SSH-целей, туннелей и сессий.\n\nОснован на идеях Tynec (supporter-1161/tynec).",
                    env!("CARGO_PKG_VERSION")
                ),
            ),
        }
    }

    fn daemon(&mut self, req: Request, autostart: bool) {
        match self.link.request(req, autostart) {
            Ok(Response::Ok { message }) => self.say(message),
            Ok(Response::Error { message }) => {
                self.say(format!("ОШИБКА: {message}"));
            }
            Ok(_) => {}
            Err(e) => self.say(format!("ОШИБКА: {e}")),
        }
    }

    fn toggle(&mut self) {
        match self.selected_row() {
            Some(Row::Tunnel(i, j)) => {
                let t = &self.library.targets()[i];
                let tn = &t.tunnels[j];
                let id = TunnelId::of(&t.key, tn);
                let active = self.tunnel_status(&t.key, tn).is_some_and(|s| s.phase.is_active());
                if active {
                    self.daemon(Request::Down { selector: id.0 }, false);
                } else {
                    self.daemon(Request::Up { selector: id.0 }, true);
                }
            }
            Some(Row::Target(_)) => {
                self.say("сессии к цели появятся на этапе 3a; Space на туннеле — поднять/остановить")
            }
            None => {}
        }
    }

    fn copy_text(&self, command: bool) -> Option<String> {
        let row = self.selected_row()?;
        let (t, tunnel) = match row {
            Row::Target(i) => (&self.library.targets()[i], None),
            Row::Tunnel(i, j) => (&self.library.targets()[i], Some(&self.library.targets()[i].tunnels[j])),
        };
        if !command {
            return Some(t.key.to_string());
        }
        let mut parts = vec!["ssh".to_string()];
        if t.key.port != crate::model::DEFAULT_SSH_PORT {
            parts.push(format!("-p {}", t.key.port));
        }
        for id in &t.identity {
            parts.push(format!("-i {id}"));
        }
        if let Some(j) = &t.jump {
            parts.push(format!("-J {j}"));
        }
        if let Some(tn) = tunnel {
            parts.push("-N".into());
            parts.push(tn.ssh_forward_args().join(" "));
        }
        parts.push(t.key.destination());
        Some(parts.join(" "))
    }

    fn copy(&mut self, text: &str) {
        match self.clipboard.set(text) {
            Ok(()) => self.say(format!("скопировано: {text}")),
            Err(e) => self.say(format!("ОШИБКА: {e}")),
        }
    }

    fn ask_quit(&mut self) {
        let running = self.tunnels.values().filter(|t| t.phase.is_active()).count();
        let text = if running == 0 {
            "Выйти из Scomber?".to_string()
        } else {
            format!(
                "Выйти из Scomber?\n\nРаботающие туннели ({running}) останутся в демоне.\nОстановить их можно отдельной кнопкой."
            )
        };
        let mut buttons = vec![("~В~ыйти", Choice::Quit)];
        if running > 0 {
            buttons.push(("~О~становить всё и выйти", Choice::QuitAndStop));
        }
        buttons.push(("Отмена", Choice::Cancel));
        self.dialogs.push(Dialog::Ask {
            title: "Выход".into(),
            text,
            buttons,
            focus: 0,
            target: None,
        });
    }

    fn ask_delete(&mut self) {
        let Some(row) = self.selected_row() else { return };
        let text = match row {
            Row::Target(i) => {
                let t = &self.library.targets()[i];
                let extra = if t.tunnels.is_empty() {
                    String::new()
                } else {
                    format!("\nВместе с ней — туннелей: {}.", t.tunnels.len())
                };
                format!("Удалить цель {} из библиотеки?{extra}", t.key)
            }
            Row::Tunnel(i, j) => {
                let t = &self.library.targets()[i];
                let tn = &t.tunnels[j];
                let running = self.tunnel_status(&t.key, tn).is_some_and(|s| s.phase.is_active());
                let note = if running {
                    "\nТуннель сейчас работает — он продолжит работу до остановки."
                } else {
                    ""
                };
                format!("Удалить туннель {} у {}?{note}", tn.route(), t.key)
            }
        };
        self.dialogs.push(Dialog::Ask {
            title: "Удаление".into(),
            text,
            buttons: vec![("~У~далить", Choice::Delete), ("Отмена", Choice::Cancel)],
            focus: 1,
            target: Some(row),
        });
    }

    fn open_form(&mut self, kind: FormKind) {
        let (title, fields, focus) = match &kind {
            FormKind::NewTarget => (
                "Новая цель".to_string(),
                target_fields(&Target::new(TargetKey::new("", "", 22)), true),
                0,
            ),
            FormKind::EditTarget(key) => {
                let Some(t) = self.library.target(key) else { return };
                (format!("Цель {key}"), target_fields(t, false), 3)
            }
            FormKind::NewTunnel(key) => (
                format!("Новый туннель для {key}"),
                tunnel_fields(
                    &Tunnel {
                        kind: TunnelKind::Local,
                        bind: Endpoint {
                            host: "127.0.0.1".into(),
                            port: 1,
                        },
                        dest: None,
                        autostart: false,
                        reconnect: true,
                        comment: String::new(),
                        knock: None,
                    },
                    true,
                ),
                1,
            ),
            FormKind::EditTunnel(key, bind) => {
                let Some(t) = self
                    .library
                    .target(key)
                    .and_then(|t| t.tunnels.iter().find(|t| &t.bind == bind))
                else {
                    return;
                };
                (format!("Туннель {} у {key}", t.route()), tunnel_fields(t, false), 5)
            }
        };
        self.dialogs.push(Dialog::Form {
            kind,
            title,
            fields,
            focus,
            error: None,
        });
    }

    /// OK on a form: build, validate, write. Errors stay in the form.
    fn submit_form(&mut self) {
        let Some(Dialog::Form { kind, fields, .. }) = self.dialogs.last().cloned() else {
            return;
        };
        let text = |i: usize| match &fields[i] {
            Field::Input { ed, .. } | Field::Area { ed, .. } => ed.text().trim_end().to_string(),
            _ => String::new(),
        };
        let check = |i: usize| matches!(&fields[i], Field::Check { on: true, .. });
        let choice = |i: usize| match &fields[i] {
            Field::Choice { idx, .. } => *idx,
            _ => 0,
        };
        // One line stays a plain string; several lines become a """…""" block ending in a newline.
        let comment = |i: usize| {
            let c = text(i);
            if c.contains('\n') { format!("{c}\n") } else { c }
        };

        let result: Result<(String, Option<Row>), String> = match &kind {
            FormKind::NewTarget | FormKind::EditTarget(_) => (|| {
                let key: TargetKey = text(0).trim().parse()?;
                let identity: Vec<String> = text(1)
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                let jump = Some(text(2).trim().to_string()).filter(|s| !s.is_empty());
                let mut t = Target::new(key.clone());
                t.identity = identity;
                t.jump = jump;
                t.comment = comment(3);
                match &kind {
                    FormKind::NewTarget => self.edit_library(|l| l.add_target(&t))?,
                    FormKind::EditTarget(old) => {
                        let old = old.clone();
                        self.edit_library(|l| l.update_target(&old, &t))?
                    }
                    _ => unreachable!(),
                }
                let idx = self.library.targets().iter().position(|x| x.key == key);
                Ok((format!("цель {key} сохранена"), idx.map(Row::Target)))
            })(),
            FormKind::NewTunnel(key) | FormKind::EditTunnel(key, _) => (|| {
                let kind_ = [TunnelKind::Local, TunnelKind::Remote, TunnelKind::Socks][choice(0)];
                let default_bind = (kind_ != TunnelKind::Remote).then_some("127.0.0.1");
                let bind = Endpoint::parse(&text(1), default_bind).map_err(|e| format!("Откуда: {e}"))?;
                let dest = if kind_ == TunnelKind::Socks {
                    None
                } else {
                    Some(Endpoint::parse(&text(2), None).map_err(|e| format!("Куда: {e}"))?)
                };
                let knock = match &kind {
                    FormKind::EditTunnel(k, b) => self
                        .library
                        .target(k)
                        .and_then(|t| t.tunnels.iter().find(|t| &t.bind == b))
                        .and_then(|t| t.knock.clone()),
                    _ => None,
                };
                let t = Tunnel {
                    kind: kind_,
                    bind,
                    dest,
                    autostart: check(3),
                    reconnect: check(4),
                    comment: comment(5),
                    knock,
                };
                let key = key.clone();
                match &kind {
                    FormKind::NewTunnel(_) => self.edit_library(|l| l.add_tunnel(&key, &t))?,
                    FormKind::EditTunnel(_, old) => {
                        let old = old.clone();
                        self.edit_library(|l| l.replace_tunnel(&key, &old, &t))?
                    }
                    _ => unreachable!(),
                }
                let row = self.library.targets().iter().position(|x| x.key == key).and_then(|i| {
                    self.library.targets()[i]
                        .tunnels
                        .iter()
                        .position(|x| x.bind == t.bind)
                        .map(|j| Row::Tunnel(i, j))
                });
                Ok((format!("туннель {} сохранён", t.route()), row))
            })(),
        };
        match result {
            Ok((msg, row)) => {
                self.dialogs.pop();
                self.say(msg);
                if let Some(r) = row {
                    self.select_row(r);
                }
            }
            Err(e) => {
                if let Some(Dialog::Form { error, .. }) = self.dialogs.last_mut() {
                    *error = Some(e);
                }
            }
        }
    }

    fn choose(&mut self, choice: Choice) {
        let Some(dialog) = self.dialogs.pop() else { return };
        match choice {
            Choice::Cancel => {}
            Choice::Ok => {
                if matches!(dialog, Dialog::Form { .. }) {
                    self.dialogs.push(dialog);
                    self.submit_form();
                }
            }
            Choice::Quit => self.quit = true,
            Choice::QuitAndStop => {
                self.daemon(Request::Shutdown, false);
                self.quit = true;
            }
            Choice::StopDaemon => {
                self.daemon(Request::Shutdown, false);
                self.tunnels.clear();
            }
            Choice::Delete => {
                let Dialog::Ask { target: Some(row), .. } = dialog else {
                    return;
                };
                let res = match row {
                    Row::Target(i) => {
                        let key = self.library.targets()[i].key.clone();
                        self.edit_library(|l| l.remove_target(&key))
                            .map(|_| format!("цель {key} удалена"))
                    }
                    Row::Tunnel(i, j) => {
                        let t = &self.library.targets()[i];
                        let (key, bind, route) = (t.key.clone(), t.tunnels[j].bind.clone(), t.tunnels[j].route());
                        self.edit_library(|l| l.remove_tunnel(&key, &bind))
                            .map(|_| format!("туннель {route} удалён"))
                    }
                };
                match res {
                    Ok(m) => self.say(m),
                    Err(e) => self.alert("Не удалось удалить", &e),
                }
                self.clamp_selection();
            }
        }
    }

    // ---- input ----

    pub fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Mouse(m) => self.on_mouse(m),
            Event::Paste(s) => self.paste(&s),
            Event::Resize(w, h) => self.area = Rect::new(0, 0, w, h),
            _ => {}
        }
    }

    fn paste(&mut self, s: &str) {
        if let Some(Dialog::Form { fields, focus, .. }) = self.dialogs.last_mut()
            && let Some(ed) = fields.get_mut(*focus).and_then(Field::editor)
        {
            ed.insert(s);
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);

        if !self.dialogs.is_empty() {
            return self.dialog_key(k);
        }
        if let Some(m) = self.menu {
            return self.menu_key(m, k);
        }
        // Global keys.
        match k.code {
            KeyCode::Esc => {
                if self.windows.is_empty() {
                    self.ask_quit();
                } else {
                    self.windows.pop();
                }
                return;
            }
            KeyCode::F(10) => {
                self.menu = Some(MenuState { menu: 0, item: 0 });
                return;
            }
            KeyCode::Char(c) if alt => {
                let l = latin(c);
                if l == 'x' {
                    return self.ask_quit();
                }
                if let Some(d) = c.to_digit(10) {
                    match d {
                        1 => self.run(Cmd::ShowLibrary),
                        2 => self.run(Cmd::ShowLog),
                        _ => {}
                    }
                    return;
                }
                if l == 'c' {
                    return self.run(Cmd::CopySshCommand);
                }
                if let Some(i) = MENUS.iter().position(|m| tv::hotkey(m.title).map(latin) == Some(l)) {
                    self.menu = Some(MenuState { menu: i, item: 0 });
                }
                return;
            }
            KeyCode::F(1) => return self.run(Cmd::Help),
            KeyCode::F(5) => return self.run(Cmd::Zoom),
            KeyCode::F(6) => return self.run(Cmd::NextWindow),
            KeyCode::F(3) if alt => return self.run(Cmd::CloseWindow),
            KeyCode::Char(c) if ctrl && latin(c) == 'l' => return self.run(Cmd::ReloadLibrary),
            _ => {}
        }
        let Some(top) = self.windows.last().map(|w| w.kind) else {
            return;
        };
        match top {
            WinKind::Library => self.library_key(k, ctrl, shift),
            WinKind::Log | WinKind::Help => {
                let len = if top == WinKind::Log {
                    self.log.len()
                } else {
                    help_text().lines().count()
                };
                let w = self.windows.last_mut().expect("top");
                match k.code {
                    KeyCode::Up => w.scroll = w.scroll.saturating_sub(1),
                    KeyCode::Down => w.scroll = (w.scroll + 1).min(len.saturating_sub(1)),
                    KeyCode::PageUp => w.scroll = w.scroll.saturating_sub(10),
                    KeyCode::PageDown => w.scroll = (w.scroll + 10).min(len.saturating_sub(1)),
                    KeyCode::Home => w.scroll = 0,
                    KeyCode::End => w.scroll = len.saturating_sub(1),
                    KeyCode::Char(c) if ctrl && latin(c) == 'c' && top == WinKind::Log => {
                        let text = self.log.join("\n");
                        self.copy(&text);
                    }
                    _ => {}
                }
            }
        }
    }

    fn library_key(&mut self, k: KeyEvent, ctrl: bool, _shift: bool) {
        let n = self.rows().len();
        let page = self
            .windows
            .last()
            .map(|w| self.win_rect(w).height.saturating_sub(10).max(1) as usize)
            .unwrap_or(10);
        let w = self.windows.last_mut().expect("library on top");
        match k.code {
            KeyCode::Up => w.sel = w.sel.saturating_sub(1),
            KeyCode::Down => w.sel = (w.sel + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => w.sel = w.sel.saturating_sub(page),
            KeyCode::PageDown => w.sel = (w.sel + page).min(n.saturating_sub(1)),
            KeyCode::Home => w.sel = 0,
            KeyCode::End => w.sel = n.saturating_sub(1),
            KeyCode::Char(' ') | KeyCode::Enter => self.run(Cmd::Toggle),
            KeyCode::F(4) => self.run(Cmd::Edit),
            KeyCode::F(7) => self.run(Cmd::NewTarget),
            KeyCode::Insert if !ctrl => self.run(Cmd::NewTunnel),
            KeyCode::Insert => self.run(Cmd::CopyAddress),
            KeyCode::Delete => self.run(Cmd::Delete),
            KeyCode::Char(c) if ctrl && latin(c) == 'c' => self.run(Cmd::CopyAddress),
            KeyCode::Char(c) if ctrl && latin(c) == 'r' => self.run(Cmd::Restart),
            _ => {}
        }
    }

    fn menu_key(&mut self, mut m: MenuState, k: KeyEvent) {
        let items = MENUS[m.menu].items;
        let step = |i: usize, d: isize| -> usize {
            let n = items.len() as isize;
            let mut j = i as isize;
            loop {
                j = (j + d).rem_euclid(n);
                if items[j as usize].cmd.is_some() {
                    return j as usize;
                }
            }
        };
        match k.code {
            KeyCode::Esc | KeyCode::F(10) => {
                self.menu = None;
                return;
            }
            KeyCode::Left => {
                m = MenuState {
                    menu: (m.menu + MENUS.len() - 1) % MENUS.len(),
                    item: 0,
                }
            }
            KeyCode::Right => {
                m = MenuState {
                    menu: (m.menu + 1) % MENUS.len(),
                    item: 0,
                }
            }
            KeyCode::Up => m.item = step(m.item, -1),
            KeyCode::Down => m.item = step(m.item, 1),
            KeyCode::Enter => {
                self.menu = None;
                if let Some(cmd) = items[m.item].cmd {
                    self.run(cmd);
                }
                return;
            }
            KeyCode::Char(c) => {
                let l = latin(c);
                if k.modifiers.contains(KeyModifiers::ALT) {
                    if let Some(i) = MENUS.iter().position(|mm| tv::hotkey(mm.title).map(latin) == Some(l)) {
                        m = MenuState { menu: i, item: 0 };
                    }
                } else if let Some(i) = items.iter().position(|it| tv::hotkey(it.label).map(latin) == Some(l)) {
                    self.menu = None;
                    if let Some(cmd) = items[i].cmd {
                        self.run(cmd);
                    }
                    return;
                }
            }
            _ => {}
        }
        self.menu = Some(m);
    }

    fn dialog_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if k.code == KeyCode::Esc {
            self.dialogs.pop();
            return;
        }
        let mut clip_out: Option<String> = None;
        let mut paste_in = false;
        let mut submit: Option<Choice> = None;
        match self.dialogs.last_mut().expect("dialog") {
            Dialog::Ask { buttons, focus, .. } => match k.code {
                KeyCode::Left | KeyCode::BackTab => *focus = (*focus + buttons.len() - 1) % buttons.len(),
                KeyCode::Right | KeyCode::Tab => *focus = (*focus + 1) % buttons.len(),
                KeyCode::Enter | KeyCode::Char(' ') => submit = Some(buttons[*focus].1),
                KeyCode::Char(c) => {
                    let l = latin(c);
                    if let Some(b) = buttons.iter().find(|b| tv::hotkey(b.0).map(latin) == Some(l)) {
                        submit = Some(b.1);
                    }
                }
                _ => {}
            },
            Dialog::Form { fields, focus, .. } => {
                let nf = fields.len();
                let total = nf + FORM_BUTTONS.len();
                let next = |f: usize, d: isize, fields: &Vec<Field>| -> usize {
                    let mut j = f as isize;
                    loop {
                        j = (j + d).rem_euclid(total as isize);
                        let ju = j as usize;
                        if ju >= nf || fields[ju].focusable() {
                            return ju;
                        }
                    }
                };
                let jump = match k.code {
                    KeyCode::Char(c) if alt => fields.iter().position(|f| match f {
                        Field::Input { label, .. } | Field::Area { label, .. } => {
                            tv::hotkey(label).map(latin) == Some(latin(c))
                        }
                        _ => false,
                    }),
                    _ => None,
                };
                if let Some(j) = jump {
                    *focus = j;
                } else if k.code == KeyCode::F(2) || matches!(k.code, KeyCode::Char(c) if alt && latin(c) == 'o') {
                    submit = Some(Choice::Ok);
                } else if k.code == KeyCode::Tab {
                    *focus = next(*focus, 1, fields);
                } else if k.code == KeyCode::BackTab {
                    *focus = next(*focus, -1, fields);
                } else if *focus >= nf {
                    let b = *focus - nf;
                    match k.code {
                        KeyCode::Enter | KeyCode::Char(' ') => submit = Some(FORM_BUTTONS[b].1),
                        KeyCode::Left | KeyCode::Up => *focus = next(*focus, -1, fields),
                        KeyCode::Right | KeyCode::Down => *focus = next(*focus, 1, fields),
                        _ => {}
                    }
                } else {
                    let f = *focus;
                    match &mut fields[f] {
                        Field::Check { on, .. } => match k.code {
                            KeyCode::Char(' ') => *on = !*on,
                            KeyCode::Up => *focus = next(f, -1, fields),
                            KeyCode::Down | KeyCode::Enter => *focus = next(f, 1, fields),
                            _ => {}
                        },
                        Field::Choice { options, idx, .. } => match k.code {
                            KeyCode::Left => *idx = (*idx + options.len() - 1) % options.len(),
                            KeyCode::Right | KeyCode::Char(' ') => *idx = (*idx + 1) % options.len(),
                            KeyCode::Up => *focus = next(f, -1, fields),
                            KeyCode::Down | KeyCode::Enter => *focus = next(f, 1, fields),
                            _ => {}
                        },
                        Field::Input { ed, .. } | Field::Area { ed, .. } => {
                            let multi = ed.multiline;
                            match k.code {
                                KeyCode::Char(c) if ctrl => match latin(c) {
                                    'c' => clip_out = ed.selected_text(),
                                    'x' => clip_out = ed.cut(),
                                    'v' => paste_in = true,
                                    'a' => ed.select_all(),
                                    _ => {}
                                },
                                KeyCode::Char(_) if alt => {}
                                KeyCode::Char(c) => ed.insert(&c.to_string()),
                                KeyCode::Insert if ctrl => clip_out = ed.selected_text(),
                                KeyCode::Insert if shift => paste_in = true,
                                KeyCode::Delete if shift => clip_out = ed.cut(),
                                KeyCode::Backspace => ed.backspace(),
                                KeyCode::Delete => ed.delete(),
                                KeyCode::Left if ctrl => ed.move_cursor(Move::WordLeft, shift),
                                KeyCode::Right if ctrl => ed.move_cursor(Move::WordRight, shift),
                                KeyCode::Left => ed.move_cursor(Move::Left, shift),
                                KeyCode::Right => ed.move_cursor(Move::Right, shift),
                                KeyCode::Home if ctrl => ed.move_cursor(Move::DocStart, shift),
                                KeyCode::End if ctrl => ed.move_cursor(Move::DocEnd, shift),
                                KeyCode::Home => ed.move_cursor(Move::Home, shift),
                                KeyCode::End => ed.move_cursor(Move::End, shift),
                                KeyCode::Up if multi && ed.line_col(ed.cursor()).0 > 0 => {
                                    ed.move_cursor(Move::Up, shift)
                                }
                                KeyCode::Down if multi && ed.line_col(ed.cursor()).0 + 1 < ed.lines().len() => {
                                    ed.move_cursor(Move::Down, shift)
                                }
                                KeyCode::Up => *focus = next(f, -1, fields),
                                KeyCode::Down => *focus = next(f, 1, fields),
                                KeyCode::Enter if multi => ed.insert("\n"),
                                KeyCode::Enter => *focus = next(f, 1, fields),
                                _ => {}
                            }
                        }
                        Field::Note(_) => {}
                    }
                }
            }
        }
        if let Some(text) = clip_out {
            self.copy(&text);
        }
        if paste_in && let Some(text) = self.clipboard.get() {
            self.paste(&text);
        }
        if let Some(c) = submit {
            self.choose(c);
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(Position::new(m.column, m.row)))
            .map(|(r, h)| (*r, *h));
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let double = self
                    .last_click
                    .is_some_and(|(t, x, y)| t.elapsed() < Duration::from_millis(400) && x == m.column && y == m.row);
                self.last_click = Some((Instant::now(), m.column, m.row));
                self.click(hit, m, double);
            }
            MouseEventKind::Down(MouseButton::Middle) => {
                // X11 habit: middle click pastes the primary selection.
                if let Some(text) = self.clipboard.get_primary() {
                    self.paste(&text);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((wi, dx, dy)) = self.drag
                    && wi < self.windows.len()
                {
                    let cur = self.win_rect(&self.windows[wi]);
                    let w = &mut self.windows[wi];
                    w.rect = Some(Rect::new(
                        m.column.saturating_sub(dx),
                        m.row.saturating_sub(dy).max(1),
                        cur.width,
                        cur.height,
                    ));
                }
            }
            MouseEventKind::Up(_) => self.drag = None,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let down = matches!(m.kind, MouseEventKind::ScrollDown);
                let code = if down { KeyCode::Down } else { KeyCode::Up };
                if self.dialogs.is_empty() && self.menu.is_none() {
                    for _ in 0..3 {
                        self.on_key(KeyEvent::new(code, KeyModifiers::NONE));
                    }
                }
            }
            _ => {}
        }
    }

    fn click(&mut self, hit: Option<(Rect, Hit)>, m: MouseEvent, double: bool) {
        let Some((rect, hit)) = hit else {
            self.menu = None;
            return;
        };
        match hit {
            Hit::MenuTitle(i) => {
                self.menu = if self.menu.is_some_and(|s| s.menu == i) {
                    None
                } else {
                    Some(MenuState { menu: i, item: 0 })
                }
            }
            Hit::MenuItem(i) => {
                if let Some(s) = self.menu.take()
                    && let Some(cmd) = MENUS[s.menu].items[i].cmd
                {
                    self.run(cmd);
                }
            }
            _ if self.menu.is_some() => self.menu = None,
            Hit::DlgOutside => {}
            Hit::DlgButton(b) => match self.dialogs.last() {
                Some(Dialog::Ask { buttons, .. }) => {
                    let c = buttons[b].1;
                    self.choose(c);
                }
                Some(Dialog::Form { .. }) => self.choose(FORM_BUTTONS[b].1),
                None => {}
            },
            Hit::DlgField(f) => {
                if let Some(Dialog::Form { fields, focus, .. }) = self.dialogs.last_mut() {
                    *focus = f;
                    let (row, col) = (
                        m.row.saturating_sub(rect.y) as usize,
                        m.column.saturating_sub(rect.x) as usize,
                    );
                    let shift = m.modifiers.contains(KeyModifiers::SHIFT);
                    match &mut fields[f] {
                        Field::Input { ed, .. } | Field::Area { ed, .. } => ed.click(row, col, shift),
                        Field::Check { on, .. } => *on = !*on,
                        Field::Choice { options, idx, .. } => *idx = (*idx + 1) % options.len(),
                        Field::Note(_) => {}
                    }
                }
            }
            _ if !self.dialogs.is_empty() => {}
            Hit::WinClose(i) => {
                self.windows.remove(i);
            }
            Hit::WinZoom(i) => {
                let w = self.windows.remove(i);
                self.windows.push(w);
                self.run(Cmd::Zoom);
            }
            Hit::WinTitle(i) => {
                let w = self.windows.remove(i);
                let wi = self.windows.len();
                if !w.zoomed {
                    let r = self.win_rect(&w);
                    self.drag = Some((wi, m.column.saturating_sub(r.x), m.row.saturating_sub(r.y)));
                }
                self.windows.push(w);
                if double {
                    self.run(Cmd::Zoom);
                }
            }
            Hit::WinBody(i) => {
                let w = self.windows.remove(i);
                self.windows.push(w);
            }
            Hit::ListRow(i, row) => {
                let mut w = self.windows.remove(i);
                w.sel = row;
                self.windows.push(w);
                if double {
                    self.run(Cmd::Toggle);
                }
            }
        }
    }

    // ---- drawing ----

    pub fn draw(&mut self, f: &mut Frame) {
        self.area = f.area();
        self.hits.clear();
        self.cursor = None;
        let buf = f.buffer_mut();
        let area = self.area;
        tv::desktop(buf, area);

        let count = self.windows.len();
        for i in 0..count {
            let active = i + 1 == count && self.dialogs.is_empty();
            self.draw_window(buf, i, active);
        }

        let titles: Vec<&str> = MENUS.iter().map(|m| m.title).collect();
        let spans = tv::menu_bar(buf, area, &titles, self.menu.map(|m| m.menu));
        for (i, (x0, x1)) in spans.iter().enumerate() {
            self.hits.push((Rect::new(*x0, area.y, x1 - x0, 1), Hit::MenuTitle(i)));
        }

        let (note, style) = self.daemon_note();
        let items: &[&str] = match (self.dialogs.last(), self.windows.last().map(|w| w.kind)) {
            (Some(Dialog::Form { .. }), _) => &["~Tab~ Поле", "~F2~ Сохранить", "~Esc~ Отмена", "~Ctrl+C/V/X~ Буфер"],
            (Some(_), _) => &["~Enter~ Выбрать", "~Esc~ Отмена"],
            (None, Some(WinKind::Library)) => &[
                "~F1~ Помощь",
                "~Space~ Вкл/выкл",
                "~F4~ Изменить",
                "~F7~ Цель",
                "~Ins~ Туннель",
                "~Del~ Удалить",
                "~Esc~ Закрыть",
            ],
            _ => &["~F1~ Помощь", "~F10~ Меню", "~Esc~ Закрыть", "~Alt+X~ Выход"],
        };
        let flash = self.flash.as_ref().map(|(m, _)| m.clone());
        match flash {
            Some(m) if self.dialogs.is_empty() => {
                let st = if m.starts_with("ОШИБКА") {
                    tv::pal::DLG_ERROR
                } else {
                    tv::pal::STATUS
                };
                tv::status_line(buf, area, &[], &m, st)
            }
            _ => tv::status_line(buf, area, items, &note, style),
        }

        if let Some(m) = self.menu {
            self.draw_menu(buf, m, spans[m.menu].0);
        }
        let nd = self.dialogs.len();
        for i in 0..nd {
            self.draw_dialog(buf, i, i + 1 == nd);
        }
        if let Some(p) = self.cursor {
            f.set_cursor_position(p);
        }
    }

    fn daemon_note(&self) -> (String, Style) {
        if !self.link.connected() {
            return ("демон не запущен".into(), tv::pal::STATUS);
        }
        let up = self.tunnels.values().filter(|t| t.phase == Phase::Up).count();
        let bad = self
            .tunnels
            .values()
            .filter(|t| matches!(t.phase, Phase::Failed | Phase::Backoff))
            .count();
        let s = if bad > 0 {
            format!("туннелей: {up} работает, {bad} с ошибкой")
        } else {
            format!("туннелей работает: {up}")
        };
        (s, if bad > 0 { tv::pal::DLG_ERROR } else { tv::pal::STATUS })
    }

    fn draw_window(&mut self, buf: &mut ratatui::buffer::Buffer, i: usize, active: bool) {
        let w = self.windows[i].clone();
        let r = self.win_rect(&w);
        if r.width < 12 || r.height < 4 {
            return;
        }
        tv::shadow(buf, r);
        let inner = tv::frame(buf, r, w.title(), FrameKind::Window { active }, Some(w.number()), true);
        self.hits.push((r, Hit::WinBody(i)));
        self.hits.push((Rect::new(r.x, r.y, r.width, 1), Hit::WinTitle(i)));
        if active {
            self.hits.push((Rect::new(r.x + 2, r.y, 3, 1), Hit::WinClose(i)));
            self.hits.push((Rect::new(r.right() - 5, r.y, 3, 1), Hit::WinZoom(i)));
        }
        match w.kind {
            WinKind::Library => self.draw_library(buf, i, inner, active),
            WinKind::Log => {
                let h = inner.height as usize;
                let start = if w.scroll == 0 && self.log.len() > h {
                    self.log.len() - h
                } else {
                    w.scroll.min(self.log.len())
                };
                for (k, line) in self.log.iter().skip(start).take(h).enumerate() {
                    let st = if line.contains("ОШИБКА") {
                        pal::BAD
                    } else {
                        pal::WIN_TEXT
                    };
                    tv::text(
                        buf,
                        inner.x + 1,
                        inner.y + k as u16,
                        line,
                        inner.width.saturating_sub(2),
                        st,
                    );
                }
            }
            WinKind::Help => {
                for (k, line) in help_text()
                    .lines()
                    .skip(w.scroll)
                    .take(inner.height as usize)
                    .enumerate()
                {
                    tv::hot_text(
                        buf,
                        inner.x + 1,
                        inner.y + k as u16,
                        line,
                        inner.width - 2,
                        pal::WIN_TEXT,
                        pal::WIN,
                    );
                }
            }
        }
    }

    fn draw_library(&mut self, buf: &mut ratatui::buffer::Buffer, wi: usize, inner: Rect, active: bool) {
        let rows = self.rows();
        let detail_h: u16 = if inner.height >= 12 {
            (inner.height / 3).clamp(4, 8)
        } else {
            0
        };
        let list_h = inner.height.saturating_sub(detail_h + 1);
        let list = Rect::new(inner.x, inner.y + 1, inner.width, list_h);
        let need = rows
            .iter()
            .map(|r| match *r {
                Row::Target(i) => tv::width(&self.library.targets()[i].key.to_string()) + 2,
                Row::Tunnel(i, j) => tv::width(&self.library.targets()[i].tunnels[j].route()) + 4,
            })
            .max()
            .unwrap_or(20) as u16
            + 1;
        let c1 = need.clamp(20, (inner.width * 55 / 100).max(20));
        let c2 = 22u16.min(inner.width.saturating_sub(c1 + 4));
        let c3x = inner.x + 1 + c1 + c2 + 2;
        // header
        tv::fill(buf, Rect::new(inner.x, inner.y, inner.width, 1), " ", pal::WIN);
        tv::text(buf, inner.x + 1, inner.y, "Цель / туннель", c1, pal::WIN);
        tv::text(buf, inner.x + 2 + c1, inner.y, "Состояние", c2, pal::WIN);
        tv::text(
            buf,
            c3x,
            inner.y,
            "Комментарий",
            inner.right().saturating_sub(c3x),
            pal::WIN,
        );
        tv::fill(buf, list, " ", pal::LIST);

        if rows.is_empty() {
            tv::text(
                buf,
                list.x + 2,
                list.y + 1,
                "Библиотека пуста. F7 — новая цель, или Файл → Импорт из Tynec.",
                list.width.saturating_sub(3),
                pal::LIST,
            );
        }
        let sel = self.windows[wi].sel.min(rows.len().saturating_sub(1));
        let mut scroll = self.windows[wi].scroll;
        if sel < scroll {
            scroll = sel;
        } else if list_h > 0 && sel >= scroll + list_h as usize {
            scroll = sel + 1 - list_h as usize;
        }
        self.windows[wi].scroll = scroll;

        for (k, row) in rows.iter().enumerate().skip(scroll).take(list_h as usize) {
            let y = list.y + (k - scroll) as u16;
            let selected = k == sel;
            let base = if selected {
                if active { pal::LIST_SEL } else { pal::LIST_SEL_OFF }
            } else {
                pal::LIST
            };
            tv::fill(buf, Rect::new(list.x, y, list.width, 1), " ", base);
            self.hits
                .push((Rect::new(list.x, y, list.width, 1), Hit::ListRow(wi, k)));
            let (name, state, state_style, comment) = match *row {
                Row::Target(i) => {
                    let t = &self.library.targets()[i];
                    let up = t
                        .tunnels
                        .iter()
                        .filter(|tn| self.tunnel_status(&t.key, tn).is_some_and(|s| s.phase == Phase::Up))
                        .count();
                    let state = if t.tunnels.is_empty() {
                        String::new()
                    } else {
                        format!("туннелей {}/{}", up, t.tunnels.len())
                    };
                    (format!("▸ {}", t.key), state, base, t.summary().to_string())
                }
                Row::Tunnel(i, j) => {
                    let t = &self.library.targets()[i];
                    let tn = &t.tunnels[j];
                    let last = j + 1 == t.tunnels.len();
                    let (state, st) = state_text(self.tunnel_status(&t.key, tn), selected, base);
                    (
                        format!("  {} {}", if last { "└" } else { "├" }, tn.route()),
                        state,
                        st,
                        crate::model::first_line(&tn.comment).to_string(),
                    )
                }
            };
            tv::text(buf, list.x + 1, y, &name, c1, base);
            tv::text(buf, list.x + 2 + c1, y, &state, c2, state_style);
            tv::text(buf, c3x, y, &comment, list.right().saturating_sub(c3x + 1), base);
        }

        if detail_h > 0 {
            let sep_y = list.bottom();
            tv::fill(buf, Rect::new(inner.x, sep_y, inner.width, 1), "─", pal::WIN_FRAME_OFF);
            let d = Rect::new(inner.x + 1, sep_y + 1, inner.width.saturating_sub(2), detail_h);
            let lines = self.details(rows.get(sel).copied());
            for (k, (line, st)) in lines.iter().take(d.height as usize).enumerate() {
                tv::text(buf, d.x, d.y + k as u16, line, d.width, *st);
            }
        }
    }

    fn details(&self, row: Option<Row>) -> Vec<(String, Style)> {
        let mut out = Vec::new();
        let Some(row) = row else { return out };
        match row {
            Row::Target(i) => {
                let t = &self.library.targets()[i];
                let mut head = t.key.to_string();
                if !t.identity.is_empty() {
                    head += &format!("   ключ: {}", t.identity.join(", "));
                }
                if let Some(j) = &t.jump {
                    head += &format!("   через: {j}");
                }
                if let Some((last, n)) = self
                    .db
                    .as_ref()
                    .and_then(|db| db.usage(&t.key.to_string()).ok().flatten())
                {
                    head += &format!("   использовалась {n} раз, последний {}", fmt_unix(last));
                }
                out.push((head, pal::WIN));
                for l in t.comment.lines() {
                    out.push((l.to_string(), pal::WIN_TEXT));
                }
            }
            Row::Tunnel(i, j) => {
                let t = &self.library.targets()[i];
                let tn = &t.tunnels[j];
                let mut head = format!("{}  {}", t.key, tn.route());
                if tn.knock.is_some() {
                    head += "  knock";
                }
                if tn.autostart {
                    head += "  автозапуск";
                }
                out.push((head, pal::WIN));
                if let Some(s) = self.tunnel_status(&t.key, tn) {
                    let mut l = s.phase.label().to_string();
                    if let Some(a) = &s.auth {
                        l += &format!(", вход: {}", a.describe());
                    }
                    if let Some(p) = s.pid {
                        l += &format!(", PID {p}");
                    }
                    if s.phase == Phase::Up {
                        l += &format!(", {} / {} байт", s.bytes_read, s.bytes_written);
                    }
                    out.push((l, if s.phase == Phase::Up { pal::OK } else { pal::WIN_TEXT }));
                    if let Some(st) = &s.stale {
                        out.push((format!("! {st}"), pal::BUSY));
                    }
                    if let Some(e) = &s.last_error {
                        out.push((format!("! {e}"), pal::BAD));
                    }
                }
                for l in tn.comment.lines() {
                    out.push((l.to_string(), pal::WIN_TEXT));
                }
            }
        }
        out
    }

    fn draw_menu(&mut self, buf: &mut ratatui::buffer::Buffer, m: MenuState, x: u16) {
        let items = MENUS[m.menu].items;
        let lw = items.iter().map(|i| tv::hot_width(i.label)).max().unwrap_or(0) as u16;
        let kw = items.iter().map(|i| tv::width(i.keys)).max().unwrap_or(0) as u16;
        let w = lw + kw + 6;
        let r = Rect::new(x, self.area.y + 1, w, items.len() as u16 + 2);
        tv::shadow(buf, r);
        tv::fill(buf, r, " ", pal::MENU);
        // single frame in menu colours
        for xx in r.x + 1..r.right() - 1 {
            tv::text(buf, xx, r.y, "─", 1, pal::MENU);
            tv::text(buf, xx, r.bottom() - 1, "─", 1, pal::MENU);
        }
        for yy in r.y + 1..r.bottom() - 1 {
            tv::text(buf, r.x, yy, "│", 1, pal::MENU);
            tv::text(buf, r.right() - 1, yy, "│", 1, pal::MENU);
        }
        tv::text(buf, r.x, r.y, "┌", 1, pal::MENU);
        tv::text(buf, r.right() - 1, r.y, "┐", 1, pal::MENU);
        tv::text(buf, r.x, r.bottom() - 1, "└", 1, pal::MENU);
        tv::text(buf, r.right() - 1, r.bottom() - 1, "┘", 1, pal::MENU);
        for (k, it) in items.iter().enumerate() {
            let y = r.y + 1 + k as u16;
            if it.cmd.is_none() {
                tv::text(buf, r.x, y, "├", 1, pal::MENU);
                for xx in r.x + 1..r.right() - 1 {
                    tv::text(buf, xx, y, "─", 1, pal::MENU);
                }
                tv::text(buf, r.right() - 1, y, "┤", 1, pal::MENU);
                continue;
            }
            let (n, h) = if k == m.item {
                (pal::MENU_SEL, pal::MENU_SEL_HOT)
            } else {
                (pal::MENU, pal::MENU_HOT)
            };
            tv::fill(buf, Rect::new(r.x + 1, y, w - 2, 1), " ", n);
            tv::hot_text(buf, r.x + 2, y, it.label, lw, n, h);
            tv::text(buf, r.right() - 2 - tv::width(it.keys) as u16, y, it.keys, kw, n);
            self.hits.push((Rect::new(r.x + 1, y, w - 2, 1), Hit::MenuItem(k)));
        }
    }

    fn draw_dialog(&mut self, buf: &mut ratatui::buffer::Buffer, di: usize, active: bool) {
        let desk = self.desktop();
        let dialog = self.dialogs[di].clone();
        if active {
            // Clicks outside a modal dialog do nothing.
            self.hits.push((self.area, Hit::DlgOutside));
        }
        match dialog {
            Dialog::Ask {
                title,
                text,
                buttons,
                focus,
                ..
            } => {
                let lines: Vec<&str> = text.lines().collect();
                let tw = lines.iter().map(|l| tv::width(l)).max().unwrap_or(0) as u16;
                let bw: u16 = buttons.iter().map(|b| tv::hot_width(b.0) as u16 + 6).sum();
                let w = (tw.max(bw) + 6).max(30).min(desk.width);
                let h = (lines.len() as u16 + 6).min(desk.height);
                let r = tv::centered(desk, w, h);
                tv::shadow(buf, r);
                let inner = tv::frame(buf, r, &title, FrameKind::Dialog, None, false);
                for (k, l) in lines.iter().enumerate() {
                    tv::text(
                        buf,
                        inner.x + 2,
                        inner.y + 1 + k as u16,
                        l,
                        inner.width.saturating_sub(4),
                        pal::DLG,
                    );
                }
                let mut x = inner.x + (inner.width.saturating_sub(bw)) / 2;
                let y = inner.bottom().saturating_sub(2);
                for (k, (label, _)) in buttons.iter().enumerate() {
                    let br = tv::button(buf, x, y, label, k == focus && active);
                    if active {
                        self.hits.push((br, Hit::DlgButton(k)));
                    }
                    x += br.width + 2;
                }
            }
            Dialog::Form {
                title,
                fields,
                focus,
                error,
                ..
            } => {
                let w = 72.min(desk.width);
                let body_h: u16 = fields.iter().map(Field::height).sum();
                let h = (body_h + 6 + u16::from(error.is_some())).min(desk.height);
                let r = tv::centered(desk, w, h);
                tv::shadow(buf, r);
                let inner = tv::frame(buf, r, &title, FrameKind::Dialog, None, false);
                let fw = inner.width.saturating_sub(4);
                let mut y = inner.y + 1;
                for (k, field) in fields.iter().enumerate() {
                    let focused = active && k == focus;
                    let fx = inner.x + 2;
                    match field {
                        Field::Input { label, ed } | Field::Area { label, ed, .. } => {
                            let lstyle = if focused { pal::DLG_LABEL_HOT } else { pal::DLG };
                            tv::hot_text(buf, fx, y, label, fw, lstyle, lstyle.fg(ratatui::style::Color::Red));
                            let height = if let Field::Area { height, .. } = field {
                                *height
                            } else {
                                1
                            };
                            let er = Rect::new(fx, y + 1, fw, height);
                            self.draw_editor(buf, er, ed.clone(), focused, di, k);
                            if active {
                                self.hits.push((er, Hit::DlgField(k)));
                            }
                        }
                        Field::Check { label, on } => {
                            let st = if focused { pal::DLG_LABEL_HOT } else { pal::DLG };
                            tv::text(
                                buf,
                                fx,
                                y,
                                &format!("[{}] {label}", if *on { "X" } else { " " }),
                                fw,
                                st,
                            );
                            if active {
                                self.hits.push((Rect::new(fx, y, fw, 1), Hit::DlgField(k)));
                            }
                        }
                        Field::Choice { label, options, idx } => {
                            let st = if focused { pal::DLG_LABEL_HOT } else { pal::DLG };
                            let mut x = tv::text(buf, fx, y, &format!("{label}: "), fw, st);
                            for (o, opt) in options.iter().enumerate() {
                                let mark = if o == *idx { "(•) " } else { "( ) " };
                                x = tv::text(
                                    buf,
                                    x,
                                    y,
                                    &format!("{mark}{opt}   "),
                                    inner.right().saturating_sub(x),
                                    st,
                                );
                            }
                            if active {
                                self.hits.push((Rect::new(fx, y, fw, 1), Hit::DlgField(k)));
                            }
                        }
                        Field::Note(n) => {
                            tv::text(buf, fx, y, n, fw, pal::DLG);
                        }
                    }
                    y += field.height();
                }
                if let Some(e) = &error {
                    tv::text(buf, inner.x + 2, y, &format!("! {e}"), fw, pal::DLG_ERROR);
                }
                let bw: u16 = FORM_BUTTONS.iter().map(|b| tv::hot_width(b.0) as u16 + 6).sum();
                let mut x = inner.x + inner.width.saturating_sub(bw) / 2;
                let by = inner.bottom().saturating_sub(2);
                for (k, (label, _)) in FORM_BUTTONS.iter().enumerate() {
                    let br = tv::button(buf, x, by, label, active && focus == fields.len() + k);
                    if active {
                        self.hits.push((br, Hit::DlgButton(k)));
                    }
                    x += br.width + 2;
                }
            }
        }
    }

    fn draw_editor(
        &mut self,
        buf: &mut ratatui::buffer::Buffer,
        r: Rect,
        mut ed: Editor,
        focused: bool,
        di: usize,
        fi: usize,
    ) {
        tv::fill(buf, r, " ", pal::INPUT);
        ed.scroll_into_view(r.width.saturating_sub(1) as usize, r.height as usize);
        let sel = ed.selection();
        let mut idx = 0usize;
        for (li, line) in ed.lines().iter().enumerate() {
            let n = line.chars().count();
            if li >= ed.scroll_row && li < ed.scroll_row + r.height as usize {
                let y = r.y + (li - ed.scroll_row) as u16;
                let mut x = r.x;
                for (ci, ch) in line.chars().enumerate().skip(ed.scroll_col) {
                    let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) as u16;
                    if x + cw > r.right() {
                        break;
                    }
                    let gi = idx + ci;
                    let st = if sel.is_some_and(|(a, b)| gi >= a && gi < b) {
                        pal::INPUT_SEL
                    } else {
                        pal::INPUT
                    };
                    x = tv::text(buf, x, y, &ch.to_string(), cw, st);
                }
            }
            idx += n + 1;
        }
        if focused {
            let (l, c) = ed.line_col(ed.cursor());
            let line = ed.lines()[l];
            let prefix: String = line
                .chars()
                .skip(ed.scroll_col)
                .take(c.saturating_sub(ed.scroll_col))
                .collect();
            let x = r.x + tv::width(&prefix) as u16;
            let y = r.y + (l - ed.scroll_row) as u16;
            if x < r.right() && y < r.bottom() {
                self.cursor = Some(Position::new(x, y));
            }
        }
        // Keep the scroll position the drawing computed.
        if let Some(Dialog::Form { fields, .. }) = self.dialogs.get_mut(di)
            && let Some(e) = fields.get_mut(fi).and_then(Field::editor)
        {
            e.scroll_row = ed.scroll_row;
            e.scroll_col = ed.scroll_col;
        }
    }

    // ---- test hooks ----

    #[cfg(test)]
    pub(crate) fn top_dialog_title(&self) -> Option<String> {
        self.dialogs.last().map(|d| match d {
            Dialog::Form { title, .. } | Dialog::Ask { title, .. } => title.clone(),
        })
    }
    #[cfg(test)]
    pub(crate) fn window_count(&self) -> usize {
        self.windows.len()
    }
    #[cfg(test)]
    pub(crate) fn library(&self) -> &Library {
        &self.library
    }
}

fn target_fields(t: &Target, new: bool) -> Vec<Field> {
    let key = if new { String::new() } else { t.key.to_string() };
    vec![
        Field::Input {
            label: "~Ц~ель — user@host или user@host:port",
            ed: Editor::single(&key),
        },
        Field::Input {
            label: "~К~лючи — пути через запятую (необязательно)",
            ed: Editor::single(&t.identity.join(", ")),
        },
        Field::Input {
            label: "~P~roxyJump (необязательно)",
            ed: Editor::single(t.jump.as_deref().unwrap_or("")),
        },
        Field::Area {
            label: "К~о~мментарий — что это, зачем, для чего",
            ed: Editor::multi(t.comment.trim_end()),
            height: 6,
        },
    ]
}

fn tunnel_fields(t: &Tunnel, new: bool) -> Vec<Field> {
    let kind = match t.kind {
        TunnelKind::Local => 0,
        TunnelKind::Remote => 1,
        TunnelKind::Socks => 2,
    };
    let bind = if new { String::new() } else { t.bind.to_string() };
    let mut f = vec![
        Field::Choice {
            label: "Вид",
            options: &["L: порт здесь → там", "R: порт там → здесь", "D: SOCKS"],
            idx: kind,
        },
        Field::Input {
            label: "~О~ткуда (bind) — порт или адрес:порт",
            ed: Editor::single(&bind),
        },
        Field::Input {
            label: "~К~уда (dest) — host:port с точки зрения сервера (для L) / этой машины (для R)",
            ed: Editor::single(t.dest.as_ref().map(|d| d.to_string()).as_deref().unwrap_or("")),
        },
        Field::Check {
            label: "Запускать вместе с демоном",
            on: t.autostart,
        },
        Field::Check {
            label: "Переподключаться при обрыве",
            on: t.reconnect,
        },
        Field::Area {
            label: "К~о~мментарий",
            ed: Editor::multi(t.comment.trim_end()),
            height: 4,
        },
    ];
    if t.knock.is_some() {
        f.push(Field::Note(
            "knock-последовательность сохраняется (правится в library.toml)".into(),
        ));
    }
    f
}

fn state_text(s: Option<&TunnelStatus>, selected: bool, base: Style) -> (String, Style) {
    let Some(s) = s else {
        return ("○ остановлен".into(), base);
    };
    let now = crate::daemon::now();
    let (text, color) = match s.phase {
        Phase::Up => (
            format!("● работает {}", fmt_age(now - s.since)),
            ratatui::style::Color::Green,
        ),
        Phase::Connecting | Phase::Knocking | Phase::Stopping => {
            (format!("◌ {}", s.phase.label()), ratatui::style::Color::Yellow)
        }
        Phase::Backoff => {
            let wait = s.retry_at.map(|r| (r - now).max(0)).unwrap_or(0);
            (format!("↻ повтор через {wait} с"), ratatui::style::Color::Yellow)
        }
        Phase::Failed => ("✗ ошибка".into(), ratatui::style::Color::Red),
        Phase::Stopped => ("○ остановлен".into(), ratatui::style::Color::Black),
    };
    let stale = if s.stale.is_some() { " !" } else { "" };
    let style = if selected { base } else { base.fg(color) };
    (format!("{text}{stale}"), style)
}

fn fmt_age(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 86_400 {
        format!("{}д{}ч", s / 86_400, s % 86_400 / 3600)
    } else {
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    }
}

fn fmt_unix(t: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(t, 0).single() {
        Some(dt) => dt.format("%d.%m.%Y %H:%M").to_string(),
        None => "?".into(),
    }
}

fn chrono_hms() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

fn mtime(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

pub fn help_text() -> &'static str {
    "~Библиотека~
  ↑ ↓ PgUp PgDn       выбор цели или туннеля
  Space, Enter        поднять / остановить туннель
  F4                  изменить цель или туннель, комментарий
  F7                  новая цель        Ins   новый туннель
  Del                 удалить (с подтверждением)
  Ctrl+C, Ctrl+Ins    копировать user@host
  Alt+C               копировать команду ssh
  Ctrl+R              перезапустить туннель

~Окна~
  F10, Alt+буква      меню (работает и в русской раскладке)
  F6                  следующее окно    F5  развернуть
  Alt+1, Alt+2        библиотека, журнал
  Esc                 закрыть окно; на пустом столе — выход
  Alt+X               выход

~Поля ввода~
  Tab, Shift+Tab      следующее / предыдущее поле
  Shift+стрелки       выделение       Ctrl+A  выделить всё
  Ctrl+C / X / V      копировать / вырезать / вставить
  Ctrl+Ins, Shift+Ins копировать / вставить
  Средняя кнопка      вставить выделение X11
  F2                  сохранить         Esc  отмена

Мышь: щелчок выбирает, двойной — вкл/выкл туннель,
заголовок окна можно тянуть, [■] закрыть, [↑] развернуть.
Shift + мышь — выделение средствами терминала."
}
