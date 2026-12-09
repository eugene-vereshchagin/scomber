//! Import of the legacy Tynec `config.json` into the library.
//!
//! Tynec names tunnels; Scomber does not. The old name becomes the first line
//! of the tunnel comment, so nothing the user wrote is lost. Passwords from
//! the old file are never copied anywhere: the report tells the user to put
//! them into the vault.

use serde::Deserialize;

use crate::library::{Library, LibraryError};
use crate::model::{DEFAULT_SSH_PORT, Endpoint, Knock, KnockHit, Target, TargetKey, Tunnel, TunnelKind};

#[derive(Deserialize)]
struct TynecConfig {
    #[serde(default)]
    tunnels: Vec<TynecTunnel>,
}

#[derive(Deserialize)]
struct TynecTunnel {
    name: String,
    server: String,
    local_port: u16,
    remote_host: String,
    remote_port: u16,
    ssh_user: String,
    #[serde(default)]
    ssh_key: Option<String>,
    #[serde(default)]
    ssh_password: Option<String>,
    #[serde(default)]
    ssh_port: Option<u16>,
    #[serde(default)]
    knock: Option<TynecKnock>,
}

#[derive(Deserialize)]
struct TynecKnock {
    host: String,
    sequence: Vec<String>,
    #[serde(default)]
    delay_ms: Option<u32>,
    #[serde(default)]
    wait_after_ms: Option<u32>,
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub targets_added: Vec<String>,
    pub tunnels_added: Vec<String>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
}

/// Merge a Tynec config (JSON text) into the library. Nothing is saved here.
pub fn import(json: &str, library: &mut Library) -> Result<ImportReport, LibraryError> {
    let config: TynecConfig = serde_json::from_str(json).map_err(|e| {
        LibraryError::Edit(tf!(
            "config.json Tynec не читается: {e}",
            "cannot read Tynec config.json: {e}"
        ))
    })?;
    let mut report = ImportReport::default();

    for old in config.tunnels {
        let label = format!("«{}»", old.name);
        let key = TargetKey::new(
            old.ssh_user.trim(),
            old.server.trim(),
            old.ssh_port.unwrap_or(DEFAULT_SSH_PORT),
        );
        if let Err(m) = format!("{}@{}:{}", key.user, key.host, key.port).parse::<TargetKey>() {
            report.skipped.push(format!("{label}: {m}"));
            continue;
        }
        if old.ssh_password.as_deref().is_some_and(|p| !p.is_empty()) {
            report.warnings.push(tf!("{label}: в старом конфиге есть ssh_password — он НЕ перенесён; сохраните пароль для {key} в хранилище Scomber, \
                 а из ~/.config/tynec/config.json его лучше удалить", "{label}: the old config has ssh_password — it was NOT imported; save the password for {key} in the Scomber vault \
                 and better remove it from ~/.config/tynec/config.json"
            ));
        }

        let tunnel = match build_tunnel(&old) {
            Ok(t) => t,
            Err(m) => {
                report.skipped.push(format!("{label}: {m}"));
                continue;
            }
        };

        if library.target(&key).is_none() {
            let mut target = Target::new(key.clone());
            if let Some(k) = old.ssh_key.as_deref().filter(|k| !k.trim().is_empty()) {
                target.identity.push(k.to_string());
            }
            library.add_target(&target)?;
            report.targets_added.push(key.to_string());
        } else if let Some(k) = old.ssh_key.as_deref().filter(|k| !k.trim().is_empty()) {
            let known = library
                .target(&key)
                .map(|t| t.identity.iter().any(|i| i == k))
                .unwrap_or(false);
            if !known {
                report.warnings.push(tf!(
                    "{label}: ключ {k} не добавлен к уже существующей цели {key}; проверьте identity вручную",
                    "{label}: key {k} not added to the existing target {key}; check identity by hand"
                ));
            }
        }

        let exists = library
            .target(&key)
            .is_some_and(|t| t.tunnels.iter().any(|t| t.bind == tunnel.bind));
        if exists {
            report.skipped.push(tf!(
                "{label}: у {key} уже есть туннель {}",
                "{label}: {key} already has tunnel {}",
                tunnel.bind
            ));
            continue;
        }
        match library.add_tunnel(&key, &tunnel) {
            Ok(()) => report.tunnels_added.push(format!("{key}  {}", tunnel.route())),
            Err(LibraryError::Edit(m)) => report.skipped.push(format!("{label}: {m}")),
            Err(e) => return Err(e),
        }
    }
    Ok(report)
}

fn build_tunnel(old: &TynecTunnel) -> Result<Tunnel, String> {
    if old.local_port == 0 || old.remote_port == 0 {
        return Err(t!("порт 0", "port 0").into());
    }
    let dest = Endpoint::parse(
        &format!("{}:{}", bracket(old.remote_host.trim()), old.remote_port),
        None,
    )?;
    let knock = match &old.knock {
        None => None,
        Some(k) => Some(Knock {
            host: k.host.clone(),
            sequence: k
                .sequence
                .iter()
                .map(|s| s.parse::<KnockHit>())
                .collect::<Result<_, _>>()?,
            delay_ms: k.delay_ms.unwrap_or(Knock::DEFAULT_DELAY_MS),
            wait_after_ms: k.wait_after_ms.unwrap_or(Knock::DEFAULT_WAIT_AFTER_MS),
        }),
    };
    Ok(Tunnel {
        kind: TunnelKind::Local,
        bind: Endpoint {
            host: "127.0.0.1".into(),
            port: old.local_port,
        },
        dest: Some(dest),
        autostart: false,
        reconnect: true,
        comment: tf!(
            "{}\n(импортировано из Tynec)",
            "{}\n(imported from Tynec)",
            old.name.trim()
        ),
        knock,
    })
}

fn bracket(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = r#"{
      "refresh_interval_seconds": 60,
      "tunnels": [
        {"name": "alpine_1", "server": "192.168.0.150", "local_port": 8081, "remote_host": "127.0.0.1",
         "remote_port": 8080, "ssh_user": "root", "ssh_key": "/home/user/.ssh/laba", "ssh_port": 22},
        {"name": "through_gateway", "server": "vps178", "local_port": 8082, "remote_host": "192.168.0.150",
         "remote_port": 8080, "ssh_user": "karal", "ssh_port": 24896, "ssh_password": "secret",
         "knock": {"host": "203.0.113.10", "sequence": ["41001:tcp", "41002:tcp"], "delay_ms": 300, "wait_after_ms": 1000}},
        {"name": "dup", "server": "192.168.0.150", "local_port": 8081, "remote_host": "127.0.0.1",
         "remote_port": 9090, "ssh_user": "root"},
        {"name": "evil", "server": "h", "local_port": 9000, "remote_host": "x", "remote_port": 1,
         "ssh_user": "-oProxyCommand=id"}
      ]
    }"#;

    #[test]
    fn imports_merges_and_reports() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::load(&dir.path().join("library.toml")).unwrap();
        let report = import(OLD, &mut lib).unwrap();

        assert_eq!(report.targets_added, vec!["root@192.168.0.150", "karal@vps178:24896"]);
        assert_eq!(report.tunnels_added.len(), 2);
        assert_eq!(report.skipped.len(), 2, "{:?}", report.skipped);
        assert!(report.skipped[0].contains("dup"));
        assert!(report.skipped[1].contains("evil"));
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("ssh_password") && w.contains("НЕ перенесён"))
        );

        let rendered = lib.render();
        assert!(
            !rendered.contains("secret"),
            "password must never be written:\n{rendered}"
        );
        assert!(rendered.contains("alpine_1"));

        let gw = lib.target(&"karal@vps178:24896".parse().unwrap()).unwrap();
        assert_eq!(gw.tunnels[0].knock.as_ref().unwrap().sequence.len(), 2);
        assert_eq!(gw.tunnels[0].comment.lines().next(), Some("through_gateway"));

        // Importing again adds nothing.
        let again = import(OLD, &mut lib).unwrap();
        assert!(again.targets_added.is_empty() && again.tunnels_added.is_empty());
    }
}
