//! Interactive ssh sessions: the command line, and where to run it.
//!
//! A session respects the user's `~/.ssh/config` (ControlMaster, ProxyJump and
//! so on): Scomber only adds what it needs to see how the login went.

use std::path::{Path, PathBuf};

use crate::model::{DEFAULT_SSH_PORT, Target};
use crate::paths::expand_tilde;
use crate::settings::Settings;

/// Arguments after the program name. With `log`, ssh writes its debug output
/// there (`-E`) instead of the terminal, so the auth method can be read back.
pub fn ssh_args(target: &Target, settings: &Settings, log: Option<&Path>) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    if let Some(log) = log {
        a.extend([
            "-E".into(),
            log.to_string_lossy().into_owned(),
            "-o".into(),
            "LogLevel=DEBUG1".into(),
        ]);
    }
    a.extend(settings.ssh_extra_args.iter().cloned());
    if target.key.port != DEFAULT_SSH_PORT {
        a.extend(["-p".into(), target.key.port.to_string()]);
    }
    for id in &target.identity {
        a.extend(["-i".into(), expand_tilde(id).to_string_lossy().into_owned()]);
    }
    if let Some(j) = &target.jump {
        a.extend(["-J".into(), j.clone()]);
    }
    a.push("--".into());
    a.push(target.key.destination());
    a
}

/// Shell-quote for display and for terminals that take one command string.
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_~[]".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// The command that opens `argv` in a new terminal window.
pub fn terminal_command(settings: &Settings, argv: &[String]) -> Option<Vec<String>> {
    let with = |prefix: Vec<String>| {
        let mut v = prefix;
        v.extend(argv.iter().cloned());
        v
    };
    if !settings.terminal.is_empty() {
        return Some(with(settings.terminal.clone()));
    }
    if let Ok(t) = std::env::var("TERMINAL")
        && !t.trim().is_empty()
        && which(t.trim()).is_some()
    {
        return Some(with(vec![t.trim().to_string(), "-e".into()]));
    }
    // (program, the flag after which the command follows)
    const KNOWN: &[(&str, &str)] = &[
        ("x-terminal-emulator", "-e"),
        ("konsole", "-e"),
        ("gnome-terminal", "--"),
        ("xfce4-terminal", "-x"),
        ("kitty", ""),
        ("alacritty", "-e"),
        ("foot", ""),
        ("wezterm", "start"),
        ("xterm", "-e"),
    ];
    for (prog, flag) in KNOWN {
        if which(prog).is_some() {
            let mut p = vec![prog.to_string()];
            if !flag.is_empty() {
                p.push(flag.to_string());
            }
            return Some(with(p));
        }
    }
    None
}

pub fn which(prog: &str) -> Option<PathBuf> {
    if prog.contains('/') {
        return Path::new(prog).is_file().then(|| PathBuf::from(prog));
    }
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|d| Path::new(d).join(prog))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TargetKey;

    #[test]
    fn args_keep_user_config_and_end_with_destination() {
        let mut t = Target::new(TargetKey::new("root", "lab", 2222));
        t.identity = vec!["/k/laba".into()];
        t.jump = Some("gw".into());
        let a = ssh_args(&t, &Settings::default(), Some(Path::new("/tmp/x.log")));
        assert_eq!(
            a.join(" "),
            "-E /tmp/x.log -o LogLevel=DEBUG1 -p 2222 -i /k/laba -J gw -- root@lab"
        );
        let a = ssh_args(&Target::new(TargetKey::new("u", "h", 22)), &Settings::default(), None);
        assert_eq!(a, ["--", "u@h"]);
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("root@lab"), "root@lab");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn configured_terminal_wins() {
        let s = Settings {
            terminal: vec!["myterm".into(), "--run".into()],
            ..Settings::default()
        };
        assert_eq!(
            terminal_command(&s, &["ssh".into(), "u@h".into()]).unwrap(),
            ["myterm", "--run", "ssh", "u@h"]
        );
    }
}
