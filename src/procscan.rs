//! Connections the user made outside Scomber: ssh, scp, sftp, rsync, sshfs
//! processes of this user, read from `/proc`.
//!
//! Only what the command line and `ssh -G` say is known: the login method of
//! someone else's ssh cannot be seen from outside. When `-i` with
//! `IdentitiesOnly` pins one key, it is shown as the likely key.

use std::collections::HashMap;
use std::fs;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::model::{DEFAULT_SSH_PORT, TargetKey};

/// What a client process is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Shell,
    Tunnel,
    Scp,
    Sftp,
    Rsync,
    Sshfs,
    /// A ControlMaster process: other ssh share its connection.
    Master,
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Shell => "shell",
            Kind::Tunnel => t!("туннель", "tunnel"),
            Kind::Scp => "scp",
            Kind::Sftp => "sftp",
            Kind::Rsync => "rsync",
            Kind::Sshfs => "sshfs",
            Kind::Master => t!("мастер-соединение", "master connection"),
            Kind::Other => "ssh",
        }
    }
    pub fn db(self) -> &'static str {
        match self {
            Kind::Shell => "shell",
            Kind::Tunnel => "tunnel",
            Kind::Scp => "scp",
            Kind::Sftp => "sftp",
            Kind::Rsync => "rsync",
            Kind::Sshfs => "sshfs",
            Kind::Master => "master",
            Kind::Other => "other",
        }
    }
}

/// One ssh-ish command line, before `ssh -G`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub kind: Kind,
    /// `[user@]host` as written.
    pub destination: String,
    /// Options to hand to `ssh -G` so it resolves the same way (-p, -l, -F, -J, -i, -o).
    pub resolve_args: Vec<String>,
    /// `-i` given on the command line.
    pub identity: Vec<String>,
    /// `ssh -O …`, `ssh -V` and other non-connections.
    pub control: bool,
}

/// ssh options that take a value (from ssh(1)).
const SSH_ARG_OPTS: &str = "BbcDEeFIiJLlmOoPpQRSWw";

/// Parse the arguments of an ssh client (without argv[0]).
pub fn parse_ssh(args: &[String]) -> Option<Parsed> {
    let mut resolve = Vec::new();
    let mut identity = Vec::new();
    let mut tunnel = false;
    let mut no_command = false;
    let mut control = false;
    let mut destination: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            if destination.is_none() {
                destination = args.get(i + 1).cloned();
            }
            break;
        }
        if !a.starts_with('-') || a.len() < 2 {
            // Like OpenSSH: options may follow the destination; the next word after it is the command.
            if destination.is_some() {
                break;
            }
            destination = Some(a.clone());
            i += 1;
            continue;
        }
        // Flags may be bundled: -NT, -fNL 8080:…, -p2222.
        let chars: Vec<char> = a[1..].chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let c = chars[j];
            if SSH_ARG_OPTS.contains(c) {
                let rest: String = chars[j + 1..].iter().collect();
                let value = if !rest.is_empty() {
                    rest
                } else {
                    i += 1;
                    args.get(i).cloned().unwrap_or_default()
                };
                match c {
                    'L' | 'R' | 'D' => tunnel = true,
                    'O' => control = true,
                    'i' => {
                        identity.push(value.clone());
                        resolve.extend(["-i".into(), value]);
                    }
                    'p' | 'l' | 'F' | 'J' | 'o' => resolve.extend([format!("-{c}"), value]),
                    _ => {}
                }
                break;
            }
            match c {
                'N' => no_command = true,
                'V' | 'G' | 'Q' => control = true,
                _ => {}
            }
            j += 1;
        }
        i += 1;
    }
    let destination = destination?;
    let kind = if tunnel || no_command {
        Kind::Tunnel
    } else {
        Kind::Shell
    };
    Some(Parsed {
        kind,
        destination,
        resolve_args: resolve,
        identity,
        control,
    })
}

/// scp / sftp / rsync / sshfs: find the remote side (`[user@]host:path`).
pub fn parse_copy(kind: Kind, args: &[String]) -> Option<Parsed> {
    let mut resolve = Vec::new();
    let mut identity = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let takes = |opts: &str| a.len() == 2 && a.starts_with('-') && opts.contains(&a[1..]);
        match kind {
            Kind::Scp | Kind::Sftp => {
                if takes("i") {
                    i += 1;
                    if let Some(v) = args.get(i) {
                        identity.push(v.clone());
                        resolve.extend(["-i".into(), v.clone()]);
                    }
                } else if takes("PFJo") {
                    let flag = if a == "-P" { "-p".to_string() } else { a.clone() };
                    i += 1;
                    if let Some(v) = args.get(i) {
                        resolve.extend([flag, v.clone()]);
                    }
                } else if takes("cDlSsXRB") {
                    i += 1;
                } else if !a.starts_with('-') {
                    let host = if kind == Kind::Sftp {
                        Some(a.split(':').next().unwrap_or(a).to_string())
                    } else {
                        remote_part(a)
                    };
                    if let Some(h) = host {
                        return Some(Parsed {
                            kind,
                            destination: h,
                            resolve_args: resolve,
                            identity,
                            control: false,
                        });
                    }
                }
            }
            Kind::Rsync | Kind::Sshfs => {
                let rsh = if a == "-e" || a == "--rsh" {
                    i += 1;
                    args.get(i).cloned()
                } else {
                    a.strip_prefix("--rsh=").map(String::from)
                };
                if let Some(rsh) = rsh {
                    // -e "ssh -p 2200 -i key": the options count for the address.
                    let words: Vec<String> = rsh.split_whitespace().map(String::from).collect();
                    if words.first().is_some_and(|w| w.rsplit('/').next() == Some("ssh")) {
                        let mut opts = words[1..].to_vec();
                        opts.push("x".into());
                        if let Some(p) = parse_ssh(&opts) {
                            identity.extend(p.identity);
                            resolve.extend(p.resolve_args);
                        }
                    }
                } else if a == "-p" && kind == Kind::Sshfs {
                    i += 1;
                    if let Some(v) = args.get(i) {
                        resolve.extend(["-p".into(), v.clone()]);
                    }
                } else if a == "-o" && kind == Kind::Sshfs {
                    i += 1;
                } else if !a.starts_with('-')
                    && let Some(h) = remote_part(a)
                {
                    return Some(Parsed {
                        kind,
                        destination: h,
                        resolve_args: resolve,
                        identity,
                        control: false,
                    });
                }
            }
            _ => return None,
        }
        i += 1;
    }
    None
}

/// `user@host:path` → `user@host`; local paths and `rsync://` give None.
fn remote_part(a: &str) -> Option<String> {
    if a.contains("://") || a.starts_with('/') || a.starts_with('.') {
        return None;
    }
    if let Some(v6) = a.strip_prefix('[') {
        let (h, _) = v6.split_once("]:")?;
        return Some(h.to_string());
    }
    let (head, _) = a.split_once(':')?;
    (!head.is_empty() && !head.contains('/')).then(|| head.to_string())
}

/// `ssh -G` answer: what ssh will really use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    pub user: String,
    pub host: String,
    pub port: u16,
    pub identity_files: Vec<String>,
    pub identities_only: bool,
}

pub fn parse_ssh_g(text: &str) -> Resolved {
    let mut r = Resolved {
        port: DEFAULT_SSH_PORT,
        ..Default::default()
    };
    for line in text.lines() {
        let Some((k, v)) = line.split_once(' ') else { continue };
        match k {
            "user" => r.user = v.to_string(),
            "hostname" => r.host = v.to_string(),
            "port" => r.port = v.parse().unwrap_or(DEFAULT_SSH_PORT),
            "identityfile" => r.identity_files.push(v.to_string()),
            "identitiesonly" => r.identities_only = v == "yes",
            _ => {}
        }
    }
    r
}

pub fn resolve(ssh_program: &str, p: &Parsed) -> Option<Resolved> {
    let out = Command::new(ssh_program)
        .arg("-G")
        .args(&p.resolve_args)
        .arg("--")
        .arg(&p.destination)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| parse_ssh_g(&String::from_utf8_lossy(&out.stdout)))
}

/// A foreign connection as seen now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Foreign {
    pub pid: u32,
    pub kind: Kind,
    pub target: String,
    /// The process command line, for the details pane.
    pub command: String,
    /// "вероятно ключ ~/.ssh/x" or "неизвестно".
    pub auth_guess: String,
    pub started_at: i64,
    pub bytes_read: u64,
    pub bytes_written: u64,
}

/// What a process turned out to be: kind, where it goes, the login guess.
type Identified = (Kind, TargetKey, String);

/// Remembers `ssh -G` results so a scan costs nothing for known processes.
#[derive(Default)]
pub struct Scanner {
    cache: HashMap<(u32, i64), Option<Identified>>,
}

impl Scanner {
    pub fn scan(&mut self, ssh_program: &str) -> Vec<Foreign> {
        let me = rustix::process::getuid().as_raw();
        let boot = boot_time();
        let mut out = Vec::new();
        let mut seen = Vec::new();
        let Ok(dir) = fs::read_dir("/proc") else { return out };
        for ent in dir.flatten() {
            let Some(pid) = ent.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Some(st) = read_stat(pid) else { continue };
            if st.uid != me {
                continue;
            }
            let Some(kind) = client_kind(&st.comm) else { continue };
            let started_at = boot + (st.start_ticks / ticks_per_second()) as i64;
            seen.push((pid, started_at));
            let entry = self
                .cache
                .entry((pid, started_at))
                .or_insert_with(|| identify(pid, kind, ssh_program));
            let Some((kind, key, auth_guess)) = entry.clone() else {
                continue;
            };
            let command = fs::read(format!("/proc/{pid}/cmdline"))
                .map(|b| String::from_utf8_lossy(&b).replace('\0', " ").trim().to_string())
                .unwrap_or_default();
            let (bytes_read, bytes_written) = crate::procnet::process_io(pid).unwrap_or((0, 0));
            out.push(Foreign {
                pid,
                kind,
                target: key.to_string(),
                command,
                auth_guess,
                started_at,
                bytes_read,
                bytes_written,
            });
        }
        self.cache.retain(|k, _| seen.contains(k));
        out
    }
}

struct Stat {
    comm: String,
    ppid: u32,
    uid: u32,
    start_ticks: u64,
}

fn read_stat(pid: u32) -> Option<Stat> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // comm may contain spaces and parens: it ends at the last ')'.
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let comm = text[open + 1..close].to_string();
    let rest: Vec<&str> = text[close + 2..].split_whitespace().collect();
    let ppid = rest.get(1)?.parse().ok()?;
    let start_ticks = rest.get(19)?.parse().ok()?;
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let uid = status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(Stat {
        comm,
        ppid,
        uid,
        start_ticks,
    })
}

fn client_kind(comm: &str) -> Option<Kind> {
    Some(match comm {
        "ssh" => Kind::Shell,
        "scp" => Kind::Scp,
        "sftp" => Kind::Sftp,
        "rsync" => Kind::Rsync,
        "sshfs" => Kind::Sshfs,
        _ => return None,
    })
}

/// Work out what the process is and where it goes; None to ignore it.
fn identify(pid: u32, comm_kind: Kind, ssh_program: &str) -> Option<Identified> {
    // Started by Scomber (tunnel or session): it is journaled already.
    if let Ok(env) = fs::read(format!("/proc/{pid}/environ"))
        && env
            .split(|b| *b == 0)
            .any(|v| v.starts_with(crate::askpass::TOKEN_ENV.as_bytes()) || v.starts_with(b"SCOMBER_OWN="))
    {
        return None;
    }
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let argv: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    // A ControlMaster renames itself: "ssh: /home/u/.ssh/cm/… [mux]".
    if argv.len() == 1 && argv[0].starts_with("ssh: ") && argv[0].ends_with("[mux]") {
        let path = argv[0].trim_start_matches("ssh: ").trim_end_matches("[mux]").trim();
        let name = path.rsplit('/').next().unwrap_or(path);
        let key = mux_target(name)?;
        return Some((
            Kind::Master,
            key,
            t!("неизвестно (мастер-соединение)", "unknown (master connection)").into(),
        ));
    }
    // The ssh under scp/rsync/sftp/sshfs is shown as its parent.
    if comm_kind == Kind::Shell
        && let Some(st) = read_stat(pid)
        && let Some(parent) = read_stat(st.ppid)
        && client_kind(&parent.comm).is_some_and(|k| k != Kind::Shell)
    {
        return None;
    }
    let parsed = match comm_kind {
        Kind::Shell => parse_ssh(argv.get(1..)?)?,
        k => parse_copy(k, argv.get(1..)?)?,
    };
    if parsed.control {
        return None;
    }
    let r = resolve(ssh_program, &parsed)?;
    let key = TargetKey::new(r.user.clone(), r.host.clone(), r.port);
    let guess = match (parsed.identity.as_slice(), r.identities_only) {
        ([one], true) => tf!("вероятно ключ {one}", "probably key {one}"),
        ([one], false) => tf!("вероятно ключ {one} (или agent)", "probably key {one} (or agent)"),
        _ if r.identities_only && r.identity_files.len() == 1 => {
            tf!("вероятно ключ {}", "probably key {}", r.identity_files[0])
        }
        _ => t!("неизвестно", "unknown").into(),
    };
    Some((comm_kind_or(parsed.kind, comm_kind), key, guess))
}

fn comm_kind_or(parsed: Kind, comm: Kind) -> Kind {
    if comm == Kind::Shell { parsed } else { comm }
}

/// ControlPath names often follow `%r@%h:%p` (also `%r@%h-%p`); else unknown.
fn mux_target(name: &str) -> Option<TargetKey> {
    let (user, rest) = name.split_once('@')?;
    let (host, port) = rest.rsplit_once([':', '-']).unwrap_or((rest, "22"));
    let port = port.parse().unwrap_or(DEFAULT_SSH_PORT);
    Some(TargetKey::new(user, host, port))
}

fn boot_time() -> i64 {
    fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("btime "))
                .and_then(|v| v.trim().parse().ok())
        })
        .unwrap_or(0)
}

fn ticks_per_second() -> u64 {
    // USER_HZ is 100 on every Linux architecture Scomber targets.
    100
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn ssh_command_lines() {
        let p = parse_ssh(&v("-p 2222 -i /k/laba root@lab uptime")).unwrap();
        assert_eq!((p.kind, p.destination.as_str()), (Kind::Shell, "root@lab"));
        assert_eq!(p.resolve_args, v("-p 2222 -i /k/laba"));
        assert_eq!(p.identity, ["/k/laba"]);
        let p = parse_ssh(&v("-fNL 8080:localhost:80 gw")).unwrap();
        assert_eq!((p.kind, p.destination.as_str()), (Kind::Tunnel, "gw"));
        let p = parse_ssh(&v("-p2222 -o User=bob host")).unwrap();
        assert_eq!(p.resolve_args, v("-p 2222 -o User=bob"));
        assert!(parse_ssh(&v("-O check gw")).unwrap().control);
        assert!(parse_ssh(&v("-N")).is_none());
        // OpenSSH takes options after the destination too; then comes the command.
        let p = parse_ssh(&v("ops@db -p 2200 -i /k/ops uptime -x")).unwrap();
        assert_eq!(
            (p.destination.as_str(), p.resolve_args.clone()),
            ("ops@db", v("-p 2200 -i /k/ops"))
        );
        assert_eq!(
            parse_ssh(&v("-- host -p 1")).unwrap().resolve_args,
            Vec::<String>::new()
        );
    }

    #[test]
    fn copy_command_lines() {
        let p = parse_copy(Kind::Scp, &v("-P 2200 -i /k/x file.txt admin@db.lan:/tmp/")).unwrap();
        assert_eq!(p.destination, "admin@db.lan");
        assert_eq!(p.resolve_args, v("-p 2200 -i /k/x"));
        let p = parse_copy(Kind::Rsync, &v("-avz -e ssh ./dir backup@nas:/srv/b")).unwrap();
        assert_eq!(p.destination, "backup@nas");
        let mut a = v("-av -e");
        a.extend(["ssh -p 2200 -i /k/b".to_string(), "./d".into(), "u@h:/x".into()]);
        let p = parse_copy(Kind::Rsync, &a).unwrap();
        assert_eq!(
            (p.resolve_args.clone(), p.identity.clone()),
            (v("-p 2200 -i /k/b"), v("/k/b"))
        );
        assert!(parse_copy(Kind::Rsync, &v("-av ./a ./b")).is_none());
        let p = parse_copy(Kind::Sftp, &v("-P 22 u@h:/dir")).unwrap();
        assert_eq!(p.destination, "u@h");
    }

    #[test]
    fn ssh_g_and_mux_names() {
        let r = parse_ssh_g("user root\nhostname 10.0.0.5\nport 2222\nidentityfile ~/.ssh/laba\nidentitiesonly yes\n");
        assert_eq!(
            (r.user.as_str(), r.host.as_str(), r.port, r.identities_only),
            ("root", "10.0.0.5", 2222, true)
        );
        assert_eq!(
            mux_target("karal@vps178:24896").unwrap().to_string(),
            "karal@vps178:24896"
        );
        assert_eq!(mux_target("root@lab-22").unwrap().to_string(), "root@lab");
    }

    #[test]
    fn sees_a_real_ssh_process_of_this_user_but_not_scombers_own() {
        // ssh waiting for a banner that never comes: ProxyCommand just sleeps.
        let spawn = |own: bool| {
            let mut c = Command::new("ssh");
            c.args([
                "-F",
                "/dev/null",
                "-o",
                "ProxyCommand=sleep 5",
                "-o",
                "BatchMode=yes",
                "-p",
                "2299",
                "nobody@scomber-test.invalid",
                "true",
            ])
            .stderr(std::process::Stdio::null());
            if own {
                c.env("SCOMBER_OWN", "1");
            }
            c.spawn().expect("ssh")
        };
        let (mut foreign, mut own) = (spawn(false), spawn(true));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let found = Scanner::default().scan("ssh");
        let _ = (foreign.kill(), own.kill(), foreign.wait(), own.wait());
        let f = found.iter().find(|f| f.pid == foreign.id()).expect("foreign ssh seen");
        assert_eq!(f.target, "nobody@scomber-test.invalid:2299");
        assert_eq!((f.kind, f.auth_guess.as_str()), (Kind::Shell, "неизвестно"));
        assert!(f.started_at > 1_700_000_000, "{}", f.started_at);
        assert!(
            !found.iter().any(|f| f.pid == own.id()),
            "Scomber's own ssh is not foreign"
        );
    }
}
