//! The daemon against the fake ssh. Each bug of DESIGN §10 has a test here.

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use scomber::ipc::{Client, DaemonStatus, Request, Response, TunnelStatus};
use scomber::tunnel::Phase;

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn alive(pid: u32) -> bool {
    // A reaped child has no /proc entry; a zombie would still show as "Z".
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|s| !s.split_whitespace().nth(2).is_some_and(|st| st == "Z"))
        .unwrap_or(false)
}

struct Env {
    _dir: tempfile::TempDir,
    home: PathBuf,
    daemon: Option<Child>,
}

impl Env {
    /// `fake`: SCOMBER_FAKE_SSH directives for every ssh this daemon starts.
    fn new(library: &str, fake: &str, settings: &str) -> Self {
        // Messages built in this process (describe(), client errors) are compared in Russian.
        scomber::i18n::set(scomber::i18n::Lang::Ru);
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        fs::create_dir_all(home.join(".config/scomber")).unwrap();
        fs::create_dir_all(home.join("run")).unwrap();
        fs::write(home.join(".config/scomber/library.toml"), library).unwrap();
        fs::write(
            home.join(".config/scomber/settings.toml"),
            format!(
                "stats_interval_secs = 1\nconnect_timeout_secs = 2\nready_grace_secs = 2\n{}{settings}",
                // Test daemons must not see each other's ssh: scanning only where a test asks.
                if settings.contains("scan_interval_secs") {
                    ""
                } else {
                    "scan_interval_secs = 0\n"
                }
            ),
        )
        .unwrap();
        let mut env = Self {
            _dir: dir,
            home,
            daemon: None,
        };
        env.daemon = Some(env.spawn_daemon(fake));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Client::connect(&env.socket()).is_err() {
            assert!(Instant::now() < deadline, "daemon did not start:\n{}", env.daemon_log());
            std::thread::sleep(Duration::from_millis(20));
        }
        env
    }

    fn spawn_daemon(&self, fake: &str) -> Child {
        Command::new(env!("CARGO_BIN_EXE_scomber"))
            .arg("daemon")
            .env_clear()
            .env("SCOMBER_LANG", "ru")
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_RUNTIME_DIR", self.home.join("run"))
            .env("SCOMBER_SSH_PROGRAM", env!("CARGO_BIN_EXE_scomber-fake-ssh"))
            .env("SCOMBER_FAKE_SSH", fake)
            .stdout(Stdio::null())
            .stderr(fs::File::create(self.home.join("daemon.log")).unwrap())
            .spawn()
            .unwrap()
    }

    fn socket(&self) -> PathBuf {
        self.home.join("run/scomber/daemon.sock")
    }
    fn library(&self) -> PathBuf {
        self.home.join(".config/scomber/library.toml")
    }
    fn daemon_log(&self) -> String {
        fs::read_to_string(self.home.join("daemon.log")).unwrap_or_default()
    }

    fn client(&self) -> Client {
        // A busy machine (parallel tests) can refuse a connection for a moment.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match Client::connect(&self.socket()) {
                Ok(c) => return c,
                Err(e) if Instant::now() < deadline => {
                    let _ = e;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("cannot connect to the daemon: {e}\n{}", self.daemon_log()),
            }
        }
    }

    fn ask(&self, req: Request) -> Response {
        self.client().request(&req).unwrap()
    }

    fn ok(&self, req: Request) -> String {
        match self.ask(req) {
            Response::Ok { message } => message,
            other => panic!("expected Ok, got {other:?}\n{}", self.daemon_log()),
        }
    }

    fn status(&self) -> DaemonStatus {
        match self.ask(Request::Status) {
            Response::Status(s) => s,
            other => panic!("{other:?}"),
        }
    }

    fn tunnel(&self, id_part: &str) -> TunnelStatus {
        self.status()
            .tunnels
            .into_iter()
            .find(|t| t.id.0.contains(id_part))
            .expect("tunnel listed")
    }

    fn wait(&self, id_part: &str, within: Duration, pred: impl Fn(&TunnelStatus) -> bool) -> TunnelStatus {
        let deadline = Instant::now() + within;
        loop {
            let t = self.tunnel(id_part);
            if pred(&t) {
                return t;
            }
            assert!(
                Instant::now() < deadline,
                "timeout; last status {t:#?}\n{}",
                self.daemon_log()
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn wait_phase(&self, id_part: &str, phase: Phase) -> TunnelStatus {
        self.wait(id_part, Duration::from_secs(10), |t| t.phase == phase)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = Client::connect(&self.socket())
                .and_then(|mut c| c.request(&Request::Shutdown).map_err(std::io::Error::other));
            let deadline = Instant::now() + Duration::from_secs(5);
            while d.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = d.kill();
            let _ = d.wait();
        }
    }
}

fn library(tunnels: &[(u16, &str)]) -> String {
    let mut s = String::from("[[target]]\nuser = \"root\"\nhost = \"lab\"\n");
    for (port, extra) in tunnels {
        s += &format!("[[target.tunnel]]\nkind = \"local\"\nbind = \"{port}\"\ndest = \"127.0.0.1:8080\"\n{extra}\n");
    }
    s
}

// ---- review bug #1: stopping must actually stop ----------------------------

#[test]
fn up_then_down_really_stops_ssh_and_frees_the_port() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "auth=publickey:/home/t/.ssh/laba", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let up = env.wait_phase(&port.to_string(), Phase::Up);
    let pid = up.pid.unwrap();
    assert!(alive(pid));
    assert_eq!(up.auth.as_ref().unwrap().describe(), "ключ /home/t/.ssh/laba (ED25519)");

    env.ok(Request::Down {
        selector: port.to_string(),
    });
    let down = env.wait_phase(&port.to_string(), Phase::Stopped);
    assert!(down.pid.is_none() && down.last_error.is_none());
    assert!(!alive(pid), "ssh {pid} must be gone");
    TcpListener::bind(("127.0.0.1", port)).expect("port is free again");
}

// ---- review bug #2: a dying ssh is reported, the daemon keeps working -------

#[test]
fn ssh_death_is_reported_with_reason() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "reconnect = false")]), "exit-after=300", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    env.wait_phase(&port.to_string(), Phase::Up);
    let failed = env.wait_phase(&port.to_string(), Phase::Failed);
    assert_eq!(
        failed.last_error.as_deref(),
        Some("Connection to lab closed by remote host.")
    );
    assert!(matches!(env.ask(Request::Ping), Response::Ok { .. }));
}

#[test]
fn dropped_tunnel_reconnects_with_backoff() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "exit-after=400", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let first = env.wait_phase(&port.to_string(), Phase::Up);
    let backoff = env.wait_phase(&port.to_string(), Phase::Backoff);
    assert_eq!(backoff.attempt, 1);
    assert!(backoff.last_error.as_deref().unwrap().contains("closed by remote host"));
    let again = env.wait(&port.to_string(), Duration::from_secs(10), |t| {
        t.phase == Phase::Up && t.pid != first.pid
    });
    assert!(again.pid.is_some());
}

#[test]
fn first_attempt_failure_is_shown_not_retried() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "deny", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let t = env.wait_phase(&port.to_string(), Phase::Failed);
    assert_eq!(
        t.last_error.as_deref(),
        Some("root@lab: Permission denied (publickey).")
    );
    assert_eq!(t.attempt, 0);
}

// ---- review bug #3: a full stderr pipe must not stall ssh -------------------

#[test]
fn stderr_flood_is_drained() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "flood", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    env.wait_phase(&port.to_string(), Phase::Up);
    // 64 KiB fills a pipe nobody reads; we want many times that.
    let t = env.wait(&port.to_string(), Duration::from_secs(10), |t| t.stderr_bytes > 4 << 20);
    assert_eq!(t.phase, Phase::Up);
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok(),
        "forward still accepts"
    );
}

// ---- review bug #4: no "running" on parameters ssh does not have ------------

#[test]
fn library_change_marks_running_tunnel_stale_until_restart() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    env.wait_phase(&port.to_string(), Phase::Up);

    let edited = fs::read_to_string(env.library())
        .unwrap()
        .replace("127.0.0.1:8080", "127.0.0.1:9999");
    fs::write(env.library(), edited).unwrap();
    env.ok(Request::Reload);
    let t = env.tunnel(&port.to_string());
    assert_eq!(t.phase, Phase::Up);
    assert!(
        t.route.ends_with("127.0.0.1:8080"),
        "shows what really runs: {}",
        t.route
    );
    assert!(t.stale.as_deref().unwrap().contains("перезапустите"));

    env.ok(Request::Restart {
        selector: port.to_string(),
    });
    let t = env.wait(&port.to_string(), Duration::from_secs(10), |t| {
        t.phase == Phase::Up && t.stale.is_none()
    });
    assert!(t.route.ends_with("127.0.0.1:9999"), "{}", t.route);
}

#[test]
fn tunnel_removed_from_library_keeps_running_visibly() {
    let (a, b) = (free_port(), free_port());
    let env = Env::new(&library(&[(a, ""), (b, "")]), "", "");
    env.ok(Request::Up {
        selector: a.to_string(),
    });
    env.wait_phase(&a.to_string(), Phase::Up);
    fs::write(env.library(), library(&[(b, "")])).unwrap();
    env.ok(Request::Reload);
    let t = env.tunnel(&a.to_string());
    assert_eq!(t.phase, Phase::Up);
    assert!(t.stale.as_deref().unwrap().contains("удалён из библиотеки"));
    env.ok(Request::Down {
        selector: a.to_string(),
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while env.status().tunnels.iter().any(|t| t.id.0.contains(&a.to_string())) {
        assert!(Instant::now() < deadline, "stopped, removed tunnel must leave the list");
        std::thread::sleep(Duration::from_millis(30));
    }
}

// ---- review bug #5: a busy port is an error, not "ready" --------------------

#[test]
fn busy_port_names_its_holder() {
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let env = Env::new(&library(&[(port, "")]), "", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let t = env.wait_phase(&port.to_string(), Phase::Failed);
    let err = t.last_error.unwrap();
    assert!(err.contains("уже занят"), "{err}");
    assert!(err.contains(&format!("PID {}", std::process::id())), "{err}");
}

#[test]
fn forward_that_never_appears_times_out_and_kills_ssh() {
    let port = free_port();
    // connect 2 s + grace 2 s; the fake waits 30 s before opening the port.
    let env = Env::new(&library(&[(port, "")]), "delay=30000", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let connecting = env.wait(&port.to_string(), Duration::from_secs(5), |t| {
        t.phase == Phase::Connecting && t.pid.is_some()
    });
    let pid = connecting.pid.unwrap();
    let t = env.wait(&port.to_string(), Duration::from_secs(10), |t| t.phase == Phase::Failed);
    assert!(t.last_error.unwrap().contains("не появился"));
    assert!(!alive(pid));
}

// ---- review bug #6: library errors are visible -------------------------------

#[test]
fn broken_library_reload_keeps_previous_and_reports_line() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "", "");
    fs::write(
        env.library(),
        "[[target]]\nuser = \"root\"\nhost = \"-oProxyCommand=x\"\n",
    )
    .unwrap();
    match env.ask(Request::Reload) {
        Response::Error { message } => assert!(message.contains("строка 1"), "{message}"),
        other => panic!("{other:?}"),
    }
    let st = env.status();
    assert!(st.library_error.is_some());
    assert_eq!(st.tunnels.len(), 1, "previous library still in use");
}

// ---- review bugs #7, #8: one daemon, no races ---------------------------------

#[test]
fn second_daemon_refuses_to_start() {
    let env = Env::new(&library(&[]), "", "");
    let mut second = env.spawn_daemon("");
    let status = second.wait().unwrap();
    assert!(!status.success());
    let log = fs::read_to_string(env.home.join("daemon.log")).unwrap();
    assert!(log.contains("уже запущен"), "{log}");
    assert!(
        matches!(env.ask(Request::Ping), Response::Ok { .. }),
        "first daemon unaffected"
    );
}

#[test]
fn concurrent_clients_leave_a_consistent_state() {
    let ports: Vec<u16> = (0..3).map(|_| free_port()).collect();
    let lib = library(&ports.iter().map(|p| (*p, "")).collect::<Vec<_>>());
    let env = Env::new(&lib, "", "");
    let socket = env.socket();
    std::thread::scope(|s| {
        for i in 0..12 {
            let socket = socket.clone();
            let port = ports[i % 3];
            s.spawn(move || {
                let mut c = Client::connect(&socket).unwrap();
                for _ in 0..5 {
                    let _ = c
                        .request(&Request::Up {
                            selector: port.to_string(),
                        })
                        .unwrap();
                    let _ = c
                        .request(&Request::Down {
                            selector: port.to_string(),
                        })
                        .unwrap();
                }
            });
        }
    });
    // Settle: everything ends stopped or, if an Up came last, up — never stuck.
    for p in &ports {
        let t = env.wait(&p.to_string(), Duration::from_secs(15), |t| {
            matches!(t.phase, Phase::Stopped | Phase::Up)
        });
        if t.phase == Phase::Up {
            env.ok(Request::Down {
                selector: p.to_string(),
            });
            env.wait_phase(&p.to_string(), Phase::Stopped);
        }
        TcpListener::bind(("127.0.0.1", *p)).expect("no leaked ssh holds the port");
    }
}

#[test]
fn shutdown_stops_every_tunnel_and_closes_the_journal() {
    let (a, b) = (free_port(), free_port());
    let mut env = Env::new(&library(&[(a, ""), (b, "")]), "", "");
    env.ok(Request::Up {
        selector: a.to_string(),
    });
    env.ok(Request::Up {
        selector: b.to_string(),
    });
    let pa = env.wait_phase(&a.to_string(), Phase::Up).pid.unwrap();
    let pb = env.wait_phase(&b.to_string(), Phase::Up).pid.unwrap();
    env.ok(Request::Shutdown);
    let mut d = env.daemon.take().unwrap();
    assert!(d.wait().unwrap().success());
    assert!(!alive(pa) && !alive(pb));
    assert!(!env.socket().exists());

    let db = rusqlite_open(&env.home.join(".local/state/scomber/scomber.db"));
    let open: i64 = db
        .query_row("SELECT COUNT(*) FROM sessions WHERE ended_at IS NULL", [], |r| r.get(0))
        .unwrap();
    let total: i64 = db.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
    assert_eq!((open, total), (0, 2));
}

#[test]
fn autostart_tunnels_come_up_with_the_daemon() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "autostart = true")]), "", "");
    env.wait_phase(&port.to_string(), Phase::Up);
}

#[test]
fn selector_errors_are_helpful() {
    let (a, b) = (free_port(), free_port());
    let env = Env::new(&library(&[(a, ""), (b, "")]), "", "");
    match env.ask(Request::Up {
        selector: "root@lab".into(),
    }) {
        Response::Error { message } => assert!(message.contains("нескольким"), "{message}"),
        other => panic!("{other:?}"),
    }
    match env.ask(Request::Up {
        selector: "nobody@nowhere".into(),
    }) {
        Response::Error { message } => assert!(message.contains("не найден"), "{message}"),
        other => panic!("{other:?}"),
    }
}

fn rusqlite_open(path: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(path).unwrap()
}

// ---- phase 4: askpass, prompts, vault ----

use scomber::askpass::Prompt;
use scomber::ipc::{Event, PromptRequest};

/// A TUI stand-in: subscribed, reads prompts.
fn subscriber(env: &Env) -> Client {
    let mut c = env.client();
    assert!(matches!(c.request(&Request::Subscribe).unwrap(), Response::Status(_)));
    c
}

fn next_prompt(c: &mut Client) -> PromptRequest {
    loop {
        match c.read_response() {
            Ok(Response::Event(Event::Prompt(p))) => return p,
            Ok(_) => continue,
            Err(e) => panic!("no prompt: {e}"),
        }
    }
}

/// Like next_prompt, but a missing prompt fails in 10 s with the daemon's view.
fn expect_prompt(env: &Env, c: &mut Client) -> PromptRequest {
    c.set_read_timeout(Some(Duration::from_secs(10)));
    loop {
        match c.read_response() {
            Ok(Response::Event(Event::Prompt(p))) => return p,
            Ok(_) => continue,
            Err(e) => panic!(
                "no prompt: {e}\nstatus: {:#?}\nlog:\n{}",
                env.status().tunnels,
                env.daemon_log()
            ),
        }
    }
}

fn journal(env: &Env) -> Vec<(String, Option<String>, Option<String>)> {
    let db = rusqlite::Connection::open(env.home.join(".local/state/scomber/scomber.db")).unwrap();
    let mut st = db
        .prepare("SELECT target, auth_method, password_from FROM sessions WHERE kind = 'tunnel' ORDER BY id")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn password_without_tui_fails_with_a_clear_reason() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "password=s3cr", "");
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let t = env.wait_phase(&port.to_string(), Phase::Failed);
    let err = t.last_error.unwrap();
    assert!(
        err.contains("нужен пароль") && err.contains("откройте Scomber"),
        "{err}"
    );
}

#[test]
fn typed_password_reaches_ssh_and_is_remembered_in_the_vault() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "password=s3cr", "");
    let mut tui = subscriber(&env);
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let p = next_prompt(&mut tui);
    assert_eq!(
        p.prompt,
        Prompt::Password {
            user: "root".into(),
            host: "lab".into()
        }
    );
    assert_eq!(p.target, "root@lab");
    assert!(!p.vault.exists && !p.retry);

    // Remember needs a vault: create it, then answer.
    env.ok(Request::VaultCreate {
        master: "мастер".into(),
    });
    env.ok(Request::Answer {
        id: p.id,
        value: Some("s3cr".into()),
        remember: true,
    });
    let t = env.wait_phase(&port.to_string(), Phase::Up);
    assert_eq!(t.auth.unwrap().method, "password");
    assert_eq!(journal(&env).last().unwrap().2.as_deref(), Some("typed"));

    // Next time the vault answers by itself: no prompt.
    env.ok(Request::Down {
        selector: port.to_string(),
    });
    env.wait_phase(&port.to_string(), Phase::Stopped);
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    env.wait_phase(&port.to_string(), Phase::Up);
    assert_eq!(journal(&env).last().unwrap().2.as_deref(), Some("vault"));
    let raw = fs::read(env.home.join(".local/share/scomber/vault.age"))
        .or_else(|_| fs::read(env.home.join(".config/scomber/vault.age")))
        .expect("vault file");
    assert!(!String::from_utf8_lossy(&raw).contains("s3cr"), "encrypted");
    assert!(!env.daemon_log().contains("s3cr"), "never logged");

    // Locked vault: the user is asked again.
    env.ok(Request::VaultLock);
    env.ok(Request::Down {
        selector: port.to_string(),
    });
    env.wait_phase(&port.to_string(), Phase::Stopped);
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let p = next_prompt(&mut tui);
    assert!(p.vault.exists && !p.vault.unlocked);
    env.ok(Request::Answer {
        id: p.id,
        value: Some("s3cr".into()),
        remember: false,
    });
    env.wait_phase(&port.to_string(), Phase::Up);
}

#[test]
fn wrong_saved_password_is_not_retried_blindly() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "password=new-one", "");
    let mut tui = subscriber(&env);
    env.ok(Request::VaultCreate { master: "m".into() });
    // Store an outdated password through a first prompt.
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let p = next_prompt(&mut tui);
    env.ok(Request::Answer {
        id: p.id,
        value: Some("old-one".into()),
        remember: true,
    });
    // ssh asks again: this time the daemon must not answer from the vault.
    let p = next_prompt(&mut tui);
    assert!(p.retry, "{p:?}");
    env.ok(Request::Answer {
        id: p.id,
        value: Some("new-one".into()),
        remember: true,
    });
    env.wait_phase(&port.to_string(), Phase::Up);
}

#[test]
fn unknown_host_key_needs_a_decision() {
    let port = free_port();
    let env = Env::new(&library(&[(port, "")]), "hostkey", "");
    let mut tui = subscriber(&env);
    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let p = expect_prompt(&env, &mut tui);
    assert!(
        matches!(&p.prompt, Prompt::HostKey { fingerprint: Some(f), .. } if f == "SHA256:FAKEhostkeyFAKEhostkey"),
        "{p:?}"
    );
    env.ok(Request::Answer {
        id: p.id,
        value: None,
        remember: false,
    });
    let t = env.wait_phase(&port.to_string(), Phase::Failed);
    let err = t.last_error.unwrap();
    assert!(err.contains("ключ сервера не принят"), "{err}");

    env.ok(Request::Up {
        selector: port.to_string(),
    });
    let p = expect_prompt(&env, &mut tui);
    env.ok(Request::Answer {
        id: p.id,
        value: Some("yes".into()),
        remember: false,
    });
    env.wait_phase(&port.to_string(), Phase::Up);
}

#[test]
fn askpass_needs_a_known_token() {
    let env = Env::new(&library(&[]), "", "");
    match env.ask(Request::Askpass {
        token: "forged".into(),
        prompt: "root@lab's password: ".into(),
    }) {
        Response::Error { message } => assert!(message.contains("токен"), "{message}"),
        other => panic!("{other:?}"),
    }
    // A token for a session: its target decides what the vault may give.
    let token = env.ok(Request::NewToken {
        target: "root@lab".into(),
    });
    assert_eq!(token.len(), 32);
    match env.ask(Request::VaultUnlock { master: "x".into() }) {
        Response::Error { message } => assert!(message.contains("ещё нет") || message.contains("нет"), "{message}"),
        other => panic!("{other:?}"),
    }
}

// ---- phase 5: connections outside Scomber ----

#[test]
fn foreign_ssh_is_seen_journaled_and_closed() {
    let env = Env::new(&library(&[]), "", "scan_interval_secs = 1\n");
    let mut sub = subscriber(&env);
    // An ssh the user started by hand: waits for a banner that never comes.
    let mut child = Command::new("ssh")
        .args([
            "-F",
            "/dev/null",
            "-o",
            "ProxyCommand=sleep 30",
            "-p",
            "2299",
            "ops@seen-by-scan.invalid",
            "true",
        ])
        .stderr(Stdio::null())
        .spawn()
        .expect("ssh");
    let deadline = Instant::now() + Duration::from_secs(10);
    let f = loop {
        if let Some(f) = env.status().foreign.into_iter().find(|f| f.pid == child.id()) {
            break f;
        }
        assert!(Instant::now() < deadline, "not seen:\n{}", env.daemon_log());
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(f.target, "ops@seen-by-scan.invalid:2299");
    // The TUI hears about it as an event, and its stream survives the scans.
    loop {
        match sub
            .read_response()
            .unwrap_or_else(|e| panic!("{e}\n{}", env.daemon_log()))
        {
            Response::Event(Event::Foreign { connections: list }) if list.iter().any(|x| x.pid == child.id()) => break,
            _ => continue,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let deadline = Instant::now() + Duration::from_secs(10);
    while env.status().foreign.iter().any(|f| f.pid == child.id()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(100));
    }
    let db = rusqlite_open(&env.home.join(".local/state/scomber/scomber.db"));
    let (origin, ended, reason): (String, Option<i64>, Option<String>) = db
        .query_row(
            "SELECT origin, ended_at, exit_reason FROM sessions WHERE target = 'ops@seen-by-scan.invalid:2299'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(origin, "foreign");
    assert!(ended.is_some());
    assert_eq!(reason.as_deref(), Some("процесс завершён"));
    let sources: String = db
        .query_row(
            "SELECT sources FROM candidates WHERE target = 'ops@seen-by-scan.invalid:2299'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sources, "process", "not in the library: a candidate");
}
