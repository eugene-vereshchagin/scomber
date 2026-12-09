//! Fake `ssh` for Scomber's tests. Not shipped.
//!
//! Accepts the same arguments Scomber passes to ssh, opens the local ends of
//! `-L`/`-D` forwards for real, and behaves according to `SCOMBER_FAKE_SSH`,
//! a comma list of directives:
//!
//! * `delay=MS`       wait before opening ports (slow server)
//! * `fail=MS`        after MS print an ssh-style error and exit 255, opening nothing
//! * `deny`           fail authentication at once (`Permission denied (publickey).`)
//! * `exit-after=MS`  open ports, then die after MS ("connection reset")
//! * `flood`          after opening ports, write to stderr without end
//! * `auth=publickey:PATH` / `auth=password` / `auth=keyboard-interactive`
//!   write the matching lines to the `-E` log like real OpenSSH
//! * `hostkey`        ask `$SSH_ASKPASS` to accept an unknown host key first
//! * `password=SECRET` ask `$SSH_ASKPASS` for `user@host's password:` (3 tries)
//!
//! Without directives it opens the ports, logs publickey auth and waits.

use std::io::Write;
use std::net::TcpListener;
use std::time::Duration;
use std::{env, fs, process, thread};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let directives = env::var("SCOMBER_FAKE_SSH").unwrap_or_default();
    let get = |name: &str| -> Option<String> {
        directives.split(',').find_map(|d| {
            let (k, v) = d.split_once('=').unwrap_or((d, ""));
            (k.trim() == name).then(|| v.trim().to_string())
        })
    };
    let ms = |name: &str| get(name).and_then(|v| v.parse::<u64>().ok()).map(Duration::from_millis);

    let mut log_file = None;
    let mut binds = Vec::new();
    let mut port = "22".to_string();
    let mut destination = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let mut value = || {
            i += 1;
            args.get(i).cloned().unwrap_or_default()
        };
        match a.as_str() {
            "-E" => log_file = Some(value()),
            "-G" => {}
            "-L" | "-D" => binds.push(local_bind(&value())),
            "-p" => port = value(),
            "-R" | "-i" | "-o" | "-l" | "-J" | "-F" | "-b" | "-c" | "-m" | "-w" | "-W" | "-S" => {
                value();
            }
            "--" => {
                destination = args.get(i + 1).cloned();
                break;
            }
            s if s.starts_with('-') => {}
            s => {
                destination = Some(s.to_string());
                break;
            }
        }
        i += 1;
    }
    let destination = destination.unwrap_or_else(|| "unknown@unknown".into());
    // `ssh -G`: print the resolved configuration like OpenSSH (only what Scomber reads).
    if args.iter().any(|a| a == "-G") {
        let (user, host) = destination
            .rsplit_once('@')
            .unwrap_or(("fakeuser", destination.as_str()));
        println!("user {user}\nhostname {host}\nport {port}\nidentitiesonly no");
        process::exit(0);
    }
    let host = destination
        .rsplit_once('@')
        .map_or(destination.as_str(), |(_, h)| h)
        .to_string();

    // Like OpenSSH: debug output goes to the -E file if given, else to stderr.
    let log = |line: &str| match &log_file {
        Some(path) => {
            if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{line}");
            }
        }
        None => eprintln!("{line}"),
    };

    if let Some(d) = ms("delay") {
        thread::sleep(d);
    }
    if get("deny").is_some() {
        eprintln!("{destination}: Permission denied (publickey).");
        process::exit(255);
    }
    if let Some(d) = ms("fail") {
        thread::sleep(d);
        eprintln!("ssh: connect to host {host} port {port}: Connection refused");
        process::exit(255);
    }

    if get("hostkey").is_some() {
        let prompt = format!(
            "The authenticity of host '{host} (192.0.2.1)' can't be established.\n\
             ED25519 key fingerprint is SHA256:FAKEhostkeyFAKEhostkey.\n\
             This key is not known by any other names.\n\
             Are you sure you want to continue connecting (yes/no/[fingerprint])? "
        );
        if askpass(&prompt).as_deref() != Some("yes") {
            eprintln!("Host key verification failed.");
            process::exit(255);
        }
        eprintln!("Warning: Permanently added '{host}' (ED25519) to the list of known hosts.");
    }
    let mut auth = get("auth").unwrap_or_else(|| "publickey:/home/test/.ssh/id_ed25519".into());
    if let Some(secret) = get("password") {
        let mut ok = false;
        for _ in 0..3 {
            match askpass(&format!("{destination}'s password: ")) {
                Some(p) if p == secret => {
                    ok = true;
                    break;
                }
                Some(_) => eprintln!("Permission denied, please try again."),
                None => break,
            }
        }
        if !ok {
            eprintln!("{destination}: Permission denied (password).");
            process::exit(255);
        }
        auth = "password".into();
    }
    let (method, key) = auth
        .split_once(':')
        .map_or((auth.as_str(), None), |(m, k)| (m, Some(k)));
    if let Some(key) = key {
        log(&format!(
            "debug1: Server accepts key: {key} ED25519 SHA256:FAKEfingerprintFAKEfingerprintFAKEfinger"
        ));
    }
    log(&format!(
        "Authenticated to {host} ([192.0.2.1]:{port}) using \"{method}\"."
    ));

    let mut listeners = Vec::new();
    for b in &binds {
        match TcpListener::bind(b) {
            Ok(l) => listeners.push(l),
            Err(_) => {
                eprintln!("bind [{b}]: Address already in use");
                eprintln!("Could not request local forwarding.");
                // ExitOnForwardFailure=yes
                process::exit(255);
            }
        }
    }

    if let Some(d) = ms("exit-after") {
        thread::sleep(d);
        eprintln!("Connection to {host} closed by remote host.");
        process::exit(255);
    }
    if get("flood").is_some() {
        let mut stderr = std::io::stderr().lock();
        loop {
            if writeln!(stderr, "channel 3: open failed: connect failed: Connection refused").is_err() {
                process::exit(0);
            }
        }
    }
    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}

/// Run `$SSH_ASKPASS prompt` like OpenSSH does; `None` when it fails.
fn askpass(prompt: &str) -> Option<String> {
    let prog = env::var("SSH_ASKPASS").ok()?;
    let out = process::Command::new(prog)
        .arg(prompt)
        .stderr(process::Stdio::inherit())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
}

/// `127.0.0.1:8081:host:port`, `8081:host:port`, `[::1]:8081:…` or a SOCKS
/// `127.0.0.1:1080` / `1080` → the local address to bind.
fn local_bind(spec: &str) -> String {
    if let Some(v6) = spec.strip_prefix('[')
        && let Some((host, rest)) = v6.split_once("]:")
    {
        let port = rest.split(':').next().unwrap_or(rest);
        return format!("[{host}]:{port}");
    }
    let parts: Vec<&str> = spec.split(':').collect();
    match parts.len() {
        1 | 3 => format!("127.0.0.1:{}", parts[0]),
        _ => format!("{}:{}", parts[0], parts[1]),
    }
}
