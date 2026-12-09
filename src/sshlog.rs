//! Understanding what OpenSSH writes at `LogLevel=DEBUG1`.
//!
//! Only lines checked against OpenSSH 10.0 are relied on:
//! `Authenticated to H ([ip]:port) using "method".`,
//! `debug1: Server accepts key: <ident> <TYPE> SHA256:<fp> [agent|explicit|…]`,
//! `debug1: remote forward success for: listen …, connect …`.

use serde::{Deserialize, Serialize};

/// How a connection authenticated.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthInfo {
    /// `publickey`, `password`, `keyboard-interactive`, `hostbased`, `gssapi-with-mic`…
    pub method: String,
    /// Key path, or the key comment for agent keys.
    pub key: Option<String>,
    pub key_type: Option<String>,
    pub fingerprint: Option<String>,
    pub from_agent: bool,
}

impl AuthInfo {
    pub fn is_password_like(&self) -> bool {
        matches!(self.method.as_str(), "password" | "keyboard-interactive")
    }

    /// `ключ ~/.ssh/laba (ED25519)`, `ключ из agent: me@pc (ED25519)`, `пароль`.
    pub fn describe(&self) -> String {
        match self.method.as_str() {
            "publickey" => {
                let ty = self.key_type.as_deref().map(|t| format!(" ({t})")).unwrap_or_default();
                match (&self.key, self.from_agent) {
                    (Some(k), true) => tf!("ключ из agent: {k}{ty}", "agent key: {k}{ty}"),
                    (Some(k), false) => tf!("ключ {}{ty}", "key {}{ty}", home_short(k)),
                    (None, _) => t!("ключ", "key").into(),
                }
            }
            "password" => t!("пароль", "password").into(),
            "keyboard-interactive" => t!("пароль (keyboard-interactive)", "password (keyboard-interactive)").into(),
            other => other.to_string(),
        }
    }
}

fn home_short(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => format!("~{}", &path[home.len()..]),
        _ => path.to_string(),
    }
}

/// What one stderr line tells us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogEvent {
    /// The server accepted this key (authentication may still need more steps).
    KeyAccepted {
        key: String,
        key_type: String,
        fingerprint: String,
        from_agent: bool,
    },
    /// Authentication finished with this method.
    Authenticated { method: String },
    /// A `-R` forward was set up by the server.
    RemoteForwardUp { listen: String },
    /// A debug line: kept out of error reports.
    Debug,
    /// Anything else: a message worth showing (errors, warnings).
    Message(String),
}

pub fn parse_line(line: &str) -> LogEvent {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.strip_prefix("Authenticated to ")
        && let Some(m) = rest.split(" using \"").nth(1)
    {
        return LogEvent::Authenticated {
            method: m.trim_end_matches("\".").trim_end_matches('"').to_string(),
        };
    }
    let body = match line
        .strip_prefix("debug1: ")
        .or_else(|| line.strip_prefix("debug2: "))
        .or_else(|| line.strip_prefix("debug3: "))
    {
        Some(b) => b,
        None => {
            return if line.trim().is_empty() {
                LogEvent::Debug
            } else {
                LogEvent::Message(line.to_string())
            };
        }
    };
    if let Some(rest) = body.strip_prefix("Server accepts key: ")
        && let Some(ev) = parse_accepted_key(rest)
    {
        return ev;
    }
    if let Some(rest) = body.strip_prefix("remote forward success for: listen ") {
        let listen = rest.split(", connect").next().unwrap_or(rest).to_string();
        return LogEvent::RemoteForwardUp { listen };
    }
    // `Authenticated to` is printed at VERBOSE, which ssh prefixes with nothing;
    // be lenient if a future version prefixes it.
    if let Some(rest) = body.strip_prefix("Authenticated to ")
        && let Some(m) = rest.split(" using \"").nth(1)
    {
        return LogEvent::Authenticated {
            method: m.trim_end_matches("\".").trim_end_matches('"').to_string(),
        };
    }
    LogEvent::Debug
}

/// `<ident…> <TYPE> SHA256:<fp> [flags…]`; ident may contain spaces.
fn parse_accepted_key(rest: &str) -> Option<LogEvent> {
    let tokens: Vec<&str> = rest.split(' ').collect();
    let fp_at = tokens
        .iter()
        .position(|t| t.starts_with("SHA256:") || t.starts_with("MD5:"))?;
    if fp_at < 2 {
        return None;
    }
    let key = tokens[..fp_at - 1].join(" ");
    let flags = &tokens[fp_at + 1..];
    Some(LogEvent::KeyAccepted {
        key,
        key_type: tokens[fp_at - 1].to_string(),
        fingerprint: tokens[fp_at].to_string(),
        from_agent: flags.contains(&"agent"),
    })
}

/// Folds log events into the auth result of one connection.
#[derive(Debug, Default)]
pub struct AuthTracker {
    last_key: Option<(String, String, String, bool)>,
    pub result: Option<AuthInfo>,
}

impl AuthTracker {
    pub fn feed(&mut self, ev: &LogEvent) {
        match ev {
            LogEvent::KeyAccepted {
                key,
                key_type,
                fingerprint,
                from_agent,
            } => {
                self.last_key = Some((key.clone(), key_type.clone(), fingerprint.clone(), *from_agent));
            }
            LogEvent::Authenticated { method } => {
                // "publickey" may be followed by another method with partial success;
                // the last accepted key is the one that counted.
                let key = if method == "publickey" {
                    self.last_key.clone()
                } else {
                    None
                };
                self.result = Some(AuthInfo {
                    method: method.clone(),
                    key: key.as_ref().map(|k| k.0.clone()),
                    key_type: key.as_ref().map(|k| k.1.clone()),
                    fingerprint: key.as_ref().map(|k| k.2.clone()),
                    from_agent: key.as_ref().is_some_and(|k| k.3),
                });
            }
            _ => {}
        }
    }
}

/// Messages that ssh prints during normal work and that do not explain a failure.
pub fn is_noise(message: &str) -> bool {
    let m = message.trim();
    (m.starts_with("channel ") && m.contains("open failed"))
        || m.starts_with("Warning: Permanently added")
        || m.starts_with("Transferred: sent")
        || m.starts_with("Bytes per second:")
}

/// Pick the line that best explains why ssh exited.
pub fn failure_reason<'a>(recent: impl DoubleEndedIterator<Item = &'a String>) -> Option<String> {
    let lines: Vec<&String> = recent.collect();
    // Scomber's own askpass says best what was missing (a password, a host key decision).
    if let Some(l) = lines.iter().rev().find(|l| l.starts_with("scomber: ")) {
        return Some(l.trim_start_matches("scomber: ").trim().to_string());
    }
    lines
        .iter()
        .rev()
        .find(|l| !is_noise(l))
        .or_else(|| lines.last())
        .map(|s| s.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publickey_from_file() {
        let mut t = AuthTracker::default();
        for l in [
            "debug1: Offering public key: /home/u/.ssh/id_rsa RSA SHA256:aaa explicit",
            "debug1: Authentications that can continue: publickey,password",
            "debug1: Server accepts key: /home/u/.ssh/my key ED25519 SHA256:Xyz123 explicit",
            "Authenticated to vps178 ([203.0.113.5]:24896) using \"publickey\".",
        ] {
            t.feed(&parse_line(l));
        }
        let a = t.result.unwrap();
        assert_eq!(a.method, "publickey");
        assert_eq!(a.key.as_deref(), Some("/home/u/.ssh/my key"));
        assert_eq!(a.key_type.as_deref(), Some("ED25519"));
        assert_eq!(a.fingerprint.as_deref(), Some("SHA256:Xyz123"));
        assert!(!a.from_agent);
    }

    #[test]
    fn agent_key_and_password() {
        let mut t = AuthTracker::default();
        t.feed(&parse_line(
            "debug1: Server accepts key: me@laptop ED25519 SHA256:q agent",
        ));
        t.feed(&parse_line("Authenticated to h ([1.2.3.4]:22) using \"publickey\"."));
        assert!(t.result.as_ref().unwrap().from_agent);
        assert_eq!(t.result.unwrap().describe(), "ключ из agent: me@laptop (ED25519)");

        let mut t = AuthTracker::default();
        t.feed(&parse_line("Authenticated to h (via proxy) using \"password\"."));
        let a = t.result.unwrap();
        assert!(a.is_password_like() && a.key.is_none());
        assert_eq!(a.describe(), "пароль");
    }

    #[test]
    fn remote_forward_and_messages() {
        assert_eq!(
            parse_line("debug1: remote forward success for: listen 127.0.0.1:9000, connect 127.0.0.1:22"),
            LogEvent::RemoteForwardUp {
                listen: "127.0.0.1:9000".into()
            }
        );
        assert_eq!(parse_line("debug1: channel 0: new [port listener]"), LogEvent::Debug);
        assert_eq!(
            parse_line("Permission denied (publickey)."),
            LogEvent::Message("Permission denied (publickey).".into())
        );
    }

    #[test]
    fn reason_skips_noise() {
        let lines: Vec<String> = vec![
            "Host key verification failed.".into(),
            "channel 3: open failed: connect failed: Connection refused".into(),
        ];
        assert_eq!(
            failure_reason(lines.iter()).as_deref(),
            Some("Host key verification failed.")
        );
        let only_noise: Vec<String> = vec!["channel 2: open failed: x".into()];
        assert_eq!(
            failure_reason(only_noise.iter()).as_deref(),
            Some("channel 2: open failed: x")
        );
    }
}
