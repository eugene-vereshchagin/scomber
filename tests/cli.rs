//! The phase-1 CLI against a throwaway HOME.

use std::fs;
use std::path::Path;
use std::process::Command;

fn scomber(home: &Path, args: &[&str]) -> (bool, String) {
    scomber_in("ru", home, args)
}

fn scomber_in(lang: &str, home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_scomber"))
        .args(args)
        .env_clear()
        .env("SCOMBER_LANG", lang)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

const TYNEC: &str = r#"{"refresh_interval_seconds": 60, "tunnels": [
  {"name": "alpine_1", "server": "192.168.0.150", "local_port": 8081, "remote_host": "127.0.0.1",
   "remote_port": 8080, "ssh_user": "root", "ssh_password": "hunter2"}]}"#;

#[test]
fn import_list_check_flow() {
    let home = tempfile::tempdir().unwrap();
    let tynec = home.path().join(".config/tynec");
    fs::create_dir_all(&tynec).unwrap();
    fs::write(tynec.join("config.json"), TYNEC).unwrap();
    let library = home.path().join(".config/scomber/library.toml");

    let (ok, out) = scomber(home.path(), &["import-tynec", "--dry-run"]);
    assert!(ok, "{out}");
    assert!(out.contains("+ цель    root@192.168.0.150"), "{out}");
    assert!(out.contains("НЕ перенесён"), "{out}");
    assert!(!library.exists(), "dry run must not write");

    let (ok, out) = scomber(home.path(), &["import-tynec"]);
    assert!(ok, "{out}");
    let saved = fs::read_to_string(&library).unwrap();
    assert!(!saved.contains("hunter2"));

    let (ok, out) = scomber(home.path(), &["list"]);
    assert!(ok, "{out}");
    assert!(out.contains("root@192.168.0.150"), "{out}");
    assert!(out.contains("L 127.0.0.1:8081 → 127.0.0.1:8080"), "{out}");
    assert!(out.contains("alpine_1"), "{out}");

    let (ok, out) = scomber(home.path(), &["check"]);
    assert!(ok && out.contains("ошибок нет; целей 1, туннелей 1"), "{out}");
}

#[test]
fn check_reports_errors_with_lines() {
    let home = tempfile::tempdir().unwrap();
    let lib = home.path().join("lib.toml");
    fs::write(&lib, "[[target]]\nuser = \"a\"\nhost = \"-x\"\n").unwrap();
    let (ok, out) = scomber(home.path(), &["--library", lib.to_str().unwrap(), "check"]);
    assert!(!ok);
    assert!(out.contains("строка 1") && out.contains("«-»"), "{out}");
}

#[test]
fn paths_follow_xdg_defaults() {
    let home = tempfile::tempdir().unwrap();
    let (ok, out) = scomber(home.path(), &["paths"]);
    assert!(ok, "{out}");
    let h = home.path().display().to_string();
    assert!(out.contains(&format!("{h}/.config/scomber/library.toml")), "{out}");
    assert!(out.contains(&format!("{h}/.local/state/scomber/scomber.db")), "{out}");
}

#[test]
fn english_follows_the_locale_and_settings_override_it() {
    let home = tempfile::tempdir().unwrap();
    let lib = home.path().join("lib.toml");
    fs::write(&lib, "[[target]]\nuser = \"root\"\nhost = \"-x\"\n").unwrap();
    let run = |envs: &[(&str, &str)]| {
        let out = Command::new(env!("CARGO_BIN_EXE_scomber"))
            .args(["--library", lib.to_str().unwrap(), "check"])
            .env_clear()
            .env("HOME", home.path())
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let en = run(&[("LANG", "en_US.UTF-8")]);
    assert!(
        en.contains("has errors") && en.contains("line 1: host cannot start with"),
        "{en}"
    );
    let ru = run(&[("LANG", "ru_RU.UTF-8")]);
    assert!(ru.contains("содержит ошибки") && ru.contains("строка 1"), "{ru}");
    fs::create_dir_all(home.path().join(".config/scomber")).unwrap();
    fs::write(home.path().join(".config/scomber/settings.toml"), "language = \"ru\"\n").unwrap();
    let ru = run(&[("LANG", "en_US.UTF-8")]);
    assert!(ru.contains("содержит ошибки"), "settings beat the locale: {ru}");
    let en = run(&[("LANG", "ru_RU.UTF-8"), ("SCOMBER_LANG", "en")]);
    assert!(en.contains("has errors"), "SCOMBER_LANG beats settings: {en}");
}

#[test]
fn packaging_generates_man_pages_in_both_languages_and_completions() {
    let home = tempfile::tempdir().unwrap();
    let out = home.path().join("gen");
    let (ok, text) = scomber(home.path(), &["__generate", out.to_str().unwrap()]);
    assert!(ok, "{text}");
    let en = std::fs::read_to_string(out.join("man/man1/scomber.1")).unwrap();
    let ru = std::fs::read_to_string(out.join("man/ru/man1/scomber.1")).unwrap();
    assert!(en.contains("Turbo Vision") && en.contains("FILES"), "{en}");
    assert!(ru.contains("Turbo Vision") && ru.contains("ФАЙЛЫ"), "{ru}");
    assert!(out.join("man/ru/man1/scomber-keys-revoke.1").is_file());
    for f in ["scomber.bash", "_scomber", "scomber.fish"] {
        let c = std::fs::read_to_string(out.join("completions").join(f)).unwrap();
        assert!(c.contains("candidates") && !c.contains("generate"), "{f}");
    }
}
