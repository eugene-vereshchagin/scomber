use std::fs;
use std::os::unix::fs::MetadataExt;

use scomber::library::{Library, LibraryError};
use scomber::model::{Endpoint, Target, TargetKey, Tunnel, TunnelKind};

const HAND_WRITTEN: &str = r#"# Моя библиотека. Этот комментарий должен пережить любые правки.

[[target]]
user    = "root"            # выравнивание пробелами — тоже моё
host    = "192.168.0.150"
comment = """
Alpine в лаборатории.
"""

  # метрики
  [[target.tunnel]]
  kind = "local"
  bind = "8081"
  dest = "127.0.0.1:8080"
"#;

fn tunnel(bind: &str, dest: &str, comment: &str) -> Tunnel {
    Tunnel {
        kind: TunnelKind::Local,
        bind: Endpoint::parse(bind, Some("127.0.0.1")).unwrap(),
        dest: Some(Endpoint::parse(dest, None).unwrap()),
        autostart: false,
        reconnect: true,
        comment: comment.into(),
        knock: None,
    }
}

#[test]
fn edits_keep_user_formatting_and_comments() {
    scomber::i18n::set(scomber::i18n::Lang::Ru);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.toml");
    fs::write(&path, HAND_WRITTEN).unwrap();

    let mut lib = Library::load(&path).unwrap();
    let root: TargetKey = "root@192.168.0.150".parse().unwrap();
    lib.add_tunnel(&root, &tunnel("9090", "127.0.0.1:9090", "prometheus\nвторая строка"))
        .unwrap();
    let mut gw = Target::new("karal@vps178:24896".parse().unwrap());
    gw.comment = "шлюз в домашнюю сеть".into();
    lib.add_target(&gw).unwrap();
    lib.set_comment(&root, None, "Alpine в лаборатории.\nТеперь с prometheus.")
        .unwrap();
    lib.save().unwrap();

    let text = fs::read_to_string(&path).unwrap();
    for kept in [
        "# Моя библиотека. Этот комментарий должен пережить любые правки.",
        "user    = \"root\"            # выравнивание пробелами — тоже моё",
        "  # метрики",
        "  bind = \"8081\"",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
    }
    // Multi-line comments are written as editable """ blocks, not "\n" escapes.
    assert!(text.contains("\"\"\"\nprometheus\nвторая строка\n\"\"\""), "{text}");
    assert!(!text.contains("\\n"), "{text}");

    let reloaded = Library::load(&path).unwrap();
    assert_eq!(reloaded.targets().len(), 2);
    assert_eq!(reloaded.target(&root).unwrap().tunnels.len(), 2);
    assert_eq!(
        reloaded.target(&root).unwrap().comment,
        "Alpine в лаборатории.\nТеперь с prometheus.\n"
    );
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
}

#[test]
fn invalid_edit_is_rolled_back() {
    scomber::i18n::set(scomber::i18n::Lang::Ru);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.toml");
    fs::write(&path, HAND_WRITTEN).unwrap();
    let mut lib = Library::load(&path).unwrap();
    let before = lib.render();
    let root: TargetKey = "root@192.168.0.150".parse().unwrap();
    // 8081 is already taken by the existing tunnel.
    let err = lib.add_tunnel(&root, &tunnel("localhost:8081", "x:1", "")).unwrap_err();
    assert!(err.to_string().contains("уже занят"), "{err}");
    assert_eq!(lib.render(), before);
}

#[test]
fn save_refuses_to_clobber_outside_edits() {
    scomber::i18n::set(scomber::i18n::Lang::Ru);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.toml");
    fs::write(&path, HAND_WRITTEN).unwrap();
    let mut lib = Library::load(&path).unwrap();
    lib.add_target(&Target::new("a@b".parse().unwrap())).unwrap();

    // The user edits the file in their editor meanwhile.
    let edited = format!("{HAND_WRITTEN}\n# правка в редакторе\n");
    fs::write(&path, &edited).unwrap();

    assert!(matches!(lib.save(), Err(LibraryError::ChangedOnDisk(_))));
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        edited,
        "outside edit must stay intact"
    );
}

#[test]
fn removing_last_tunnel_and_target() {
    scomber::i18n::set(scomber::i18n::Lang::Ru);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.toml");
    fs::write(&path, HAND_WRITTEN).unwrap();
    let mut lib = Library::load(&path).unwrap();
    let root: TargetKey = "root@192.168.0.150".parse().unwrap();
    lib.remove_tunnel(&root, &Endpoint::parse("127.0.0.1:8081", None).unwrap())
        .unwrap();
    assert!(lib.target(&root).unwrap().tunnels.is_empty());
    assert!(!lib.render().contains("[[target.tunnel]]"), "{}", lib.render());
    lib.remove_target(&root).unwrap();
    assert!(lib.targets().is_empty());
    assert!(lib.render().contains("# Моя библиотека."));
}

#[test]
fn new_library_starts_with_explanatory_header() {
    scomber::i18n::set(scomber::i18n::Lang::Ru);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub/library.toml");
    let mut lib = Library::load(&path).unwrap();
    assert!(!lib.exists_on_disk());
    let mut t = Target::new("me@[::1]:2222".parse().unwrap());
    t.tunnels.push(Tunnel {
        kind: TunnelKind::Socks,
        dest: None,
        ..tunnel("1080", "x:1", "")
    });
    lib.add_target(&t).unwrap();
    lib.save().unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# Библиотека Scomber"), "{text}");
    let back = Library::load(&path).unwrap();
    assert_eq!(back.targets()[0].key.to_string(), "me@[::1]:2222");
    assert_eq!(back.targets()[0].tunnels[0].route(), "D 127.0.0.1:1080 (SOCKS)");
}

#[test]
fn update_and_replace_keep_inline_comments() {
    scomber::i18n::set(scomber::i18n::Lang::Ru);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.toml");
    fs::write(&path, HAND_WRITTEN).unwrap();
    let mut lib = Library::load(&path).unwrap();
    let root: TargetKey = "root@192.168.0.150".parse().unwrap();

    let mut renamed = lib.target(&root).unwrap().clone();
    renamed.key = "admin@192.168.0.150:2222".parse().unwrap();
    renamed.identity = vec!["~/.ssh/laba".into()];
    lib.update_target(&root, &renamed).unwrap();
    let text = lib.render();
    assert!(
        text.contains("user    = \"admin\"            # выравнивание пробелами — тоже моё"),
        "{text}"
    );
    assert!(text.contains("port = 2222"), "{text}");
    assert!(text.contains("  # метрики"), "tunnel comment stays: {text}");

    let key = renamed.key.clone();
    let bind = Endpoint::parse("127.0.0.1:8081", None).unwrap();
    let mut t = lib.target(&key).unwrap().tunnels[0].clone();
    t.dest = Some(Endpoint::parse("127.0.0.1:9100", None).unwrap());
    t.autostart = true;
    t.comment = "node exporter".into();
    lib.replace_tunnel(&key, &bind, &t).unwrap();
    let back = lib.target(&key).unwrap().tunnels[0].clone();
    assert_eq!(back, t);
    assert!(lib.render().contains("  bind = \"127.0.0.1:8081\""), "{}", lib.render());
}
