//! `settings.toml`: knobs that are not part of the library.

use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// The ssh client to run. `SCOMBER_SSH_PROGRAM` overrides it (used by tests).
    pub ssh_program: String,
    /// ssh `ConnectTimeout`.
    pub connect_timeout_secs: u32,
    /// Extra time after the connect timeout for authentication and the forward to appear.
    pub ready_grace_secs: u32,
    /// ssh `ServerAliveInterval` / `ServerAliveCountMax`: a dead link is noticed in about interval × count.
    pub keepalive_interval_secs: u32,
    pub keepalive_count: u32,
    /// Upper bound of the reconnect back-off.
    pub reconnect_max_delay_secs: u32,
    /// A tunnel that stayed up this long resets its back-off.
    pub reconnect_reset_after_secs: u32,
    /// How often traffic counters of running tunnels are sampled.
    pub stats_interval_secs: u32,
    /// Extra arguments for every ssh Scomber starts, placed before the forward,
    /// e.g. `["-F", "/path/to/other_config"]`.
    pub ssh_extra_args: Vec<String>,
    /// Command that opens a new terminal window, the ssh command line is appended,
    /// e.g. `["konsole", "-e"]`. Empty: `$TERMINAL`, then the usual emulators.
    pub terminal: Vec<String>,
    /// Lines a session window keeps for scrolling back.
    pub session_scrollback: usize,
    /// Three Esc presses within half a second release a session window (besides Ctrl+]).
    pub session_triple_esc: bool,
    /// The vault locks itself after this many minutes without use (0: never).
    pub vault_lock_minutes: u32,
    /// Interface language: "auto" (from the locale), "ru" or "en".
    pub language: String,
    /// How often the daemon looks for ssh/scp/rsync started outside Scomber (0: never).
    pub scan_interval_secs: u32,
    /// The audit window marks targets unused for this many days.
    pub audit_unused_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ssh_program: "ssh".into(),
            connect_timeout_secs: 10,
            ready_grace_secs: 10,
            keepalive_interval_secs: 15,
            keepalive_count: 3,
            reconnect_max_delay_secs: 60,
            reconnect_reset_after_secs: 60,
            stats_interval_secs: 5,
            ssh_extra_args: Vec::new(),
            terminal: Vec::new(),
            session_scrollback: 5000,
            session_triple_esc: false,
            vault_lock_minutes: 30,
            language: "auto".into(),
            scan_interval_secs: 10,
            audit_unused_days: 90,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let mut s: Settings = match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => return Err(anyhow::anyhow!("{}: {e}", path.display())),
        };
        if let Ok(p) = std::env::var("SCOMBER_SSH_PROGRAM")
            && !p.is_empty()
        {
            s.ssh_program = p;
        }
        Ok(s)
    }
}
