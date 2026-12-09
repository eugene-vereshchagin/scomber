//! One tunnel's life: knock, start ssh, wait until *its* forward is ready,
//! watch it, drain its stderr all the time, stop it, reconnect with back-off.
//!
//! A runner task owns the ssh child; nothing else touches it. The daemon
//! learns what happens from [`Report`]s and stops the runner through a
//! `watch` channel. This replaces Tynec's shared mutable status (review
//! bugs #1, #2, #3).

use std::collections::VecDeque;
use std::fmt;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};

use crate::model::{Target, TargetKey, Tunnel};
use crate::paths::expand_tilde;
use crate::procnet;
use crate::settings::Settings;
use crate::sshlog::{self, AuthInfo, AuthTracker, LogEvent};

/// `user@host[:port]#bind`, stable as long as the library entry is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TunnelId(pub String);

impl TunnelId {
    pub fn of(target: &TargetKey, tunnel: &Tunnel) -> Self {
        Self(format!("{target}#{}", tunnel.bind))
    }
}

impl fmt::Display for TunnelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Everything needed to run one tunnel. Compared to detect library changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelSpec {
    pub id: TunnelId,
    pub target: TargetKey,
    pub identity: Vec<String>,
    pub jump: Option<String>,
    pub tunnel: Tunnel,
}

impl TunnelSpec {
    pub fn from_library(target: &Target, tunnel: &Tunnel) -> Self {
        Self {
            id: TunnelId::of(&target.key, tunnel),
            target: target.key.clone(),
            identity: target.identity.clone(),
            jump: target.jump.clone(),
            tunnel: tunnel.clone(),
        }
    }

    /// Same ssh invocation? (Comments and flags like autostart do not matter.)
    pub fn same_connection(&self, other: &Self) -> bool {
        self.target == other.target
            && self.identity == other.identity
            && self.jump == other.jump
            && self.tunnel.kind == other.tunnel.kind
            && self.tunnel.bind == other.tunnel.bind
            && self.tunnel.dest == other.tunnel.dest
            && self.tunnel.knock == other.tunnel.knock
    }

    pub fn ssh_args(&self, settings: &Settings) -> Vec<String> {
        self.ssh_args_with(settings, false)
    }

    /// `prompts`: ssh may ask (through Scomber's askpass) for a password,
    /// a passphrase or an unknown host key; otherwise it fails instead of asking.
    pub fn ssh_args_with(&self, settings: &Settings, prompts: bool) -> Vec<String> {
        let mut a: Vec<String> = Vec::new();
        let mut opt = |kv: String| {
            a.push("-o".into());
            a.push(kv);
        };
        opt("LogLevel=DEBUG1".into());
        if !prompts {
            opt("BatchMode=yes".into());
        }
        opt("ExitOnForwardFailure=yes".into());
        opt(format!("ConnectTimeout={}", settings.connect_timeout_secs));
        opt(format!("ServerAliveInterval={}", settings.keepalive_interval_secs));
        opt(format!("ServerAliveCountMax={}", settings.keepalive_count));
        // A ControlMaster from ~/.ssh/config would make this ssh a mux client: the
        // master would own the forward and this process could not be supervised.
        opt("ControlMaster=no".into());
        opt("ControlPath=none".into());
        opt("PermitLocalCommand=no".into());
        a.extend(["-N".into(), "-T".into()]);
        a.extend(settings.ssh_extra_args.iter().cloned());
        if self.target.port != crate::model::DEFAULT_SSH_PORT {
            a.extend(["-p".into(), self.target.port.to_string()]);
        }
        for id in &self.identity {
            a.extend(["-i".into(), expand_tilde(id).to_string_lossy().into_owned()]);
        }
        if let Some(j) = &self.jump {
            a.extend(["-J".into(), j.clone()]);
        }
        a.extend(self.tunnel.ssh_forward_args());
        a.push("--".into());
        a.push(self.target.destination());
        a
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Stopped,
    Knocking,
    Connecting,
    Up,
    /// Dropped; waiting before the next attempt.
    Backoff,
    /// Gave up; `last_error` says why.
    Failed,
    Stopping,
}

impl Phase {
    pub fn is_active(self) -> bool {
        !matches!(self, Phase::Stopped | Phase::Failed)
    }
    pub fn label(self) -> &'static str {
        match self {
            Phase::Stopped => t!("остановлен", "stopped"),
            Phase::Knocking => "knock",
            Phase::Connecting => t!("подключение", "connecting"),
            Phase::Up => t!("работает", "up"),
            Phase::Backoff => t!("переподключение", "reconnecting"),
            Phase::Failed => t!("ошибка", "failed"),
            Phase::Stopping => t!("остановка", "stopping"),
        }
    }
}

/// What a runner tells the daemon.
#[derive(Debug, Clone)]
pub enum Report {
    Knocking,
    Connecting {
        pid: u32,
    },
    Up {
        pid: u32,
        auth: Option<AuthInfo>,
    },
    /// Authentication details that were parsed only after the forward came up.
    Auth(AuthInfo),
    Io {
        read: u64,
        written: u64,
        stderr_bytes: u64,
    },
    /// The connection ended; a retry is scheduled.
    Backoff {
        reason: String,
        retry_in: Duration,
        attempt: u32,
    },
    /// The runner is finished. `reason` is `None` after a requested stop.
    Finished {
        reason: Option<String>,
    },
}

/// What the stderr reader has learned so far; shared with the runner.
#[derive(Debug, Default)]
struct LogState {
    recent: VecDeque<String>,
    auth: AuthTracker,
    remote_up: bool,
    bytes: u64,
}

const RECENT_LINES: usize = 40;
const MAX_LINE: usize = 4096;

/// Read ssh's stderr until EOF, always, so ssh never blocks on a full pipe.
async fn drain_stderr(stderr: tokio::process::ChildStderr, state: Arc<Mutex<LogState>>) {
    let mut reader = BufReader::with_capacity(64 * 1024, stderr);
    let mut buf = Vec::with_capacity(256);
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let line = String::from_utf8_lossy(&buf[..n.min(MAX_LINE)]);
                let ev = sshlog::parse_line(&line);
                let mut st = state.lock().expect("log state");
                st.bytes += n as u64;
                st.auth.feed(&ev);
                match ev {
                    LogEvent::RemoteForwardUp { .. } => st.remote_up = true,
                    LogEvent::Message(m) => {
                        if st.recent.len() == RECENT_LINES {
                            st.recent.pop_front();
                        }
                        st.recent.push_back(m);
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Errors that another attempt will not fix.
fn is_permanent(reason: &str) -> bool {
    [
        "Permission denied",
        "Host key verification failed",
        "REMOTE HOST IDENTIFICATION HAS CHANGED",
        "Could not resolve hostname",
        "no such identity",
        "Bad configuration option",
        "Too many authentication failures",
    ]
    .iter()
    .any(|p| reason.contains(p))
}

enum Outcome {
    /// Stop was requested.
    Stopped,
    /// ssh ended (or never got ready); `was_up` tells whether the forward ever worked.
    Ended {
        reason: String,
        was_up: bool,
        up_for: Duration,
    },
}

/// `askpass_env`: the [`crate::askpass::env`] for this tunnel's prompts; empty keeps ssh in batch mode.
pub async fn run(
    spec: TunnelSpec,
    settings: Settings,
    askpass_env: Vec<(String, String)>,
    asking: Arc<std::sync::atomic::AtomicBool>,
    mut stop: watch::Receiver<bool>,
    tx: mpsc::Sender<(TunnelId, Report)>,
) {
    let id = spec.id.clone();
    let send = |r: Report| {
        let tx = tx.clone();
        let id = id.clone();
        async move {
            let _ = tx.send((id, r)).await;
        }
    };
    let mut attempt: u32 = 0;
    let mut ever_up = false;

    loop {
        if *stop.borrow() {
            send(Report::Finished { reason: None }).await;
            return;
        }
        let outcome = one_attempt(&spec, &settings, &askpass_env, &asking, &mut stop, &tx).await;
        let (reason, was_up, up_for) = match outcome {
            Outcome::Stopped => {
                send(Report::Finished { reason: None }).await;
                return;
            }
            Outcome::Ended { reason, was_up, up_for } => (reason, was_up, up_for),
        };
        ever_up |= was_up;

        // A first attempt that never came up is a configuration or access problem:
        // show it at once instead of retrying forever. Later drops reconnect.
        let retry = spec.tunnel.reconnect && ever_up && !is_permanent(&reason);
        if !retry {
            send(Report::Finished { reason: Some(reason) }).await;
            return;
        }
        if up_for >= Duration::from_secs(settings.reconnect_reset_after_secs.into()) {
            attempt = 0;
        }
        attempt += 1;
        let delay =
            Duration::from_secs((1u64 << (attempt - 1).min(16)).min(settings.reconnect_max_delay_secs.max(1).into()));
        send(Report::Backoff {
            reason,
            retry_in: delay,
            attempt,
        })
        .await;
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = stop.changed() => {
                send(Report::Finished { reason: None }).await;
                return;
            }
        }
    }
}

async fn one_attempt(
    spec: &TunnelSpec,
    settings: &Settings,
    askpass_env: &[(String, String)],
    asking: &std::sync::atomic::AtomicBool,
    stop: &mut watch::Receiver<bool>,
    tx: &mpsc::Sender<(TunnelId, Report)>,
) -> Outcome {
    let send = |r: Report| {
        let tx = tx.clone();
        let id = spec.id.clone();
        async move {
            let _ = tx.send((id, r)).await;
        }
    };
    let ended = |reason: String| Outcome::Ended {
        reason,
        was_up: false,
        up_for: Duration::ZERO,
    };
    let bind = &spec.tunnel.bind;
    let local = spec.tunnel.kind.binds_locally();

    // Review bug #5: a port held by someone else must be an error, not "ready".
    if local && let Some((pid, comm)) = procnet::port_holder(bind.port) {
        let who = match pid {
            Some(p) => format!("{comm} (PID {p})"),
            None => comm,
        };
        return ended(tf!(
            "порт {bind} уже занят: {who}",
            "port {bind} is already in use: {who}"
        ));
    }

    if let Some(knock) = &spec.tunnel.knock {
        send(Report::Knocking).await;
        let res = tokio::select! {
            r = crate::knock::send(knock) => r,
            _ = stop.changed() => return Outcome::Stopped,
        };
        if let Err(e) = res {
            return ended(e);
        }
    }

    let mut cmd = Command::new(&settings.ssh_program);
    if askpass_env.is_empty() {
        cmd.args(spec.ssh_args(settings));
    } else {
        cmd.args(spec.ssh_args_with(settings, true))
            .envs(askpass_env.iter().cloned());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        // Keep terminal signals (Ctrl+C in the shell that started the daemon) away from ssh.
        .process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ended(tf!(
                "не удалось запустить {}: {e}",
                "cannot start {}: {e}",
                settings.ssh_program
            ));
        }
    };
    let pid = child.id().unwrap_or(0);
    let log = Arc::new(Mutex::new(LogState::default()));
    let drain = tokio::spawn(drain_stderr(child.stderr.take().expect("piped"), log.clone()));
    send(Report::Connecting { pid }).await;

    let reason_from = |log: &Arc<Mutex<LogState>>, status: Option<std::process::ExitStatus>| {
        let st = log.lock().expect("log state");
        sshlog::failure_reason(st.recent.iter()).unwrap_or_else(|| match status.and_then(|s| s.code()) {
            Some(c) => tf!(
                "ssh завершился с кодом {c} без сообщения",
                "ssh exited with code {c} and no message"
            ),
            None => t!("ssh завершился без сообщения", "ssh exited with no message").into(),
        })
    };

    // ---- wait until the forward is really ours and listening ----
    let mut deadline =
        Instant::now() + Duration::from_secs((settings.connect_timeout_secs + settings.ready_grace_secs).into());
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    loop {
        tokio::select! {
            status = child.wait() => {
                let _ = drain.await;
                return ended(reason_from(&log, status.ok()));
            }
            _ = stop.changed() => {
                terminate(&mut child, pid).await;
                let _ = drain.await;
                return Outcome::Stopped;
            }
            _ = tick.tick() => {
                let ready = if local { procnet::pid_listens_on(pid, bind.port) } else { log.lock().expect("log state").remote_up };
                if ready {
                    break;
                }
                // The user is typing a password or checking a host key: that is not ssh being slow.
                if asking.load(std::sync::atomic::Ordering::Acquire) {
                    deadline = Instant::now() + Duration::from_secs(settings.ready_grace_secs.max(1).into());
                }
                if Instant::now() >= deadline {
                    terminate(&mut child, pid).await;
                    let _ = drain.await;
                    let detail = sshlog::failure_reason(log.lock().expect("log state").recent.iter());
                    return ended(match detail {
                        Some(d) => tf!("проброс {bind} не появился за отведённое время; ssh: {d}", "forward {bind} did not appear in time; ssh: {d}"),
                        None => tf!("проброс {bind} не появился за отведённое время", "forward {bind} did not appear in time"),
                    });
                }
            }
        }
    }

    let auth = log.lock().expect("log state").auth.result.clone();
    let mut auth_known = auth.is_some();
    send(Report::Up { pid, auth }).await;
    let up_since = Instant::now();

    // ---- up: watch for exit, report traffic ----
    let mut io_tick = tokio::time::interval(Duration::from_secs(settings.stats_interval_secs.max(1).into()));
    let mut auth_tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            status = child.wait() => {
                let _ = drain.await;
                return Outcome::Ended { reason: reason_from(&log, status.ok()), was_up: true, up_for: up_since.elapsed() };
            }
            _ = stop.changed() => {
                if let Some((read, written)) = procnet::process_io(pid) {
                    let stderr_bytes = log.lock().expect("log state").bytes;
                    send(Report::Io { read, written, stderr_bytes }).await;
                }
                terminate(&mut child, pid).await;
                let _ = drain.await;
                return Outcome::Stopped;
            }
            _ = auth_tick.tick(), if !auth_known => {
                // stderr is read concurrently; the auth line may land just after the port opened.
                let found = log.lock().expect("log state").auth.result.clone();
                if let Some(a) = found {
                    auth_known = true;
                    send(Report::Auth(a)).await;
                }
            }
            _ = io_tick.tick() => {
                if let Some((read, written)) = procnet::process_io(pid) {
                    let stderr_bytes = log.lock().expect("log state").bytes;
                    send(Report::Io { read, written, stderr_bytes }).await;
                }
            }
        }
    }
}

/// SIGTERM, then SIGKILL after two seconds.
async fn terminate(child: &mut Child, pid: u32) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    if let Some(p) = rustix::process::Pid::from_raw(pid as i32) {
        let _ = rustix::process::kill_process(p, rustix::process::Signal::TERM);
    }
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Endpoint, TunnelKind};

    fn spec() -> TunnelSpec {
        let mut t = Target::new("karal@vps178:24896".parse().unwrap());
        t.identity.push("/k/id".into());
        t.jump = Some("bastion".into());
        let tunnel = Tunnel {
            kind: TunnelKind::Local,
            bind: Endpoint::parse("8081", Some("127.0.0.1")).unwrap(),
            dest: Some(Endpoint::parse("10.0.0.5:80", None).unwrap()),
            autostart: false,
            reconnect: true,
            comment: "c".into(),
            knock: None,
        };
        TunnelSpec::from_library(&t, &tunnel)
    }

    #[test]
    fn ssh_command_line() {
        let s = spec();
        assert_eq!(s.id.0, "karal@vps178:24896#127.0.0.1:8081");
        let a = s.ssh_args(&Settings::default()).join(" ");
        for part in [
            "-o BatchMode=yes",
            "-o ExitOnForwardFailure=yes",
            "-o ControlMaster=no -o ControlPath=none",
            "-N -T -p 24896 -i /k/id -J bastion -L 127.0.0.1:8081:10.0.0.5:80 -- karal@vps178",
        ] {
            assert!(a.contains(part), "{part:?} missing in {a}");
        }
        assert!(a.ends_with("-- karal@vps178"));
    }

    #[test]
    fn comment_change_is_not_a_connection_change() {
        let a = spec();
        let mut b = a.clone();
        b.tunnel.comment = "другой".into();
        b.tunnel.autostart = true;
        assert!(a.same_connection(&b));
        b.tunnel.dest = Some(Endpoint::parse("10.0.0.6:80", None).unwrap());
        assert!(!a.same_connection(&b));
    }

    #[test]
    fn permanent_errors() {
        assert!(is_permanent("root@h: Permission denied (publickey)."));
        assert!(!is_permanent("ssh: connect to host h port 22: Connection refused"));
    }
}
