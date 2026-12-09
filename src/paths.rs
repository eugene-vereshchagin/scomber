//! Where Scomber keeps its files (XDG base directories, Linux only).

use std::env;
use std::path::{Path, PathBuf};

/// All locations Scomber reads or writes. Built from the environment in
/// production and from a temporary directory in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// The user's home: shell history and ~/.ssh live there.
    pub home: PathBuf,
    /// `~/.config/scomber`: library.toml, settings.toml (edited by the user).
    pub config_dir: PathBuf,
    /// `~/.local/share/scomber`: vault.age.
    pub data_dir: PathBuf,
    /// `~/.local/state/scomber`: scomber.db, ssh logs.
    pub state_dir: PathBuf,
    /// `$XDG_RUNTIME_DIR/scomber`: daemon socket and lock.
    pub runtime_dir: PathBuf,
}

const APP: &str = "scomber";

impl Paths {
    /// Resolve the directories from `XDG_*` variables with the usual fallbacks.
    pub fn from_env() -> anyhow::Result<Self> {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| {
                anyhow::anyhow!(tf!(
                    "переменная HOME не задана или не абсолютная",
                    "HOME is not set or not absolute"
                ))
            })?;
        let xdg = |var: &str, fallback: &str| -> PathBuf {
            env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        let state_dir = xdg("XDG_STATE_HOME", ".local/state").join(APP);
        let runtime_dir = match env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            Some(dir) => dir.join(APP),
            // No runtime dir (e.g. a bare `su` session): keep it next to the state.
            None => state_dir.join("run"),
        };
        Ok(Self {
            home: home.clone(),
            config_dir: xdg("XDG_CONFIG_HOME", ".config").join(APP),
            data_dir: xdg("XDG_DATA_HOME", ".local/share").join(APP),
            state_dir,
            runtime_dir,
        })
    }

    /// Every directory under one root; for tests.
    pub fn under(root: &Path) -> Self {
        Self {
            home: root.to_path_buf(),
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            state_dir: root.join("state"),
            runtime_dir: root.join("run"),
        }
    }

    pub fn library_file(&self) -> PathBuf {
        self.config_dir.join("library.toml")
    }
    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.toml")
    }
    pub fn vault_file(&self) -> PathBuf {
        self.data_dir.join("vault.age")
    }
    pub fn database_file(&self) -> PathBuf {
        self.state_dir.join("scomber.db")
    }
    pub fn ssh_log_dir(&self) -> PathBuf {
        self.state_dir.join("logs")
    }
    pub fn daemon_socket(&self) -> PathBuf {
        self.runtime_dir.join("daemon.sock")
    }

    /// The legacy Tynec configuration, if the user still has it.
    pub fn tynec_config() -> Option<PathBuf> {
        let home = env::var_os("HOME").map(PathBuf::from)?;
        let base = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        Some(base.join("tynec").join("config.json"))
    }
}

/// Expand a leading `~/` with `$HOME`.
pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}
