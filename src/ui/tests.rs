//! TUI behaviour: keys, mouse, clipboard, dialogs, library edits, daemon link.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::app::App;
use super::clipboard::Clipboard;
use super::link::{DaemonLink, Update};
use crate::ipc::{DaemonStatus, Event as DEvent, Request, Response, TunnelStatus};
use crate::tunnel::{Phase, TunnelId};

#[derive(Default)]
struct Shared {
    requests: Vec<Request>,
    updates: Vec<Update>,
    clipboard: Option<String>,
    primary: Option<String>,
}

struct FakeLink(Rc<RefCell<Shared>>);
impl DaemonLink for FakeLink {
    fn request(&mut self, req: Request, _autostart: bool) -> Result<Response, String> {
        self.0.borrow_mut().requests.push(req);
        Ok(Response::Ok { message: "ok".into() })
    }
    fn poll(&mut self) -> Vec<Update> {
        std::mem::take(&mut self.0.borrow_mut().updates)
    }
    fn connected(&self) -> bool {
        true
    }
}

struct FakeClip(Rc<RefCell<Shared>>);
impl Clipboard for FakeClip {
    fn set(&mut self, text: &str) -> Result<(), String> {
        self.0.borrow_mut().clipboard = Some(text.into());
        Ok(())
    }
    fn get(&mut self) -> Option<String> {
        self.0.borrow().clipboard.clone()
    }
    fn get_primary(&mut self) -> Option<String> {
        self.0.borrow().primary.clone()
    }
}

const LIBRARY: &str = r#"# мои цели

[[target]]
user = "root"   # выравнивание моё
host = "lab"
comment = "Alpine в лаборатории"

  [[target.tunnel]]
  kind = "local"
  bind = "18081"
  dest = "127.0.0.1:8080"
  comment = "метрики"

[[target]]
user = "karal"
host = "vps178"
port = 24896
"#;

struct T {
    _dir: tempfile::TempDir,
    path: PathBuf,
    app: App,
    shared: Rc<RefCell<Shared>>,
    term: Terminal<TestBackend>,
}

impl T {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.toml");
        fs::write(&path, LIBRARY).unwrap();
        let shared = Rc::new(RefCell::new(Shared::default()));
        let app = App::new(
            path.clone(),
            None,
            Box::new(FakeLink(shared.clone())),
            Box::new(FakeClip(shared.clone())),
        );
        let term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut t = Self {
            _dir: dir,
            path,
            app,
            shared,
            term,
        };
        t.draw();
        t
    }

    fn draw(&mut self) -> String {
        self.app.tick();
        self.term.draw(|f| self.app.draw(f)).unwrap();
        let buf = self.term.backend().buffer();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        s
    }

    fn key(&mut self, code: KeyCode) -> &mut Self {
        self.mods(code, KeyModifiers::NONE)
    }
    fn mods(&mut self, code: KeyCode, m: KeyModifiers) -> &mut Self {
        self.app.on_event(Event::Key(KeyEvent::new(code, m)));
        self.draw();
        self
    }
    fn typed(&mut self, s: &str) -> &mut Self {
        for c in s.chars() {
            self.app
                .on_event(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
        }
        self.draw();
        self
    }
    fn click(&mut self, x: u16, y: u16) -> &mut Self {
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            self.app.on_event(Event::Mouse(MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            }));
        }
        self.draw();
        self
    }
    fn file(&self) -> String {
        fs::read_to_string(&self.path).unwrap()
    }
    fn find(&mut self, needle: &str) -> (u16, u16) {
        let screen = self.draw();
        for (y, line) in screen.lines().enumerate() {
            if let Some(byte) = line.find(needle) {
                return (line[..byte].chars().count() as u16, y as u16);
            }
        }
        panic!("{needle:?} not on screen:\n{screen}");
    }
}

fn status(id: &str, phase: Phase) -> TunnelStatus {
    TunnelStatus {
        id: TunnelId(id.into()),
        target: "root@lab".into(),
        route: "L 127.0.0.1:18081 → 127.0.0.1:8080".into(),
        comment: "метрики".into(),
        phase,
        pid: Some(4242),
        since: crate::daemon::now(),
        auth: Some(crate::sshlog::AuthInfo {
            method: "publickey".into(),
            key: Some("/k/laba".into()),
            key_type: Some("ED25519".into()),
            fingerprint: None,
            from_agent: false,
        }),
        last_error: None,
        attempt: 0,
        retry_at: None,
        stale: None,
        autostart: false,
        bytes_read: 0,
        bytes_written: 0,
        stderr_bytes: 0,
    }
}

const TUNNEL_ID: &str = "root@lab#127.0.0.1:18081";

#[test]
fn first_screen_is_turbo_vision_with_library() {
    let mut t = T::new();
    let s = t.draw();
    let lines: Vec<&str> = s.lines().collect();
    assert!(
        lines[0].contains("Файл") && lines[0].contains("Цели") && lines[0].contains("Справка"),
        "{s}"
    );
    assert!(
        lines[1].starts_with("╔═[■]") && lines[1].contains(" Библиотека "),
        "{s}"
    );
    assert!(s.contains("▸ root@lab") && s.contains("Alpine в лаборатории"), "{s}");
    assert!(
        s.contains("└ L 127.0.0.1:18081 → 127.0.0.1:8080") && s.contains("метрики"),
        "{s}"
    );
    assert!(s.contains("▸ karal@vps178:24896"), "{s}");
    assert!(s.contains("○ остановлен"), "{s}");
    assert!(lines[29].contains("F4 Изменить"), "status line: {}", lines[29]);
    assert!(s.contains("╔═[■]") && s.contains(" Журнал "), "log window below: {s}");
}

#[test]
fn esc_cascade_then_quit_confirmation() {
    let mut t = T::new();
    assert_eq!(t.app.window_count(), 2, "library and log");
    t.key(KeyCode::Esc);
    assert_eq!(t.app.window_count(), 1);
    t.key(KeyCode::Esc);
    assert_eq!(t.app.window_count(), 0);
    assert!(t.draw().contains('░'), "empty desktop pattern");
    assert!(!t.app.quit);
    t.key(KeyCode::Esc);
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Выход"));
    // Esc on the dialog only closes it.
    t.key(KeyCode::Esc);
    assert!(t.app.top_dialog_title().is_none() && !t.app.quit);
    t.key(KeyCode::Esc).key(KeyCode::Enter);
    assert!(t.app.quit);
}

#[test]
fn alt_x_works_in_russian_layout() {
    let mut t = T::new();
    t.mods(KeyCode::Char('ч'), KeyModifiers::ALT);
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Выход"));
}

#[test]
fn quit_dialog_mentions_running_tunnels_and_can_stop_them() {
    let mut t = T::new();
    t.shared
        .borrow_mut()
        .updates
        .push(Update::Event(DEvent::Tunnel(status(TUNNEL_ID, Phase::Up))));
    t.draw();
    t.mods(KeyCode::Char('x'), KeyModifiers::ALT);
    let s = t.draw();
    assert!(s.contains("Работающие туннели (1) останутся в демоне"), "{s}");
    t.typed("о"); // hotkey of «Остановить всё и выйти»
    assert!(t.app.quit);
    assert!(matches!(t.shared.borrow().requests.last(), Some(Request::Shutdown)));
}

#[test]
fn space_on_tunnel_asks_daemon_and_live_status_is_shown() {
    let mut t = T::new();
    t.key(KeyCode::Down).key(KeyCode::Char(' '));
    assert!(matches!(&t.shared.borrow().requests[..], [Request::Up { selector }] if selector == TUNNEL_ID));
    t.shared.borrow_mut().updates.push(Update::Snapshot(DaemonStatus {
        pid: 1,
        version: "t".into(),
        library: String::new(),
        library_error: None,
        tunnels: vec![status(TUNNEL_ID, Phase::Up)],
        foreign: vec![],
    }));
    let s = t.draw();
    assert!(s.contains("● работает 00:00:0"), "{s}");
    assert!(
        s.contains("вход: ключ /k/laba (ED25519), PID 4242"),
        "details pane: {s}"
    );
    // Now Space stops it.
    t.key(KeyCode::Char(' '));
    assert!(matches!(t.shared.borrow().requests.last(), Some(Request::Down { .. })));
}

#[test]
fn edit_comment_keeps_file_formatting() {
    let mut t = T::new();
    t.key(KeyCode::F(4));
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Цель root@lab"));
    // Focus starts in the comment: go to its end and add a line.
    t.mods(KeyCode::End, KeyModifiers::CONTROL)
        .key(KeyCode::Enter)
        .typed("Метрики на 8080, ходить через VPN");
    t.key(KeyCode::F(2));
    assert!(t.app.top_dialog_title().is_none(), "form closed");
    let f = t.file();
    assert!(f.contains("user = \"root\"   # выравнивание моё"), "{f}");
    assert!(
        f.contains("comment = \"\"\"\nAlpine в лаборатории\nМетрики на 8080, ходить через VPN\n\"\"\""),
        "{f}"
    );
    assert!(f.starts_with("# мои цели"), "{f}");
    assert!(
        t.shared.borrow().requests.iter().any(|r| matches!(r, Request::Reload)),
        "daemon told to reload"
    );
}

#[test]
fn new_target_validates_and_reports_in_form() {
    let mut t = T::new();
    t.key(KeyCode::F(7)).typed("-oProxyCommand=x@host").key(KeyCode::F(2));
    let s = t.draw();
    assert_eq!(
        t.app.top_dialog_title().as_deref(),
        Some("Новая цель"),
        "form stays open"
    );
    assert!(s.contains("! поле user не может начинаться с «-»"), "{s}");
    // Fix it: select all, type over.
    t.mods(KeyCode::Char('a'), KeyModifiers::CONTROL)
        .typed("admin@db.lan:2200");
    t.key(KeyCode::Tab)
        .key(KeyCode::Tab)
        .key(KeyCode::Tab)
        .typed("база заказов");
    t.key(KeyCode::F(2));
    assert!(t.app.top_dialog_title().is_none());
    assert!(t.app.library().target(&"admin@db.lan:2200".parse().unwrap()).is_some());
    assert!(t.file().contains("comment = \"база заказов\""), "{}", t.file());
}

#[test]
fn form_labels_show_hotkeys_and_alt_jumps_to_field() {
    let mut t = T::new();
    t.key(KeyCode::F(4));
    let s = t.draw();
    assert!(s.contains("Цель — user@host") && !s.contains("~Ц~"), "{s}");
    // Alt+К (Russian) jumps to «Ключи», typing goes there.
    t.mods(KeyCode::Char('к'), KeyModifiers::ALT).typed("~/.ssh/laba");
    t.key(KeyCode::F(2));
    let tgt = t
        .app
        .library()
        .target(&"root@lab".parse().unwrap())
        .unwrap()
        .identity
        .clone();
    assert_eq!(tgt, vec!["~/.ssh/laba".to_string()]);
}

#[test]
fn new_tunnel_on_selected_target() {
    let mut t = T::new();
    t.key(KeyCode::End).key(KeyCode::Insert); // karal@vps178
    assert_eq!(
        t.app.top_dialog_title().as_deref(),
        Some("Новый туннель для karal@vps178:24896")
    );
    t.typed("9000")
        .key(KeyCode::Tab)
        .typed("10.0.0.5:5432")
        .key(KeyCode::F(2));
    let tn = &t
        .app
        .library()
        .target(&"karal@vps178:24896".parse().unwrap())
        .unwrap()
        .tunnels;
    assert_eq!(tn.len(), 1);
    assert_eq!(tn[0].route(), "L 127.0.0.1:9000 → 10.0.0.5:5432");
}

#[test]
fn clipboard_copy_and_paste() {
    let mut t = T::new();
    t.mods(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(t.shared.borrow().clipboard.as_deref(), Some("root@lab"));
    t.key(KeyCode::Down).mods(KeyCode::Char('c'), KeyModifiers::ALT);
    assert_eq!(
        t.shared.borrow().clipboard.as_deref(),
        Some("ssh -N -L 127.0.0.1:18081:127.0.0.1:8080 root@lab")
    );
    // Ctrl+С in the Russian layout too.
    t.key(KeyCode::Up).mods(KeyCode::Char('с'), KeyModifiers::CONTROL);
    assert_eq!(t.shared.borrow().clipboard.as_deref(), Some("root@lab"));

    // Paste into a form field, cut from it.
    t.shared.borrow_mut().clipboard = Some("ops@gw.example".into());
    t.key(KeyCode::F(7)).mods(KeyCode::Char('v'), KeyModifiers::CONTROL);
    let s = t.draw();
    assert!(s.contains("ops@gw.example"), "{s}");
    t.mods(KeyCode::Char('a'), KeyModifiers::CONTROL)
        .mods(KeyCode::Char('x'), KeyModifiers::CONTROL);
    assert_eq!(t.shared.borrow().clipboard.as_deref(), Some("ops@gw.example"));
    // Middle click pastes the primary selection.
    t.shared.borrow_mut().primary = Some("me@primary".into());
    t.app.on_event(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Middle),
        column: 10,
        row: 10,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(t.draw().contains("me@primary"));
}

#[test]
fn delete_tunnel_with_confirmation() {
    let mut t = T::new();
    t.key(KeyCode::Down).key(KeyCode::Delete);
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Удаление"));
    t.key(KeyCode::Enter); // focus is on «Отмена» by default
    assert!(t.file().contains("18081"), "cancel keeps it");
    t.key(KeyCode::Delete).typed("у");
    assert!(!t.file().contains("18081"), "{}", t.file());
}

#[test]
fn menus_open_with_alt_hotkeys_and_mouse() {
    let mut t = T::new();
    t.mods(KeyCode::Char('ц'), KeyModifiers::ALT);
    let s = t.draw();
    assert!(s.contains("Новая цель…") && s.contains("F7"), "{s}");
    t.key(KeyCode::Enter);
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Новая цель"));
    t.key(KeyCode::Esc);

    let (x, y) = t.find("Справка");
    t.click(x, y);
    let (x, y) = t.find("Клавиши");
    t.click(x, y);
    assert!(t.draw().contains("на цели — сессия в окне"));
    for _ in 0..10 {
        if t.draw().contains("F10, Alt+буква") {
            break;
        }
        t.key(KeyCode::PageDown);
    }
    assert!(t.draw().contains("F10, Alt+буква"), "{}", t.draw());
}

#[test]
fn mouse_selects_and_double_click_toggles() {
    let mut t = T::new();
    let (x, y) = t.find("└ L 127.0.0.1:18081");
    t.click(x, y).click(x, y);
    assert!(matches!(t.shared.borrow().requests.last(), Some(Request::Up { selector }) if selector == TUNNEL_ID));
}

#[test]
fn outside_edit_is_picked_up() {
    let mut t = T::new();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(
        &t.path,
        LIBRARY.replace("Alpine в лаборатории", "Alpine после переезда"),
    )
    .unwrap();
    let s = t.draw();
    assert!(s.contains("Alpine после переезда"), "{s}");
}

#[test]
fn broken_library_is_shown_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.toml");
    fs::write(&path, "[[target]]\nuser = \"a\"\n").unwrap();
    let shared = Rc::new(RefCell::new(Shared::default()));
    let mut app = App::new(
        path.clone(),
        None,
        Box::new(FakeLink(shared.clone())),
        Box::new(FakeClip(shared)),
    );
    assert_eq!(app.top_dialog_title().as_deref(), Some("Библиотека не загружена"));
    app.on_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    app.on_event(Event::Key(KeyEvent::new(KeyCode::F(7), KeyModifiers::NONE)));
    for c in "x@y".chars() {
        app.on_event(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
    }
    app.on_event(Event::Key(KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE)));
    assert_eq!(fs::read_to_string(&path).unwrap(), "[[target]]\nuser = \"a\"\n");
}

// ---- sessions (phase 3a) ----

impl T {
    /// Sessions run this script instead of ssh: it shows its arguments and echoes input.
    fn with_fake_ssh(mut self) -> Self {
        let script = self._dir.path().join("ssh");
        fs::write(&script, "#!/bin/sh\necho \"ARGS $*\"\necho READY\nexec cat\n").unwrap();
        std::os::unix::fs::PermissionsExt::set_mode(&mut fs::metadata(&script).unwrap().permissions(), 0o755);
        fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        self.app.settings.ssh_program = script.to_string_lossy().into_owned();
        self
    }

    fn wait_screen(&mut self, what: &str) -> String {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let s = self.draw();
            if s.contains(what) {
                return s;
            }
            assert!(std::time::Instant::now() < end, "{what:?} never appeared:\n{s}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn mouse(&mut self, kind: MouseEventKind, x: u16, y: u16) -> &mut Self {
        self.app.on_event(Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }));
        self.draw();
        self
    }
}

#[test]
fn enter_on_target_opens_session_window_with_keys_to_remote() {
    let mut t = T::new().with_fake_ssh();
    t.key(KeyCode::Enter);
    let s = t.wait_screen("READY");
    assert!(s.contains("ARGS -- root@lab"), "{s}");
    assert!(
        s.contains(" root@lab ") && s.contains("Ctrl+] Отпустить"),
        "title and status line: {s}"
    );
    // Esc and F-keys belong to the remote side now.
    t.typed("привет").key(KeyCode::Esc).key(KeyCode::Enter);
    t.wait_screen("привет");
    assert!(t.app.top_dialog_title().is_none(), "Esc went to the remote side");
}

#[test]
fn ctrl_bracket_releases_session_then_esc_asks_before_closing() {
    let mut t = T::new().with_fake_ssh();
    t.key(KeyCode::Enter);
    t.wait_screen("READY");
    // Konsole sends Ctrl+] as Ctrl+5.
    t.mods(KeyCode::Char('5'), KeyModifiers::CONTROL);
    assert!(t.draw().contains("Enter В сессию"), "released");
    t.key(KeyCode::Enter); // back in
    t.mods(KeyCode::Char(']'), KeyModifiers::CONTROL).key(KeyCode::Esc);
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Закрыть сессию"));
    t.typed("з");
    let s = t.draw();
    assert!(!s.contains("READY"), "{s}");
    assert_eq!(t.app.window_count(), 2, "library and log remain");
}

#[test]
fn ctrl_c_copies_selection_otherwise_interrupts() {
    let mut t = T::new().with_fake_ssh();
    t.key(KeyCode::Enter);
    t.wait_screen("READY");
    let (x, y) = t.find("READY");
    t.mouse(MouseEventKind::Down(MouseButton::Left), x, y)
        .mouse(MouseEventKind::Drag(MouseButton::Left), x + 4, y)
        .mouse(MouseEventKind::Up(MouseButton::Left), x + 4, y);
    t.mods(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(t.shared.borrow().clipboard.as_deref(), Some("READY"));
    // Nothing selected now: ^C goes to the remote and ends `cat`.
    t.mods(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let s = t.wait_screen("[Scomber]");
    assert!(s.contains("[завершена]"), "{s}");
    // An ended session closes with Esc, no question.
    t.key(KeyCode::Esc);
    assert!(t.app.top_dialog_title().is_none());
    assert_eq!(t.app.window_count(), 2);
}

#[test]
fn paste_goes_to_session_and_quit_counts_sessions() {
    let mut t = T::new().with_fake_ssh();
    t.key(KeyCode::Enter);
    t.wait_screen("READY");
    t.shared.borrow_mut().clipboard = Some("из буфера".into());
    t.mods(KeyCode::Char('v'), KeyModifiers::CONTROL);
    t.app.on_event(Event::Paste("вставка терминала".into()));
    t.key(KeyCode::Enter);
    t.wait_screen("из буферавставка терминала");
    t.mods(KeyCode::Char(']'), KeyModifiers::CONTROL)
        .mods(KeyCode::Char('x'), KeyModifiers::ALT);
    let s = t.draw();
    assert!(s.contains("Открытые сессии (1) будут закрыты."), "{s}");
    t.key(KeyCode::Enter);
    assert!(t.app.quit);
}

#[test]
fn f8_hands_ssh_to_the_whole_terminal() {
    let mut t = T::new();
    t.key(KeyCode::F(8));
    let ex = t.app.take_exec().expect("exec requested");
    assert_eq!(ex.argv[1..], ["--", "root@lab"]);
    assert_eq!(ex.target.to_string(), "root@lab");
}

// ---- prompts and the vault (phase 4) ----

fn prompt(id: u64, prompt: crate::askpass::Prompt, text: &str, vault: crate::ipc::VaultInfo) -> Update {
    Update::Event(DEvent::Prompt(crate::ipc::PromptRequest {
        id,
        target: "root@lab".into(),
        origin: "туннель 127.0.0.1:18081".into(),
        prompt,
        text: text.into(),
        retry: false,
        vault,
    }))
}

fn pw(id: u64, vault: crate::ipc::VaultInfo) -> Update {
    prompt(
        id,
        crate::askpass::Prompt::Password {
            user: "root".into(),
            host: "lab".into(),
        },
        "root@lab's password: ",
        vault,
    )
}

#[test]
fn password_prompt_is_masked_and_remember_creates_the_vault() {
    let mut t = T::new();
    t.shared.borrow_mut().updates.push(pw(7, Default::default()));
    t.draw();
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Пароль для root@lab"));
    t.typed("s3cr");
    let s = t.draw();
    assert!(s.contains("••••") && !s.contains("s3cr"), "{s}");
    // Ctrl+C must not copy a password.
    t.mods(KeyCode::Char('a'), KeyModifiers::CONTROL)
        .mods(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(t.shared.borrow().clipboard, None);
    t.key(KeyCode::F(2));
    // «Запомнить» is on by default and there is no vault yet: create it first.
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Новое хранилище"));
    t.typed("мастер").key(KeyCode::Tab).typed("другой").key(KeyCode::F(2));
    assert!(t.draw().contains("пароли не совпадают"));
    t.mods(KeyCode::Char('a'), KeyModifiers::CONTROL)
        .typed("мастер")
        .key(KeyCode::F(2));
    assert!(t.app.top_dialog_title().is_none());
    let reqs = &t.shared.borrow().requests;
    let ok = reqs.windows(2).any(|w| {
        matches!(&w[0], Request::VaultCreate { master } if master == "мастер")
            && matches!(&w[1], Request::Answer { id: 7, value: Some(v), remember: true } if v == "s3cr")
    });
    assert!(ok, "vault created, then the answer remembered: {reqs:?}");
}

#[test]
fn esc_on_a_prompt_refuses_and_prompt_done_closes_it() {
    let mut t = T::new();
    let open = crate::ipc::VaultInfo {
        exists: true,
        unlocked: true,
        entries: vec![],
    };
    t.shared.borrow_mut().updates.push(pw(1, open.clone()));
    t.draw();
    t.key(KeyCode::Esc);
    assert!(matches!(
        t.shared.borrow().requests.last(),
        Some(Request::Answer { id: 1, value: None, .. })
    ));
    // Answered in another window: the dialog goes away by itself.
    t.shared.borrow_mut().updates.push(pw(2, open));
    t.draw();
    assert!(t.app.top_dialog_title().is_some());
    t.shared
        .borrow_mut()
        .updates
        .push(Update::Event(DEvent::PromptDone { id: 2 }));
    t.draw();
    assert!(t.app.top_dialog_title().is_none());
}

#[test]
fn host_key_prompt_shows_fingerprint_and_accepts_with_hotkey() {
    let mut t = T::new();
    let text = "The authenticity of host 'lab (192.0.2.1)' can't be established.\n\
                ED25519 key fingerprint is SHA256:abcdef.\n\
                Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
    t.shared.borrow_mut().updates.push(prompt(
        3,
        crate::askpass::Prompt::HostKey {
            host: "lab (192.0.2.1)".into(),
            fingerprint: Some("SHA256:abcdef".into()),
        },
        text,
        Default::default(),
    ));
    let s = t.draw();
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Неизвестный ключ сервера"));
    assert!(s.contains("SHA256:abcdef"), "{s}");
    t.typed("д");
    assert!(
        matches!(t.shared.borrow().requests.last(), Some(Request::Answer { id: 3, value: Some(v), .. }) if v == "yes")
    );
}

// ---- connections and audit (phase 5) ----

#[test]
fn connections_window_lists_own_and_foreign_and_adds_to_library() {
    let mut t = T::new();
    t.shared.borrow_mut().updates.push(Update::Snapshot(DaemonStatus {
        pid: 1,
        version: "t".into(),
        library: String::new(),
        library_error: None,
        tunnels: vec![status(TUNNEL_ID, Phase::Up)],
        foreign: vec![crate::procscan::Foreign {
            pid: 777,
            kind: crate::procscan::Kind::Scp,
            target: "admin@db.lan:2200".into(),
            command: "scp -P 2200 dump.sql admin@db.lan:/tmp/".into(),
            auth_guess: "неизвестно".into(),
            started_at: crate::daemon::now() - 65,
            bytes_read: 2048,
            bytes_written: 5 << 20,
        }],
    }));
    t.mods(KeyCode::Char('3'), KeyModifiers::ALT);
    let s = t.draw();
    assert!(s.contains(" Соединения "), "{s}");
    assert!(
        s.contains("туннель L 127.0.0.1:18") && s.contains("ключ /k/laba (ED25519)"),
        "{s}"
    );
    assert!(
        s.contains("L 127.0.0.1:18081 → 127.0.0.1:8080"),
        "full route in details: {s}"
    );
    assert!(s.contains("scp (вне Scomber)") && s.contains("00:01:0"), "{s}");
    t.key(KeyCode::Down);
    let s = t.draw();
    assert!(
        s.contains("scp -P 2200 dump.sql") && s.contains("записано 5.0 МБ"),
        "details: {s}"
    );
    t.key(KeyCode::Insert);
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Новая цель"));
    t.typed("бэкап базы").key(KeyCode::F(2));
    assert!(t.app.library().target(&"admin@db.lan:2200".parse().unwrap()).is_some());
}

#[test]
fn audit_window_shows_usage_and_filters_unused() {
    let mut t = T::new();
    let db = crate::db::Db::open_in_memory().unwrap();
    let now = crate::daemon::now();
    let row = db.session_open("root@lab", "shell", Some(1), now - 3600).unwrap();
    db.session_close(row, now - 3000, "сессия завершена", false).unwrap();
    let row = db.session_open("root@lab", "shell", Some(2), now - 600).unwrap();
    db.session_auth(
        row,
        &crate::sshlog::AuthInfo {
            method: "publickey".into(),
            key: Some("/k/laba".into()),
            ..Default::default()
        },
    )
    .unwrap();
    db.session_close(row, now - 500, "ошибка ssh", true).unwrap();
    db.session_open("ghost@old:22", "shell", None, now - 100).unwrap();
    t.app.set_db(db);
    t.mods(KeyCode::Char('4'), KeyModifiers::ALT);
    let s = t.draw();
    assert!(s.contains(" Ревизия "), "{s}");
    let lab = s.lines().find(|l| l.contains("▸ root@lab")).expect("lab row");
    assert!(lab.contains("ключ /k/laba") && lab.contains("00:11:40"), "{lab}");
    assert!(lab.trim_end_matches(['║', ' ']).ends_with('1'), "one failure: {lab}");
    let karal = s.lines().find(|l| l.contains("▸ karal@vps178")).expect("karal row");
    assert!(karal.contains("никогда"), "{karal}");
    assert!(s.contains("? ghost@old"), "used but not in the library: {s}");
    t.key(KeyCode::F(3));
    let s = t.draw();
    assert!(
        !s.contains("▸ root@lab") && s.contains("▸ karal@vps178"),
        "only unused: {s}"
    );
}

// ---- English ----

#[test]
fn english_interface() {
    crate::i18n::with(crate::i18n::Lang::En, || {
        let mut t = T::new();
        let s = t.draw();
        assert!(
            s.lines()
                .next()
                .unwrap()
                .contains("File  Targets  Tunnels  Windows  Help"),
            "{s}"
        );
        assert!(
            s.contains(" Library ") && s.contains("Target / tunnel") && s.contains("F1 Help"),
            "{s}"
        );
        t.mods(KeyCode::Char('f'), KeyModifiers::ALT);
        let s = t.draw();
        assert!(s.contains("Reload library") && s.contains("Password vault…"), "{s}");
        t.key(KeyCode::Esc);
        // Alt + the key that is F in the Russian layout.
        t.mods(KeyCode::Char('а'), KeyModifiers::ALT);
        assert!(
            t.draw().contains("Reload library"),
            "Russian layout opens the same menu"
        );
        t.key(KeyCode::Esc).key(KeyCode::F(1));
        let s = t.draw();
        assert!(s.contains(" Keys ") && s.contains("choose a target or tunnel"), "{s}");
        t.key(KeyCode::Esc).key(KeyCode::F(7));
        assert_eq!(t.app.top_dialog_title().as_deref(), Some("New target"));
        assert!(
            t.draw().contains("Target — user@host or user@host:port"),
            "{}",
            t.draw()
        );
    });
}

// ---- candidates (phase 6) ----

#[test]
fn candidates_from_history_config_and_journal() {
    let home = tempfile::tempdir().unwrap();
    let ssh = crate::candidates::tests::fake_ssh_g(home.path());
    fs::write(
        home.path().join(".bash_history"),
        "#1765000000\nssh -J gw ops@db -i /k/ops\nssh root@lab\nssh git@github.com\nsudo rsync -a x backup@nas:/b\n",
    )
    .unwrap();
    fs::create_dir(home.path().join(".ssh")).unwrap();
    fs::write(
        home.path().join(".ssh/config"),
        "Host build\n  HostName build.lan\nHost *\n",
    )
    .unwrap();
    let db = crate::db::Db::open_in_memory().unwrap();
    db.candidate_seen("deploy@ci:2222", "process", 1_765_000_100).unwrap();
    let mut t = T::new();
    t.app.set_db(db);
    t.app.set_home(home.path(), ssh.to_str().unwrap());
    t.mods(KeyCode::Char('5'), KeyModifiers::ALT);
    t.app.wait_candidates();
    let s = t.draw();
    assert!(s.contains(" Кандидаты "), "{s}");
    // root@lab is in the library, git@ is a git remote: neither is suggested.
    assert!(
        !s.contains("root@lab") || !s.lines().any(|l| l.contains("root@lab") && l.contains("история")),
        "{s}"
    );
    assert!(!s.contains("git@github.com"), "{s}");
    let order: Vec<usize> = ["deploy@ci:2222", "ops@db", "backup@nas", "me@build"]
        .iter()
        .map(|k| s.find(k).unwrap_or_else(|| panic!("{k} missing:\n{s}")))
        .collect();
    assert!(order[0] < order[1], "newest first: {s}");
    assert!(
        s.contains("процессы") && s.contains("история shell") && s.contains("~/.ssh/config"),
        "{s}"
    );

    // Space: not now; Del: for good; F3 shows them again.
    // A candidate row has its sources column; the journal may mention the address too.
    let listed = |s: &str, key: &str| {
        s.lines()
            .any(|l| l.contains(key) && (l.contains("процессы") || l.contains("история")))
    };
    t.key(KeyCode::Char(' '));
    assert!(!listed(&t.draw(), "deploy@ci:2222"), "snoozed");
    t.key(KeyCode::Delete);
    assert!(!listed(&t.draw(), "ops@db"), "hidden");
    t.key(KeyCode::F(3));
    let s = t.draw();
    assert!(s.contains("deploy@ci:2222 ×") && s.contains("ops@db ×"), "{s}");
    t.key(KeyCode::F(3));

    // A new scan keeps the marks (they are in the database).
    t.mods(KeyCode::Char('5'), KeyModifiers::ALT);
    t.app.wait_candidates();
    let s = t.draw();
    assert!(!listed(&s, "ops@db") && listed(&s, "backup@nas"), "{s}");

    // Enter: the new-target form with what ssh was given.
    // The details pane follows the selection: walk down to ops@db.
    t.key(KeyCode::F(3)).key(KeyCode::Home);
    for _ in 0..10 {
        if t.draw().contains("ssh -J gw ops@db -i /k/ops") {
            break;
        }
        t.key(KeyCode::Down);
    }
    t.key(KeyCode::Enter);
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Новая цель"));
    let s = t.draw();
    assert!(s.contains("ops@db") && s.contains("/k/ops") && s.contains("gw"), "{s}");
}

#[test]
fn session_to_an_address_is_remembered_as_candidate() {
    let mut t = T::new();
    let db = crate::db::Db::open_in_memory().unwrap();
    t.app.set_db(db);
    t.mods(KeyCode::Char('o'), KeyModifiers::CONTROL);
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Сессия по адресу"));
    t.typed("not an address").key(KeyCode::F(2));
    assert!(t.draw().contains("ожидается user@host"), "{}", t.draw());
    t.mods(KeyCode::Char('a'), KeyModifiers::CONTROL)
        .typed("guest@nowhere.invalid")
        .key(KeyCode::F(2));
    assert!(t.app.top_dialog_title().is_none(), "form closed");
    assert!(
        t.draw().contains("guest@nowhere.invalid"),
        "session window opened: {}",
        t.draw()
    );
    let stored = t.app.db_ref().unwrap().candidates_stored().unwrap();
    assert!(
        stored
            .iter()
            .any(|(k, s, ..)| k.contains("nowhere.invalid") && s == &[crate::candidates::Source::Scomber]),
        "{stored:?}"
    );
}

// ---- SSH keys (phase 7) ----

/// An ssh that "logs in" with the -i key: it writes OpenSSH's own debug lines to -E.
fn fake_key_ssh(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join("ssh");
    fs::write(
        &p,
        r#"#!/bin/sh
log=/dev/null; key=
while [ $# -gt 0 ]; do case "$1" in -E) log=$2; shift;; -i) key=$2; shift;; -o|-p|-J|-F) shift;; --) shift; break;; esac; shift; done
fp=$(ssh-keygen -lf "$key.pub" | cut -d" " -f2)
echo "debug1: Server accepts key: $key ED25519 $fp explicit" >> "$log"
echo "Authenticated to lab ([10.0.0.5]:22) using \"publickey\"." >> "$log"
cat > /dev/null
echo scomber:added
"#,
    )
    .unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[test]
fn keys_window_creates_checks_and_records_a_key() {
    if std::process::Command::new("ssh-keygen")
        .arg("-?")
        .stderr(std::process::Stdio::null())
        .status()
        .is_err()
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let ssh = fake_key_ssh(home.path());
    let mut t = T::new();
    t.app.set_db(crate::db::Db::open_in_memory().unwrap());
    t.app.set_home(home.path(), ssh.to_str().unwrap());
    t.mods(KeyCode::Char('k'), KeyModifiers::CONTROL);
    t.app.wait_keys();
    let s = t.draw();
    assert!(
        s.contains(" Ключи SSH ") && s.contains("Ключей нет. F7 — создать."),
        "{s}"
    );

    // F7: a new key, the file name in the temporary home.
    t.key(KeyCode::F(7));
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Новый ключ ed25519"));
    let file = home.path().join(".ssh/id_test");
    t.mods(KeyCode::Char('a'), KeyModifiers::CONTROL)
        .typed(file.to_str().unwrap());
    t.key(KeyCode::Tab)
        .key(KeyCode::Tab)
        .typed("фраза")
        .key(KeyCode::Tab)
        .typed("фраз")
        .key(KeyCode::F(2));
    assert!(t.draw().contains("фразы не совпадают"), "{}", t.draw());
    t.typed("а").key(KeyCode::F(2));
    t.app.wait_keys();
    let s = t.draw();
    assert!(
        s.contains("ключ id_test создан") && s.contains("id_test") && s.contains("ED25519"),
        "{s}"
    );
    assert!(s.contains("с парольной фразой"), "{s}");
    assert_eq!(crate::keys::is_encrypted(&file), Some(true));

    // F3 on root@lab (selected in the library): the key works, write it in.
    t.key(KeyCode::F(3));
    assert_eq!(t.app.top_dialog_title().as_deref(), Some("Проверить ключ id_test"));
    t.key(KeyCode::F(2));
    t.app.wait_keys();
    assert_eq!(
        t.app.top_dialog_title().as_deref(),
        Some("Ключ подходит"),
        "{}",
        t.draw()
    );
    t.key(KeyCode::Enter);
    let lab = t.app.library().target(&"root@lab".parse().unwrap()).unwrap().clone();
    assert_eq!(
        lab.identity.first().map(|i| crate::paths::expand_tilde(i)),
        Some(file.clone()),
        "{lab:?}"
    );
    // The journal knows where the key got in; the window shows it.
    t.app.wait_keys();
    let s = t.draw();
    assert!(s.contains("Пускал: root@lab (1,"), "{s}");
}
