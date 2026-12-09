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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
// Sent once per line over a socket; boxing the big variants buys nothing here.
#[allow(clippy::large_enum_variant)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Response {
    Ok { message: String },
    Error { message: String },
    Status(DaemonStatus),
    Event(Event),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub version: String,
    pub library: String,
    /// Set when the last reload failed; the daemon keeps the previous library.
    pub library_error: Option<String>,
    pub tunnels: Vec<TunnelStatus>,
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
    Log { level: String, message: String, at: i64 },
}

/// Synchronous client for the CLI.
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    pub fn connect(socket: &Path) -> std::io::Result<Self> {
        let s = UnixStream::connect(socket)?;
        s.set_read_timeout(Some(Duration::from_secs(60)))?;
        Ok(Self {
            reader: BufReader::new(s.try_clone()?),
            writer: s,
        })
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
            anyhow::bail!("демон закрыл соединение");
        }
        Ok(serde_json::from_str(&buf)?)
    }
}
