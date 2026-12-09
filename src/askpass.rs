//! The `SSH_ASKPASS` bridge.
//!
//! Every ssh Scomber starts gets `SSH_ASKPASS=<scomber>`, `SSH_ASKPASS_REQUIRE=force`,
//! a one-time `SCOMBER_ASKPASS_TOKEN` and the daemon socket. When ssh needs a
//! password, a key passphrase or a host key decision, it runs Scomber with the
//! prompt; Scomber asks the daemon, which answers from the vault or asks the
//! user in the TUI. The token ties the prompt to the connection it belongs to,
//! so a password is only ever given to the target it was saved for.

use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const TOKEN_ENV: &str = "SCOMBER_ASKPASS_TOKEN";
pub const SOCKET_ENV: &str = "SCOMBER_SOCKET";
/// How long ssh waits for the user to answer in the TUI.
pub const PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// What ssh is asking for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Prompt {
    /// `user@host's password:` or keyboard-interactive `(user@host) Password:`.
    Password { user: String, host: String },
    /// `Enter passphrase for key '/path':`
    Passphrase { key: String },
    /// Unknown host key: the whole text with the fingerprint, answer yes/no.
    HostKey { host: String, fingerprint: Option<String> },
    /// Anything else (OTP codes, PINs…): shown as is, never answered from the vault.
    Other,
}

impl Prompt {
    pub fn classify(text: &str) -> Prompt {
        let t = text.trim();
        if t.contains("Are you sure you want to continue connecting") {
            let host = between(t, "authenticity of host '", "'")
                .unwrap_or_default()
                .to_string();
            let fingerprint = t
                .split_whitespace()
                .find(|w| w.starts_with("SHA256:"))
                .map(|w| w.trim_end_matches('.').to_string());
            return Prompt::HostKey { host, fingerprint };
        }
        if let Some(key) = between(t, "Enter passphrase for key '", "'") {
            return Prompt::Passphrase { key: key.to_string() };
        }
        // OpenSSH: "%.30s@%.128s's password: "
        if let Some(head) = t.strip_suffix("'s password:")
            && let Some((user, host)) = head.rsplit_once('@')
            && !user.contains(char::is_whitespace)
        {
            return Prompt::Password {
                user: user.to_string(),
                host: host.to_string(),
            };
        }
        // keyboard-interactive since OpenSSH 8.x: "(user@host) Password: "
        if let Some(rest) = t.strip_prefix('(')
            && let Some((who, question)) = rest.split_once(") ")
            && question.trim_end_matches(':').trim().eq_ignore_ascii_case("password")
            && let Some((user, host)) = who.rsplit_once('@')
        {
            return Prompt::Password {
                user: user.to_string(),
                host: host.to_string(),
            };
        }
        Prompt::Other
    }
}

fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let i = s.find(start)? + start.len();
    let j = s[i..].find(end)?;
    Some(&s[i..i + j])
}

/// A fresh random token (128 bits, hex).
pub fn new_token() -> String {
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok();
    assert!(ok, "/dev/urandom is not readable");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The program to run again (the daemon, askpass for ssh). Inside an AppImage it is the
/// AppImage file: its mount goes away when the TUI that mounted it exits, the daemon stays.
pub fn self_exe() -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    if let (Some(image), Some(dir)) = (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR")) {
        let image = std::path::PathBuf::from(image);
        if exe.starts_with(&dir) && image.is_file() {
            return Ok(image);
        }
    }
    Ok(exe)
}

/// Environment for an ssh whose prompts go to Scomber.
pub fn env(token: &str, socket: &Path) -> Vec<(String, String)> {
    let exe = self_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "scomber".into());
    vec![
        ("SSH_ASKPASS".into(), exe),
        ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
        (TOKEN_ENV.into(), token.into()),
        (SOCKET_ENV.into(), socket.to_string_lossy().into_owned()),
    ]
}

/// `scomber` run by ssh as its askpass program: print the answer, or fail.
pub fn run_client(prompt: &str) -> i32 {
    let (Ok(token), Ok(socket)) = (std::env::var(TOKEN_ENV), std::env::var(SOCKET_ENV)) else {
        eprintln!(
            "{}",
            tf!(
                "scomber askpass: нет {TOKEN_ENV}/{SOCKET_ENV}",
                "scomber askpass: {TOKEN_ENV}/{SOCKET_ENV} not set"
            )
        );
        return 1;
    };
    // The daemon may be waiting for a person: give it time (it gives up itself after PROMPT_TIMEOUT).
    let result = crate::ipc::Client::connect_timeout(
        Path::new(&socket),
        Some(PROMPT_TIMEOUT + std::time::Duration::from_secs(10)),
    )
    .map_err(anyhow::Error::from)
    .and_then(|mut c| {
        c.request(&crate::ipc::Request::Askpass {
            token,
            prompt: prompt.to_string(),
        })
    });
    match result {
        Ok(crate::ipc::Response::Secret { value }) => {
            println!("{value}");
            0
        }
        Ok(crate::ipc::Response::Error { message }) => {
            eprintln!("scomber: {message}");
            1
        }
        Ok(_) => 1,
        Err(e) => {
            eprintln!("scomber askpass: {e:#}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openssh_prompts() {
        assert_eq!(
            Prompt::classify("root@10.0.0.5's password: "),
            Prompt::Password {
                user: "root".into(),
                host: "10.0.0.5".into()
            }
        );
        assert_eq!(
            Prompt::classify("(karal@vps178) Password: "),
            Prompt::Password {
                user: "karal".into(),
                host: "vps178".into()
            }
        );
        assert_eq!(
            Prompt::classify("Enter passphrase for key '/home/u/.ssh/id_ed25519': "),
            Prompt::Passphrase {
                key: "/home/u/.ssh/id_ed25519".into()
            }
        );
        let hk = "The authenticity of host '[127.0.0.1]:2222 ([127.0.0.1]:2222)' can't be established.\n\
                  ED25519 key fingerprint is SHA256:abcDEF123.\n\
                  This key is not known by any other names.\n\
                  Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert_eq!(
            Prompt::classify(hk),
            Prompt::HostKey {
                host: "[127.0.0.1]:2222 ([127.0.0.1]:2222)".into(),
                fingerprint: Some("SHA256:abcDEF123".into())
            }
        );
        assert_eq!(Prompt::classify("Verification code: "), Prompt::Other);
        assert_eq!(new_token().len(), 32);
        assert_ne!(new_token(), new_token());
    }
}
