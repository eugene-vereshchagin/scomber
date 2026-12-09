//! The Turbo Vision style application: desktop, windows, menus, dialogs.
//!
//! Exit is an Esc cascade (the user's design): Esc closes the top dialog,
//! then the top window; on an empty desktop it asks whether to quit.
//! Alt+X asks at once. Ctrl+C/Ctrl+V/Ctrl+X are the clipboard everywhere.

use crate::i18n::Tx;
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
use super::pty::Pty;
use super::sessions::Session;
use super::tv::{self, FrameKind, pal};
use crate::askpass::Prompt;
use crate::db::Db;
use crate::ipc::{Event as DEvent, PromptRequest, Request, Response, TunnelStatus, VaultInfo};
use crate::library::{Library, LibraryError};
use crate::model::{Endpoint, Target, TargetKey, Tunnel, TunnelKind};
use crate::settings::Settings;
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
    ShowVault,
    LockVault,
    ShowConnections,
    ShowAudit,
    ShowCandidates,
    SessionByAddress,
    ShowKeys,
    OpenSession,
    SessionFullTerminal,
    SessionNewWindow,
}

struct MenuItem {
    label: Tx,
    keys: &'static str,
    cmd: Option<Cmd>,
}

const fn item(label: Tx, keys: &'static str, cmd: Cmd) -> MenuItem {
    MenuItem {
        label,
        keys,
        cmd: Some(cmd),
    }
}
const SEP: MenuItem = MenuItem {
    label: tx!("", ""),
    keys: "",
    cmd: None,
};

struct Menu {
    title: Tx,
    items: &'static [MenuItem],
}

static MENUS: &[Menu] = &[
    Menu {
        title: tx!("~Ф~айл", "~F~ile"),
        items: &[
            item(
                tx!("~П~еречитать библиотеку", "~R~eload library"),
                "Ctrl+L",
                Cmd::ReloadLibrary,
            ),
            item(tx!("~И~мпорт из Tynec…", "~I~mport from Tynec…"), "", Cmd::ImportHint),
            SEP,
            item(tx!("~Х~ранилище паролей…", "Password ~v~ault…"), "", Cmd::ShowVault),
            item(tx!("~З~аблокировать хранилище", "~L~ock vault"), "", Cmd::LockVault),
            SEP,
            item(tx!("~В~ыход", "E~x~it"), "Alt+X", Cmd::Quit),
        ],
    },
    Menu {
        title: tx!("~Ц~ели", "~T~argets"),
        items: &[
            item(tx!("~Н~овая цель…", "~N~ew target…"), "F7", Cmd::NewTarget),
            item(tx!("Новый ~т~уннель…", "New t~u~nnel…"), "Ins", Cmd::NewTunnel),
            item(tx!("~И~зменить, комментарий…", "~E~dit, comment…"), "F4", Cmd::Edit),
            item(tx!("~У~далить…", "~D~elete…"), "Del", Cmd::Delete),
            SEP,
            item(
                tx!("~С~ессия в окне", "~S~ession in a window"),
                "Enter",
                Cmd::OpenSession,
            ),
            item(
                tx!("Сессия на ~в~есь терминал", "Session in the ~f~ull terminal"),
                "F8",
                Cmd::SessionFullTerminal,
            ),
            item(
                tx!(
                    "Сессия в ~о~тдельном окне терминала",
                    "Session in a new terminal ~w~indow"
                ),
                "Shift+F8",
                Cmd::SessionNewWindow,
            ),
            item(
                tx!("Сессия по ~а~дресу…", "Session to an ~a~ddress…"),
                "Ctrl+O",
                Cmd::SessionByAddress,
            ),
            SEP,
            item(
                tx!("~К~опировать user@host", "~C~opy user@host"),
                "Ctrl+C",
                Cmd::CopyAddress,
            ),
            item(
                tx!("Копировать команду ~s~sh", "Copy the ss~h~ command"),
                "Alt+C",
                Cmd::CopySshCommand,
            ),
        ],
    },
    Menu {
        title: tx!("~Т~уннели", "T~u~nnels"),
        items: &[
            item(tx!("~П~однять / остановить", "~S~tart / stop"), "Space", Cmd::Toggle),
            item(tx!("П~е~резапустить", "~R~estart"), "Ctrl+R", Cmd::Restart),
            SEP,
            item(
                tx!("~О~становить демон и все туннели", "Stop the ~d~aemon and all tunnels"),
                "",
                Cmd::StopDaemon,
            ),
        ],
    },
    Menu {
        title: tx!("~О~кна", "~W~indows"),
        items: &[
            item(tx!("~Б~иблиотека", "~L~ibrary"), "Alt+1", Cmd::ShowLibrary),
            item(tx!("~Ж~урнал", "~J~ournal"), "Alt+2", Cmd::ShowLog),
            item(tx!("С~о~единения", "~C~onnections"), "Alt+3", Cmd::ShowConnections),
            item(tx!("~Р~евизия", "~A~udit"), "Alt+4", Cmd::ShowAudit),
            item(tx!("~К~андидаты", "Can~d~idates"), "Alt+5", Cmd::ShowCandidates),
            item(tx!("К~л~ючи SSH", "SSH ke~y~s"), "Ctrl+K", Cmd::ShowKeys),
            SEP,
            item(tx!("~С~ледующее", "~N~ext"), "F6", Cmd::NextWindow),
            item(tx!("Разверну~т~ь", "~Z~oom"), "F5", Cmd::Zoom),
            item(tx!("~З~акрыть", "Cl~o~se"), "Esc", Cmd::CloseWindow),
        ],
    },
    Menu {
        title: tx!("~С~правка", "~H~elp"),
        items: &[
            item(tx!("~К~лавиши", "~K~eys"), "F1", Cmd::Help),
            item(tx!("~О~ программе", "~A~bout"), "", Cmd::About),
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
    Vault,
    Connections,
    Audit,
    Candidates,
    Keys,
    /// An interactive session, by `Session::id`.
    Session(u32),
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
    /// The Alt+digit of the window, as shown in its frame.
    fn number(&self) -> Option<u8> {
        match self.kind {
            WinKind::Library => Some(1),
            WinKind::Log => Some(2),
            WinKind::Connections => Some(3),
            WinKind::Audit => Some(4),
            WinKind::Candidates => Some(5),
            WinKind::Help | WinKind::Vault | WinKind::Keys => None,
            WinKind::Session(id) => (id + 5 <= 9).then_some((id + 5) as u8),
        }
    }
    fn title(&self) -> &'static str {
        match self.kind {
            WinKind::Library => t!("Библиотека", "Library"),
            WinKind::Log => t!("Журнал", "Journal"),
            WinKind::Help => t!("Клавиши", "Keys"),
            WinKind::Vault => t!("Хранилище паролей", "Password vault"),
            WinKind::Connections => t!("Соединения", "Connections"),
            WinKind::Audit => t!("Ревизия", "Audit"),
            WinKind::Candidates => t!("Кандидаты", "Candidates"),
            WinKind::Keys => t!("Ключи SSH", "SSH keys"),
            WinKind::Session(_) => t!("Сессия", "Session"),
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
        options: &'static [Tx],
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
    /// ssh asks for a password, passphrase or something else.
    Prompt(Box<PromptRequest>),
    /// Master password: open the vault, or create it.
    Master {
        create: bool,
    },
    ChangeMaster,
    /// A one-off session to an address that is not in the library.
    Address,
    /// Create a key.
    KeyNew,
    /// Install, check or revoke the selected key on a target.
    KeyOp(KeyOp, Box<crate::keys::KeyInfo>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyOp {
    Install,
    Check,
    Revoke,
}

impl KeyOp {
    fn journal_kind(self) -> &'static str {
        match self {
            KeyOp::Install => "copy-id",
            KeyOp::Check => "key-check",
            KeyOp::Revoke => "key-revoke",
        }
    }
}

/// A key operation finished in the background.
struct KeyJob {
    op: Option<KeyOp>,
    target: Option<Target>,
    key: crate::keys::KeyInfo,
    outcome: crate::keys::Outcome,
    started: i64,
    /// The askpass token to hand back to the daemon.
    token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Quit,
    QuitAndStop,
    StopDaemon,
    Delete,
    Cancel,
    Ok,
    CloseSession(u32),
    /// Host key: accept / refuse, by prompt id.
    PromptYes(u64),
    PromptNo(u64),
    /// Remove the vault entry with this index in `App::vault.entries`.
    VaultDelete(usize),
    /// After a successful key check: write the key into the target, maybe forget its password.
    KeyRecord {
        forget_password: bool,
    },
    /// Revoke confirmed.
    KeyRevoke,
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

const TUNNEL_KINDS: &[Tx] = &[
    tx!("L: порт здесь → там", "L: port here → there"),
    tx!("R: порт там → здесь", "R: port there → here"),
    tx!("D: SOCKS", "D: SOCKS"),
];

fn form_buttons() -> [(&'static str, Choice); 2] {
    [("~O~K", Choice::Ok), (t!("Отмена", "Cancel"), Choice::Cancel)]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    MenuTitle(usize),
    MenuItem(usize),
    WinClose(usize),
    WinZoom(usize),
    WinTitle(usize),
    WinBody(usize),
    ListRow(usize, usize),
    /// The screen of a session window (window index).
    SessionScreen(usize),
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
    pub settings: Settings,
    /// Where session logs go (`-E`); `None` keeps ssh's messages on the terminal.
    pub log_dir: Option<PathBuf>,
    sessions: Vec<Session>,
    next_session: u32,
    /// Keys go to the session in the top window. Ctrl+] releases it.
    captured: bool,
    esc_times: Vec<Instant>,
    /// A session to run in the whole terminal; the main loop takes it.
    exec: Option<Exec>,
    /// The screen needs redrawing (session output).
    pub dirty: bool,
    /// Where the top session's screen was drawn.
    session_rect: Option<Rect>,
    /// A mouse press went to the remote program; its drag and release follow.
    mouse_to_remote: bool,
    /// The daemon socket, for the askpass of session windows.
    pub socket: Option<PathBuf>,
    vault: VaultInfo,
    /// An answer waiting for the vault to open, so it can be remembered.
    pending_answer: Option<(u64, zeroize::Zeroizing<String>)>,
    /// Connections outside Scomber, from the daemon's scans.
    foreign: Vec<crate::procscan::Foreign>,
    /// Audit rows and when they were read.
    audit: Option<(Instant, Vec<crate::db::AuditRow>)>,
    /// Audit window: only targets unused for `audit_unused_days`.
    audit_unused_only: bool,
    /// Candidates from the last scan, and a scan running in the background.
    candidates: Vec<crate::candidates::Candidate>,
    candidates_rx: Option<std::sync::mpsc::Receiver<Vec<crate::candidates::Candidate>>>,
    candidate_marks: HashMap<String, crate::db::CandidateMark>,
    /// Candidates window shows hidden ones too.
    candidates_hidden: bool,
    /// The first scan tells how many there are, once.
    candidates_announced: bool,
    /// Where shell history and ~/.ssh are: $HOME, a temporary one in tests.
    home: Option<std::path::PathBuf>,
    /// SSH keys and where each got in (fingerprint, target, times, last).
    keys: Vec<crate::keys::KeyInfo>,
    key_usage: Vec<(String, String, i64, i64)>,
    keys_rx: Option<std::sync::mpsc::Receiver<Vec<crate::keys::KeyInfo>>>,
    key_jobs: Vec<std::sync::mpsc::Receiver<KeyJob>>,
    /// Waiting for an answer: the key to write into a target / to revoke there.
    key_pending: Option<(Target, crate::keys::KeyInfo)>,
}

/// An ssh to run with the real terminal, Scomber suspended meanwhile.
pub struct Exec {
    pub argv: Vec<String>,
    pub target: TargetKey,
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
            settings: Settings::default(),
            log_dir: None,
            sessions: Vec::new(),
            next_session: 1,
            captured: false,
            esc_times: Vec::new(),
            exec: None,
            dirty: true,
            session_rect: None,
            mouse_to_remote: false,
            socket: None,
            vault: VaultInfo::default(),
            pending_answer: None,
            foreign: Vec::new(),
            audit: None,
            audit_unused_only: false,
            candidates: Vec::new(),
            candidates_rx: None,
            candidate_marks: HashMap::new(),
            candidates_hidden: false,
            candidates_announced: false,
            home: if cfg!(test) {
                None
            } else {
                std::env::var_os("HOME").map(std::path::PathBuf::from)
            },
            keys: Vec::new(),
            key_usage: Vec::new(),
            keys_rx: None,
            key_jobs: Vec::new(),
            key_pending: None,
        };
        app.open_window(WinKind::Log);
        app.open_window(WinKind::Library);
        if let Some(e) = err {
            app.say(tf!("ОШИБКА: {e}", "ERROR: {e}"));
            app.alert(t!("Библиотека не загружена", "Library not loaded"), &e.to_string());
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
            WinKind::Help => tv::centered(d, 72, d.height),
            WinKind::Vault => tv::centered(d, 84, 18),
            WinKind::Connections | WinKind::Audit | WinKind::Candidates | WinKind::Keys => Rect::new(
                d.x,
                d.y,
                d.width,
                d.height.saturating_sub(if log_open { log_h } else { 0 }),
            ),
            WinKind::Session(_) => Rect::new(
                d.x,
                d.y,
                d.width,
                d.height.saturating_sub(if log_open { log_h } else { 0 }),
            ),
        }
    }

    // ---- daemon & library sync ----

    /// Called on every loop turn: daemon events, outside edits of library.toml.
    pub fn tick(&mut self) {
        if let Some(rx) = &self.candidates_rx
            && let Ok(found) = rx.try_recv()
        {
            self.candidates_rx = None;
            self.candidates = found;
            self.dirty = true;
            if !self.candidates_announced {
                self.candidates_announced = true;
                let n = self.visible_candidates().len();
                if n > 0 {
                    self.say(tf!(
                        "адресов, которых нет в библиотеке: {n} — Окна → Кандидаты (Alt+5)",
                        "addresses not in the library: {n} — Windows → Candidates (Alt+5)"
                    ));
                }
            }
        }
        if let Some(rx) = &self.keys_rx
            && let Ok(keys) = rx.try_recv()
        {
            self.keys_rx = None;
            self.keys = keys;
            self.dirty = true;
        }
        let mut done = Vec::new();
        self.key_jobs.retain(|rx| match rx.try_recv() {
            Ok(job) => {
                done.push(job);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for job in done {
            self.key_job_done(job);
        }
        let mut said = Vec::new();
        for s in &mut self.sessions {
            said.extend(s.poll(self.db.as_ref()));
            if s.pty.take_dirty() {
                self.dirty = true;
            }
        }
        for m in said {
            self.say(m);
        }
        for u in self.link.poll() {
            self.dirty = true;
            match u {
                Update::Snapshot(s) => {
                    self.foreign = s.foreign;
                    self.tunnels = s.tunnels.into_iter().map(|t| (t.id.clone(), t)).collect();
                    self.daemon_library_error = s.library_error;
                }
                Update::Event(DEvent::Tunnel(t)) => {
                    self.tunnels.insert(t.id.clone(), t);
                }
                Update::Event(DEvent::Log { level, message, .. }) => {
                    let prefix = if level == "error" {
                        t!("ОШИБКА: ", "ERROR: ")
                    } else {
                        ""
                    };
                    self.say(format!("{prefix}{message}"));
                }
                Update::Event(DEvent::Prompt(p)) => self.open_prompt(p),
                Update::Event(DEvent::PromptDone { id }) => {
                    self.dialogs.retain(|d| prompt_id(d) != Some(id));
                    if self.pending_answer.as_ref().is_some_and(|(pid, _)| *pid == id) {
                        self.pending_answer = None;
                        self.dialogs.retain(|d| {
                            !matches!(
                                d,
                                Dialog::Form {
                                    kind: FormKind::Master { .. },
                                    ..
                                }
                            )
                        });
                    }
                }
                Update::Event(DEvent::Answered { token, source }) => {
                    if let Some(s) = self
                        .sessions
                        .iter()
                        .find(|s| s.token.as_deref() == Some(token.as_str()))
                    {
                        s.set_password_from(self.db.as_ref(), &source);
                    }
                }
                Update::Event(DEvent::Vault(v)) => self.vault = v,
                Update::Event(DEvent::Foreign { connections }) => self.foreign = connections,
                Update::Disconnected => {
                    self.tunnels.clear();
                    self.vault = VaultInfo::default();
                    self.say(t!("связь с демоном потеряна", "lost the daemon connection"));
                }
            }
        }
        let m = mtime(&self.library_path);
        if m != self.library_mtime {
            self.library_mtime = m;
            match Library::load(&self.library_path) {
                Ok(l) => {
                    self.library = l;
                    self.say(t!(
                        "library.toml изменён снаружи — перечитан",
                        "library.toml changed outside — reloaded"
                    ));
                    self.notify_daemon();
                }
                Err(e) => {
                    self.say(tf!(
                        "ОШИБКА: library.toml изменён снаружи и содержит ошибки: {e}",
                        "ERROR: library.toml changed outside and has errors: {e}"
                    ));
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
                Ok(Response::Error { message }) => self.say(tf!("ОШИБКА демона: {message}", "DAEMON ERROR: {message}")),
                Err(e) => self.say(tf!("ОШИБКА: {e}", "ERROR: {e}")),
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
                Err(tf!(
                    "{e}. Файл перечитан, повторите действие.",
                    "{e}. The file was reloaded, try again."
                ))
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
                    self.say(t!("библиотека перечитана", "library reloaded"));
                    self.notify_daemon();
                }
                Err(e) => self.alert(t!("Ошибка в библиотеке", "Library error"), &e.to_string()),
            },
            Cmd::ImportHint => self.alert(
                t!("Импорт из Tynec", "Import from Tynec"),
                t!("Выполните в терминале:\n\n  scomber import-tynec --dry-run\n  scomber import-tynec\n\nScomber перечитает библиотеку сам.", "Run in a terminal:\n\n  scomber import-tynec --dry-run\n  scomber import-tynec\n\nScomber reloads the library by itself."),
            ),
            Cmd::NewTarget => self.open_form(FormKind::NewTarget),
            Cmd::NewTunnel => match self.selected_row() {
                Some(Row::Target(i) | Row::Tunnel(i, _)) => {
                    let key = self.library.targets()[i].key.clone();
                    self.open_form(FormKind::NewTunnel(key));
                }
                None => self.say(t!("сначала создайте цель (F7)", "create a target first (F7)")),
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
                title: t!("Остановить демон", "Stop the daemon").into(),
                text: t!("Все туннели будут закрыты. Остановить демон?", "All tunnels will be closed. Stop the daemon?").into(),
                buttons: vec![(t!("~О~становить", "~S~top"), Choice::StopDaemon), (t!("Отмена", "Cancel"), Choice::Cancel)],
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
                // A session reached with F6 waits for Enter, so F6 can go on cycling.
                self.captured = false;
            }
            Cmd::Zoom => {
                if let Some(w) = self.windows.last_mut() {
                    w.zoomed = !w.zoomed;
                }
            }
            Cmd::CloseWindow => {
                if !self.windows.is_empty() {
                    self.request_close_window(self.windows.len() - 1);
                }
            }
            Cmd::Help => self.open_window(WinKind::Help),
            Cmd::OpenSession => self.open_session(),
            Cmd::ShowConnections => {
                // Only the daemon watches /proc: start it so foreign connections show up.
                if !self.link.connected()
                    && self.settings.scan_interval_secs > 0
                    && let Err(e) = self.link.request(Request::Status, true)
                {
                    self.say(tf!("демон не запущен: {e}", "the daemon is not running: {e}"));
                }
                self.open_window(WinKind::Connections);
            }
            Cmd::ShowCandidates => {
                self.scan_candidates();
                self.open_window(WinKind::Candidates);
            }
            Cmd::SessionByAddress => self.open_form(FormKind::Address),
            Cmd::ShowKeys => {
                self.load_keys();
                self.open_window(WinKind::Keys);
            }
            Cmd::ShowAudit => {
                self.audit = None;
                self.open_window(WinKind::Audit);
            }
            Cmd::ShowVault => {
                self.open_window(WinKind::Vault);
                if let Ok(Response::Vault(v)) = self.link.request(Request::VaultStatus, true) {
                    self.vault = v;
                }
            }
            Cmd::LockVault => self.daemon(Request::VaultLock, false),
            Cmd::SessionFullTerminal => {
                if let Some(t) = self.selected_target() {
                    self.exec = Some(Exec { argv: self.ssh_argv(&t, None), target: t.key.clone() });
                }
            }
            Cmd::SessionNewWindow => self.session_new_window(),
            Cmd::About => self.alert(
                t!("О программе", "About"),
                &tf!("Scomber {}\nМенеджер SSH-целей, туннелей и сессий.\n\nОснован на идеях Tynec (supporter-1161/tynec).", "Scomber {}\nSSH targets, tunnels and sessions manager.\n\nBased on the ideas of Tynec (supporter-1161/tynec).",
                    env!("CARGO_PKG_VERSION")
                ),
            ),
        }
    }

    fn daemon(&mut self, req: Request, autostart: bool) {
        match self.link.request(req, autostart) {
            Ok(Response::Ok { message }) => self.say(message),
            Ok(Response::Error { message }) => {
                self.say(tf!("ОШИБКА: {message}", "ERROR: {message}"));
            }
            Ok(_) => {}
            Err(e) => self.say(tf!("ОШИБКА: {e}", "ERROR: {e}")),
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
            Some(Row::Target(_)) => self.run(Cmd::OpenSession),
            None => {}
        }
    }

    fn selected_target(&self) -> Option<Target> {
        match self.selected_row()? {
            Row::Target(i) | Row::Tunnel(i, _) => Some(self.library.targets()[i].clone()),
        }
    }

    fn ssh_argv(&self, t: &Target, log: Option<&std::path::Path>) -> Vec<String> {
        let mut argv = vec![self.settings.ssh_program.clone()];
        argv.extend(crate::session::ssh_args(t, &self.settings, log));
        argv
    }

    /// Open a session window to the selected target.
    fn open_session(&mut self) {
        let Some(t) = self.selected_target() else {
            return self.say(t!(
                "сначала создайте цель (F7) или откройте сессию по адресу (Ctrl+O)",
                "create a target first (F7) or open a session to an address (Ctrl+O)"
            ));
        };
        self.open_session_for(t);
    }

    /// A one-off address goes to the candidates, under the key ssh will really use.
    fn remember_address(&mut self, key: &TargetKey) {
        if self.library.target(key).is_some() {
            return;
        }
        let parsed = crate::procscan::Parsed {
            kind: crate::procscan::Kind::Shell,
            destination: format!("{}@{}", key.user, key.host),
            resolve_args: vec!["-p".into(), key.port.to_string()],
            identity: Vec::new(),
            control: false,
        };
        let resolved = crate::procscan::resolve(&self.settings.ssh_program, &parsed)
            .map(|r| TargetKey::new(r.user, r.host, r.port).to_string())
            .unwrap_or_else(|| key.to_string());
        if let Some(db) = &self.db {
            let _ = db.candidate_seen(&resolved, "scomber", crate::daemon::now());
        }
    }

    fn open_session_for(&mut self, t: Target) {
        let id = self.next_session;
        self.next_session += 1;
        let log = self.log_dir.as_ref().map(|d| {
            let _ = crate::fsutil::ensure_private_dir(d);
            d.join(format!("session-{}-{id}.log", std::process::id()))
        });
        let argv = self.ssh_argv(&t, log.as_deref());
        // Size of the window's inside; corrected on the first draw.
        let d = self.desktop();
        let (rows, cols) = (d.height.saturating_sub(2).max(1), d.width.saturating_sub(2).max(1));
        // Passwords and host keys through the daemon, like tunnels. Without a daemon ssh asks in the window.
        let token = match &self.socket {
            Some(sock) => match self.link.request(
                Request::NewToken {
                    target: t.key.to_string(),
                },
                true,
            ) {
                Ok(Response::Ok { message }) => Some((message, sock.clone())),
                _ => None,
            },
            None => None,
        };
        let env = token
            .as_ref()
            .map(|(tok, sock)| crate::askpass::env(tok, sock))
            .unwrap_or_default();
        match Pty::spawn(&argv, &env, rows, cols, self.settings.session_scrollback) {
            Ok(pty) => {
                self.say(tf!("{}: сессия открыта", "{}: session opened", t.key));
                let mut s = Session::new(id, t.key.clone(), pty, log, self.db.as_ref());
                s.token = token.map(|(tok, _)| tok);
                self.sessions.push(s);
                self.windows.push(Window {
                    kind: WinKind::Session(id),
                    rect: None,
                    zoomed: false,
                    sel: 0,
                    scroll: 0,
                });
                self.captured = true;
            }
            Err(e) => self.alert(t!("Сессия не открылась", "The session did not open"), &format!("{e:#}")),
        }
    }

    pub fn take_exec(&mut self) -> Option<Exec> {
        self.exec.take()
    }

    /// The main loop ran an [`Exec`]: journal it.
    pub fn exec_finished(&mut self, target: &TargetKey, pid: Option<u32>, started: i64, result: Result<i32, String>) {
        let reason = match &result {
            Ok(0) => t!("сессия завершена", "session ended").to_string(),
            Ok(255) => t!("ошибка ssh (код 255)", "ssh error (code 255)").to_string(),
            Ok(c) => tf!("сессия завершена с кодом {c}", "session ended with code {c}"),
            Err(e) => tf!("не удалось запустить ssh: {e}", "cannot start ssh: {e}"),
        };
        if let Some(db) = &self.db
            && let Ok(row) = db.session_open(&target.to_string(), "shell", pid, started)
        {
            let _ = db.session_close(row, crate::daemon::now(), &reason, !matches!(result, Ok(0)));
        }
        self.say(format!("{target}: {reason}"));
        self.dirty = true;
    }

    fn session_new_window(&mut self) {
        let Some(t) = self.selected_target() else { return };
        let argv = self.ssh_argv(&t, None);
        let Some(cmd) = crate::session::terminal_command(&self.settings, &argv) else {
            return self.alert(
                t!("Нет эмулятора терминала", "No terminal emulator"),
                t!("Не найден ни один эмулятор терминала.\nУкажите его в settings.toml, например:\n\n  terminal = [\"konsole\", \"-e\"]", "No terminal emulator found.\nSet one in settings.toml, for example:\n\n  terminal = [\"konsole\", \"-e\"]"),
            );
        };
        let mut c = std::process::Command::new(&cmd[0]);
        c.args(&cmd[1..])
            .env("SCOMBER_OWN", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        match c.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                self.say(tf!(
                    "{}: сессия в новом окне ({})",
                    "{}: session in a new window ({})",
                    t.key,
                    cmd[0]
                ));
                let db_path = self.db.as_ref().and_then(|db| db.conn().path().map(PathBuf::from));
                let key = t.key.to_string();
                let started = crate::daemon::now();
                // Journal from a thread: the window lives on its own.
                std::thread::spawn(move || {
                    let db = db_path.and_then(|p| Db::open(&p).ok());
                    let row = db
                        .as_ref()
                        .and_then(|db| db.session_open(&key, "shell", Some(pid), started).ok());
                    let reason = match child.wait() {
                        Ok(st) if st.success() => t!("окно терминала закрыто", "terminal window closed").to_string(),
                        Ok(st) => tf!(
                            "окно терминала закрыто, код {}",
                            "terminal window closed, code {}",
                            st.code().unwrap_or(-1)
                        ),
                        Err(e) => e.to_string(),
                    };
                    if let (Some(db), Some(row)) = (db, row) {
                        let _ = db.session_close(row, crate::daemon::now(), &reason, false);
                    }
                });
            }
            Err(e) => self.alert(
                t!("Не удалось открыть терминал", "Cannot open a terminal"),
                &format!("{}: {e}", cmd.join(" ")),
            ),
        }
    }

    fn session_index(&self, id: u32) -> Option<usize> {
        self.sessions.iter().position(|s| s.id == id)
    }

    fn top_session(&self) -> Option<usize> {
        match self.windows.last()?.kind {
            WinKind::Session(id) => self.session_index(id),
            _ => None,
        }
    }

    fn close_session_window(&mut self, id: u32) {
        if let Some(i) = self.session_index(id) {
            let mut s = self.sessions.remove(i);
            s.close(self.db.as_ref(), t!("окно закрыто", "window closed"));
            if let Some(token) = s.token.take() {
                let _ = self.link.request(Request::DropToken { token }, false);
            }
        }
        self.windows.retain(|w| w.kind != WinKind::Session(id));
    }

    /// Esc/close on a session window: ask first while it is alive.
    fn request_close_window(&mut self, wi: usize) {
        match self.windows[wi].kind {
            WinKind::Session(id) => match self.session_index(id) {
                Some(si) if self.sessions[si].alive() => {
                    let key = self.sessions[si].target.clone();
                    self.dialogs.push(Dialog::Ask {
                        title: t!("Закрыть сессию", "Close the session").into(),
                        text: tf!(
                            "Сессия {key} ещё работает.\nЗакрыть её?",
                            "Session {key} is still running.\nClose it?"
                        ),
                        buttons: vec![
                            (t!("~З~акрыть", "Cl~o~se"), Choice::CloseSession(id)),
                            (t!("Отмена", "Cancel"), Choice::Cancel),
                        ],
                        focus: 1,
                        target: None,
                    });
                }
                _ => self.close_session_window(id),
            },
            _ => {
                self.windows.remove(wi);
            }
        }
    }

    /// Keys while a session window has the keyboard.
    fn session_key(&mut self, si: usize, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        // The way out: Ctrl+] (Konsole and others send it as Ctrl+5), Ctrl+Esc where the terminal tells it apart.
        let release = match k.code {
            KeyCode::Char(']') | KeyCode::Char('5') | KeyCode::Char('ъ') if ctrl => true,
            KeyCode::Esc if ctrl => true,
            _ => false,
        };
        if release {
            self.captured = false;
            self.say(t!(
                "сессия отпущена: Enter — вернуться, Esc — закрыть, F6 — другое окно",
                "session released: Enter returns, Esc closes, F6 another window"
            ));
            return;
        }
        if k.code == KeyCode::Esc && self.settings.session_triple_esc {
            let now = Instant::now();
            self.esc_times
                .retain(|t| now.duration_since(*t) < Duration::from_millis(500));
            self.esc_times.push(now);
            if self.esc_times.len() >= 3 {
                self.esc_times.clear();
                self.captured = false;
                self.say(t!("сессия отпущена (Esc Esc Esc)", "session released (Esc Esc Esc)"));
                return;
            }
        }
        let s = &mut self.sessions[si];
        if !s.alive() {
            if matches!(k.code, KeyCode::Esc | KeyCode::Enter) {
                let id = s.id;
                self.close_session_window(id);
            }
            return;
        }
        match k.code {
            // Windows Terminal habit: Ctrl+C copies when something is selected, else it is ^C.
            KeyCode::Char(c) if ctrl && latin(c) == 'c' && (s.sel.is_some() || shift) => {
                if let Some(text) = s.selected_text() {
                    s.sel = None;
                    self.copy(&text);
                }
            }
            KeyCode::Char(c) if ctrl && latin(c) == 'v' => self.paste_clipboard(),
            KeyCode::Insert if shift => self.paste_clipboard(),
            KeyCode::Insert if ctrl => {
                if let Some(text) = s.selected_text() {
                    self.copy(&text);
                }
            }
            KeyCode::PageUp if shift => s.scroll(10),
            KeyCode::PageDown if shift => s.scroll(-10),
            _ => {
                let app_cursor = s.pty.screen().screen().application_cursor();
                if let Some(bytes) = super::termkeys::encode_key(k, app_cursor) {
                    if s.scrolled() > 0 {
                        s.scroll(-(s.scrolled() as isize));
                    }
                    s.sel = None;
                    s.pty.write(&bytes);
                }
            }
        }
    }

    fn paste_clipboard(&mut self) {
        if let Some(text) = self.clipboard.get() {
            self.paste(&text);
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
            Ok(()) => self.say(tf!("скопировано: {text}", "copied: {text}")),
            Err(e) => self.say(tf!("ОШИБКА: {e}", "ERROR: {e}")),
        }
    }

    fn ask_quit(&mut self) {
        let running = self.tunnels.values().filter(|t| t.phase.is_active()).count();
        let live = self.sessions.iter().filter(|s| s.alive()).count();
        let mut text = t!("Выйти из Scomber?", "Quit Scomber?").to_string();
        if live > 0 || running > 0 {
            text.push('\n');
        }
        if live > 0 {
            text += &tf!(
                "\nОткрытые сессии ({live}) будут закрыты.",
                "\nOpen sessions ({live}) will be closed."
            );
        }
        if running > 0 {
            text += &tf!(
                "\nРаботающие туннели ({running}) останутся в демоне.\nОстановить их можно отдельной кнопкой.",
                "\nRunning tunnels ({running}) stay in the daemon.\nA separate button stops them."
            );
        }
        let mut buttons = vec![(t!("~В~ыйти", "~Q~uit"), Choice::Quit)];
        if running > 0 {
            buttons.push((
                t!("~О~становить всё и выйти", "~S~top all and quit"),
                Choice::QuitAndStop,
            ));
        }
        buttons.push((t!("Отмена", "Cancel"), Choice::Cancel));
        self.dialogs.push(Dialog::Ask {
            title: t!("Выход", "Quit").into(),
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
                    tf!(
                        "\nВместе с ней — туннелей: {}.",
                        "\nTogether with its {} tunnels.",
                        t.tunnels.len()
                    )
                };
                tf!(
                    "Удалить цель {} из библиотеки?{extra}",
                    "Delete target {} from the library?{extra}",
                    t.key
                )
            }
            Row::Tunnel(i, j) => {
                let t = &self.library.targets()[i];
                let tn = &t.tunnels[j];
                let running = self.tunnel_status(&t.key, tn).is_some_and(|s| s.phase.is_active());
                let note = if running {
                    t!(
                        "\nТуннель сейчас работает — он продолжит работу до остановки.",
                        "\nThe tunnel is running now — it keeps running until stopped."
                    )
                } else {
                    ""
                };
                tf!(
                    "Удалить туннель {} у {}?{note}",
                    "Delete tunnel {} of {}?{note}",
                    tn.route(),
                    t.key
                )
            }
        };
        self.dialogs.push(Dialog::Ask {
            title: t!("Удаление", "Delete").into(),
            text,
            buttons: vec![
                (t!("~У~далить", "~D~elete"), Choice::Delete),
                (t!("Отмена", "Cancel"), Choice::Cancel),
            ],
            focus: 1,
            target: Some(row),
        });
    }

    fn open_form(&mut self, kind: FormKind) {
        let (title, fields, focus) = match &kind {
            FormKind::Prompt(_) | FormKind::Master { .. } => return,
            FormKind::ChangeMaster => (
                t!("Сменить мастер-пароль", "Change the master password").to_string(),
                vec![
                    Field::Input {
                        label: t!("~Т~екущий мастер-пароль", "~C~urrent master password"),
                        ed: Editor::secret(),
                    },
                    Field::Input {
                        label: t!("~Н~овый", "~N~ew"),
                        ed: Editor::secret(),
                    },
                    Field::Input {
                        label: t!("~П~овторите новый", "~R~epeat the new one"),
                        ed: Editor::secret(),
                    },
                ],
                0,
            ),
            FormKind::KeyNew => {
                let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
                let user = std::env::var("USER").unwrap_or_default();
                let mut file = Editor::default();
                let base = "~/.ssh/id_ed25519_scomber";
                let mut name = base.to_string();
                let mut n = 2;
                while crate::paths::expand_tilde(&name).exists() {
                    name = format!("{base}{n}");
                    n += 1;
                }
                file.set_text(&name);
                let mut comment = Editor::default();
                comment.set_text(&format!("{user}@{}", host.trim()));
                (
                    t!("Новый ключ ed25519", "New ed25519 key").to_string(),
                    vec![
                        Field::Input {
                            label: t!("~Ф~айл", "~F~ile"),
                            ed: file,
                        },
                        Field::Input {
                            label: t!("~К~омментарий", "~C~omment"),
                            ed: comment,
                        },
                        Field::Input {
                            label: t!("~П~арольная фраза (можно пустую)", "~P~assphrase (may be empty)"),
                            ed: Editor::secret(),
                        },
                        Field::Input {
                            label: t!("~П~овторите", "~R~epeat"),
                            ed: Editor::secret(),
                        },
                    ],
                    0,
                )
            }
            FormKind::KeyOp(op, key) => {
                let mut target = Editor::default();
                if let Some(t) = self.selected_target() {
                    target.set_text(&t.key.to_string());
                }
                let name = key.name();
                let (title, note) = match op {
                    KeyOp::Install => (
                        tf!("Установить ключ {name}", "Install key {name}"),
                        t!(
                            "Ключ добавится в ~/.ssh/authorized_keys цели. Войти нужно тем, что работает сейчас (пароль, другой ключ).",
                            "The key is added to the target's ~/.ssh/authorized_keys. Log in with what works now (a password, another key)."
                        ),
                    ),
                    KeyOp::Check => (
                        tf!("Проверить ключ {name}", "Check key {name}"),
                        t!(
                            "Вход только этим ключом: без agent, без других ключей и паролей.",
                            "Logs in with this key alone: no agent, no other keys or passwords."
                        ),
                    ),
                    KeyOp::Revoke => (
                        tf!("Отозвать ключ {name}", "Revoke key {name}"),
                        t!(
                            "Строки с этим ключом уберутся из ~/.ssh/authorized_keys цели.",
                            "Lines with this key are removed from the target's ~/.ssh/authorized_keys."
                        ),
                    ),
                };
                (
                    title,
                    vec![
                        Field::Input {
                            label: t!("~Ц~ель — user@host[:port]", "~T~arget — user@host[:port]"),
                            ed: target,
                        },
                        Field::Note(note.into()),
                    ],
                    0,
                )
            }
            FormKind::Address => (
                t!("Сессия по адресу", "Session to an address").to_string(),
                vec![
                    Field::Input {
                        label: t!(
                            "~А~дрес — user@host или user@host:port",
                            "~A~ddress — user@host or user@host:port"
                        ),
                        ed: Editor::default(),
                    },
                    Field::Note(
                        t!(
                            "В библиотеку не добавляется; адрес останется в Кандидатах (Alt+5).",
                            "Not added to the library; the address stays in Candidates (Alt+5)."
                        )
                        .into(),
                    ),
                ],
                0,
            ),
            FormKind::NewTarget => (
                t!("Новая цель", "New target").to_string(),
                target_fields(&Target::new(TargetKey::new("", "", 22)), true),
                0,
            ),
            FormKind::EditTarget(key) => {
                let Some(t) = self.library.target(key) else { return };
                (tf!("Цель {key}", "Target {key}"), target_fields(t, false), 3)
            }
            FormKind::NewTunnel(key) => (
                tf!("Новый туннель для {key}", "New tunnel for {key}"),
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
                (
                    tf!("Туннель {} у {key}", "Tunnel {} of {key}", t.route()),
                    tunnel_fields(t, false),
                    5,
                )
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
        let secret = |i: usize| match &fields[i] {
            Field::Input { ed, .. } => zeroize::Zeroizing::new(ed.text().to_string()),
            _ => zeroize::Zeroizing::new(String::new()),
        };
        let set_error = |app: &mut Self, e: String| {
            if let Some(Dialog::Form { error, .. }) = app.dialogs.last_mut() {
                *error = Some(e);
            }
        };
        match &kind {
            FormKind::Prompt(p) => {
                let input = fields
                    .iter()
                    .position(|f| matches!(f, Field::Input { .. }))
                    .expect("input");
                let value = secret(input);
                let remember = fields.iter().any(|f| matches!(f, Field::Check { on: true, .. }));
                self.dialogs.pop();
                if remember && !self.vault.unlocked {
                    // Remember needs an open vault: ask for the master password first.
                    self.pending_answer = Some((p.id, value));
                    let create = !self.vault.exists;
                    self.master_form(create);
                } else {
                    self.answer(p.id, Some(value.to_string()), remember);
                }
                return;
            }
            FormKind::Master { create } => {
                let master = secret(1);
                if master.is_empty() {
                    return set_error(self, t!("пустой мастер-пароль", "empty master password").into());
                }
                if *create && *secret(2) != *master {
                    return set_error(self, t!("пароли не совпадают", "the passwords differ").into());
                }
                let req = if *create {
                    Request::VaultCreate {
                        master: master.to_string(),
                    }
                } else {
                    Request::VaultUnlock {
                        master: master.to_string(),
                    }
                };
                match self.link.request(req, true) {
                    Ok(Response::Ok { message }) => {
                        self.dialogs.pop();
                        self.vault.unlocked = true;
                        self.vault.exists = true;
                        self.say(message);
                        if let Some((id, value)) = self.pending_answer.take() {
                            self.answer(id, Some(value.to_string()), true);
                        }
                        if let Ok(Response::Vault(v)) = self.link.request(Request::VaultStatus, false) {
                            self.vault = v;
                        }
                    }
                    Ok(Response::Error { message }) => set_error(self, message),
                    Ok(_) => {}
                    Err(e) => set_error(self, e),
                }
                return;
            }
            FormKind::KeyNew => {
                let file = crate::paths::expand_tilde(secret(0).trim());
                let comment = secret(1).trim().to_string();
                let (phrase, again) = (secret(2), secret(3));
                if *phrase != *again {
                    return set_error(self, t!("фразы не совпадают", "the passphrases differ").into());
                }
                if file.exists() {
                    return set_error(self, tf!("{} уже существует", "{} already exists", file.display()));
                }
                self.dialogs.pop();
                let (tx, rx) = std::sync::mpsc::channel();
                self.key_jobs.push(rx);
                self.say(tf!("создаю ключ {}…", "creating key {}…", file.display()));
                std::thread::spawn(move || {
                    let started = crate::daemon::now();
                    let (key, outcome) = match crate::keys::generate(&file, &comment, &phrase) {
                        Ok(k) => {
                            let msg = tf!("ключ {} создан: {}", "key {} created: {}", k.name(), k.fingerprint);
                            (
                                k,
                                crate::keys::Outcome {
                                    ok: true,
                                    message: msg,
                                    auth: None,
                                },
                            )
                        }
                        Err(e) => (
                            crate::keys::KeyInfo {
                                private: Some(file),
                                public: None,
                                key_type: String::new(),
                                bits: 0,
                                fingerprint: String::new(),
                                comment,
                                in_agent: false,
                                encrypted: None,
                            },
                            crate::keys::Outcome {
                                ok: false,
                                message: e,
                                auth: None,
                            },
                        ),
                    };
                    let _ = tx.send(KeyJob {
                        op: None,
                        target: None,
                        key,
                        outcome,
                        started,
                        token: None,
                    });
                });
                return;
            }
            FormKind::KeyOp(op, key) => {
                let text = secret(0).trim().to_string();
                let tkey = match text.parse::<TargetKey>() {
                    Ok(k) => k,
                    Err(e) => return set_error(self, e),
                };
                let target = self.library.target(&tkey).cloned().unwrap_or_else(|| Target::new(tkey));
                self.dialogs.pop();
                if *op == KeyOp::Revoke {
                    let text = tf!(
                        "Убрать ключ {} из authorized_keys на {}?\n\nЕсли это единственный способ входа, доступ пропадёт.",
                        "Remove key {} from authorized_keys on {}?\n\nIf it is the only way in, access is lost.",
                        key.name(),
                        target.key
                    );
                    self.key_pending = Some((target, (**key).clone()));
                    self.dialogs.push(Dialog::Ask {
                        title: t!("Отзыв ключа", "Revoke a key").into(),
                        text,
                        buttons: vec![
                            (t!("~О~тозвать", "~R~evoke"), Choice::KeyRevoke),
                            (t!("Отмена", "Cancel"), Choice::Cancel),
                        ],
                        // Destructive: Enter alone does not do it.
                        focus: 1,
                        target: None,
                    });
                } else {
                    self.start_key_job(*op, target, (**key).clone());
                }
                return;
            }
            FormKind::Address => {
                let text = secret(0).trim().to_string();
                match text.parse::<TargetKey>() {
                    Ok(key) => {
                        self.dialogs.pop();
                        self.remember_address(&key);
                        let t = self.library.target(&key).cloned().unwrap_or_else(|| Target::new(key));
                        self.open_session_for(t);
                    }
                    Err(e) => set_error(self, e),
                }
                return;
            }
            FormKind::ChangeMaster => {
                let (old, new, again) = (secret(0), secret(1), secret(2));
                if new.is_empty() {
                    return set_error(self, t!("пустой мастер-пароль", "empty master password").into());
                }
                if *new != *again {
                    return set_error(self, t!("новые пароли не совпадают", "the new passwords differ").into());
                }
                match self.link.request(
                    Request::VaultChangeMaster {
                        old: old.to_string(),
                        new: new.to_string(),
                    },
                    true,
                ) {
                    Ok(Response::Ok { message }) => {
                        self.dialogs.pop();
                        self.say(message);
                    }
                    Ok(Response::Error { message }) => set_error(self, message),
                    Ok(_) => {}
                    Err(e) => set_error(self, e),
                }
                return;
            }
            _ => {}
        }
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
            FormKind::Prompt(_)
            | FormKind::Master { .. }
            | FormKind::ChangeMaster
            | FormKind::Address
            | FormKind::KeyNew
            | FormKind::KeyOp(..) => return,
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
                Ok((tf!("цель {key} сохранена", "target {key} saved"), idx.map(Row::Target)))
            })(),
            FormKind::NewTunnel(key) | FormKind::EditTunnel(key, _) => (|| {
                let kind_ = [TunnelKind::Local, TunnelKind::Remote, TunnelKind::Socks][choice(0)];
                let default_bind = (kind_ != TunnelKind::Remote).then_some("127.0.0.1");
                let bind = Endpoint::parse(&text(1), default_bind).map_err(|e| tf!("Откуда: {e}", "From: {e}"))?;
                let dest = if kind_ == TunnelKind::Socks {
                    None
                } else {
                    Some(Endpoint::parse(&text(2), None).map_err(|e| tf!("Куда: {e}", "To: {e}"))?)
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
                Ok((tf!("туннель {} сохранён", "tunnel {} saved", t.route()), row))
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
            Choice::Cancel => {
                self.dialogs.push(dialog);
                self.dismiss_dialog();
            }
            Choice::PromptYes(id) => self.answer(id, Some("yes".into()), false),
            Choice::KeyRevoke => {
                if let Some((target, key)) = self.key_pending.take() {
                    self.start_key_job(KeyOp::Revoke, target, key);
                }
            }
            Choice::KeyRecord { forget_password } => {
                if let Some((target, key)) = self.key_pending.take()
                    && let Some(path) = key.private.as_ref()
                {
                    let path = home_tilde(&path.to_string_lossy());
                    let mut t = target.clone();
                    t.identity
                        .retain(|i| crate::paths::expand_tilde(i) != crate::paths::expand_tilde(&path));
                    t.identity.insert(0, path.clone());
                    match self.edit_library(|l| l.update_target(&target.key, &t)) {
                        Ok(()) => self.say(tf!(
                            "{}: ключ {path} записан в цель",
                            "{}: key {path} written into the target",
                            target.key
                        )),
                        Err(e) => self.alert(t!("Не удалось сохранить", "Cannot save"), &e),
                    }
                    if forget_password {
                        self.daemon(
                            Request::VaultRemove {
                                kind: crate::vault::EntryKind::Password,
                                name: target.key.to_string(),
                            },
                            false,
                        );
                    }
                }
            }
            Choice::PromptNo(id) => self.answer(id, None, false),
            Choice::VaultDelete(i) => {
                if let Some(e) = self.vault.entries.get(i).cloned() {
                    self.daemon(
                        Request::VaultRemove {
                            kind: e.kind,
                            name: e.name,
                        },
                        false,
                    );
                }
            }
            Choice::Ok => {
                if matches!(dialog, Dialog::Form { .. }) {
                    self.dialogs.push(dialog);
                    self.submit_form();
                }
            }
            Choice::Quit => self.quit_now(),
            Choice::QuitAndStop => {
                self.daemon(Request::Shutdown, false);
                self.quit_now();
            }
            Choice::CloseSession(id) => self.close_session_window(id),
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
                            .map(|_| tf!("цель {key} удалена", "target {key} deleted"))
                    }
                    Row::Tunnel(i, j) => {
                        let t = &self.library.targets()[i];
                        let (key, bind, route) = (t.key.clone(), t.tunnels[j].bind.clone(), t.tunnels[j].route());
                        self.edit_library(|l| l.remove_tunnel(&key, &bind))
                            .map(|_| tf!("туннель {route} удалён", "tunnel {route} deleted"))
                    }
                };
                match res {
                    Ok(m) => self.say(m),
                    Err(e) => self.alert(t!("Не удалось удалить", "Cannot delete"), &e),
                }
                self.clamp_selection();
            }
        }
    }

    /// ssh is waiting: a dialog on top of everything.
    fn open_prompt(&mut self, p: PromptRequest) {
        if self.dialogs.iter().any(|d| prompt_id(d) == Some(p.id)) {
            return;
        }
        self.vault = p.vault.clone();
        let id = p.id;
        match &p.prompt {
            Prompt::HostKey { .. } => {
                let text = tf!(
                    "{} ({}) подключается к серверу, ключа которого ещё нет в known_hosts.\n\n{}\n\n\
                     Сверьте отпечаток с тем, что показывает сервер (ssh-keygen -lf на нём).",
                    "{} ({}) connects to a server whose key is not in known_hosts yet.\n\n{}\n\n\
                     Compare the fingerprint with what the server shows (ssh-keygen -lf on it).",
                    p.target,
                    p.origin,
                    p.text.trim()
                );
                self.dialogs.push(Dialog::Ask {
                    title: t!("Неизвестный ключ сервера", "Unknown server key").into(),
                    text,
                    buttons: vec![
                        (t!("~Д~оверять", "~T~rust"), Choice::PromptYes(id)),
                        (t!("~О~тказать", "~R~efuse"), Choice::PromptNo(id)),
                    ],
                    focus: 1,
                    target: None,
                });
            }
            prompt => {
                let (title, label, secret, rememberable) = match prompt {
                    Prompt::Password { .. } => (
                        tf!("Пароль для {}", "Password for {}", p.target),
                        t!("~П~ароль", "~P~assword"),
                        true,
                        true,
                    ),
                    Prompt::Passphrase { key } => (
                        tf!("Ключ {key}", "Key {key}"),
                        t!("~П~арольная фраза", "~P~assphrase"),
                        true,
                        true,
                    ),
                    _ => (
                        tf!("{} спрашивает", "{} asks", p.target),
                        t!("~О~твет", "~A~nswer"),
                        false,
                        false,
                    ),
                };
                let mut fields = vec![Field::Note(format!("{} · {}", p.target, p.origin))];
                for l in p.text.trim().lines() {
                    fields.push(Field::Note(l.to_string()));
                }
                if p.retry {
                    fields.push(Field::Note(
                        t!(
                            "Сохранённый пароль не подошёл — введите верный.",
                            "The saved password was rejected — enter the right one."
                        )
                        .into(),
                    ));
                }
                let focus = fields.len();
                fields.push(Field::Input {
                    label,
                    ed: if secret { Editor::secret() } else { Editor::single("") },
                });
                if rememberable {
                    let state = match (p.vault.exists, p.vault.unlocked) {
                        (false, _) => t!(
                            "будет создано, спросим мастер-пароль",
                            "will be created, a master password will be asked"
                        ),
                        (true, false) => t!(
                            "заблокировано, спросим мастер-пароль",
                            "locked, the master password will be asked"
                        ),
                        (true, true) => t!("открыто", "unlocked"),
                    };
                    fields.push(Field::Check {
                        label: t!("Запомнить в хранилище Scomber", "Remember in the Scomber vault"),
                        on: !p.retry,
                    });
                    fields.push(Field::Note(tf!("  хранилище: {state}", "  vault: {state}")));
                }
                self.dialogs.push(Dialog::Form {
                    kind: FormKind::Prompt(Box::new(p)),
                    title,
                    fields,
                    focus,
                    error: None,
                });
            }
        }
        self.dirty = true;
    }

    fn answer(&mut self, id: u64, value: Option<String>, remember: bool) {
        match self.link.request(Request::Answer { id, value, remember }, false) {
            Ok(Response::Ok { message }) => self.say(message),
            Ok(Response::Error { message }) => self.say(tf!("ОШИБКА: {message}", "ERROR: {message}")),
            Ok(_) => {}
            Err(e) => self.say(tf!("ОШИБКА: {e}", "ERROR: {e}")),
        }
    }

    /// Esc or «Отмена»: close the top dialog; a question from ssh gets a refusal.
    fn dismiss_dialog(&mut self) {
        let Some(d) = self.dialogs.pop() else { return };
        match d {
            Dialog::Form {
                kind: FormKind::Prompt(p),
                ..
            } => self.answer(p.id, None, false),
            Dialog::Form {
                kind: FormKind::Master { .. },
                ..
            } => {
                // No vault after all: the answer still goes to ssh, just not remembered.
                if let Some((id, value)) = self.pending_answer.take() {
                    self.answer(id, Some(value.to_string()), false);
                }
            }
            Dialog::Ask { buttons, .. } => {
                if let Some(id) = buttons.iter().find_map(|(_, c)| match c {
                    Choice::PromptNo(id) => Some(*id),
                    _ => None,
                }) {
                    self.answer(id, None, false);
                }
            }
            _ => {}
        }
    }

    fn master_form(&mut self, create: bool) {
        let mut fields = vec![
            Field::Note(if create {
                t!(
                    "Хранилище паролей ещё не создано. Придумайте мастер-пароль:",
                    "There is no password vault yet. Choose a master password:"
                )
                .into()
            } else {
                t!("Мастер-пароль хранилища Scomber:", "Scomber vault master password:").into()
            }),
            Field::Input {
                label: t!("~М~астер-пароль", "~M~aster password"),
                ed: Editor::secret(),
            },
        ];
        if create {
            fields.push(Field::Input {
                label: t!("~П~овторите", "~R~epeat"),
                ed: Editor::secret(),
            });
            fields.push(Field::Note(
                t!(
                    "Забытый мастер-пароль не восстановить: хранилище — файл age.",
                    "A forgotten master password cannot be recovered: the vault is an age file."
                )
                .into(),
            ));
        }
        self.dialogs.push(Dialog::Form {
            kind: FormKind::Master { create },
            title: if create {
                t!("Новое хранилище", "New vault").into()
            } else {
                t!("Хранилище", "Vault").into()
            },
            fields,
            focus: 1,
            error: None,
        });
    }

    fn quit_now(&mut self) {
        for mut s in std::mem::take(&mut self.sessions) {
            s.close(self.db.as_ref(), t!("Scomber закрыт", "Scomber closed"));
        }
        self.quit = true;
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
        if self.dialogs.is_empty()
            && self.menu.is_none()
            && let Some(si) = self.top_session()
        {
            let sess = &mut self.sessions[si];
            if sess.alive() {
                let bracketed = sess.pty.screen().screen().bracketed_paste();
                sess.pty.write(&super::termkeys::encode_paste(s, bracketed));
                self.captured = true;
            }
            return;
        }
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
        if let Some(si) = self.top_session() {
            if self.captured {
                return self.session_key(si, k);
            }
            // Released: Enter takes the keyboard back, Esc closes.
            match k.code {
                KeyCode::Enter => {
                    self.captured = true;
                    return;
                }
                KeyCode::Esc => {
                    let wi = self.windows.len() - 1;
                    return self.request_close_window(wi);
                }
                _ => {}
            }
        }
        // Global keys.
        match k.code {
            KeyCode::Esc => {
                if self.windows.is_empty() {
                    self.ask_quit();
                } else {
                    self.request_close_window(self.windows.len() - 1);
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
                        3 => self.run(Cmd::ShowConnections),
                        4 => self.run(Cmd::ShowAudit),
                        5 => self.run(Cmd::ShowCandidates),
                        n => {
                            // Alt+6… : session windows by their number.
                            if let Some(i) = self.windows.iter().position(|w| w.number().map(u32::from) == Some(n)) {
                                let w = self.windows.remove(i);
                                self.windows.push(w);
                                self.captured = true;
                            }
                        }
                    }
                    return;
                }
                if l == 'c' {
                    return self.run(Cmd::CopySshCommand);
                }
                if let Some(i) = MENUS
                    .iter()
                    .position(|m| tv::hotkey(m.title.get()).map(latin) == Some(l))
                {
                    self.menu = Some(MenuState { menu: i, item: 0 });
                }
                return;
            }
            KeyCode::F(1) => return self.run(Cmd::Help),
            KeyCode::F(5) => return self.run(Cmd::Zoom),
            KeyCode::F(6) => return self.run(Cmd::NextWindow),
            KeyCode::F(3) if alt => return self.run(Cmd::CloseWindow),
            KeyCode::Char(c) if ctrl && latin(c) == 'l' => return self.run(Cmd::ReloadLibrary),
            KeyCode::Char(c) if ctrl && latin(c) == 'o' => return self.run(Cmd::SessionByAddress),
            KeyCode::Char(c) if ctrl && latin(c) == 'k' => return self.run(Cmd::ShowKeys),
            _ => {}
        }
        let Some(top) = self.windows.last().map(|w| w.kind) else {
            return;
        };
        match top {
            WinKind::Session(_) => {}
            WinKind::Vault => self.vault_key(k),
            WinKind::Connections => self.connections_key(k),
            WinKind::Audit => self.audit_key(k),
            WinKind::Candidates => self.candidates_key(k),
            WinKind::Keys => self.keys_key(k),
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

    /// Rows of the Connections window: own tunnels, own sessions, then foreign.
    fn connection_rows(&self) -> Vec<ConnRow> {
        let now = crate::daemon::now();
        let mut rows = Vec::new();
        let mut tunnels: Vec<&TunnelStatus> = self.tunnels.values().filter(|t| t.phase.is_active()).collect();
        tunnels.sort_by(|a, b| a.id.0.cmp(&b.id.0));
        for t in tunnels {
            rows.push(ConnRow {
                target: t.target.clone(),
                kind: tf!("туннель {}", "tunnel {}", t.route),
                auth: t
                    .auth
                    .as_ref()
                    .map(|a| a.describe())
                    .unwrap_or_else(|| t.phase.label().into()),
                since: t.since,
                age: now - t.since,
                traffic: (t.phase == Phase::Up).then_some((t.bytes_read, t.bytes_written)),
                pid: t.pid,
                detail: match &t.last_error {
                    Some(e) => format!("{}  ! {e}", t.route),
                    None => t.route.clone(),
                },
                session: None,
                foreign: false,
            });
        }
        for s in self.sessions.iter().filter(|s| s.alive()) {
            rows.push(ConnRow {
                target: s.target.to_string(),
                kind: t!("сессия в окне", "session in a window").into(),
                auth: s
                    .auth
                    .as_ref()
                    .map(|a| a.describe())
                    .unwrap_or_else(|| t!("вход…", "logging in…").into()),
                since: s.started,
                age: now - s.started,
                traffic: None,
                pid: s.pty.pid(),
                detail: String::new(),
                session: Some(s.id),
                foreign: false,
            });
        }
        let mut foreign: Vec<&crate::procscan::Foreign> = self.foreign.iter().collect();
        foreign.sort_by_key(|f| f.started_at);
        for f in foreign {
            rows.push(ConnRow {
                target: f.target.clone(),
                kind: tf!("{} (вне Scomber)", "{} (outside Scomber)", f.kind.label()),
                auth: f.auth_guess.clone(),
                since: f.started_at,
                age: now - f.started_at,
                traffic: Some((f.bytes_read, f.bytes_written)),
                pid: Some(f.pid),
                detail: f.command.clone(),
                session: None,
                foreign: true,
            });
        }
        rows
    }

    fn connections_key(&mut self, k: KeyEvent) {
        let rows = self.connection_rows();
        let n = rows.len();
        let w = self.windows.last_mut().expect("connections on top");
        match k.code {
            KeyCode::Up => w.sel = w.sel.saturating_sub(1),
            KeyCode::Down => w.sel = (w.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Home => w.sel = 0,
            KeyCode::End => w.sel = n.saturating_sub(1),
            KeyCode::Enter => {
                if let Some(id) = rows.get(w.sel).and_then(|r| r.session)
                    && let Some(i) = self.windows.iter().position(|w| w.kind == WinKind::Session(id))
                {
                    let w = self.windows.remove(i);
                    self.windows.push(w);
                    self.captured = true;
                }
            }
            KeyCode::Insert => {
                if let Some(r) = rows.get(w.sel) {
                    self.add_to_library(&r.target.clone());
                }
            }
            _ => {}
        }
    }

    /// The new-target form, filled in with an address seen somewhere.
    fn add_to_library(&mut self, target: &str) {
        let Ok(key) = target.parse::<TargetKey>() else { return };
        if self.library.target(&key).is_some() {
            return self.say(tf!("{key} уже в библиотеке", "{key} is already in the library"));
        }
        self.open_form(FormKind::NewTarget);
        if let Some(Dialog::Form { fields, focus, .. }) = self.dialogs.last_mut() {
            if let Some(ed) = fields.get_mut(0).and_then(Field::editor) {
                ed.set_text(&key.to_string());
            }
            *focus = 3;
        }
    }

    /// Look for candidates in the background: history, ssh_config, the database.
    pub fn scan_candidates(&mut self) {
        if self.candidates_rx.is_some() {
            return;
        }
        if let Some(db) = &self.db {
            self.candidate_marks = db.candidate_marks().unwrap_or_default();
        }
        let stored = self
            .db
            .as_ref()
            .and_then(|d| d.candidates_stored().ok())
            .unwrap_or_default();
        let targets = self.library.targets().to_vec();
        let ssh = self.settings.ssh_program.clone();
        let Some(home) = self.home.clone() else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        self.candidates_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(crate::candidates::collect(&ssh, &home, &targets, stored));
        });
    }

    /// Candidates to show: not in the library now, not hidden (unless asked).
    fn visible_candidates(&self) -> Vec<(&crate::candidates::Candidate, bool)> {
        self.candidates
            .iter()
            .filter(|c| {
                let in_lib = |k: &str| k.parse::<TargetKey>().is_ok_and(|k| self.library.target(&k).is_some());
                !in_lib(&c.key) && !in_lib(&c.suggest)
            })
            .map(|c| (c, self.candidate_marks.get(&c.key).is_some_and(|m| m.hides(c))))
            .filter(|(_, hidden)| self.candidates_hidden || !hidden)
            .collect()
    }

    fn candidates_key(&mut self, k: KeyEvent) {
        let rows: Vec<(crate::candidates::Candidate, bool)> = self
            .visible_candidates()
            .into_iter()
            .map(|(c, h)| (c.clone(), h))
            .collect();
        let n = rows.len();
        let w = self.windows.last_mut().expect("candidates on top");
        let sel = w.sel.min(n.saturating_sub(1));
        match k.code {
            KeyCode::Up => w.sel = sel.saturating_sub(1),
            KeyCode::Down => w.sel = (sel + 1).min(n.saturating_sub(1)),
            KeyCode::Home => w.sel = 0,
            KeyCode::End => w.sel = n.saturating_sub(1),
            KeyCode::F(3) => {
                self.candidates_hidden = !self.candidates_hidden;
                w.sel = 0;
            }
            KeyCode::Enter | KeyCode::Insert => {
                if let Some((c, _)) = rows.get(sel) {
                    self.add_candidate(c);
                }
            }
            KeyCode::Delete | KeyCode::Char(' ') => {
                let Some((c, hidden)) = rows.get(sel) else { return };
                let now = crate::daemon::now();
                let (mark, msg) = if *hidden {
                    (
                        crate::db::CandidateMark::default(),
                        tf!("{} снова предлагается", "{} is suggested again", c.suggest),
                    )
                } else if k.code == KeyCode::Delete {
                    (
                        crate::db::CandidateMark {
                            hidden: true,
                            ..Default::default()
                        },
                        tf!(
                            "{} скрыт навсегда (F3 — показать скрытые)",
                            "{} hidden for good (F3 shows hidden ones)",
                            c.suggest
                        ),
                    )
                } else {
                    (
                        crate::db::CandidateMark {
                            hidden: false,
                            snooze_until: Some(now),
                            snooze_count: Some(c.count),
                        },
                        tf!(
                            "{} скрыт, пока не встретится снова",
                            "{} hidden until it is used again",
                            c.suggest
                        ),
                    )
                };
                if let Some(db) = &self.db {
                    match db.candidate_mark(&c.key, &mark, now) {
                        Ok(()) => {
                            self.candidate_marks.insert(c.key.clone(), mark);
                            self.say(msg);
                        }
                        Err(e) => self.say(tf!("ОШИБКА: {e}", "ERROR: {e}")),
                    }
                } else {
                    self.say(t!(
                        "журнал недоступен — отметка не сохранится",
                        "the journal is unavailable — the mark is not kept"
                    ));
                }
            }
            _ => {}
        }
    }

    /// The new-target form filled in from a candidate: address, keys, jump.
    fn add_candidate(&mut self, c: &crate::candidates::Candidate) {
        self.add_to_library(&c.suggest);
        if let Some(Dialog::Form {
            kind: FormKind::NewTarget,
            fields,
            ..
        }) = self.dialogs.last_mut()
        {
            if !c.identity.is_empty()
                && let Some(ed) = fields.get_mut(1).and_then(Field::editor)
            {
                ed.set_text(&c.identity.join(", "));
            }
            if let Some(j) = &c.jump
                && let Some(ed) = fields.get_mut(2).and_then(Field::editor)
            {
                ed.set_text(j);
            }
        }
    }

    /// List keys in the background (ssh-keygen per key, ssh-add).
    fn load_keys(&mut self) {
        if let Some(db) = &self.db {
            self.key_usage = db.key_usage().unwrap_or_default();
        }
        if self.keys_rx.is_some() {
            return;
        }
        let Some(home) = self.home.clone() else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        self.keys_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(crate::keys::list(&home.join(".ssh")));
        });
    }

    /// Install, check or revoke in the background; ssh asks through the daemon.
    fn start_key_job(&mut self, op: KeyOp, target: Target, key: crate::keys::KeyInfo) {
        let asking = match &self.socket {
            Some(sock) => match self.link.request(
                Request::NewToken {
                    target: target.key.to_string(),
                },
                true,
            ) {
                Ok(Response::Ok { message }) => crate::keys::Asking::Askpass(crate::askpass::env(&message, sock)),
                _ => crate::keys::Asking::Never,
            },
            None => crate::keys::Asking::Never,
        };
        let token = match &asking {
            crate::keys::Asking::Askpass(env) => env
                .iter()
                .find(|(k, _)| k == crate::askpass::TOKEN_ENV)
                .map(|(_, v)| v.clone()),
            _ => None,
        };
        let log = self.log_dir.clone().unwrap_or_else(std::env::temp_dir).join(format!(
            "key-{}-{}.log",
            std::process::id(),
            self.key_jobs.len() + self.next_session as usize
        ));
        if let Some(d) = log.parent() {
            let _ = crate::fsutil::ensure_private_dir(d);
        }
        let settings = self.settings.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.key_jobs.push(rx);
        let what = match op {
            KeyOp::Install => t!("устанавливаю", "installing"),
            KeyOp::Check => t!("проверяю", "checking"),
            KeyOp::Revoke => t!("отзываю", "revoking"),
        };
        self.say(tf!("{}: {what} ключ {}…", "{}: {what} key {}…", target.key, key.name()));
        std::thread::spawn(move || {
            let started = crate::daemon::now();
            let outcome = match op {
                KeyOp::Install => crate::keys::install(&target, &settings, &asking, &log, &key),
                KeyOp::Check => crate::keys::verify(&target, &settings, &asking, &log, &key),
                KeyOp::Revoke => crate::keys::revoke(&target, &settings, &asking, &log, &key),
            };
            let _ = tx.send(KeyJob {
                op: Some(op),
                target: Some(target),
                key,
                outcome,
                started,
                token,
            });
        });
    }

    fn key_job_done(&mut self, job: KeyJob) {
        self.dirty = true;
        if let Some(token) = &job.token {
            let _ = self.link.request(Request::DropToken { token: token.clone() }, false);
        }
        if let (Some(op), Some(target), Some(db)) = (job.op, &job.target, &self.db) {
            crate::keys::journal(db, &target.key, op.journal_kind(), job.started, &job.outcome);
        }
        if !job.outcome.ok {
            self.say(tf!("ОШИБКА: {}", "ERROR: {}", job.outcome.message));
            self.load_keys();
            return;
        }
        self.say(job.outcome.message.clone());
        self.load_keys();
        // A key that works: offer to make it the target's key.
        if job.op == Some(KeyOp::Check)
            && let Some(target) = job.target
            && job.key.private.is_some()
            && self.library.target(&target.key).is_some()
        {
            let has_password = self
                .vault
                .entries
                .iter()
                .any(|e| e.kind == crate::vault::EntryKind::Password && e.name == target.key.to_string());
            let mut buttons = vec![(
                t!("~З~аписать", "~W~rite"),
                Choice::KeyRecord { forget_password: false },
            )];
            if has_password {
                buttons.push((
                    t!("Записать и ~у~далить пароль", "Write and ~f~orget the password"),
                    Choice::KeyRecord { forget_password: true },
                ));
            }
            buttons.push((t!("Не надо", "No"), Choice::Cancel));
            let text = if has_password {
                tf!(
                    "Ключ {} подходит к {}.\nЗаписать его в цель (identity)? Пароль этой цели лежит в хранилище — он больше не нужен.",
                    "Key {} works on {}.\nWrite it into the target (identity)? The target's password is in the vault — it is not needed any more.",
                    job.key.name(),
                    target.key
                )
            } else {
                tf!(
                    "Ключ {} подходит к {}.\nЗаписать его в цель (identity)?",
                    "Key {} works on {}.\nWrite it into the target (identity)?",
                    job.key.name(),
                    target.key
                )
            };
            self.key_pending = Some((target, job.key));
            self.dialogs.push(Dialog::Ask {
                title: t!("Ключ подходит", "The key works").into(),
                text,
                buttons,
                focus: 0,
                target: None,
            });
        }
    }

    /// Targets where a key got in, from the journal.
    fn key_targets(&self, fp: &str) -> Vec<&(String, String, i64, i64)> {
        self.key_usage.iter().filter(|u| u.0 == fp).collect()
    }

    fn keys_key(&mut self, k: KeyEvent) {
        let n = self.keys.len();
        let w = self.windows.last_mut().expect("keys on top");
        let sel = w.sel.min(n.saturating_sub(1));
        let key = self.keys.get(sel).cloned();
        let file_key = |app: &mut Self| -> Option<crate::keys::KeyInfo> {
            match &key {
                Some(k) if k.public.is_some() => Some(k.clone()),
                Some(_) => {
                    app.say(t!(
                        "ключ только в agent: нужен файл ключа (.pub рядом с закрытым)",
                        "agent-only key: a key file is needed (.pub next to the private one)"
                    ));
                    None
                }
                None => None,
            }
        };
        match k.code {
            KeyCode::Up => w.sel = sel.saturating_sub(1),
            KeyCode::Down => w.sel = (sel + 1).min(n.saturating_sub(1)),
            KeyCode::Home => w.sel = 0,
            KeyCode::End => w.sel = n.saturating_sub(1),
            KeyCode::F(7) => self.open_form(FormKind::KeyNew),
            KeyCode::Enter | KeyCode::Insert => {
                if let Some(key) = file_key(self) {
                    self.open_form(FormKind::KeyOp(KeyOp::Install, Box::new(key)));
                }
            }
            KeyCode::F(3) => {
                if let Some(key) = file_key(self) {
                    self.open_form(FormKind::KeyOp(KeyOp::Check, Box::new(key)));
                }
            }
            KeyCode::Delete => {
                if let Some(key) = file_key(self) {
                    self.open_form(FormKind::KeyOp(KeyOp::Revoke, Box::new(key)));
                }
            }
            KeyCode::Char('r') | KeyCode::Char('к') if k.modifiers.contains(KeyModifiers::CONTROL) => self.load_keys(),
            _ => {}
        }
    }

    fn audit_rows(&mut self) -> Vec<AuditLine> {
        let fresh = self
            .audit
            .as_ref()
            .is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(5));
        if !fresh {
            let rows = self
                .db
                .as_ref()
                .and_then(|db| db.audit(crate::daemon::now()).ok())
                .unwrap_or_default();
            self.audit = Some((Instant::now(), rows));
        }
        let rows = &self.audit.as_ref().expect("audit").1;
        let now = crate::daemon::now();
        let limit = i64::from(self.settings.audit_unused_days) * 86_400;
        let mut out = Vec::new();
        let sum = |target: &str, bind: Option<&str>| -> Option<crate::db::AuditRow> {
            let mut acc: Option<crate::db::AuditRow> = None;
            for r in rows
                .iter()
                .filter(|r| r.target == target && (bind.is_none() || r.tunnel_bind.as_deref() == bind))
            {
                match &mut acc {
                    None => acc = Some(r.clone()),
                    Some(a) => {
                        if r.last > a.last {
                            a.last = r.last;
                            if r.last_auth.is_some() {
                                a.last_auth = r.last_auth.clone();
                            }
                        }
                        a.count += r.count;
                        a.seconds += r.seconds;
                        a.failures += r.failures;
                        a.foreign += r.foreign;
                    }
                }
            }
            acc
        };
        for t in self.library.targets() {
            let key = t.key.to_string();
            let total = sum(&key, None);
            let unused = total.as_ref().is_none_or(|a| now - a.last >= limit);
            if self.audit_unused_only && !unused {
                continue;
            }
            out.push(AuditLine {
                name: format!("▸ {key}"),
                stats: total,
                unused,
                in_library: true,
                target: key.clone(),
            });
            for tn in &t.tunnels {
                let bind = tn.bind.to_string();
                let st = sum(&key, Some(&bind));
                let unused = st.as_ref().is_none_or(|a| now - a.last >= limit);
                out.push(AuditLine {
                    name: format!("  └ {}", tn.route()),
                    stats: st,
                    unused,
                    in_library: true,
                    target: key.clone(),
                });
            }
        }
        // Used, but not in the library.
        let mut others: Vec<&str> = rows
            .iter()
            .map(|r| r.target.as_str())
            .filter(|t| !self.library.targets().iter().any(|x| x.key.to_string() == *t))
            .collect();
        others.dedup();
        if !self.audit_unused_only {
            for t in others {
                out.push(AuditLine {
                    name: format!("? {t}"),
                    stats: sum(t, None),
                    unused: false,
                    in_library: false,
                    target: t.to_string(),
                });
            }
        }
        out
    }

    fn audit_key(&mut self, k: KeyEvent) {
        let rows = self.audit_rows();
        let n = rows.len();
        let w = self.windows.last_mut().expect("audit on top");
        match k.code {
            KeyCode::Up => w.sel = w.sel.saturating_sub(1),
            KeyCode::Down => w.sel = (w.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Home => w.sel = 0,
            KeyCode::End => w.sel = n.saturating_sub(1),
            KeyCode::F(3) => {
                self.audit_unused_only = !self.audit_unused_only;
                w.sel = 0;
            }
            KeyCode::Insert => {
                if let Some(r) = rows.get(w.sel).filter(|r| !r.in_library) {
                    self.add_to_library(&r.target.clone());
                }
            }
            _ => {}
        }
    }

    fn vault_key(&mut self, k: KeyEvent) {
        let n = self.vault.entries.len();
        let w = self.windows.last_mut().expect("vault on top");
        match k.code {
            KeyCode::Up => w.sel = w.sel.saturating_sub(1),
            KeyCode::Down => w.sel = (w.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Enter if !self.vault.unlocked => {
                let create = !self.vault.exists;
                self.master_form(create);
            }
            KeyCode::F(4) if self.vault.exists => self.open_form(FormKind::ChangeMaster),
            KeyCode::Delete if self.vault.unlocked => {
                let i = w.sel;
                if let Some(e) = self.vault.entries.get(i) {
                    let text = tf!(
                        "Удалить из хранилища {} для {}?",
                        "Delete {} for {} from the vault?",
                        e.kind.label(),
                        e.name
                    );
                    self.dialogs.push(Dialog::Ask {
                        title: t!("Удаление", "Delete").into(),
                        text,
                        buttons: vec![
                            (t!("~У~далить", "~D~elete"), Choice::VaultDelete(i)),
                            (t!("Отмена", "Cancel"), Choice::Cancel),
                        ],
                        focus: 1,
                        target: None,
                    });
                }
            }
            _ => {}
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
            KeyCode::F(8) if k.modifiers.contains(KeyModifiers::SHIFT) => self.run(Cmd::SessionNewWindow),
            KeyCode::F(8) => self.run(Cmd::SessionFullTerminal),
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
                    if let Some(i) = MENUS
                        .iter()
                        .position(|mm| tv::hotkey(mm.title.get()).map(latin) == Some(l))
                    {
                        m = MenuState { menu: i, item: 0 };
                    }
                } else if let Some(i) = items
                    .iter()
                    .position(|it| tv::hotkey(it.label.get()).map(latin) == Some(l))
                {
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
            self.dismiss_dialog();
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
                let total = nf + form_buttons().len();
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
                        KeyCode::Enter | KeyCode::Char(' ') => submit = Some(form_buttons()[b].1),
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
                                    // A password never goes to the clipboard.
                                    'c' | 'x' if ed.masked => {}
                                    'c' => clip_out = ed.selected_text(),
                                    'x' => clip_out = ed.cut(),
                                    'v' => paste_in = true,
                                    'a' => ed.select_all(),
                                    _ => {}
                                },
                                KeyCode::Char(_) if alt => {}
                                KeyCode::Char(c) => ed.insert(&c.to_string()),
                                KeyCode::Insert if ctrl && !ed.masked => clip_out = ed.selected_text(),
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
        if self.session_mouse(&m, hit) {
            return;
        }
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

    /// Mouse over a session screen: selection, scrollback, or the remote program's own mouse.
    /// Returns true when the event was used.
    fn session_mouse(&mut self, m: &MouseEvent, hit: Option<(Rect, Hit)>) -> bool {
        if self.menu.is_some() || !self.dialogs.is_empty() {
            return false;
        }
        // A drag or release continues what a press on a session started, wherever the mouse is now.
        if matches!(m.kind, MouseEventKind::Drag(_) | MouseEventKind::Up(_))
            && let Some(si) = self.top_session()
            && let Some(rect) = self.session_rect
        {
            let (col, row) = cell_in(rect, m.column, m.row);
            let s = &mut self.sessions[si];
            if self.mouse_to_remote {
                let (mode, enc) = {
                    let p = s.pty.screen();
                    (p.screen().mouse_protocol_mode(), p.screen().mouse_protocol_encoding())
                };
                if let Some(b) = super::termkeys::encode_mouse(m, col, row, mode, enc) {
                    s.pty.write(&b);
                }
                if matches!(m.kind, MouseEventKind::Up(_)) {
                    self.mouse_to_remote = false;
                }
                return true;
            }
            if let Some(anchor) = s.selecting {
                if matches!(m.kind, MouseEventKind::Up(_)) {
                    s.selecting = None;
                } else {
                    s.sel = Some((anchor, (row, col)));
                }
                self.dirty = true;
                return true;
            }
        }
        let Some((rect, Hit::SessionScreen(wi))) = hit else {
            return false;
        };
        let WinKind::Session(id) = self.windows[wi].kind else {
            return false;
        };
        let Some(si) = self.session_index(id) else { return false };
        let (col, row) = cell_in(rect, m.column, m.row);
        let shift = m.modifiers.contains(KeyModifiers::SHIFT);
        let (mode, enc, alt_screen) = {
            let p = self.sessions[si].pty.screen();
            (
                p.screen().mouse_protocol_mode(),
                p.screen().mouse_protocol_encoding(),
                p.screen().alternate_screen(),
            )
        };
        let remote_mouse = mode != vt100::MouseProtocolMode::None && !shift && self.sessions[si].alive();
        match m.kind {
            MouseEventKind::Down(b) => {
                if wi + 1 != self.windows.len() {
                    let w = self.windows.remove(wi);
                    self.windows.push(w);
                }
                self.captured = true;
                let s = &mut self.sessions[si];
                if remote_mouse {
                    if let Some(bytes) = super::termkeys::encode_mouse(m, col, row, mode, enc) {
                        s.pty.write(&bytes);
                        self.mouse_to_remote = true;
                    }
                } else if b == MouseButton::Left {
                    s.selecting = Some((row, col));
                    s.sel = None;
                } else if b == MouseButton::Middle
                    && let Some(text) = self.clipboard.get_primary()
                {
                    self.paste(&text);
                }
                self.dirty = true;
                true
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                let s = &mut self.sessions[si];
                if remote_mouse {
                    if let Some(bytes) = super::termkeys::encode_mouse(m, col, row, mode, enc) {
                        s.pty.write(&bytes);
                    }
                } else if alt_screen && s.alive() {
                    // Full-screen programs without mouse support: wheel as arrows, like most terminals.
                    let key = if up { b"\x1b[A" } else { b"\x1b[B" };
                    for _ in 0..3 {
                        s.pty.write(key);
                    }
                } else {
                    s.scroll(if up { 3 } else { -3 });
                }
                self.dirty = true;
                true
            }
            _ => false,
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
                Some(Dialog::Form { .. }) => self.choose(form_buttons()[b].1),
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
            Hit::WinClose(i) => self.request_close_window(i),
            Hit::SessionScreen(i) => {
                let w = self.windows.remove(i);
                self.windows.push(w);
                self.captured = true;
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
                self.captured = matches!(w.kind, WinKind::Session(_));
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
        self.session_rect = None;
        self.dirty = false;
        let buf = f.buffer_mut();
        let area = self.area;
        tv::desktop(buf, area);

        let count = self.windows.len();
        for i in 0..count {
            let active = i + 1 == count && self.dialogs.is_empty();
            self.draw_window(buf, i, active);
        }

        let titles: Vec<&str> = MENUS.iter().map(|m| m.title.get()).collect();
        let spans = tv::menu_bar(buf, area, &titles, self.menu.map(|m| m.menu));
        for (i, (x0, x1)) in spans.iter().enumerate() {
            self.hits.push((Rect::new(*x0, area.y, x1 - x0, 1), Hit::MenuTitle(i)));
        }

        let (note, style) = self.daemon_note();
        let items: &[&str] = match (self.dialogs.last(), self.windows.last().map(|w| w.kind)) {
            (Some(Dialog::Form { .. }), _) => &[
                t!("~Tab~ Поле", "~Tab~ Field"),
                t!("~F2~ Сохранить", "~F2~ Save"),
                t!("~Esc~ Отмена", "~Esc~ Cancel"),
                t!("~Ctrl+C/V/X~ Буфер", "~Ctrl+C/V/X~ Clipboard"),
            ],
            (Some(_), _) => &[
                t!("~Enter~ Выбрать", "~Enter~ Choose"),
                t!("~Esc~ Отмена", "~Esc~ Cancel"),
            ],
            (None, Some(WinKind::Session(_))) if self.captured => &[
                t!("~Ctrl+]~ Отпустить", "~Ctrl+]~ Release"),
                t!("~Ctrl+C~ Копировать / ^C", "~Ctrl+C~ Copy / ^C"),
                t!("~Ctrl+V~ Вставить", "~Ctrl+V~ Paste"),
                t!("~Shift+PgUp~ История", "~Shift+PgUp~ History"),
            ],
            (None, Some(WinKind::Connections)) => &[
                t!("~Enter~ К сессии", "~Enter~ To session"),
                t!("~Ins~ В библиотеку", "~Ins~ To library"),
                t!("~Alt+3~ Соединения", "~Alt+3~ Connections"),
                t!("~Esc~ Закрыть", "~Esc~ Close"),
            ],
            (None, Some(WinKind::Keys)) => &[
                t!("~F7~ Создать", "~F7~ New"),
                t!("~Enter~ Установить", "~Enter~ Install"),
                t!("~F3~ Проверить", "~F3~ Check"),
                t!("~Del~ Отозвать", "~Del~ Revoke"),
                t!("~Esc~ Закрыть", "~Esc~ Close"),
            ],
            (None, Some(WinKind::Candidates)) => &[
                t!("~Enter~ В библиотеку", "~Enter~ To library"),
                t!("~Del~ Скрыть", "~Del~ Hide"),
                t!("~Space~ Не сейчас", "~Space~ Not now"),
                t!("~F3~ Скрытые", "~F3~ Hidden"),
                t!("~Esc~ Закрыть", "~Esc~ Close"),
            ],
            (None, Some(WinKind::Audit)) => &[
                t!("~F3~ Неиспользуемые", "~F3~ Unused"),
                t!("~Ins~ В библиотеку", "~Ins~ To library"),
                t!("~Esc~ Закрыть", "~Esc~ Close"),
            ],
            (None, Some(WinKind::Session(_))) => &[
                t!("~Enter~ В сессию", "~Enter~ Into session"),
                t!("~Esc~ Закрыть", "~Esc~ Close"),
                t!("~F6~ Окно", "~F6~ Window"),
                t!("~F5~ Развернуть", "~F5~ Zoom"),
                t!("~F10~ Меню", "~F10~ Menu"),
            ],
            (None, Some(WinKind::Library)) => &[
                t!("~F1~ Помощь", "~F1~ Help"),
                t!("~Space~ Вкл/выкл", "~Space~ On/off"),
                t!("~F4~ Изменить", "~F4~ Edit"),
                t!("~F7~ Цель", "~F7~ Target"),
                t!("~Enter~ Сессия", "~Enter~ Session"),
                t!("~Ins~ Туннель", "~Ins~ Tunnel"),
                t!("~Del~ Удалить", "~Del~ Delete"),
                t!("~Esc~ Закрыть", "~Esc~ Close"),
            ],
            _ => &[
                t!("~F1~ Помощь", "~F1~ Help"),
                t!("~F10~ Меню", "~F10~ Menu"),
                t!("~Esc~ Закрыть", "~Esc~ Close"),
                t!("~Alt+X~ Выход", "~Alt+X~ Quit"),
            ],
        };
        let flash = self.flash.as_ref().map(|(m, _)| m.clone());
        match flash {
            Some(m) if self.dialogs.is_empty() => {
                let st = if m.starts_with(t!("ОШИБКА", "ERROR")) {
                    tv::pal::DLG_ERROR
                } else {
                    tv::pal::STATUS
                };
                tv::status_line(buf, area, items, &m, st)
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
            return (
                t!("демон не запущен", "the daemon is not running").into(),
                tv::pal::STATUS,
            );
        }
        let up = self.tunnels.values().filter(|t| t.phase == Phase::Up).count();
        let bad = self
            .tunnels
            .values()
            .filter(|t| matches!(t.phase, Phase::Failed | Phase::Backoff))
            .count();
        let s = if bad > 0 {
            tf!(
                "туннелей: {up} работает, {bad} с ошибкой",
                "tunnels: {up} up, {bad} failing"
            )
        } else {
            tf!("туннелей работает: {up}", "tunnels up: {up}")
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
        let title = match w.kind {
            WinKind::Session(id) => self
                .session_index(id)
                .map(|si| self.sessions[si].title())
                .unwrap_or_else(|| t!("Сессия", "Session").into()),
            _ => w.title().to_string(),
        };
        let inner = tv::frame(buf, r, &title, FrameKind::Window { active }, w.number(), true);
        self.hits.push((r, Hit::WinBody(i)));
        self.hits.push((Rect::new(r.x, r.y, r.width, 1), Hit::WinTitle(i)));
        if active {
            self.hits.push((Rect::new(r.x + 2, r.y, 3, 1), Hit::WinClose(i)));
            self.hits.push((Rect::new(r.right() - 5, r.y, 3, 1), Hit::WinZoom(i)));
        }
        match w.kind {
            WinKind::Connections => {
                let rows = self.connection_rows();
                // Fixed: start 8, duration 9, pid 7 and the gaps; the rest is shared.
                let flex = (inner.width as usize).saturating_sub(2 + 8 + 9 + 7 + 5);
                let (wt, wk) = (flex * 30 / 100, flex * 36 / 100);
                let wa = flex.saturating_sub(wt + wk);
                let row_text = |a: &str, b: &str, c: &str, d: &str, e: &str, f: &str| {
                    format!(
                        "{} {} {} {:<8} {:>9} {:>7}",
                        pad(a, wt),
                        pad(b, wk),
                        pad(c, wa),
                        d,
                        e,
                        f
                    )
                };
                let head = row_text(
                    t!("Цель", "Target"),
                    t!("Вид", "Kind"),
                    t!("Вход", "Login"),
                    t!("Начало", "Started"),
                    t!("Длит.", "Time"),
                    "PID",
                );
                tv::text(
                    buf,
                    inner.x + 1,
                    inner.y,
                    &head,
                    inner.width.saturating_sub(2),
                    pal::WIN,
                );
                let list_h = inner.height.saturating_sub(4) as usize;
                let sel = w.sel.min(rows.len().saturating_sub(1));
                if rows.is_empty() {
                    tv::text(
                        buf,
                        inner.x + 1,
                        inner.y + 2,
                        if !self.link.connected() {
                            t!(
                                "Соединений нет. Соединения вне Scomber видит демон — он не запущен.",
                                "No connections. The daemon sees connections outside Scomber — it is not running."
                            )
                        } else if self.settings.scan_interval_secs == 0 {
                            t!(
                                "Соединений нет. Поиск вне Scomber выключен (scan_interval_secs = 0).",
                                "No connections. Looking outside Scomber is off (scan_interval_secs = 0)."
                            )
                        } else {
                            t!("Соединений нет.", "No connections.")
                        },
                        inner.width.saturating_sub(2),
                        pal::WIN_TEXT,
                    );
                }
                let start = sel.saturating_sub(list_h.saturating_sub(1));
                for (k, r) in rows.iter().enumerate().skip(start).take(list_h) {
                    let y = inner.y + 1 + (k - start) as u16;
                    let line = row_text(
                        &r.target,
                        &r.kind,
                        &r.auth,
                        &fmt_clock(r.since),
                        &fmt_age(r.age),
                        &r.pid.map(|p| p.to_string()).unwrap_or_default(),
                    );
                    let st = if k == sel {
                        if active { pal::LIST_SEL } else { pal::LIST_SEL_OFF }
                    } else if r.foreign {
                        pal::DIM
                    } else {
                        pal::WIN_TEXT
                    };
                    tv::fill(buf, Rect::new(inner.x, y, inner.width, 1), " ", st);
                    tv::text(buf, inner.x + 1, y, &line, inner.width.saturating_sub(2), st);
                }
                if let Some(r) = rows.get(sel) {
                    let y = inner.bottom().saturating_sub(3);
                    tv::fill(buf, Rect::new(inner.x, y, inner.width, 1), "─", pal::WIN_FRAME_OFF);
                    let traffic = r
                        .traffic
                        .map(|(rd, wr)| {
                            tf!(
                                "прочитано {}, записано {}",
                                "read {}, written {}",
                                fmt_bytes(rd),
                                fmt_bytes(wr)
                            )
                        })
                        .unwrap_or_default();
                    tv::text(
                        buf,
                        inner.x + 1,
                        y + 1,
                        &traffic,
                        inner.width.saturating_sub(2),
                        pal::WIN_TEXT,
                    );
                    tv::text(
                        buf,
                        inner.x + 1,
                        y + 2,
                        &r.detail,
                        inner.width.saturating_sub(2),
                        pal::DIM,
                    );
                }
            }
            WinKind::Keys => {
                let flex = (inner.width as usize).saturating_sub(2 + 8 + 14 + 22 + 4);
                let wn = flex * 40 / 100;
                let wc = flex.saturating_sub(wn);
                let row_text = |a: &str, b: &str, c: &str, d: &str, e: &str| {
                    format!("{} {:<8} {} {} {}", pad(a, wn), b, pad(c, 14), pad(d, wc), pad(e, 22))
                };
                let head = row_text(
                    t!("Ключ", "Key"),
                    t!("Тип", "Type"),
                    t!("Отпечаток", "Fingerprint"),
                    t!("Комментарий", "Comment"),
                    t!("Где пускал", "Got in to"),
                );
                tv::text(
                    buf,
                    inner.x + 1,
                    inner.y,
                    &head,
                    inner.width.saturating_sub(2),
                    pal::WIN,
                );
                let list_h = inner.height.saturating_sub(6) as usize;
                let sel = w.sel.min(self.keys.len().saturating_sub(1));
                if self.keys.is_empty() {
                    let note = if self.keys_rx.is_some() {
                        t!("Читаю ~/.ssh и agent…", "Reading ~/.ssh and the agent…")
                    } else {
                        t!("Ключей нет. F7 — создать.", "No keys. F7 creates one.")
                    };
                    tv::text(
                        buf,
                        inner.x + 1,
                        inner.y + 2,
                        note,
                        inner.width.saturating_sub(2),
                        pal::WIN_TEXT,
                    );
                }
                let start = sel.saturating_sub(list_h.saturating_sub(1));
                for (i, key) in self.keys.iter().enumerate().skip(start).take(list_h) {
                    let y = inner.y + 1 + (i - start) as u16;
                    let fp = key.fingerprint.trim_start_matches("SHA256:");
                    let fp: String = fp.chars().take(12).collect();
                    let targets = self.key_targets(&key.fingerprint);
                    let used = match targets.len() {
                        0 => String::new(),
                        1 => targets[0].1.clone(),
                        n => tf!("{} и ещё {}", "{} and {} more", targets[0].1, n - 1),
                    };
                    let mut name = key.name();
                    if key.in_agent {
                        name.push_str(" ⚷");
                    }
                    let line = row_text(&name, &key.key_type, &fp, &key.comment, &used);
                    let st = if i == sel {
                        if active { pal::LIST_SEL } else { pal::LIST_SEL_OFF }
                    } else if key.public.is_none() {
                        pal::DIM
                    } else {
                        pal::WIN_TEXT
                    };
                    tv::fill(buf, Rect::new(inner.x, y, inner.width, 1), " ", st);
                    tv::text(buf, inner.x + 1, y, &line, inner.width.saturating_sub(2), st);
                }
                let y = inner.bottom().saturating_sub(5);
                tv::fill(buf, Rect::new(inner.x, y, inner.width, 1), "─", pal::WIN_FRAME_OFF);
                if let Some(key) = self.keys.get(sel) {
                    let path = key
                        .private
                        .as_ref()
                        .map(|p| home_tilde(&p.to_string_lossy()))
                        .unwrap_or_else(|| t!("только в agent", "agent only").into());
                    let phrase = match key.encrypted {
                        Some(true) => t!("с парольной фразой", "with a passphrase"),
                        Some(false) => t!("без парольной фразы", "no passphrase"),
                        None => "",
                    };
                    let agent = if key.in_agent {
                        t!("в agent", "in the agent")
                    } else {
                        ""
                    };
                    let l1 = [path.as_str(), phrase, agent]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ");
                    tv::text(
                        buf,
                        inner.x + 1,
                        y + 1,
                        &l1,
                        inner.width.saturating_sub(2),
                        pal::WIN_TEXT,
                    );
                    tv::text(
                        buf,
                        inner.x + 1,
                        y + 2,
                        &key.fingerprint,
                        inner.width.saturating_sub(2),
                        pal::DIM,
                    );
                    let used: Vec<String> = self
                        .key_targets(&key.fingerprint)
                        .iter()
                        .map(|(_, t, n, last)| tf!("{t} ({n}, {})", "{t} ({n}, {})", fmt_unix(*last)))
                        .collect();
                    let l3 = if used.is_empty() {
                        t!(
                            "По журналу этот ключ ещё никуда не пускал.",
                            "By the journal this key has not got in anywhere yet."
                        )
                        .to_string()
                    } else {
                        tf!("Пускал: {}", "Got in to: {}", used.join(", "))
                    };
                    tv::text(
                        buf,
                        inner.x + 1,
                        y + 3,
                        &l3,
                        inner.width.saturating_sub(2),
                        pal::WIN_TEXT,
                    );
                }
                tv::text(
                    buf,
                    inner.x + 1,
                    y + 4,
                    t!(
                        "F7 — создать, Enter — установить на цель, F3 — проверить, Del — отозвать. ⚷ — в agent.",
                        "F7 creates, Enter installs on a target, F3 checks, Del revokes. ⚷ is in the agent."
                    ),
                    inner.width.saturating_sub(2),
                    pal::DIM,
                );
            }
            WinKind::Candidates => {
                let rows = self.visible_candidates();
                let flex = (inner.width as usize).saturating_sub(2 + 5 + 16 + 3);
                let wa = flex * 45 / 100;
                let ws = flex.saturating_sub(wa);
                let row_text =
                    |a: &str, b: &str, c: &str, d: &str| format!("{} {} {:>5} {:<16}", pad(a, wa), pad(b, ws), c, d);
                let head = row_text(
                    t!("Адрес", "Address"),
                    t!("Где встречался", "Seen in"),
                    t!("Раз", "Times"),
                    t!("Последний раз", "Last used"),
                );
                tv::text(
                    buf,
                    inner.x + 1,
                    inner.y,
                    &head,
                    inner.width.saturating_sub(2),
                    pal::WIN,
                );
                let list_h = inner.height.saturating_sub(5) as usize;
                let sel = w.sel.min(rows.len().saturating_sub(1));
                if rows.is_empty() {
                    let note = if self.candidates_rx.is_some() {
                        t!(
                            "Ищу в истории shell и ~/.ssh/config…",
                            "Looking through shell history and ~/.ssh/config…"
                        )
                    } else {
                        t!(
                            "Кандидатов нет: всё, куда вы ходили, уже в библиотеке.",
                            "No candidates: everywhere you went is in the library."
                        )
                    };
                    tv::text(
                        buf,
                        inner.x + 1,
                        inner.y + 2,
                        note,
                        inner.width.saturating_sub(2),
                        pal::WIN_TEXT,
                    );
                }
                let start = sel.saturating_sub(list_h.saturating_sub(1));
                for (k, (c, hidden)) in rows.iter().enumerate().skip(start).take(list_h) {
                    let y = inner.y + 1 + (k - start) as u16;
                    let sources: Vec<&str> = c.sources.iter().map(|s| s.label()).collect();
                    let last = c.last.map(fmt_unix).unwrap_or_else(|| "—".into());
                    let name = if *hidden {
                        format!("{} ×", c.suggest)
                    } else {
                        c.suggest.clone()
                    };
                    let line = row_text(&name, &sources.join(", "), &c.count.to_string(), &last);
                    let st = if k == sel {
                        if active { pal::LIST_SEL } else { pal::LIST_SEL_OFF }
                    } else if *hidden {
                        pal::DIM
                    } else {
                        pal::WIN_TEXT
                    };
                    tv::fill(buf, Rect::new(inner.x, y, inner.width, 1), " ", st);
                    tv::text(buf, inner.x + 1, y, &line, inner.width.saturating_sub(2), st);
                }
                let y = inner.bottom().saturating_sub(4);
                tv::fill(buf, Rect::new(inner.x, y, inner.width, 1), "─", pal::WIN_FRAME_OFF);
                if let Some((c, _)) = rows.get(sel) {
                    let resolved = if c.key != c.suggest {
                        tf!("ssh идёт на {}", "ssh goes to {}", c.key)
                    } else {
                        String::new()
                    };
                    let mut extra = Vec::new();
                    if !c.identity.is_empty() {
                        extra.push(tf!("ключ {}", "key {}", c.identity.join(", ")));
                    }
                    if let Some(j) = &c.jump {
                        extra.push(tf!("через {j}", "via {j}"));
                    }
                    let line1 = [resolved, extra.join(", ")]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("   ");
                    tv::text(
                        buf,
                        inner.x + 1,
                        y + 1,
                        &line1,
                        inner.width.saturating_sub(2),
                        pal::WIN_TEXT,
                    );
                    tv::text(
                        buf,
                        inner.x + 1,
                        y + 2,
                        &c.example,
                        inner.width.saturating_sub(2),
                        pal::DIM,
                    );
                }
                let hint = if self.candidates_hidden {
                    t!(
                        "× — скрытые; Del или Space на скрытом — снова предлагать. F3 — без скрытых.",
                        "× marks hidden ones; Del or Space on one suggests it again. F3 hides them."
                    )
                } else {
                    t!(
                        "Enter — в библиотеку, Del — скрыть навсегда, Space — до следующего раза, F3 — скрытые.",
                        "Enter adds to the library, Del hides for good, Space until next time, F3 shows hidden."
                    )
                };
                tv::text(buf, inner.x + 1, y + 3, hint, inner.width.saturating_sub(2), pal::DIM);
            }
            WinKind::Audit => {
                let rows = self.audit_rows();
                let days = self.settings.audit_unused_days;
                // Fixed: last 16, count 5, time 9, failures 6 and the gaps.
                let flex = (inner.width as usize).saturating_sub(2 + 16 + 5 + 9 + 6 + 5);
                let wn = flex * 55 / 100;
                let wa = flex.saturating_sub(wn);
                let row_text = |a: &str, b: &str, c: &str, d: &str, e: &str, f: &str| {
                    format!("{} {:<16} {:>5} {:>9} {} {:>6}", pad(a, wn), b, c, d, pad(e, wa), f)
                };
                let head = row_text(
                    t!("Цель / туннель", "Target / tunnel"),
                    t!("Последний раз", "Last used"),
                    t!("Раз", "Times"),
                    t!("Время", "Time"),
                    t!("Последний вход", "Last login"),
                    t!("Неудач", "Failed"),
                );
                tv::text(
                    buf,
                    inner.x + 1,
                    inner.y,
                    &head,
                    inner.width.saturating_sub(2),
                    pal::WIN,
                );
                let list_h = inner.height.saturating_sub(2) as usize;
                let sel = w.sel.min(rows.len().saturating_sub(1));
                let start = sel.saturating_sub(list_h.saturating_sub(1));
                for (k, r) in rows.iter().enumerate().skip(start).take(list_h) {
                    let y = inner.y + 1 + (k - start) as u16;
                    let (last, count, time, auth, fails) = match &r.stats {
                        None => (
                            t!("никогда", "never").to_string(),
                            String::new(),
                            String::new(),
                            String::new(),
                            String::new(),
                        ),
                        Some(a) => (
                            fmt_unix(a.last),
                            a.count.to_string(),
                            fmt_age(a.seconds),
                            a.last_auth.clone().map(|s| short_auth(&s)).unwrap_or_default(),
                            if a.failures > 0 {
                                a.failures.to_string()
                            } else {
                                String::new()
                            },
                        ),
                    };
                    let line = row_text(&r.name, &last, &count, &time, &auth, &fails);
                    let st = if k == sel {
                        if active { pal::LIST_SEL } else { pal::LIST_SEL_OFF }
                    } else if r.unused && r.in_library {
                        pal::BUSY
                    } else if !r.in_library {
                        pal::DIM
                    } else {
                        pal::WIN_TEXT
                    };
                    tv::fill(buf, Rect::new(inner.x, y, inner.width, 1), " ", st);
                    tv::text(buf, inner.x + 1, y, &line, inner.width.saturating_sub(2), st);
                }
                let hint = if self.audit_unused_only {
                    tf!(
                        "Показаны цели без подключений {days}+ дней. F3 — все. Удалять — в Библиотеке.",
                        "Targets unused for {days}+ days. F3 shows all. Delete them in the Library."
                    )
                } else {
                    tf!(
                        "Жёлтые — без подключений {days}+ дней. F3 — только они. «?» — не в библиотеке, Ins — добавить.",
                        "Yellow: unused for {days}+ days. F3 shows only them. \"?\" is not in the library, Ins adds it."
                    )
                };
                tv::text(
                    buf,
                    inner.x + 1,
                    inner.bottom().saturating_sub(1),
                    &hint,
                    inner.width.saturating_sub(2),
                    pal::DIM,
                );
            }
            WinKind::Vault => {
                let lines: Vec<(String, Style)> = if !self.link.connected() {
                    vec![(
                        t!(
                            "Демон не запущен: хранилище открывает он. Поднимите любой туннель или сессию.",
                            "The daemon is not running: it opens the vault. Start any tunnel or session."
                        )
                        .into(),
                        pal::WIN_TEXT,
                    )]
                } else if !self.vault.exists {
                    vec![
                        (t!("Хранилища ещё нет.", "There is no vault yet.").into(), pal::WIN_TEXT),
                        (
                            t!(
                                "Enter — создать. Или отметьте «Запомнить», когда ssh спросит пароль.",
                                "Enter creates it. Or tick \"Remember\" when ssh asks for a password."
                            )
                            .into(),
                            pal::WIN_TEXT,
                        ),
                    ]
                } else if !self.vault.unlocked {
                    vec![
                        (
                            t!("Хранилище заблокировано.", "The vault is locked.").into(),
                            pal::WIN_TEXT,
                        ),
                        (
                            t!(
                                "Enter — открыть мастер-паролем, F4 — сменить мастер-пароль.",
                                "Enter unlocks it with the master password, F4 changes the master password."
                            )
                            .into(),
                            pal::WIN_TEXT,
                        ),
                    ]
                } else if self.vault.entries.is_empty() {
                    vec![(
                        t!("Хранилище открыто и пусто.", "The vault is unlocked and empty.").into(),
                        pal::WIN_TEXT,
                    )]
                } else {
                    let mut v = vec![(
                        format!(
                            "{:<22} {:<36} {:<17} {}",
                            t!("Что", "What"),
                            t!("Для", "For"),
                            t!("Добавлен", "Added"),
                            t!("Использован", "Used")
                        ),
                        pal::WIN,
                    )];
                    for e in &self.vault.entries {
                        v.push((
                            format!(
                                "{:<22} {:<36} {:<17} {}",
                                e.kind.label(),
                                e.name,
                                fmt_unix(e.added),
                                e.used.map(fmt_unix).unwrap_or_else(|| "—".into())
                            ),
                            pal::WIN_TEXT,
                        ));
                    }
                    v
                };
                let sel = w.sel.min(self.vault.entries.len().saturating_sub(1)) + 1;
                for (k, (line, st)) in lines.iter().take(inner.height.saturating_sub(1) as usize).enumerate() {
                    let st = if self.vault.unlocked && !self.vault.entries.is_empty() && k == sel {
                        if active { pal::LIST_SEL } else { pal::LIST_SEL_OFF }
                    } else {
                        *st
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
                let hint = if self.vault.unlocked {
                    t!(
                        "Del — удалить запись, F4 — сменить мастер-пароль, Файл → Заблокировать",
                        "Del deletes an entry, F4 changes the master password, File → Lock vault"
                    )
                } else {
                    ""
                };
                tv::text(
                    buf,
                    inner.x + 1,
                    inner.bottom().saturating_sub(1),
                    hint,
                    inner.width.saturating_sub(2),
                    pal::DIM,
                );
            }
            WinKind::Session(id) => {
                let Some(si) = self.session_index(id) else { return };
                let s = &mut self.sessions[si];
                s.pty.resize(inner.height, inner.width);
                let cur = s.render(buf, inner, active && self.captured);
                if let Some(c) = cur {
                    self.cursor = Some(c);
                }
                if s.scrolled() > 0 {
                    let note = tf!(" история: −{} ", " history: −{} ", s.scrolled());
                    tv::text(
                        buf,
                        inner.right().saturating_sub(tv::width(&note) as u16 + 1),
                        r.y,
                        &note,
                        20,
                        pal::WIN,
                    );
                }
                if active {
                    self.session_rect = Some(inner);
                }
                self.hits.push((inner, Hit::SessionScreen(i)));
            }
            WinKind::Library => self.draw_library(buf, i, inner, active),
            WinKind::Log => {
                let h = inner.height as usize;
                let start = if w.scroll == 0 && self.log.len() > h {
                    self.log.len() - h
                } else {
                    w.scroll.min(self.log.len())
                };
                for (k, line) in self.log.iter().skip(start).take(h).enumerate() {
                    let st = if line.contains(t!("ОШИБКА", "ERROR")) {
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
        tv::text(
            buf,
            inner.x + 1,
            inner.y,
            t!("Цель / туннель", "Target / tunnel"),
            c1,
            pal::WIN,
        );
        tv::text(buf, inner.x + 2 + c1, inner.y, t!("Состояние", "State"), c2, pal::WIN);
        tv::text(
            buf,
            c3x,
            inner.y,
            t!("Комментарий", "Comment"),
            inner.right().saturating_sub(c3x),
            pal::WIN,
        );
        tv::fill(buf, list, " ", pal::LIST);

        if rows.is_empty() {
            tv::text(
                buf,
                list.x + 2,
                list.y + 1,
                t!(
                    "Библиотека пуста. F7 — новая цель, или Файл → Импорт из Tynec.",
                    "The library is empty. F7 adds a target, or File → Import from Tynec."
                ),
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
                        tf!("туннелей {}/{}", "tunnels {}/{}", up, t.tunnels.len())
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
                    head += &tf!("   ключ: {}", "   key: {}", t.identity.join(", "));
                }
                if let Some(j) = &t.jump {
                    head += &tf!("   через: {j}", "   via: {j}");
                }
                if let Some((last, n)) = self
                    .db
                    .as_ref()
                    .and_then(|db| db.usage(&t.key.to_string()).ok().flatten())
                {
                    head += &tf!(
                        "   использовалась {n} раз, последний {}",
                        "   used {n} times, last {}",
                        fmt_unix(last)
                    );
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
                    head += t!("  автозапуск", "  autostart");
                }
                out.push((head, pal::WIN));
                if let Some(s) = self.tunnel_status(&t.key, tn) {
                    let mut l = s.phase.label().to_string();
                    if let Some(a) = &s.auth {
                        l += &tf!(", вход: {}", ", login: {}", a.describe());
                    }
                    if let Some(p) = s.pid {
                        l += &format!(", PID {p}");
                    }
                    if s.phase == Phase::Up {
                        l += &tf!(", {} / {} байт", ", {} / {} bytes", s.bytes_read, s.bytes_written);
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
        let lw = items.iter().map(|i| tv::hot_width(i.label.get())).max().unwrap_or(0) as u16;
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
            tv::hot_text(buf, r.x + 2, y, it.label.get(), lw, n, h);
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
                                    &format!("{mark}{}   ", opt.get()),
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
                let bw: u16 = form_buttons().iter().map(|b| tv::hot_width(b.0) as u16 + 6).sum();
                let mut x = inner.x + inner.width.saturating_sub(bw) / 2;
                let by = inner.bottom().saturating_sub(2);
                for (k, (label, _)) in form_buttons().iter().enumerate() {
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
                    let ch = if ed.masked { '•' } else { ch };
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
                .map(|ch| if ed.masked { '•' } else { ch })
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
    pub(crate) fn wait_keys(&mut self) {
        let t0 = Instant::now();
        while (self.keys_rx.is_some() || !self.key_jobs.is_empty()) && t0.elapsed() < Duration::from_secs(20) {
            self.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[cfg(test)]
    pub(crate) fn db_ref(&self) -> Option<&Db> {
        self.db.as_ref()
    }
    #[cfg(test)]
    pub(crate) fn set_home(&mut self, home: &std::path::Path, ssh: &str) {
        self.home = Some(home.to_path_buf());
        self.settings.ssh_program = ssh.to_string();
    }
    #[cfg(test)]
    pub(crate) fn wait_candidates(&mut self) {
        let t0 = Instant::now();
        while self.candidates_rx.is_some() && t0.elapsed() < Duration::from_secs(5) {
            self.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[cfg(test)]
    pub(crate) fn set_db(&mut self, db: Db) {
        self.db = Some(db);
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

/// `/home/u/.ssh/x` → `~/.ssh/x`.
fn home_tilde(p: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && p.starts_with(&format!("{h}/")) => format!("~{}", &p[h.len()..]),
        _ => p.to_string(),
    }
}

/// One line of the Connections window.
struct ConnRow {
    target: String,
    kind: String,
    auth: String,
    since: i64,
    age: i64,
    traffic: Option<(u64, u64)>,
    pid: Option<u32>,
    detail: String,
    session: Option<u32>,
    foreign: bool,
}

/// One line of the Audit window.
struct AuditLine {
    name: String,
    stats: Option<crate::db::AuditRow>,
    unused: bool,
    in_library: bool,
    target: String,
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    }
}

/// `s` cut or padded to exactly `n` display columns.
fn pad(s: &str, n: usize) -> String {
    let c = cut(s, n);
    let w = tv::width(&c);
    format!("{c}{}", " ".repeat(n.saturating_sub(w)))
}

fn fmt_clock(t: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(t, 0).single() {
        Some(dt) if crate::daemon::now() - t < 86_400 => dt.format("%H:%M:%S").to_string(),
        Some(dt) => dt.format("%d.%m %H:%M").to_string(),
        None => "?".into(),
    }
}

fn fmt_bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => tf!("{:.1} ГБ", "{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => tf!("{:.1} МБ", "{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => tf!("{:.1} КБ", "{:.1} KB", n as f64 / 1024.0),
        n => tf!("{n} Б", "{n} B"),
    }
}

/// "publickey /home/u/.ssh/laba" → "ключ ~/.ssh/laba".
fn short_auth(s: &str) -> String {
    let (method, rest) = s.split_once(' ').unwrap_or((s, ""));
    let home = std::env::var("HOME").unwrap_or_default();
    let rest = if !home.is_empty() && rest.starts_with(&home) {
        format!("~{}", &rest[home.len()..])
    } else {
        rest.to_string()
    };
    match method {
        "publickey" => tf!("ключ {rest}", "key {rest}").trim().to_string(),
        "password" => t!("пароль", "password").into(),
        "keyboard-interactive" => t!("пароль (k-i)", "password (k-i)").into(),
        "unknown" => {
            if rest.is_empty() {
                t!("неизвестно", "unknown").into()
            } else {
                rest
            }
        }
        m => m.to_string(),
    }
}

fn prompt_id(d: &Dialog) -> Option<u64> {
    match d {
        Dialog::Form {
            kind: FormKind::Prompt(p),
            ..
        } => Some(p.id),
        Dialog::Ask { buttons, .. } => buttons.iter().find_map(|(_, c)| match c {
            Choice::PromptNo(id) => Some(*id),
            _ => None,
        }),
        _ => None,
    }
}

fn target_fields(t: &Target, new: bool) -> Vec<Field> {
    let key = if new { String::new() } else { t.key.to_string() };
    vec![
        Field::Input {
            label: t!(
                "~Ц~ель — user@host или user@host:port",
                "~T~arget — user@host or user@host:port"
            ),
            ed: Editor::single(&key),
        },
        Field::Input {
            label: t!(
                "~К~лючи — пути через запятую (необязательно)",
                "~K~eys — paths, comma separated (optional)"
            ),
            ed: Editor::single(&t.identity.join(", ")),
        },
        Field::Input {
            label: t!("~P~roxyJump (необязательно)", "~P~roxyJump (optional)"),
            ed: Editor::single(t.jump.as_deref().unwrap_or("")),
        },
        Field::Area {
            label: t!(
                "К~о~мментарий — что это, зачем, для чего",
                "~C~omment — what it is and what for"
            ),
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
            label: t!("Вид", "Kind"),
            options: TUNNEL_KINDS,
            idx: kind,
        },
        Field::Input {
            label: t!(
                "~О~ткуда (bind) — порт или адрес:порт",
                "~F~rom (bind) — port or address:port"
            ),
            ed: Editor::single(&bind),
        },
        Field::Input {
            label: t!(
                "~К~уда (dest) — host:port с точки зрения сервера (для L) / этой машины (для R)",
                "~T~o (dest) — host:port as the server sees it (L) / as this machine sees it (R)"
            ),
            ed: Editor::single(t.dest.as_ref().map(|d| d.to_string()).as_deref().unwrap_or("")),
        },
        Field::Check {
            label: t!("Запускать вместе с демоном", "Start with the daemon"),
            on: t.autostart,
        },
        Field::Check {
            label: t!("Переподключаться при обрыве", "Reconnect when dropped"),
            on: t.reconnect,
        },
        Field::Area {
            label: t!("К~о~мментарий", "~C~omment"),
            ed: Editor::multi(t.comment.trim_end()),
            height: 4,
        },
    ];
    if t.knock.is_some() {
        f.push(Field::Note(
            t!(
                "knock-последовательность сохраняется (правится в library.toml)",
                "the knock sequence is kept (edit it in library.toml)"
            )
            .into(),
        ));
    }
    f
}

fn state_text(s: Option<&TunnelStatus>, selected: bool, base: Style) -> (String, Style) {
    let Some(s) = s else {
        return (t!("○ остановлен", "○ stopped").into(), base);
    };
    let now = crate::daemon::now();
    let (text, color) = match s.phase {
        Phase::Up => (
            tf!("● работает {}", "● up {}", fmt_age(now - s.since)),
            ratatui::style::Color::Green,
        ),
        Phase::Connecting | Phase::Knocking | Phase::Stopping => {
            (format!("◌ {}", s.phase.label()), ratatui::style::Color::Yellow)
        }
        Phase::Backoff => {
            let wait = s.retry_at.map(|r| (r - now).max(0)).unwrap_or(0);
            (
                tf!("↻ повтор через {wait} с", "↻ retry in {wait} s"),
                ratatui::style::Color::Yellow,
            )
        }
        Phase::Failed => (t!("✗ ошибка", "✗ failed").into(), ratatui::style::Color::Red),
        Phase::Stopped => (t!("○ остановлен", "○ stopped").into(), ratatui::style::Color::Black),
    };
    let stale = if s.stale.is_some() { " !" } else { "" };
    let style = if selected { base } else { base.fg(color) };
    (format!("{text}{stale}"), style)
}

fn fmt_age(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 86_400 {
        tf!("{}д{}ч", "{}d{}h", s / 86_400, s % 86_400 / 3600)
    } else {
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    }
}

fn fmt_unix(t: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(t, 0).single() {
        Some(dt) => dt.format("%d.%m.%y %H:%M").to_string(),
        None => "?".into(),
    }
}

fn chrono_hms() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// Cell under the mouse inside `r`, clamped to it.
fn cell_in(r: Rect, x: u16, y: u16) -> (u16, u16) {
    (
        x.saturating_sub(r.x).min(r.width.saturating_sub(1)),
        y.saturating_sub(r.y).min(r.height.saturating_sub(1)),
    )
}

fn mtime(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

pub fn help_text() -> &'static str {
    t!(
        "~Библиотека~
  ↑ ↓ PgUp PgDn       выбор цели или туннеля
  Enter               на цели — сессия в окне, на туннеле — вкл/выкл
  F8, Shift+F8        сессия на весь терминал / в новом окне терминала
  Space               поднять / остановить туннель
  F4                  изменить цель или туннель, комментарий
  F7                  новая цель        Ins   новый туннель
  Del                 удалить (с подтверждением)
  Ctrl+C, Ctrl+Ins    копировать user@host
  Alt+C               копировать команду ssh
  Ctrl+R              перезапустить туннель

~Окно сессии~
  Ctrl+]              отпустить клавиатуру (Ctrl+Esc, где терминал его различает)
  Enter / Esc         после Ctrl+]: вернуться в сессию / закрыть окно
  Ctrl+C              копировать выделение; без выделения — ^C на сервер
  Ctrl+V, Shift+Ins   вставить        Shift+PgUp/PgDn  история
  Мышь                выделение; Shift+мышь, если программа на сервере
                      сама работает с мышью (mc, vim)

~Соединения~ (Alt+3)
  Свои туннели и сессии и ssh/scp/sftp/rsync/sshfs, запущенные вне
  Scomber (их видит демон, раз в scan_interval_secs). Как вошло
  чужое соединение, снаружи не узнать — показывается догадка.
  Enter — к окну сессии, Ins — адрес в библиотеку.

~Ревизия~ (Alt+4)
  По каждой цели и туннелю: последний раз, сколько раз, общее время,
  последний способ входа, неудачи. Жёлтые — не использовались
  audit_unused_days дней; F3 — только они. Сам Scomber ничего не
  удаляет. «?» — адреса, которых нет в библиотеке.

~Кандидаты~ (Alt+5)
  Адреса из истории shell, ~/.ssh/config, процессов ssh/scp/rsync и
  сессий по адресу (Ctrl+O), которых нет в библиотеке. Enter — в
  библиотеку, Del — скрыть навсегда, Space — пока не встретится снова.

~Ключи SSH~ (Ctrl+K)
  Ключи из ~/.ssh и agent и цели, куда каждый пускал (по журналу).
  F7 — создать ed25519, Enter — установить на цель (как ssh-copy-id),
  F3 — проверить вход одним ключом (после удачи можно записать его в
  цель и удалить её пароль из хранилища), Del — отозвать с цели.

~Пароли~
  Если ключ не подошёл, ssh спросит пароль — окно поверх всего.
  «Запомнить» кладёт пароль или фразу ключа в хранилище (age,
  мастер-пароль); дальше ssh получает его сам. Новый ключ сервера —
  окно с отпечатком: Доверять / Отказать.
  Файл → Хранилище паролей: Del удалить, F4 сменить мастер-пароль

~Окна~
  F10, Alt+буква      меню (работает и в русской раскладке)
  F6                  следующее окно    F5  развернуть
  Alt+1 … Alt+5       библиотека, журнал, соединения, ревизия, кандидаты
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
Shift + мышь — выделение средствами терминала.",
        "~Library~
  ↑ ↓ PgUp PgDn       choose a target or tunnel
  Enter               on a target: session in a window; on a tunnel: on/off
  F8, Shift+F8        session in the full terminal / in a new terminal window
  Space               start / stop a tunnel
  F4                  edit a target or tunnel, comment
  F7                  new target        Ins   new tunnel
  Del                 delete (asks first)
  Ctrl+C, Ctrl+Ins    copy user@host
  Alt+C               copy the ssh command
  Ctrl+R              restart a tunnel

~Session window~
  Ctrl+]              release the keyboard (Ctrl+Esc where the terminal tells it apart)
  Enter / Esc         after Ctrl+]: back into the session / close the window
  Ctrl+C              copy the selection; with none, ^C to the server
  Ctrl+V, Shift+Ins   paste           Shift+PgUp/PgDn  history
  Mouse               selection; Shift+mouse when the program on the
                      server uses the mouse itself (mc, vim)

~Connections~ (Alt+3)
  Your tunnels and sessions, and ssh/scp/sftp/rsync/sshfs started
  outside Scomber (the daemon sees them every scan_interval_secs).
  How someone else's connection logged in cannot be seen from
  outside: a guess is shown.
  Enter goes to the session window, Ins adds the address to the library.

~Audit~ (Alt+4)
  For every target and tunnel: last use, how many times, total time,
  last login method, failures. Yellow: unused for audit_unused_days
  days; F3 shows only those. Scomber deletes nothing by itself.
  \"?\" marks addresses that are not in the library.

~Candidates~ (Alt+5)
  Addresses from shell history, ~/.ssh/config, ssh/scp/rsync processes
  and sessions to an address (Ctrl+O) that are not in the library.
  Enter adds one, Del hides it for good, Space until it is used again.

~SSH keys~ (Ctrl+K)
  Keys in ~/.ssh and the agent, and the targets each got in to (by
  the journal). F7 creates an ed25519 key, Enter installs it on a
  target (like ssh-copy-id), F3 checks a login with that key alone
  (then it can be written into the target and the target's password
  dropped from the vault), Del revokes it from a target.

~Passwords~
  When no key works, ssh asks for a password in a window on top.
  \"Remember\" puts the password or key passphrase in the vault (age,
  master password); from then on ssh gets it by itself. A new server
  key opens a window with its fingerprint: Trust / Refuse.
  File → Password vault: Del deletes, F4 changes the master password

~Windows~
  F10, Alt+letter     menu (works in the Russian layout too)
  F6                  next window       F5  zoom
  Alt+1 … Alt+5       library, journal, connections, audit, candidates
  Esc                 close the window; on an empty desk, quit
  Alt+X               quit

~Input fields~
  Tab, Shift+Tab      next / previous field
  Shift+arrows        select          Ctrl+A  select all
  Ctrl+C / X / V      copy / cut / paste
  Ctrl+Ins, Shift+Ins copy / paste
  Middle button       paste the X11 selection
  F2                  save              Esc  cancel

Mouse: a click selects, a double click toggles a tunnel,
drag a window by its title, [■] closes, [↑] zooms.
Shift + mouse selects with the terminal's own means."
    )
}
