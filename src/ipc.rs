//! Daemon protocol: one JSON object per line over a Unix socket (mode 0600,
//! peer uid checked). Requests get one response; `Subscribe` turns the
//! connection into an event stream.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::sshlog::AuthInfo;
use crate::tunnel::{Phase, TunnelId};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
    Ping,
    Status,
    /// `selector`: a tunnel id, a local port, or a target with one tunnel.
    Up {
        selector: String,
    },
    Down {
        selector: String,
    },
    Restart {
        selector: String,
    },
    /// Re-read library.toml.
    Reload,
    Subscribe,
    Shutdown,
    /// From `scomber` run as ssh's askpass: answered with `Secret` or `Error`,
    /// possibly after the user replied in the TUI.
    Askpass {
        token: String,
        prompt: String,
    },
    /// A token for an ssh the TUI starts itself (session windows).
    NewToken {
        target: String,
    },
    DropToken {
        token: String,
    },
    /// The user's reply to an `Event::Prompt`; `value: None` is a refusal.
    Answer {
        id: u64,
        value: Option<String>,
        remember: bool,
    },
    VaultStatus,
    VaultCreate {
        master: String,
    },
    VaultUnlock {
        master: String,
    },
    VaultLock,
    VaultRemove {
        kind: crate::vault::EntryKind,
        name: String,
    },
    VaultChangeMaster {
        old: String,
        new: String,
    },
}

impl Request {
    /// Requests whose content must never be logged.
    pub fn has_secret(&self) -> bool {
        matches!(
            self,
            Request::Answer { .. }
                | Request::VaultCreate { .. }
                | Request::VaultUnlock { .. }
                | Request::VaultChangeMaster { .. }
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
// Sent once per line over a socket; boxing the big variants buys nothing here.
#[allow(clippy::large_enum_variant)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Response {
    Ok {
        message: String,
    },
    Error {
        message: String,
    },
    Status(DaemonStatus),
    Event(Event),
    /// Answer for askpass; printed to ssh, nowhere else.
    Secret {
        value: String,
    },
    Vault(VaultInfo),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VaultInfo {
    pub exists: bool,
    pub unlocked: bool,
    /// Only while unlocked: what is stored (names, never secrets).
    pub entries: Vec<VaultEntryInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultEntryInfo {
    pub kind: crate::vault::EntryKind,
    pub name: String,
    pub added: i64,
    pub used: Option<i64>,
}

/// ssh is waiting for the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptRequest {
    pub id: u64,
    /// `user@host[:port]` of the connection asking.
    pub target: String,
    /// `туннель L …` or `сессия`.
    pub origin: String,
    pub prompt: crate::askpass::Prompt,
    /// ssh's own text.
    pub text: String,
    /// A saved secret did not work: say so.
    pub retry: bool,
    pub vault: VaultInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub version: String,
    pub library: String,
    /// Set when the last reload failed; the daemon keeps the previous library.
    pub library_error: Option<String>,
    pub tunnels: Vec<TunnelStatus>,
    /// Connections made outside Scomber, from the last /proc scan.
    #[serde(default)]
    pub foreign: Vec<crate::procscan::Foreign>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelStatus {
    pub id: TunnelId,
    pub target: String,
    /// `L 127.0.0.1:8081 → 127.0.0.1:8080` of the running (or configured) spec.
    pub route: String,
    pub comment: String,
    pub phase: Phase,
    pub pid: Option<u32>,
    /// Unix time the current phase started.
    pub since: i64,
    pub auth: Option<AuthInfo>,
    pub last_error: Option<String>,
    pub attempt: u32,
    pub retry_at: Option<i64>,
    /// The library entry changed or disappeared while this tunnel runs.
    pub stale: Option<String>,
    pub autostart: bool,
    pub bytes_read: u64,
    pub bytes_written: u64,
    /// How much ssh wrote to stderr: proves it is drained.
    pub stderr_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Event {
    Tunnel(TunnelStatus),
    Log {
        level: String,
        message: String,
        at: i64,
    },
    Prompt(PromptRequest),
    /// The prompt was answered (here or in another window) or timed out.
    PromptDone {
        id: u64,
    },
    /// How a prompt for this token was answered: `vault` or `typed`.
    Answered {
        token: String,
        source: String,
    },
    Vault(VaultInfo),
    /// The foreign connections after a /proc scan.
    Foreign {
        connections: Vec<crate::procscan::Foreign>,
    },
}

/// Synchronous client for the CLI.
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    pub fn connect(socket: &Path) -> std::io::Result<Self> {
        Self::connect_timeout(socket, Some(Duration::from_secs(60)))
    }

    /// `read` bounds waiting for an answer (askpass waits for a person); `None`: no limit.
    pub fn connect_timeout(socket: &Path, read: Option<Duration>) -> std::io::Result<Self> {
        let s = UnixStream::connect(socket)?;
        s.set_read_timeout(read)?;
        Ok(Self {
            reader: BufReader::new(s.try_clone()?),
            writer: s,
        })
    }

    /// Change how long a read may wait (`None`: no limit).
    pub fn set_read_timeout(&mut self, read: Option<Duration>) {
        let _ = self.writer.set_read_timeout(read);
    }

    pub fn request(&mut self, req: &Request) -> anyhow::Result<Response> {
        let mut line = serde_json::to_string(req)?;
        line.push('\n');
        self.writer.write_all(line.as_bytes())?;
        self.read_response()
    }

    /// Next line from the daemon (a response or, after Subscribe, an event).
    pub fn read_response(&mut self) -> anyhow::Result<Response> {
        let mut buf = String::new();
        if self.reader.read_line(&mut buf)? == 0 {
            anyhow::bail!(tf!("демон закрыл соединение", "the daemon closed the connection"));
        }
        Ok(serde_json::from_str(&buf)?)
    }
}

/// Connect to the daemon. With `autostart` a missing daemon is started in
/// the background (log in the state dir). Returns the client and whether
/// the daemon was started now.
pub fn connect_or_spawn(
    paths: &crate::paths::Paths,
    library: &Path,
    autostart: bool,
) -> anyhow::Result<Option<(Client, bool)>> {
    use anyhow::Context;
    use std::os::unix::process::CommandExt;

    let socket = paths.daemon_socket();
    if let Ok(c) = Client::connect(&socket) {
        return Ok(Some((c, false)));
    }
    if !autostart {
        return Ok(None);
    }
    let exe = crate::askpass::self_exe()?;
    crate::fsutil::ensure_private_dir(&paths.state_dir)?;
    let log_path = paths.state_dir.join("daemon.log");
    let log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path)?;
    std::process::Command::new(exe)
        .arg("--library")
        .arg(library)
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .context(t!("не удалось запустить демон", "cannot start the daemon"))?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if let Ok(c) = Client::connect(&socket) {
            return Ok(Some((c, true)));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!(tf!(
        "демон не ответил за 5 с; см. {}",
        "the daemon did not answer in 5 s; see {}",
        log_path.display()
    ))
}
