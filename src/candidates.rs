//! "You went there — add it to the library?" Addresses from four sources:
//! ssh processes the daemon saw (stored in the journal database), shell
//! history, `~/.ssh/config` hosts, and one-off Scomber sessions (database).
//!
//! Everything is resolved with `ssh -G`, so `lab` from ssh_config and
//! `root@10.0.0.5` are one candidate, and targets already in the library
//! (also resolved) are not suggested again.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::model::TargetKey;
use crate::procscan::{self, Kind, Parsed};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    Process,
    History,
    SshConfig,
    Scomber,
}

impl Source {
    pub fn db(self) -> &'static str {
        match self {
            Source::Process => "process",
            Source::History => "history",
            Source::SshConfig => "ssh_config",
            Source::Scomber => "scomber",
        }
    }
    pub fn from_db(s: &str) -> Option<Source> {
        Some(match s {
            "process" => Source::Process,
            "history" => Source::History,
            "ssh_config" => Source::SshConfig,
            "scomber" => Source::Scomber,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Source::Process => t!("процессы", "processes"),
            Source::History => t!("история shell", "shell history"),
            Source::SshConfig => "~/.ssh/config",
            Source::Scomber => "Scomber",
        }
    }
}

/// One mention of an address, before resolving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub parsed: Parsed,
    /// When it was used, if the source knows.
    pub at: Option<i64>,
    /// The command line or config line, for the details pane.
    pub example: String,
}

/// A candidate after resolving and merging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Resolved user@hostname[:port]: the identity of the candidate.
    pub key: String,
    /// What to put in the library: user@host as written (an ssh_config alias stays an alias).
    pub suggest: String,
    pub sources: Vec<Source>,
    pub count: u32,
    pub last: Option<i64>,
    pub example: String,
    /// `-i` and `-J` seen with it, to fill the new-target form.
    pub identity: Vec<String>,
    pub jump: Option<String>,
}

// ---- shell history ------------------------------------------------------

/// Words of one shell line; `;`, `&&`, `||`, `|` and `&` become separate words.
/// Quotes and backslashes as in sh; `$`, globs and backticks are kept as text.
pub fn shell_words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = line.chars().peekable();
    let flush = |cur: &mut String, has: &mut bool, out: &mut Vec<String>| {
        if *has {
            out.push(std::mem::take(cur));
            *has = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                has = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    cur.push(c);
                }
            }
            '"' => {
                has = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            if let Some(n) = chars.next() {
                                cur.push(n);
                            }
                        }
                        c => cur.push(c),
                    }
                }
            }
            '\\' => {
                has = true;
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '#' if !has => break,
            ';' | '|' | '&' => {
                flush(&mut cur, &mut has, &mut out);
                let mut op = c.to_string();
                if chars.peek() == Some(&c) {
                    op.push(c);
                    chars.next();
                }
                out.push(op);
            }
            c if c.is_whitespace() => flush(&mut cur, &mut has, &mut out),
            c => {
                has = true;
                cur.push(c);
            }
        }
    }
    flush(&mut cur, &mut has, &mut out);
    out
}

/// ssh-ish commands in one history line.
pub fn parse_line(line: &str) -> Vec<Parsed> {
    let words = shell_words(line);
    let mut out = Vec::new();
    for cmd in words.split(|w| matches!(w.as_str(), ";" | "&&" | "||" | "|" | "&")) {
        let mut i = 0;
        // Wrappers and VAR=value before the command.
        while let Some(w) = cmd.get(i) {
            if matches!(w.as_str(), "sudo" | "exec" | "command" | "time" | "nohup" | "env")
                || (w.contains('=') && !w.starts_with('-') && !w.contains('/'))
            {
                i += 1;
            } else if w.starts_with('-') && i > 0 {
                // Options of the wrapper (sudo -u x is not worth following).
                i += 1;
            } else {
                break;
            }
        }
        let Some(prog) = cmd.get(i) else { continue };
        let name = prog.rsplit('/').next().unwrap_or(prog);
        let args = &cmd[i + 1..];
        let parsed = match name {
            "ssh" => procscan::parse_ssh(args),
            "scp" => procscan::parse_copy(Kind::Scp, args),
            "sftp" => procscan::parse_copy(Kind::Sftp, args),
            "rsync" => procscan::parse_copy(Kind::Rsync, args),
            "ssh-copy-id" => parse_ssh_copy_id(args),
            _ => None,
        };
        if let Some(p) = parsed.filter(|p| !p.control && plausible(&p.destination)) {
            out.push(p);
        }
    }
    out
}

/// Variables, globs and command substitutions are not addresses.
fn plausible(dest: &str) -> bool {
    !dest.is_empty()
        && !dest.contains(['$', '*', '?', '`', '(', ')', '{', '}', '<', '>', ' '])
        && !dest.starts_with('-')
}

fn parse_ssh_copy_id(args: &[String]) -> Option<Parsed> {
    let mut resolve = Vec::new();
    let mut identity = Vec::new();
    let mut dest = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-i" | "-p" | "-o" | "-F" | "-t" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    match a.as_str() {
                        "-i" => {
                            let key = v.strip_suffix(".pub").unwrap_or(v).to_string();
                            identity.push(key.clone());
                            resolve.extend(["-i".into(), key]);
                        }
                        "-t" => {}
                        flag => resolve.extend([flag.to_string(), v.clone()]),
                    }
                }
            }
            a if a.starts_with('-') => {}
            _ => dest = Some(a.clone()),
        }
        i += 1;
    }
    Some(Parsed {
        kind: Kind::Other,
        destination: dest?,
        resolve_args: resolve,
        identity,
        control: false,
    })
}

/// bash (`#1700000000` before a command when HISTTIMEFORMAT is set) or zsh
/// extended history (`: 1700000000:0;command`).
pub fn parse_history(text: &str) -> Vec<Mention> {
    let mut out = Vec::new();
    let mut stamp: Option<i64> = None;
    for line in text.lines() {
        if let Some(ts) = line.strip_prefix('#').and_then(|t| t.trim().parse::<i64>().ok()) {
            stamp = Some(ts);
            continue;
        }
        let (at, cmd) = match line.strip_prefix(": ").and_then(|r| r.split_once(';')) {
            Some((meta, cmd)) => (meta.split(':').next().and_then(|t| t.trim().parse().ok()), cmd),
            None => (stamp.take(), line),
        };
        for parsed in parse_line(cmd) {
            out.push(Mention {
                parsed,
                at,
                example: cmd.trim().to_string(),
            });
        }
    }
    out
}

/// History files to read: $HISTFILE, ~/.bash_history, ~/.zsh_history.
pub fn history_files(home: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Ok(h) = std::env::var("HISTFILE") {
        v.push(PathBuf::from(h));
    }
    for f in [".bash_history", ".zsh_history", ".histfile"] {
        let p = home.join(f);
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v.retain(|p| p.is_file());
    v
}

// ---- ssh_config ---------------------------------------------------------

/// Host names from an ssh_config and the files it includes (no patterns).
pub fn config_hosts(path: &Path, ssh_dir: &Path) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    config_hosts_into(path, ssh_dir, &mut seen, &mut out, 0);
    out
}

fn config_hosts_into(path: &Path, ssh_dir: &Path, seen: &mut HashSet<PathBuf>, out: &mut Vec<String>, depth: u8) {
    if depth > 8 || !seen.insert(path.to_path_buf()) {
        return;
    }
    let Ok(text) = fs::read_to_string(path) else { return };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let (kw, rest) = line
            .split_once(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or((line, ""));
        let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '=');
        match kw.to_ascii_lowercase().as_str() {
            "host" => {
                for h in shell_words(rest) {
                    if !h.contains(['*', '?', '!']) && !out.contains(&h) {
                        out.push(h);
                    }
                }
            }
            "include" => {
                for pat in shell_words(rest) {
                    let pat = expand_home(&pat);
                    let full = if Path::new(&pat).is_absolute() {
                        PathBuf::from(&pat)
                    } else {
                        ssh_dir.join(&pat)
                    };
                    for p in glob_simple(&full) {
                        config_hosts_into(&p, ssh_dir, seen, out, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

fn expand_home(p: &str) -> String {
    match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => p.to_string(),
    }
}

/// `*` in the last path component only (what Include uses in practice).
fn glob_simple(p: &Path) -> Vec<PathBuf> {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.contains('*') {
        return vec![p.to_path_buf()];
    }
    let (pre, post) = name.split_once('*').unwrap_or((&name, ""));
    let Some(dir) = p.parent() else { return vec![] };
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|q| {
                    let n = q
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    n.starts_with(pre) && n.ends_with(post) && n.len() >= pre.len() + post.len() && q.is_file()
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

// ---- resolving and merging ---------------------------------------------

/// `ssh -G` answers, cached by (options, destination).
#[derive(Default)]
pub struct Resolver {
    cache: HashMap<(Vec<String>, String), Option<procscan::Resolved>>,
}

impl Resolver {
    pub fn resolve(&mut self, ssh: &str, p: &Parsed) -> Option<procscan::Resolved> {
        self.cache
            .entry((p.resolve_args.clone(), p.destination.clone()))
            .or_insert_with(|| procscan::resolve(ssh, p))
            .clone()
    }

    fn key_of(&mut self, ssh: &str, p: &Parsed) -> Option<(String, procscan::Resolved)> {
        let r = self.resolve(ssh, p)?;
        Some((TargetKey::new(r.user.clone(), r.host.clone(), r.port).to_string(), r))
    }

    /// Resolved keys of the library targets.
    pub fn known(&mut self, ssh: &str, targets: &[crate::model::Target]) -> HashSet<String> {
        let mut out = HashSet::new();
        for t in targets {
            out.insert(t.key.to_string());
            let p = Parsed {
                kind: Kind::Shell,
                destination: format!("{}@{}", t.key.user, t.key.host),
                resolve_args: vec!["-p".into(), t.key.port.to_string()],
                identity: Vec::new(),
                control: false,
            };
            if let Some((k, _)) = self.key_of(ssh, &p) {
                out.insert(k);
            }
        }
        out
    }
}

/// A candidate the database holds: resolved key, sources, times seen, last seen.
pub type Stored = (String, Vec<Source>, u32, i64);

/// What a source gave: mentions to resolve, or keys already resolved (database).
pub enum Input {
    Mentions(Source, Vec<Mention>),
    /// From the database: key, sources, count, last seen.
    Stored(Vec<Stored>),
}

/// Resolve, drop known targets, merge by resolved key; newest first.
pub fn merge(ssh: &str, resolver: &mut Resolver, known: &HashSet<String>, inputs: Vec<Input>) -> Vec<Candidate> {
    let mut by_key: BTreeMap<String, Candidate> = BTreeMap::new();
    let mut add = |c: Candidate| {
        if known.contains(&c.key) {
            return;
        }
        match by_key.get_mut(&c.key) {
            None => {
                by_key.insert(c.key.clone(), c);
            }
            Some(e) => {
                let from_config = c.sources.contains(&Source::SshConfig);
                for s in c.sources {
                    if !e.sources.contains(&s) {
                        e.sources.push(s);
                    }
                }
                e.sources.sort();
                e.count += c.count;
                if c.last > e.last {
                    e.last = c.last;
                    e.example = c.example;
                }
                // A config alias is the nicest address to suggest.
                if from_config || e.suggest.is_empty() {
                    e.suggest = c.suggest;
                }
                for i in c.identity {
                    if !e.identity.contains(&i) {
                        e.identity.push(i);
                    }
                }
                e.jump = e.jump.take().or(c.jump);
            }
        }
    };
    for input in inputs {
        match input {
            Input::Mentions(source, mentions) => {
                for m in mentions {
                    let Some((key, r)) = resolver.key_of(ssh, &m.parsed) else {
                        continue;
                    };
                    if !worth_suggesting(&r) {
                        continue;
                    }
                    let typed_host = m.parsed.destination.rsplit('@').next().unwrap_or(&m.parsed.destination);
                    let typed_host = typed_host.trim_start_matches('[').trim_end_matches(']');
                    let suggest = TargetKey::new(r.user.clone(), typed_host, r.port).to_string();
                    let jump = jump_of(&m.parsed);
                    add(Candidate {
                        key,
                        suggest,
                        sources: vec![source],
                        count: 1,
                        last: m.at,
                        example: m.example,
                        identity: m.parsed.identity.clone(),
                        jump,
                    });
                }
            }
            Input::Stored(rows) => {
                for (key, sources, count, last) in rows {
                    add(Candidate {
                        suggest: key.clone(),
                        key,
                        sources,
                        count,
                        last: Some(last),
                        example: String::new(),
                        identity: Vec::new(),
                        jump: None,
                    });
                }
            }
        }
    }
    let mut v: Vec<Candidate> = by_key.into_values().collect();
    v.sort_by(|a, b| b.last.cmp(&a.last).then(b.count.cmp(&a.count)).then(a.key.cmp(&b.key)));
    v
}

/// `git@github.com` is a git remote, not a server to log in to; `10.0.0.5@root`
/// is a typo with user and host swapped.
fn worth_suggesting(r: &procscan::Resolved) -> bool {
    r.user != "git" && r.user.parse::<std::net::IpAddr>().is_err() && !r.host.is_empty()
}

fn jump_of(p: &Parsed) -> Option<String> {
    p.resolve_args.windows(2).find(|w| w[0] == "-J").map(|w| w[1].clone())
}

/// Everything from the files of `home` plus what the database holds.
pub fn collect(ssh: &str, home: &Path, library: &[crate::model::Target], stored: Vec<Stored>) -> Vec<Candidate> {
    let mut resolver = Resolver::default();
    let known = resolver.known(ssh, library);
    let mut history = Vec::new();
    for f in history_files(home) {
        if let Ok(bytes) = fs::read(&f) {
            history.extend(parse_history(&String::from_utf8_lossy(&bytes)));
        }
    }
    let ssh_dir = home.join(".ssh");
    let config: Vec<Mention> = config_hosts(&ssh_dir.join("config"), &ssh_dir)
        .into_iter()
        .map(|h| Mention {
            example: format!("Host {h}"),
            parsed: Parsed {
                kind: Kind::Shell,
                destination: h,
                resolve_args: Vec::new(),
                identity: Vec::new(),
                control: false,
            },
            at: None,
        })
        .collect();
    merge(
        ssh,
        &mut resolver,
        &known,
        vec![
            Input::Stored(stored),
            Input::Mentions(Source::History, history),
            Input::Mentions(Source::SshConfig, config),
        ],
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn dests(line: &str) -> Vec<String> {
        parse_line(line).into_iter().map(|p| p.destination).collect()
    }

    #[test]
    fn words_and_commands() {
        assert_eq!(
            shell_words(r#"ssh -o "User=a b" 'h' x\ y; ls"#),
            ["ssh", "-o", "User=a b", "h", "x y", ";", "ls"]
        );
        assert_eq!(
            dests("cd /tmp && sudo ssh -p 2222 root@lab uptime | tee x"),
            ["root@lab"]
        );
        assert_eq!(
            dests("FOO=1 /usr/bin/scp a.txt bob@nas:/srv/ ; rsync -av -e 'ssh -p 2200' d/ u@h:/b"),
            ["bob@nas", "u@h"]
        );
        assert_eq!(dests("ssh-copy-id -i ~/.ssh/laba.pub root@lab"), ["root@lab"]);
        assert_eq!(
            parse_line("ssh-copy-id -i ~/.ssh/laba.pub root@lab")[0].identity,
            ["~/.ssh/laba"]
        );
        assert!(dests("ssh $HOST").is_empty(), "variables are not addresses");
        assert!(dests("ssh -O exit gw").is_empty(), "control commands");
        assert!(dests("echo ssh root@x # ssh y").is_empty());
        assert_eq!(dests("ssh -J jump@bastion db@internal"), ["db@internal"]);
    }

    #[test]
    fn history_formats() {
        let bash = "#1700000000\nssh root@lab\nls\nssh root@lab\n";
        let m = parse_history(bash);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].at, m[1].at), (Some(1700000000), None));
        let zsh = ": 1700000100:0;scp f u@h:/x\n";
        let m = parse_history(zsh);
        assert_eq!((m[0].parsed.destination.as_str(), m[0].at), ("u@h", Some(1700000100)));
    }

    #[test]
    fn config_hosts_follow_includes_and_skip_patterns() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("conf.d")).unwrap();
        fs::write(
            d.path().join("config"),
            "Include conf.d/*.conf\nHost lab lab2\n  HostName 10.0.0.5\nHost *.corp !x\nHost=gw\n",
        )
        .unwrap();
        fs::write(d.path().join("conf.d/a.conf"), "Host fromdir\n").unwrap();
        fs::write(d.path().join("conf.d/skip.txt"), "Host nope\n").unwrap();
        assert_eq!(
            config_hosts(&d.path().join("config"), d.path()),
            ["fromdir", "lab", "lab2", "gw"]
        );
    }

    /// An `ssh -G` that resolves from the arguments alone (user@host, -p).
    pub fn fake_ssh_g(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("ssh");
        fs::write(
            &p,
            "#!/bin/sh\nport=22\nwhile [ $# -gt 1 ]; do case \"$1\" in -p) port=$2; shift;; -J|-i|-o|-l|-F) shift;; esac; shift; done\n\
             d=$1; case \"$d\" in *@*) u=${d%@*}; h=${d#*@};; *) u=me; h=$d;; esac\n\
             printf 'user %s\\nhostname %s\\nport %s\\n' \"$u\" \"$h\" \"$port\"\n",
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn merge_resolves_dedups_and_drops_known() {
        let d = tempfile::tempdir().unwrap();
        let fake_path = fake_ssh_g(d.path());
        let fake = fake_path.to_str().unwrap();
        let mention = |dest: &str, at: Option<i64>, args: &[&str]| Mention {
            parsed: Parsed {
                kind: Kind::Shell,
                destination: dest.into(),
                resolve_args: args.iter().map(|s| s.to_string()).collect(),
                identity: Vec::new(),
                control: false,
            },
            at,
            example: format!("ssh {dest}"),
        };
        let mut r = Resolver::default();
        let known = r.known(fake, &[crate::model::Target::new("root@lab".parse().unwrap())]);
        let out = merge(
            fake,
            &mut r,
            &known,
            vec![
                Input::Mentions(
                    Source::History,
                    vec![
                        mention("root@lab", Some(5), &[]),
                        mention("bob@nas", Some(10), &[]),
                        mention("bob@nas", Some(20), &["-J", "gw"]),
                        mention("ops@far", None, &["-p", "2200"]),
                        mention("git@github.com", None, &[]),
                        mention("10.0.0.5@root", None, &[]),
                    ],
                ),
                Input::Stored(vec![("bob@nas".into(), vec![Source::Process], 3, 15)]),
            ],
        );
        let keys: Vec<&str> = out.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(
            keys,
            ["bob@nas", "ops@far:2200"],
            "known root@lab dropped, newest first"
        );
        let nas = &out[0];
        assert_eq!((nas.count, nas.last, nas.jump.as_deref()), (5, Some(20), Some("gw")));
        assert_eq!(nas.sources, [Source::Process, Source::History]);
    }
}
