//! `scomber daemon`: the only owner of tunnels.
//!
//! One actor loop holds all state; IPC connections and tunnel runners talk to
//! it through channels. ssh processes are children of the daemon, so there is
//! nothing to "adopt" after a restart (Tynec review bug #4) and no process is
//! left unseen (orphans): tunnels live exactly as long as the daemon.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Instant;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::askpass::Prompt;
use crate::db::Db;
use crate::fsutil;
use crate::ipc::{DaemonStatus, Event, Request, Response, TunnelStatus};
use crate::ipc::{PromptRequest, VaultEntryInfo, VaultInfo};
use crate::library::Library;
use crate::model::TargetKey;
use crate::paths::Paths;
use crate::settings::Settings;
use crate::tunnel::{self, Phase, Report, TunnelId, TunnelSpec};
use crate::vault::{EntryKind, Vault, VaultError};

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn log(level: &str, message: &str) {
    eprintln!("{level}: {message}");
}

struct Entry {
    /// What the library currently says (None: removed from the library).
    configured: Option<TunnelSpec>,
    /// What is running right now (None when stopped).
    running: Option<TunnelSpec>,
    status: TunnelStatus,
    stop: Option<watch::Sender<bool>>,
    task: Option<JoinHandle<()>>,
    /// Open row in the sessions journal while the tunnel is up.
    session: Option<i64>,
    /// The askpass token of the running tunnel.
    token: Option<String>,
    /// ssh waits for the user (a prompt is open): the runner pauses its deadline.
    asking: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Who may ask through a token.
struct TokenInfo {
    target: TargetKey,
    /// Tunnel id, or None for a TUI session.
    tunnel: Option<TunnelId>,
    password_prompts: u32,
    /// How the last password was given: vault | typed.
    password_from: Option<&'static str>,
}

/// An askpass call waiting for the user.
struct Pending {
    reply: Reply,
    token: String,
    request: PromptRequest,
    asked: Instant,
}

impl Entry {
    fn spec(&self) -> &TunnelSpec {
        self.running
            .as_ref()
            .or(self.configured.as_ref())
            .expect("entry has a spec")
    }
}

type Reply = oneshot::Sender<Response>;

struct Daemon {
    settings: Settings,
    library_path: std::path::PathBuf,
    library_error: Option<String>,
    entries: BTreeMap<TunnelId, Entry>,
    db: Option<Db>,
    events: broadcast::Sender<Event>,
    reports: mpsc::Sender<(TunnelId, Report)>,
    socket: PathBuf,
    vault_path: PathBuf,
    vault: Option<Vault>,
    vault_used: Instant,
    tokens: HashMap<String, TokenInfo>,
    pending: BTreeMap<u64, Pending>,
    next_prompt: u64,
    /// Connections seen in /proc, by pid, with their journal rows.
    foreign: BTreeMap<u32, (crate::procscan::Foreign, Option<i64>)>,
    /// Targets in the library, to tell candidates from known ones.
    known_targets: std::collections::HashSet<String>,
}

impl Daemon {
    fn emit_log(&self, level: &str, message: impl Into<String>) {
        let message = message.into();
        log(level, &message);
        let _ = self.events.send(Event::Log {
            level: level.into(),
            message,
            at: now(),
        });
    }

    fn emit_tunnel(&self, id: &TunnelId) {
        if let Some(e) = self.entries.get(id) {
            let _ = self.events.send(Event::Tunnel(e.status.clone()));
        }
    }

    fn blank_status(spec: &TunnelSpec) -> TunnelStatus {
        TunnelStatus {
            id: spec.id.clone(),
            target: spec.target.to_string(),
            route: spec.tunnel.route(),
            comment: spec.tunnel.comment.clone(),
            phase: Phase::Stopped,
            pid: None,
            since: now(),
            auth: None,
            last_error: None,
            attempt: 0,
            retry_at: None,
            stale: None,
            autostart: spec.tunnel.autostart,
            bytes_read: 0,
            bytes_written: 0,
            stderr_bytes: 0,
        }
    }

    /// Bring entries in line with library.toml. Running tunnels are never touched:
    /// a changed or removed entry is only marked, the user decides when to restart.
    fn reload(&mut self) -> Result<String, String> {
        let library = match Library::load(&self.library_path) {
            Ok(l) => {
                self.known_targets = l.targets().iter().map(|t| t.key.to_string()).collect();
                l
            }
            Err(e) => {
                let msg = e.to_string();
                self.library_error = Some(msg.clone());
                self.emit_log(
                    "error",
                    tf!(
                        "библиотека не перечитана, работаю с прежней: {msg}",
                        "library not reloaded, keeping the previous one: {msg}"
                    ),
                );
                return Err(msg);
            }
        };
        self.library_error = None;
        let mut wanted: BTreeMap<TunnelId, TunnelSpec> = BTreeMap::new();
        for t in library.targets() {
            for tn in &t.tunnels {
                let spec = TunnelSpec::from_library(t, tn);
                wanted.insert(spec.id.clone(), spec);
            }
        }

        let mut changed = Vec::new();
        for (id, e) in self.entries.iter_mut() {
            match wanted.remove(id) {
                Some(spec) => {
                    e.status.comment = spec.tunnel.comment.clone();
                    e.status.autostart = spec.tunnel.autostart;
                    e.status.stale = match &e.running {
                        Some(r) if !r.same_connection(&spec) => Some(
                            t!(
                                "параметры в библиотеке изменены — перезапустите туннель",
                                "settings changed in the library — restart the tunnel"
                            )
                            .into(),
                        ),
                        _ => None,
                    };
                    if e.running.is_none() {
                        e.status.route = spec.tunnel.route();
                    }
                    e.configured = Some(spec);
                }
                None => {
                    e.configured = None;
                    e.status.stale = Some(
                        t!(
                            "туннель удалён из библиотеки — работает до остановки",
                            "tunnel removed from the library — runs until stopped"
                        )
                        .into(),
                    );
                }
            }
            changed.push(id.clone());
        }
        // Forget stopped entries that left the library.
        self.entries
            .retain(|_, e| e.configured.is_some() || e.running.is_some());
        let added = wanted.len();
        for (id, spec) in wanted {
            let status = Self::blank_status(&spec);
            self.entries.insert(
                id.clone(),
                Entry {
                    configured: Some(spec),
                    running: None,
                    status,
                    stop: None,
                    task: None,
                    session: None,
                    token: None,
                    asking: Default::default(),
                },
            );
            changed.push(id);
        }
        for id in changed {
            self.emit_tunnel(&id);
        }
        Ok(tf!(
            "библиотека перечитана: туннелей {}, новых {added}",
            "library reloaded: {} tunnels, {added} new",
            self.entries.len()
        ))
    }

    /// `user@host#bind`, a local port, or a target that has exactly one tunnel.
    fn resolve(&self, selector: &str) -> Result<TunnelId, String> {
        let sel = selector.trim();
        if self.entries.contains_key(&TunnelId(sel.to_string())) {
            return Ok(TunnelId(sel.to_string()));
        }
        let matches: Vec<&TunnelId> = if let Ok(port) = sel.parse::<u16>() {
            self.entries
                .iter()
                .filter(|(_, e)| e.spec().tunnel.bind.port == port)
                .map(|(id, _)| id)
                .collect()
        } else {
            self.entries
                .iter()
                .filter(|(_, e)| e.spec().target.to_string() == sel)
                .map(|(id, _)| id)
                .collect()
        };
        match matches.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(tf!(
                "туннель «{sel}» не найден; см. scomber status",
                "tunnel \"{sel}\" not found; see scomber status"
            )),
            many => Err(tf!(
                "«{sel}» подходит к нескольким туннелям, уточните: {}",
                "\"{sel}\" matches several tunnels, be more specific: {}",
                many.iter().map(|i| i.0.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    fn start(&mut self, id: &TunnelId) -> Result<String, String> {
        let settings = self.settings.clone();
        let reports = self.reports.clone();
        let e = self
            .entries
            .get_mut(id)
            .ok_or(t!("нет такого туннеля", "no such tunnel"))?;
        if e.running.is_some() {
            return Err(tf!("{id} уже {}", "{id} is already {}", e.status.phase.label()));
        }
        let spec = e.configured.clone().ok_or(t!(
            "туннеля больше нет в библиотеке",
            "the tunnel is no longer in the library"
        ))?;
        let (stop_tx, stop_rx) = watch::channel(false);
        let token = crate::askpass::new_token();
        let env = crate::askpass::env(&token, &self.socket);
        e.token = Some(token.clone());
        e.asking.store(false, std::sync::atomic::Ordering::Release);
        e.task = Some(tokio::spawn(tunnel::run(
            spec.clone(),
            settings,
            env,
            e.asking.clone(),
            stop_rx,
            reports,
        )));
        self.tokens.insert(
            token,
            TokenInfo {
                target: spec.target.clone(),
                tunnel: Some(id.clone()),
                password_prompts: 0,
                password_from: None,
            },
        );
        let e = self.entries.get_mut(id).expect("entry");
        e.stop = Some(stop_tx);
        e.status = TunnelStatus {
            phase: Phase::Connecting,
            ..Self::blank_status(&spec)
        };
        e.running = Some(spec);
        self.emit_tunnel(id);
        Ok(tf!("{id}: запускается", "{id}: starting"))
    }

    fn stop(&mut self, id: &TunnelId) -> Result<String, String> {
        let e = self
            .entries
            .get_mut(id)
            .ok_or(t!("нет такого туннеля", "no such tunnel"))?;
        match &e.stop {
            Some(stop) if e.running.is_some() => {
                let _ = stop.send(true);
                e.status.phase = Phase::Stopping;
                e.status.since = now();
                self.emit_tunnel(id);
                Ok(tf!("{id}: останавливается", "{id}: stopping"))
            }
            _ => {
                if e.status.phase == Phase::Failed {
                    e.status.phase = Phase::Stopped;
                    e.status.since = now();
                    self.emit_tunnel(id);
                }
                Err(tf!("{id} не запущен", "{id} is not running"))
            }
        }
    }

    fn on_report(&mut self, id: TunnelId, report: Report) {
        let Some(e) = self.entries.get_mut(&id) else { return };
        let t = now();
        let mut journal_end: Option<(i64, String, bool)> = None;
        let mut journal_start = false;
        let mut log_line: Option<(&str, String)> = None;
        match report {
            Report::Knocking => {
                e.status.phase = Phase::Knocking;
                e.status.since = t;
            }
            Report::Connecting { pid } => {
                // A new ssh: a saved password gets its chance again.
                if let Some(info) = e.token.as_ref().and_then(|t| self.tokens.get_mut(t)) {
                    info.password_prompts = 0;
                    info.password_from = None;
                }
                e.status.phase = Phase::Connecting;
                e.status.pid = Some(pid);
                e.status.since = t;
                e.status.retry_at = None;
            }
            Report::Up { pid, auth } => {
                e.status.phase = Phase::Up;
                e.status.pid = Some(pid);
                e.status.since = t;
                e.status.auth = auth.clone();
                e.status.last_error = None;
                journal_start = true;
                let how = auth
                    .map(|a| tf!(", вход: {}", ", login: {}", a.describe()))
                    .unwrap_or_default();
                log_line = Some((
                    "info",
                    tf!("{id}: работает (PID {pid}{how})", "{id}: up (PID {pid}{how})"),
                ));
            }
            Report::Auth(auth) => {
                log_line = Some(("info", tf!("{id}: вход: {}", "{id}: login: {}", auth.describe())));
                if let (Some(row), Some(db)) = (e.session, self.db.as_ref()) {
                    let _ = db.conn().execute(
                        "UPDATE sessions SET auth_method = ?1, auth_key = ?2, auth_key_fp = ?3 WHERE id = ?4",
                        rusqlite::params![auth.method, auth.key, auth.fingerprint, row],
                    );
                }
                e.status.auth = Some(auth);
            }
            Report::Io {
                read,
                written,
                stderr_bytes,
            } => {
                e.status.bytes_read = read;
                e.status.bytes_written = written;
                e.status.stderr_bytes = stderr_bytes;
            }
            Report::Backoff {
                reason,
                retry_in,
                attempt,
            } => {
                if let Some(s) = e.session.take() {
                    journal_end = Some((s, reason.clone(), true));
                }
                e.status.phase = Phase::Backoff;
                e.status.pid = None;
                e.status.since = t;
                e.status.attempt = attempt;
                e.status.retry_at = Some(t + retry_in.as_secs() as i64);
                e.status.last_error = Some(reason.clone());
                log_line = Some((
                    "error",
                    tf!(
                        "{id}: соединение потеряно: {reason}; повтор через {} с (попытка {attempt})",
                        "{id}: connection lost: {reason}; retry in {} s (attempt {attempt})",
                        retry_in.as_secs()
                    ),
                ));
            }
            Report::Finished { reason } => {
                if let Some(tok) = e.token.take() {
                    self.tokens.remove(&tok);
                    let stale: Vec<u64> = self
                        .pending
                        .iter()
                        .filter(|(_, p)| p.token == tok)
                        .map(|(id, _)| *id)
                        .collect();
                    for pid in stale {
                        if let Some(p) = self.pending.remove(&pid) {
                            let _ = p.reply.send(Response::Error {
                                message: t!("соединение закрыто", "connection closed").into(),
                            });
                            let _ = self.events.send(Event::PromptDone { id: pid });
                        }
                    }
                }
                if let Some(s) = e.session.take() {
                    journal_end = Some((
                        s,
                        reason
                            .clone()
                            .unwrap_or_else(|| t!("остановлен пользователем", "stopped by the user").into()),
                        reason.is_some(),
                    ));
                }
                e.running = None;
                e.stop = None;
                e.task = None;
                e.status.pid = None;
                e.status.since = t;
                e.status.retry_at = None;
                // The running spec is gone; show what the library says now.
                e.status.stale = None;
                if let Some(spec) = &e.configured {
                    e.status.route = spec.tunnel.route();
                }
                match reason {
                    Some(r) => {
                        e.status.phase = Phase::Failed;
                        e.status.last_error = Some(r.clone());
                        log_line = Some(("error", format!("{id}: {r}")));
                    }
                    None => {
                        e.status.phase = Phase::Stopped;
                        log_line = Some(("info", tf!("{id}: остановлен", "{id}: stopped")));
                    }
                }
            }
        }
        if journal_start {
            e.session = self.db.as_ref().and_then(|db| journal_open(db, &e.status).ok());
            let from = e
                .token
                .as_ref()
                .and_then(|t| self.tokens.get(t))
                .and_then(|i| i.password_from);
            if let (Some(row), Some(from), Some(db)) = (e.session, from, self.db.as_ref()) {
                let _ = db.conn().execute(
                    "UPDATE sessions SET password_from = ?1 WHERE id = ?2",
                    rusqlite::params![from, row],
                );
            }
        }
        if let (Some((row, reason, failed)), Some(db)) = (journal_end, self.db.as_ref()) {
            let _ = journal_close(db, row, &reason, failed, e.status.bytes_read, e.status.bytes_written);
        }
        let gone = e.running.is_none() && e.configured.is_none();
        self.emit_tunnel(&id);
        if gone {
            self.entries.remove(&id);
        }
        if let Some((level, msg)) = log_line {
            self.emit_log(level, msg);
        }
    }

    fn status(&self) -> DaemonStatus {
        DaemonStatus {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
            library: self.library_path.display().to_string(),
            library_error: self.library_error.clone(),
            tunnels: self.entries.values().map(|e| e.status.clone()).collect(),
            foreign: self.foreign.values().map(|(f, _)| f.clone()).collect(),
        }
    }

    fn handle(&mut self, req: Request) -> Response {
        let result = match req {
            Request::Ping => Ok("pong".into()),
            Request::Status => return Response::Status(self.status()),
            Request::Reload => self.reload(),
            Request::Up { selector } => self.resolve(&selector).and_then(|id| self.start(&id)),
            Request::Down { selector } => self.resolve(&selector).and_then(|id| self.stop(&id)),
            Request::NewToken { target } => match target.parse::<TargetKey>() {
                Ok(key) => {
                    let token = crate::askpass::new_token();
                    self.tokens.insert(
                        token.clone(),
                        TokenInfo {
                            target: key,
                            tunnel: None,
                            password_prompts: 0,
                            password_from: None,
                        },
                    );
                    Ok(token)
                }
                Err(e) => Err(e),
            },
            Request::DropToken { token } => {
                self.tokens.remove(&token);
                Ok("ok".into())
            }
            Request::Answer { id, value, remember } => self.answer(id, value, remember),
            Request::VaultStatus => return Response::Vault(self.vault_info()),
            Request::VaultCreate { master } => self.vault_open(&master, true),
            Request::VaultUnlock { master } => self.vault_open(&master, false),
            Request::VaultLock => {
                self.vault = None;
                self.emit_vault();
                Ok(t!("хранилище заблокировано", "vault locked").into())
            }
            Request::VaultRemove { kind, name } => match &mut self.vault {
                None => Err(t!("хранилище заблокировано", "vault locked").into()),
                Some(v) => match v.remove(kind, &name) {
                    Ok(true) => {
                        self.emit_vault();
                        Ok(tf!(
                            "{} для {name} удалён из хранилища",
                            "{} for {name} removed from the vault",
                            kind.label()
                        ))
                    }
                    Ok(false) => Err(tf!("в хранилище нет записи {name}", "no entry {name} in the vault")),
                    Err(e) => Err(e.to_string()),
                },
            },
            Request::VaultChangeMaster { old, new } => match Vault::open(&self.vault_path, &old) {
                Ok(mut v) => match v.change_master(&new) {
                    Ok(()) => {
                        self.vault = Some(v);
                        self.vault_used = Instant::now();
                        self.emit_vault();
                        Ok(t!("мастер-пароль изменён", "master password changed").into())
                    }
                    Err(e) => Err(e.to_string()),
                },
                Err(e) => Err(e.to_string()),
            },
            Request::Restart { .. } | Request::Subscribe | Request::Shutdown | Request::Askpass { .. } => {
                unreachable!("handled by the main loop or the connection")
            }
        };
        match result {
            Ok(message) => Response::Ok { message },
            Err(message) => Response::Error { message },
        }
    }

    /// A /proc scan finished: journal new and gone foreign connections.
    fn on_scan(&mut self, found: Vec<crate::procscan::Foreign>) {
        let t = now();
        let pids: std::collections::HashSet<u32> = found.iter().map(|f| f.pid).collect();
        let gone: Vec<u32> = self.foreign.keys().filter(|p| !pids.contains(p)).copied().collect();
        for pid in gone {
            if let Some((f, row)) = self.foreign.remove(&pid) {
                if let (Some(db), Some(row)) = (&self.db, row) {
                    let _ = db.foreign_close(row, t, f.bytes_read, f.bytes_written);
                }
                self.emit_log(
                    "info",
                    tf!(
                        "{}: {} завершён (PID {pid})",
                        "{}: {} ended (PID {pid})",
                        f.target,
                        f.kind.label()
                    ),
                );
            }
        }
        for f in found {
            match self.foreign.get_mut(&f.pid) {
                Some((old, _)) => *old = f,
                None => {
                    let row = self.db.as_ref().and_then(|db| db.foreign_open(&f).ok());
                    if !self.known_targets.contains(&f.target)
                        && let Some(db) = &self.db
                    {
                        let _ = db.candidate_seen(&f.target, "process", t);
                    }
                    self.emit_log(
                        "info",
                        tf!(
                            "{}: {} вне Scomber (PID {})",
                            "{}: {} outside Scomber (PID {})",
                            f.target,
                            f.kind.label(),
                            f.pid
                        ),
                    );
                    self.foreign.insert(f.pid, (f, row));
                }
            }
        }
        let _ = self.events.send(Event::Foreign {
            connections: self.foreign.values().map(|(f, _)| f.clone()).collect(),
        });
    }

    fn vault_info(&self) -> VaultInfo {
        VaultInfo {
            exists: Vault::exists(&self.vault_path),
            unlocked: self.vault.is_some(),
            entries: self
                .vault
                .iter()
                .flat_map(|v| v.entries())
                .map(|e| VaultEntryInfo {
                    kind: e.kind,
                    name: e.name.clone(),
                    added: e.added,
                    used: e.used,
                })
                .collect(),
        }
    }

    fn emit_vault(&self) {
        let _ = self.events.send(Event::Vault(self.vault_info()));
    }

    fn vault_open(&mut self, master: &str, create: bool) -> Result<String, String> {
        if master.is_empty() {
            return Err(t!("пустой мастер-пароль", "empty master password").into());
        }
        let r = if create {
            Vault::create(&self.vault_path, master)
        } else {
            Vault::open(&self.vault_path, master)
        };
        match r {
            Ok(v) => {
                self.vault = Some(v);
                self.vault_used = Instant::now();
                self.emit_vault();
                Ok(if create {
                    t!("хранилище создано и открыто", "vault created and unlocked").into()
                } else {
                    t!("хранилище открыто", "vault unlocked").into()
                })
            }
            Err(VaultError::WrongPassword) => {
                self.emit_log(
                    "error",
                    t!("хранилище: неверный мастер-пароль", "vault: wrong master password"),
                );
                Err(VaultError::WrongPassword.to_string())
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// Lock the vault after `vault_lock_minutes` without use.
    fn vault_autolock(&mut self) {
        let limit = Duration::from_secs(u64::from(self.settings.vault_lock_minutes) * 60);
        if self.vault.is_some() && self.settings.vault_lock_minutes > 0 && self.vault_used.elapsed() >= limit {
            self.vault = None;
            self.emit_log(
                "info",
                t!(
                    "хранилище заблокировано: долго не использовалось",
                    "vault locked: unused for a while"
                ),
            );
            self.emit_vault();
        }
    }

    /// ssh (through `scomber` as askpass) wants something. Answer now from the
    /// vault, or keep `reply` until the user answers in the TUI.
    fn askpass(&mut self, token: String, text: String, reply: Reply) {
        let Some(info) = self.tokens.get_mut(&token) else {
            let _ = reply.send(Response::Error {
                message: t!("неизвестный askpass-токен", "unknown askpass token").into(),
            });
            return;
        };
        let prompt = Prompt::classify(&text);
        let target = info.target.clone();
        let origin = match &info.tunnel {
            Some(id) => tf!(
                "туннель {}",
                "tunnel {}",
                id.0.split_once('#').map_or(id.0.as_str(), |(_, b)| b)
            ),
            None => t!("сессия", "session").to_string(),
        };
        let mut retry = false;
        // What the vault may answer: a password only for exactly this target's user and host.
        let stored: Option<(EntryKind, String)> = match &prompt {
            Prompt::Password { user, host } => {
                info.password_prompts += 1;
                retry = info.password_prompts > 1;
                (user == &target.user && host == &target.host && !retry)
                    .then(|| (EntryKind::Password, target.to_string()))
            }
            Prompt::Passphrase { key } => Some((EntryKind::Passphrase, key.clone())),
            _ => None,
        };
        if let (Some((kind, name)), Some(v)) = (&stored, &mut self.vault)
            && let Some(secret) = v.get(*kind, name).map(str::to_owned)
        {
            v.mark_used(*kind, name, now());
            self.vault_used = Instant::now();
            if *kind == EntryKind::Password
                && let Some(info) = self.tokens.get_mut(&token)
            {
                info.password_from = Some("vault");
            }
            self.emit_log(
                "info",
                tf!("{target}: {} из хранилища", "{target}: {} from the vault", kind.label()),
            );
            let _ = self.events.send(Event::Answered {
                token,
                source: "vault".into(),
            });
            let _ = reply.send(Response::Secret { value: secret });
            return;
        }
        if retry {
            self.emit_log(
                "error",
                tf!("{target}: пароль не подошёл", "{target}: password rejected"),
            );
        }
        // Nobody to ask: say what is needed instead of hanging. A TUI session's own
        // ssh waits instead: that TUI is about to subscribe (it may have just started us).
        let from_tui = self.tokens.get(&token).is_some_and(|i| i.tunnel.is_none());
        if self.events.receiver_count() == 0 && !from_tui {
            let what = match &prompt {
                Prompt::Password { .. } => t!("нужен пароль", "a password is needed"),
                Prompt::Passphrase { .. } => t!("нужна парольная фраза ключа", "the key passphrase is needed"),
                Prompt::HostKey { .. } => t!(
                    "ключ сервера ещё не известен, его нужно подтвердить",
                    "the server key is not known yet and must be confirmed"
                ),
                Prompt::Other => t!("ssh задаёт вопрос", "ssh asks a question"),
            };
            let message = tf!(
                "{target}: {what} — откройте Scomber (scomber), чтобы ответить",
                "{target}: {what} — open Scomber (scomber) to answer"
            );
            self.emit_log("error", message.clone());
            let _ = reply.send(Response::Error { message });
            return;
        }
        let id = self.next_prompt;
        self.next_prompt += 1;
        let request = PromptRequest {
            id,
            target: target.to_string(),
            origin,
            prompt,
            text,
            retry,
            vault: VaultInfo {
                entries: Vec::new(),
                ..self.vault_info()
            },
        };
        let _ = self.events.send(Event::Prompt(request.clone()));
        self.set_asking(&token, true);
        self.pending.insert(
            id,
            Pending {
                reply,
                token,
                request,
                asked: Instant::now(),
            },
        );
    }

    fn set_asking(&self, token: &str, on: bool) {
        let on = on || self.pending.values().any(|p| p.token == token);
        if let Some(id) = self.tokens.get(token).and_then(|i| i.tunnel.as_ref())
            && let Some(e) = self.entries.get(id)
        {
            e.asking.store(on, std::sync::atomic::Ordering::Release);
        }
    }

    fn answer(&mut self, id: u64, value: Option<String>, remember: bool) -> Result<String, String> {
        let p = self
            .pending
            .remove(&id)
            .ok_or(t!("вопрос уже закрыт", "the question is already closed"))?;
        let _ = self.events.send(Event::PromptDone { id });
        self.set_asking(&p.token, false);
        let Some(value) = value else {
            let message = match &p.request.prompt {
                Prompt::HostKey { .. } => t!("ключ сервера не принят", "server key not accepted"),
                Prompt::Password { .. } => t!("пароль не введён", "no password entered"),
                Prompt::Passphrase { .. } => t!("парольная фраза не введена", "no passphrase entered"),
                Prompt::Other => t!("вопрос ssh остался без ответа", "the ssh question was not answered"),
            };
            let _ = p.reply.send(Response::Error {
                message: format!("{}: {message}", p.request.target),
            });
            return Ok(t!("отказ передан ssh", "refusal passed to ssh").into());
        };
        let mut msg = t!("ответ передан ssh", "answer passed to ssh").to_string();
        let target = p.request.target.clone();
        let save: Option<(EntryKind, String)> = match &p.request.prompt {
            Prompt::Password { .. } => Some((EntryKind::Password, target.clone())),
            Prompt::Passphrase { key } => Some((EntryKind::Passphrase, key.clone())),
            _ => None,
        };
        if let Some((kind, _)) = &save
            && *kind == EntryKind::Password
            && let Some(info) = self.tokens.get_mut(&p.token)
        {
            info.password_from = Some("typed");
        }
        if remember && let Some((kind, name)) = save {
            match &mut self.vault {
                Some(v) => match v.set(kind, &name, &value, now()) {
                    Ok(()) => {
                        self.vault_used = Instant::now();
                        msg = tf!(
                            "{} для {name} сохранён в хранилище",
                            "{} for {name} saved in the vault",
                            kind.label()
                        );
                        self.emit_vault();
                    }
                    Err(e) => msg = tf!("ответ передан, но не сохранён: {e}", "answer passed but not saved: {e}"),
                },
                None => {
                    msg = t!(
                        "ответ передан, но хранилище заблокировано — не сохранён",
                        "answer passed, but the vault is locked — not saved"
                    )
                    .into()
                }
            }
        }
        let _ = self.events.send(Event::Answered {
            token: p.token,
            source: "typed".into(),
        });
        let _ = p.reply.send(Response::Secret { value });
        Ok(msg)
    }

    /// Prompts nobody answered in time get a refusal, so ssh does not hang.
    fn expire_prompts(&mut self) {
        let old: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| p.asked.elapsed() >= crate::askpass::PROMPT_TIMEOUT)
            .map(|(id, _)| *id)
            .collect();
        for id in old {
            if let Some(p) = self.pending.remove(&id) {
                self.set_asking(&p.token, false);
                let _ = p.reply.send(Response::Error {
                    message: tf!("{}: нет ответа", "{}: no answer", p.request.target),
                });
                let _ = self.events.send(Event::PromptDone { id });
                self.emit_log(
                    "error",
                    tf!(
                        "{}: вопрос ssh остался без ответа",
                        "{}: the ssh question was not answered",
                        p.request.target
                    ),
                );
            }
        }
    }

    /// Prompts still open, for a TUI that subscribes later.
    fn open_prompts(&self) -> Vec<PromptRequest> {
        self.pending.values().map(|p| p.request.clone()).collect()
    }

    async fn shutdown(&mut self) {
        self.emit_log(
            "info",
            t!(
                "демон останавливается, туннели закрываются",
                "daemon stopping, closing tunnels"
            ),
        );
        let mut tasks = Vec::new();
        for e in self.entries.values_mut() {
            if let Some(stop) = &e.stop {
                let _ = stop.send(true);
            }
            if let Some(t) = e.task.take() {
                tasks.push(t);
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            for t in tasks {
                let _ = t.await;
            }
        })
        .await;
        if let Some(db) = &self.db {
            let _ = db.conn().execute(
                "UPDATE sessions SET ended_at = ?1, exit_reason = ?2 WHERE ended_at IS NULL AND (origin = 'foreign' OR (origin = 'own' AND kind = 'tunnel'))",
                rusqlite::params![now(), t!("демон остановлен", "daemon stopped")],
            );
        }
    }
}

fn journal_open(db: &Db, s: &TunnelStatus) -> anyhow::Result<i64> {
    let bind = s.id.0.split_once('#').map(|(_, b)| b.to_string());
    let a = s.auth.as_ref();
    db.conn().execute(
        "INSERT INTO sessions(target, kind, tunnel_bind, origin, pid, started_at, auth_method, auth_key, auth_key_fp)
         VALUES (?1, 'tunnel', ?2, 'own', ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            s.target,
            bind,
            s.pid,
            s.since,
            a.map(|a| a.method.clone()),
            a.and_then(|a| a.key.clone()),
            a.and_then(|a| a.fingerprint.clone()),
        ],
    )?;
    Ok(db.conn().last_insert_rowid())
}

fn journal_close(db: &Db, row: i64, reason: &str, failed: bool, read: u64, written: u64) -> anyhow::Result<()> {
    db.conn().execute(
        "UPDATE sessions SET ended_at = ?1, exit_reason = ?2, failed = ?3, bytes_read = ?4, bytes_written = ?5 WHERE id = ?6",
        rusqlite::params![now(), reason, failed, read as i64, written as i64, row],
    )?;
    Ok(())
}

enum Msg {
    Request(Request, Reply),
    Subscribe(oneshot::Sender<(DaemonStatus, broadcast::Receiver<Event>)>),
    /// The reply, and a signal the connection gives once it has written it.
    Shutdown(Reply, oneshot::Receiver<()>),
}

/// Run the daemon in the foreground until SIGTERM/SIGINT or a Shutdown request.
pub async fn run(paths: Paths, library_path: std::path::PathBuf) -> anyhow::Result<()> {
    fsutil::ensure_private_dir(&paths.runtime_dir)?;
    // One daemon per user: an flock, released by the kernel even after a crash.
    let lock_path = paths.runtime_dir.join("daemon.lock");
    let lock = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&lock_path)
            .with_context(|| tf!("не удалось создать {}", "cannot create {}", lock_path.display()))?
    };
    if lock.try_lock().is_err() {
        anyhow::bail!(tf!(
            "демон уже запущен ({})",
            "the daemon is already running ({})",
            lock_path.display()
        ));
    }
    let socket = paths.daemon_socket();
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)
        .with_context(|| tf!("не удалось открыть сокет {}", "cannot open socket {}", socket.display()))?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;

    let settings = Settings::load(&paths.settings_file())?;
    let db = match Db::open(&paths.database_file()) {
        Ok(db) => {
            // Sessions left open by a crash.
            let _ = db.conn().execute(
                "UPDATE sessions SET ended_at = started_at, exit_reason = ?1 WHERE ended_at IS NULL AND origin = 'own' AND kind = 'tunnel'",
                rusqlite::params![t!("демон был прерван", "the daemon was interrupted")],
            );
            // Foreign connections seen before: we no longer know when they ended.
            let _ = db.conn().execute(
                "UPDATE sessions SET ended_at = ?1, exit_reason = ?2 WHERE ended_at IS NULL AND origin = 'foreign'",
                rusqlite::params![now(), t!("демон был остановлен", "the daemon was stopped")],
            );
            Some(db)
        }
        Err(e) => {
            log(
                "error",
                &tf!(
                    "журнал недоступен, работаю без него: {e:#}",
                    "journal unavailable, running without it: {e:#}"
                ),
            );
            None
        }
    };
    let (events, _) = broadcast::channel(1024);
    let (reports_tx, mut reports_rx) = mpsc::channel(256);
    let mut d = Daemon {
        settings,
        library_path,
        library_error: None,
        entries: BTreeMap::new(),
        db,
        events,
        reports: reports_tx,
        socket: socket.clone(),
        vault_path: paths.vault_file(),
        vault: None,
        vault_used: Instant::now(),
        tokens: HashMap::new(),
        pending: BTreeMap::new(),
        next_prompt: 1,
        foreign: BTreeMap::new(),
        known_targets: Default::default(),
    };
    let _ = d.reload();
    let autostart: Vec<TunnelId> = d
        .entries
        .iter()
        .filter(|(_, e)| e.configured.as_ref().is_some_and(|s| s.tunnel.autostart))
        .map(|(id, _)| id.clone())
        .collect();
    for id in autostart {
        let _ = d.start(&id);
    }
    d.emit_log(
        "info",
        tf!(
            "демон запущен, PID {}, сокет {}",
            "daemon started, PID {}, socket {}",
            std::process::id(),
            socket.display()
        ),
    );

    let (msg_tx, mut msg_rx) = mpsc::channel::<Msg>(64);
    let accept = tokio::spawn(accept_loop(listener, msg_tx));

    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sighup = signal(SignalKind::hangup())?;
    let mut restarts: Vec<TunnelId> = Vec::new();
    let mut housekeeping = tokio::time::interval(Duration::from_secs(1));
    // /proc scans run off the actor: `ssh -G` for new processes takes a few milliseconds each.
    let (scan_tx, mut scan_rx) = mpsc::channel::<Vec<crate::procscan::Foreign>>(2);
    if d.settings.scan_interval_secs > 0 {
        let every = Duration::from_secs(d.settings.scan_interval_secs.into());
        let ssh = d.settings.ssh_program.clone();
        tokio::spawn(async move {
            let mut scanner = Some(crate::procscan::Scanner::default());
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                let Some(mut sc) = scanner.take() else { return };
                let ssh = ssh.clone();
                let Ok((sc, found)) = tokio::task::spawn_blocking(move || {
                    let found = sc.scan(&ssh);
                    (sc, found)
                })
                .await
                else {
                    return;
                };
                scanner = Some(sc);
                if scan_tx.send(found).await.is_err() {
                    return;
                }
            }
        });
    }
    let mut shutdown_reply: Option<(Reply, oneshot::Receiver<()>)> = None;

    loop {
        tokio::select! {
            Some((id, report)) = reports_rx.recv() => {
                let finished = matches!(report, Report::Finished { .. });
                d.on_report(id.clone(), report);
                if finished && let Some(pos) = restarts.iter().position(|r| r == &id) {
                    restarts.remove(pos);
                    if let Err(e) = d.start(&id) {
                        d.emit_log("error", tf!("{id}: перезапуск не удался: {e}", "{id}: restart failed: {e}"));
                    }
                }
            }
            Some(msg) = msg_rx.recv() => match msg {
                Msg::Request(Request::Restart { selector }, reply) => {
                    // Stop now and start again when the runner reports Finished.
                    let resp = match d.resolve(&selector) {
                        Err(message) => Response::Error { message },
                        Ok(id) if d.entries.get(&id).is_some_and(|e| e.running.is_some()) => match d.stop(&id) {
                            Ok(_) => {
                                restarts.push(id.clone());
                                Response::Ok { message: tf!("{id}: перезапускается", "{id}: restarting") }
                            }
                            Err(message) => Response::Error { message },
                        },
                        Ok(id) => match d.start(&id) {
                            Ok(message) => Response::Ok { message },
                            Err(message) => Response::Error { message },
                        },
                    };
                    let _ = reply.send(resp);
                }
                Msg::Request(Request::Askpass { token, prompt }, reply) => d.askpass(token, prompt, reply),
                Msg::Request(req, reply) => {
                    let _ = reply.send(d.handle(req));
                }
                Msg::Subscribe(reply) => {
                    let rx = d.events.subscribe();
                    let _ = reply.send((d.status(), rx));
                    // A TUI that opens late still sees what ssh is waiting for.
                    for p in d.open_prompts() {
                        let _ = d.events.send(Event::Prompt(p));
                    }
                    let _ = d.events.send(Event::Vault(d.vault_info()));
                }
                Msg::Shutdown(reply, written) => {
                    shutdown_reply = Some((reply, written));
                    break;
                }
            },
            Some(found) = scan_rx.recv() => d.on_scan(found),
            _ = housekeeping.tick() => {
                d.expire_prompts();
                d.vault_autolock();
            }
            _ = sighup.recv() => {
                if let Ok(m) = d.reload() {
                    d.emit_log("info", m);
                }
            }
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }

    accept.abort();
    d.shutdown().await;
    let _ = fs::remove_file(&socket);
    if let Some((reply, written)) = shutdown_reply {
        let _ = reply.send(Response::Ok {
            message: t!("демон остановлен", "daemon stopped").into(),
        });
        // Returning drops the runtime and with it the connection task: let it write first.
        let _ = tokio::time::timeout(Duration::from_secs(1), written).await;
    }
    drop(lock);
    Ok(())
}

async fn accept_loop(listener: UnixListener, msg_tx: mpsc::Sender<Msg>) {
    let my_uid = rustix::process::getuid().as_raw();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        // The socket is 0600 already; the peer check also covers a mis-set mode.
        match stream.peer_cred() {
            Ok(cred) if cred.uid() == my_uid => {}
            _ => continue,
        }
        tokio::spawn(serve(stream, msg_tx.clone()));
    }
}

async fn serve(stream: UnixStream, msg_tx: mpsc::Sender<Msg>) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let req: Request = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let _ = write_json(
                    &mut write,
                    &Response::Error {
                        message: tf!("непонятный запрос: {e}", "malformed request: {e}"),
                    },
                )
                .await;
                continue;
            }
        };
        match req {
            Request::Subscribe => {
                let (tx, rx) = oneshot::channel();
                if msg_tx.send(Msg::Subscribe(tx)).await.is_err() {
                    return;
                }
                let Ok((status, mut events)) = rx.await else { return };
                if write_json(&mut write, &Response::Status(status)).await.is_err() {
                    return;
                }
                loop {
                    match events.recv().await {
                        Ok(ev) => {
                            if write_json(&mut write, &Response::Event(ev)).await.is_err() {
                                return;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            let ev = Event::Log {
                                level: "warn".into(),
                                message: tf!("пропущено событий: {n}", "{n} events dropped"),
                                at: now(),
                            };
                            if write_json(&mut write, &Response::Event(ev)).await.is_err() {
                                return;
                            }
                        }
                        Err(_) => return,
                    }
                }
            }
            Request::Shutdown => {
                let (tx, rx) = oneshot::channel();
                let (written_tx, written_rx) = oneshot::channel();
                if msg_tx.send(Msg::Shutdown(tx, written_rx)).await.is_err() {
                    return;
                }
                if let Ok(resp) = rx.await {
                    let _ = write_json(&mut write, &resp).await;
                    let _ = write.flush().await;
                }
                let _ = written_tx.send(());
                return;
            }
            other => {
                let (tx, rx) = oneshot::channel();
                if msg_tx.send(Msg::Request(other, tx)).await.is_err() {
                    return;
                }
                let Ok(resp) = rx.await else { return };
                if write_json(&mut write, &resp).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn write_json(w: &mut tokio::net::unix::OwnedWriteHalf, resp: &Response) -> std::io::Result<()> {
    let mut s = serde_json::to_string(resp).map_err(std::io::Error::other)?;
    s.push('\n');
    w.write_all(s.as_bytes()).await
}
