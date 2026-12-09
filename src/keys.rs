//! SSH keys: the local ones and the agent's, creating, installing on a
//! target (like ssh-copy-id), checking that a key alone gets in, and
//! revoking it from a target's authorized_keys.
//!
//! Scomber never reads private key material itself: `ssh-keygen` does.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::model::Target;
use crate::settings::Settings;
use crate::sshlog::{AuthInfo, AuthTracker};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    /// The private key, when it is next to the .pub file.
    pub private: Option<PathBuf>,
    pub public: Option<PathBuf>,
    pub key_type: String,
    pub bits: u32,
    /// `SHA256:…`
    pub fingerprint: String,
    pub comment: String,
    pub in_agent: bool,
    /// None: unknown (no private key here, or ssh-keygen could not tell).
    pub encrypted: Option<bool>,
}

impl KeyInfo {
    /// File name, or the comment for an agent-only key.
    pub fn name(&self) -> String {
        match &self.private.as_ref().or(self.public.as_ref()) {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            None => self.comment.clone(),
        }
    }

    /// The .pub line: `ssh-ed25519 AAAA… comment`.
    pub fn public_line(&self) -> Option<String> {
        let p = self.public.as_ref()?;
        fs::read_to_string(p)
            .ok()?
            .lines()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim().to_string())
    }
}

/// `256 SHA256:abc comment words (ED25519)` → bits, fingerprint, comment, type.
pub fn parse_fingerprint_line(line: &str) -> Option<(u32, String, String, String)> {
    let line = line.trim();
    let (bits, rest) = line.split_once(' ')?;
    let bits = bits.parse().ok()?;
    let (fp, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    if !fp.starts_with("SHA256:") && !fp.starts_with("MD5:") {
        return None;
    }
    let (comment, ty) = match rest.rfind(" (") {
        Some(i) if rest.ends_with(')') => (&rest[..i], &rest[i + 2..rest.len() - 1]),
        _ if rest.starts_with('(') && rest.ends_with(')') => ("", &rest[1..rest.len() - 1]),
        _ => (rest, ""),
    };
    Some((bits, fp.to_string(), comment.to_string(), ty.to_string()))
}

fn keygen(args: &[&str]) -> Option<String> {
    let out = Command::new("ssh-keygen")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The agent's keys; empty when there is no agent or it holds none.
pub fn agent_keys() -> Vec<(u32, String, String, String)> {
    let Ok(out) = Command::new("ssh-add")
        .arg("-l")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(parse_fingerprint_line)
        .collect()
}

/// Whether a private key needs a passphrase: ssh-keygen tries an empty one.
pub fn is_encrypted(private: &Path) -> Option<bool> {
    let st = Command::new("ssh-keygen")
        .args(["-y", "-P", "", "-f"])
        .arg(private)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    Some(!st.success())
}

/// One key by its private or .pub path (the .pub file must be there).
pub fn load(path: &Path) -> Option<KeyInfo> {
    let public = path.strip_suffix_pub().with_extension("pub");
    let public = if path.extension().is_some_and(|x| x == "pub") {
        path.to_path_buf()
    } else {
        public
    };
    let public = if public.is_file() {
        public
    } else {
        PathBuf::from(format!("{}.pub", path.display()))
    };
    let text = keygen(&["-l", "-f", &public.to_string_lossy()])?;
    let (bits, fingerprint, comment, key_type) = parse_fingerprint_line(&text)?;
    let private = PathBuf::from(public.to_string_lossy().trim_end_matches(".pub"));
    let private = private.is_file().then_some(private);
    let encrypted = private.as_deref().and_then(is_encrypted);
    Some(KeyInfo {
        private,
        public: Some(public),
        key_type,
        bits,
        fingerprint,
        comment,
        in_agent: false,
        encrypted,
    })
}

/// Keys in `ssh_dir` (by their .pub files) and in the agent.
pub fn list(ssh_dir: &Path) -> Vec<KeyInfo> {
    let mut out: Vec<KeyInfo> = Vec::new();
    let mut pubs: Vec<PathBuf> = fs::read_dir(ssh_dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "pub"))
                .collect()
        })
        .unwrap_or_default();
    pubs.sort();
    out.extend(pubs.iter().filter_map(|p| load(p)));
    for (bits, fingerprint, comment, key_type) in agent_keys() {
        match out.iter_mut().find(|k| k.fingerprint == fingerprint) {
            Some(k) => k.in_agent = true,
            None => out.push(KeyInfo {
                private: None,
                public: None,
                key_type,
                bits,
                fingerprint,
                comment,
                in_agent: true,
                encrypted: None,
            }),
        }
    }
    out
}

/// A new ed25519 key. ssh-keygen asks for the passphrase on a terminal: it
/// gets one (a pseudo-terminal), so the passphrase is in no command line or
/// environment.
pub fn generate(path: &Path, comment: &str, passphrase: &str) -> Result<KeyInfo, String> {
    if path.exists() || path.with_extension("pub").exists() {
        return Err(tf!("{} уже существует", "{} already exists", path.display()));
    }
    if let Some(dir) = path.parent() {
        crate::fsutil::ensure_private_dir(dir).map_err(|e| format!("{e:#}"))?;
    }
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};
    let pty = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 200,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;
    let mut cmd = CommandBuilder::new("ssh-keygen");
    cmd.args(["-q", "-t", "ed25519", "-C", comment, "-f"]);
    cmd.arg(path);
    cmd.env("LC_ALL", "C");
    let mut child = pty
        .slave
        .spawn_command(cmd)
        .map_err(|e| tf!("ssh-keygen не запустился: {e}", "ssh-keygen did not start: {e}"))?;
    drop(pty.slave);
    let mut reader = pty.master.try_clone_reader().map_err(|e| e.to_string())?;
    let mut writer = pty.master.take_writer().map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut seen = String::new();
    let mut answered = 0;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
            seen.push_str(&String::from_utf8_lossy(&chunk));
            // "Enter passphrase …:" then "Enter same passphrase again:". One answer per
            // question: ssh-keygen flushes input typed ahead when it turns echo off.
            if answered < 2 && seen.contains("Enter ") && seen.trim_end().ends_with(':') {
                writer.write_all(passphrase.as_bytes()).map_err(|e| e.to_string())?;
                writer.write_all(b"\n").map_err(|e| e.to_string())?;
                writer.flush().map_err(|e| e.to_string())?;
                answered += 1;
                seen.clear();
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            if !status.success() {
                return Err(tf!("ssh-keygen: {}", "ssh-keygen: {}", seen.trim()));
            }
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return Err(t!("ssh-keygen не ответил за 30 с", "ssh-keygen did not finish in 30 s").into());
        }
    }
    let pub_path = path.with_extension("pub");
    let text = keygen(&["-l", "-f", &pub_path.to_string_lossy()])
        .ok_or_else(|| t!("ключ не создан", "the key was not created").to_string())?;
    let (bits, fingerprint, comment, key_type) =
        parse_fingerprint_line(&text).ok_or_else(|| t!("ключ не создан", "the key was not created").to_string())?;
    Ok(KeyInfo {
        private: Some(path.to_path_buf()),
        public: Some(pub_path),
        key_type,
        bits,
        fingerprint,
        comment,
        in_agent: false,
        encrypted: Some(!passphrase.is_empty()),
    })
}

/// A key named on the command line or in a form: a path (private or .pub),
/// a file name in `ssh_dir`, or a fingerprint.
pub fn find(keys: &[KeyInfo], ssh_dir: &Path, name: &str) -> Option<KeyInfo> {
    let expanded = crate::paths::expand_tilde(name);
    let as_path = |p: &Path| p.strip_suffix_pub();
    let wanted = [as_path(&expanded), as_path(&ssh_dir.join(name))];
    keys.iter()
        .find(|k| {
            k.fingerprint == name
                || k.private.as_ref().is_some_and(|p| wanted.contains(p))
                || k.public.as_ref().is_some_and(|p| wanted.contains(&as_path(p)))
        })
        .cloned()
        // A key elsewhere, given by its path.
        .or_else(|| {
            wanted
                .iter()
                .find(|p| p.is_file() || p.with_extension("pub").is_file())
                .and_then(|p| load(p))
        })
}

trait StripPub {
    fn strip_suffix_pub(&self) -> PathBuf;
}

impl StripPub for Path {
    fn strip_suffix_pub(&self) -> PathBuf {
        if self.extension().is_some_and(|x| x == "pub") {
            self.with_extension("")
        } else {
            self.to_path_buf()
        }
    }
}

// ---- on a target ----------------------------------------------------------

/// Run by the remote login shell as `sh -c '…'`: no single quotes inside, so
/// the wrapping works in sh, bash, zsh, fish and csh alike. The key line comes on stdin.
pub const INSTALL_SCRIPT: &str = r#"umask 077; d="$HOME/.ssh"; f="$d/authorized_keys"; IFS= read -r k || exit 3; b=$(printf "%s\n" "$k" | cut -d" " -f2); [ -n "$b" ] || exit 3; mkdir -p "$d" || exit 4; touch "$f" || exit 4; if grep -qF -- "$b" "$f"; then echo scomber:present; else printf "%s\n" "$k" >> "$f" || exit 4; echo scomber:added; fi; command -v restorecon >/dev/null 2>&1 && restorecon -F "$d" "$f" >/dev/null 2>&1; exit 0"#;

/// Removes every authorized_keys line holding the key blob (given on stdin),
/// options and comments notwithstanding; keeps the file's inode and mode.
pub const REVOKE_SCRIPT: &str = r#"umask 077; f="$HOME/.ssh/authorized_keys"; IFS= read -r b || exit 3; [ -n "$b" ] || exit 3; [ -f "$f" ] || { echo scomber:removed:0; exit 0; }; n=$(grep -cF -- "$b" "$f"); if [ "$n" -gt 0 ]; then grep -vF -- "$b" "$f" > "$f.scomber-tmp"; cat "$f.scomber-tmp" > "$f" || exit 4; rm -f "$f.scomber-tmp"; fi; echo scomber:removed:$n"#;

/// What happened on the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub ok: bool,
    pub message: String,
    /// How ssh logged in for it.
    pub auth: Option<AuthInfo>,
}

struct Ran {
    success: bool,
    stdout: String,
    auth: Option<AuthInfo>,
    reason: Option<String>,
}

/// How ssh may ask for a password or passphrase.
#[derive(Debug, Clone)]
pub enum Asking {
    /// Through Scomber's askpass (the daemon, the vault, the TUI).
    Askpass(Vec<(String, String)>),
    /// On this terminal, as plain ssh would (the CLI).
    Terminal,
    /// Not at all: BatchMode (a TUI without its daemon).
    Never,
}

/// ssh to the target, the user's config respected; `extra` options go before
/// the destination, `remote` is the command, `input` its stdin.
fn run_ssh(
    target: &Target,
    settings: &Settings,
    asking: &Asking,
    log: &Path,
    extra: &[&str],
    remote: &str,
    input: &str,
) -> Ran {
    let mut args = crate::session::ssh_args(target, settings, Some(log));
    let dest_at = args.len() - 2;
    let mut opts: Vec<String> = vec!["-T".into()];
    opts.extend(extra.iter().map(|s| s.to_string()));
    if matches!(asking, Asking::Never) {
        opts.extend(["-o".into(), "BatchMode=yes".into()]);
    }
    let askpass_env: &[(String, String)] = match asking {
        Asking::Askpass(env) => env,
        _ => &[],
    };
    args.splice(dest_at..dest_at, opts);
    args.push(remote.to_string());
    let child = Command::new(&settings.ssh_program)
        .args(&args)
        .envs(askpass_env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return Ran {
                success: false,
                stdout: String::new(),
                auth: None,
                reason: Some(tf!(
                    "не удалось запустить {}: {e}",
                    "cannot start {}: {e}",
                    settings.ssh_program
                )),
            };
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let out = child.wait_with_output();
    let log_text = fs::read_to_string(log).unwrap_or_default();
    let _ = fs::remove_file(log);
    let mut tracker = AuthTracker::default();
    let mut recent: Vec<String> = Vec::new();
    for line in log_text.lines() {
        tracker.feed(&crate::sshlog::parse_line(line));
        if !line.starts_with("debug") {
            recent.push(line.to_string());
        }
    }
    let (success, stdout, stderr) = match out {
        Ok(o) => (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        ),
        Err(e) => (false, String::new(), e.to_string()),
    };
    recent.extend(stderr.lines().map(String::from));
    Ran {
        success,
        stdout,
        auth: tracker.result,
        reason: crate::sshlog::failure_reason(recent.iter()),
    }
}

fn remote_sh(script: &str) -> String {
    debug_assert!(!script.contains('\''));
    format!("sh -c '{script}'")
}

/// Put the key into the target's authorized_keys (nothing twice).
pub fn install(target: &Target, settings: &Settings, asking: &Asking, log: &Path, key: &KeyInfo) -> Outcome {
    let Some(line) = key.public_line() else {
        return Outcome {
            ok: false,
            message: t!("нет .pub-файла ключа", "the key has no .pub file").into(),
            auth: None,
        };
    };
    let r = run_ssh(
        target,
        settings,
        asking,
        log,
        &[],
        &remote_sh(INSTALL_SCRIPT),
        &format!("{line}\n"),
    );
    let name = key.name();
    let t = &target.key;
    let message = if r.stdout.contains("scomber:added") {
        tf!("ключ {name} установлен на {t}", "key {name} installed on {t}")
    } else if r.stdout.contains("scomber:present") {
        tf!("ключ {name} уже был на {t}", "key {name} was already on {t}")
    } else {
        let why = r.reason.unwrap_or_default();
        return Outcome {
            ok: false,
            message: tf!("{t}: ключ не установлен: {why}", "{t}: key not installed: {why}"),
            auth: r.auth,
        };
    };
    Outcome {
        ok: r.success,
        message,
        auth: r.auth,
    }
}

/// Log in with this key alone; ok only when the server took exactly it.
pub fn verify(target: &Target, settings: &Settings, asking: &Asking, log: &Path, key: &KeyInfo) -> Outcome {
    let Some(private) = key.private.as_ref() else {
        return Outcome {
            ok: false,
            message: t!(
                "ключ только в agent: проверяется закрытый ключ из файла",
                "agent-only key: a key file is needed for the check"
            )
            .into(),
            auth: None,
        };
    };
    let mut alone = target.clone();
    alone.identity = vec![private.to_string_lossy().into_owned()];
    let r = run_ssh(
        &alone,
        settings,
        asking,
        log,
        &[
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "IdentityAgent=none",
            "-o",
            "PreferredAuthentications=publickey",
            "-o",
            "ControlPath=none",
        ],
        "true",
        "",
    );
    let t = &target.key;
    let name = key.name();
    let by_this = r.auth.as_ref().is_some_and(|a| {
        a.method == "publickey"
            && (a.fingerprint.as_deref() == Some(key.fingerprint.as_str())
                || a.key.as_deref() == Some(&*private.to_string_lossy()))
    });
    if r.success && by_this {
        Outcome {
            ok: true,
            message: tf!("{t}: ключ {name} подходит", "{t}: key {name} works"),
            auth: r.auth,
        }
    } else {
        let why = r
            .reason
            .unwrap_or_else(|| t!("сервер не принял ключ", "the server did not accept the key").into());
        Outcome {
            ok: false,
            message: tf!(
                "{t}: ключ {name} не подходит: {why}",
                "{t}: key {name} does not work: {why}"
            ),
            auth: r.auth,
        }
    }
}

/// Remove the key from the target's authorized_keys.
pub fn revoke(target: &Target, settings: &Settings, asking: &Asking, log: &Path, key: &KeyInfo) -> Outcome {
    let blob = match key
        .public_line()
        .and_then(|l| l.split_whitespace().nth(1).map(String::from))
    {
        Some(b) => b,
        None => {
            return Outcome {
                ok: false,
                message: t!("нет .pub-файла ключа", "the key has no .pub file").into(),
                auth: None,
            };
        }
    };
    let r = run_ssh(
        target,
        settings,
        asking,
        log,
        &[],
        &remote_sh(REVOKE_SCRIPT),
        &format!("{blob}\n"),
    );
    let t = &target.key;
    let name = key.name();
    match r
        .stdout
        .lines()
        .find_map(|l| l.strip_prefix("scomber:removed:"))
        .and_then(|n| n.trim().parse::<u32>().ok())
    {
        Some(0) => Outcome {
            ok: true,
            message: tf!("{t}: ключа {name} там не было", "{t}: key {name} was not there"),
            auth: r.auth,
        },
        Some(n) => Outcome {
            ok: true,
            message: tf!(
                "{t}: ключ {name} отозван (строк: {n})",
                "{t}: key {name} revoked ({n} lines)"
            ),
            auth: r.auth,
        },
        None => {
            let why = r.reason.unwrap_or_default();
            Outcome {
                ok: false,
                message: tf!("{t}: ключ не отозван: {why}", "{t}: key not revoked: {why}"),
                auth: r.auth,
            }
        }
    }
}

/// Put an operation on a target into the journal (audit, "where did this key get in").
pub fn journal(db: &crate::db::Db, target: &crate::model::TargetKey, kind: &str, started: i64, o: &Outcome) {
    let Ok(row) = db.session_open(&target.to_string(), kind, None, started) else {
        return;
    };
    if let Some(a) = &o.auth {
        let _ = db.session_auth(row, a);
    }
    let _ = db.session_close(row, crate::daemon::now(), &o.message, !o.ok);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_lines() {
        assert_eq!(
            parse_fingerprint_line("256 SHA256:abc me@pc (laptop) (ED25519)\n"),
            Some((256, "SHA256:abc".into(), "me@pc (laptop)".into(), "ED25519".into()))
        );
        assert_eq!(
            parse_fingerprint_line("3072 SHA256:x  (RSA)").map(|t| t.3),
            Some("RSA".into())
        );
        assert_eq!(parse_fingerprint_line("The agent has no identities."), None);
    }

    /// The remote scripts, run here by sh against a temporary HOME.
    fn script(script: &str, home: &Path, input: &str) -> String {
        assert!(
            !script.contains('\''),
            "no single quotes: the remote shell may be fish or csh"
        );
        let mut c = Command::new("sh")
            .args(["-c", script])
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn install_and_revoke_scripts() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let key = "ssh-ed25519 AAAAC3NzaBLOBone me@pc";
        assert_eq!(
            script(INSTALL_SCRIPT, home.path(), &format!("{key}\n")).trim(),
            "scomber:added"
        );
        assert_eq!(
            script(INSTALL_SCRIPT, home.path(), &format!("{key}\n")).trim(),
            "scomber:present"
        );
        let ak = home.path().join(".ssh/authorized_keys");
        assert_eq!(fs::metadata(&ak).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(home.path().join(".ssh")).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // Other keys, one with options, stay; the same blob with options goes.
        fs::write(
            &ak,
            format!("ssh-rsa AAAAother x@y\n{key}\nfrom=\"10.0.0.1\" ssh-ed25519 AAAAC3NzaBLOBone old\n"),
        )
        .unwrap();
        assert_eq!(
            script(REVOKE_SCRIPT, home.path(), "AAAAC3NzaBLOBone\n").trim(),
            "scomber:removed:2"
        );
        assert_eq!(fs::read_to_string(&ak).unwrap(), "ssh-rsa AAAAother x@y\n");
        assert_eq!(
            script(REVOKE_SCRIPT, home.path(), "AAAAC3NzaBLOBone\n").trim(),
            "scomber:removed:0"
        );
        assert!(!home.path().join(".ssh/authorized_keys.scomber-tmp").exists());
        // Revoking the last key leaves an empty file, not a failure.
        assert_eq!(
            script(REVOKE_SCRIPT, home.path(), "AAAAother\n").trim(),
            "scomber:removed:1"
        );
        assert_eq!(fs::read_to_string(&ak).unwrap(), "");
    }

    #[test]
    fn generate_with_and_without_passphrase() {
        if Command::new("ssh-keygen")
            .arg("-?")
            .stderr(Stdio::null())
            .status()
            .is_err()
        {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let k = generate(&d.path().join("k1"), "t@scomber", "").unwrap();
        assert_eq!((k.key_type.as_str(), k.comment.as_str()), ("ED25519", "t@scomber"));
        assert_eq!(is_encrypted(&d.path().join("k1")), Some(false));
        let k = generate(&d.path().join("k2"), "t2", "фраза с пробелом").unwrap();
        assert_eq!(is_encrypted(&d.path().join("k2")), Some(true));
        assert!(k.fingerprint.starts_with("SHA256:"));
        let ok = Command::new("ssh-keygen")
            .args(["-y", "-P", "фраза с пробелом", "-f"])
            .arg(d.path().join("k2"))
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(ok.success(), "the passphrase is the one typed");
        assert!(
            generate(&d.path().join("k2"), "again", "").is_err(),
            "never over an existing key"
        );
        let listed = list(d.path());
        assert_eq!(listed.iter().filter(|k| k.private.is_some()).count(), 2);
    }
}
