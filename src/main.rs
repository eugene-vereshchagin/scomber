use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{ArgAction, CommandFactory, FromArgMatches, Parser, Subcommand};

use scomber::daemon;
use scomber::db::Db;
use scomber::import_tynec;
use scomber::ipc::{Client, DaemonStatus, Request, Response};
use scomber::library::Library;
use scomber::paths::Paths;
use scomber::tunnel::Phase;
use scomber::{t, tf};

// Texts here are English; `localize` puts the Russian ones over them.
#[derive(Parser)]
#[command(name = "scomber", version, about = "SSH targets, tunnels and sessions manager")]
#[command(disable_help_flag = true, disable_version_flag = true)]
struct Cli {
    /// Another library file instead of ~/.config/scomber/library.toml
    #[arg(long, global = true, value_name = "FILE")]
    library: Option<PathBuf>,
    /// Print help
    #[arg(short, long, global = true, action = ArgAction::Help)]
    help: Option<bool>,
    /// Print version
    #[arg(short = 'V', long, action = ArgAction::Version)]
    version: Option<bool>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List targets and tunnels with their comments
    List,
    /// Check library.toml and show every error with its line
    Check,
    /// Bring tunnels over from Tynec's config.json (passwords are not imported)
    ImportTynec {
        /// Path to config.json; ~/.config/tynec/config.json by default
        file: Option<PathBuf>,
        /// Only show what would be added, write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Show where Scomber keeps its files
    Paths,
    /// Run the daemon in this terminal (for systemd: `scomber daemon`)
    Daemon,
    /// Tunnel states
    Status,
    /// Start a tunnel: user@host#bind, a local port number or a target with one tunnel
    Up { selector: String },
    /// Stop a tunnel
    Down { selector: String },
    /// Restart a tunnel (for example after editing the library)
    Restart { selector: String },
    /// Reload library.toml in the running daemon
    Reload,
    /// Stop the daemon and all its tunnels
    Shutdown,
    /// SSH keys: list, create, install on a target, check, revoke
    Keys {
        #[command(subcommand)]
        action: Option<KeysCmd>,
    },
    /// Show what the terminal sends for each key (Ctrl+Esc, Ctrl+] …)
    Keytest,
    /// Addresses you used that are not in the library yet
    Candidates {
        /// Also show the hidden ones
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand)]
enum KeysCmd {
    /// Local and agent keys, and where each one got in
    List,
    /// Create an ed25519 key (ssh-keygen asks for the passphrase)
    New {
        /// Key file, for example ~/.ssh/id_ed25519_work
        file: PathBuf,
        /// Comment in the key; user@host of this machine by default
        #[arg(long)]
        comment: Option<String>,
    },
    /// Install a key on a target, like ssh-copy-id
    Install { target: String, key: String },
    /// Check that the key alone logs in to the target
    Check { target: String, key: String },
    /// Remove the key from the target's authorized_keys
    Revoke {
        target: String,
        key: String,
        /// Do not ask for confirmation
        #[arg(long)]
        yes: bool,
    },
}

/// The command line in the chosen language (also used for man pages).
pub fn cli_command() -> clap::Command {
    localize(Cli::command())
}

/// `dir/man/man1/*.1` (English), `dir/man/ru/man1/*.1`, `dir/completions/{scomber.bash,_scomber,scomber.fish}`,
/// and `dir/scomber.{svg,desktop,service}`: everything an install needs besides the binary.
fn generate(dir: &std::path::Path) -> anyhow::Result<()> {
    use scomber::i18n::{self, Lang};
    for (lang, sub) in [(Lang::En, "man/man1"), (Lang::Ru, "man/ru/man1")] {
        i18n::set(lang);
        let out = dir.join(sub);
        std::fs::create_dir_all(&out)?;
        let root = cli_command()
            .long_about(t!(
                "Без команды открывается TUI в стиле Turbo Vision: библиотека целей и туннелей, журнал, \
                 соединения, ревизия, кандидаты, ключи SSH, хранилище паролей и сессии во встроенных окнах. \
                 F1 в TUI — справка по клавишам. Туннели держит демон пользователя (scomber daemon): он \
                 запускается сам или как служба systemd --user (scomber.service).",
                "Without a command it opens a Turbo Vision style TUI: the library of targets and tunnels, \
                 the journal, connections, audit, candidates, SSH keys, the password vault and sessions in \
                 built-in windows. F1 in the TUI shows the keys. Tunnels are kept by a user daemon \
                 (scomber daemon): it starts by itself or as a systemd --user service (scomber.service)."
            ))
            .after_long_help(t!(
                "ФАЙЛЫ\n  ~/.config/scomber/library.toml — цели и туннели (правится и руками)\n  \
                 ~/.config/scomber/settings.toml — настройки (language = auto|ru|en и другие)\n  \
                 ~/.local/state/scomber/scomber.db — журнал, ревизия, кандидаты; logs/ — логи ssh\n  \
                 ~/.local/share/scomber/vault.age — пароли (age, открывается и `age -d`)\n  \
                 $XDG_RUNTIME_DIR/scomber/daemon.sock — сокет демона\n\n\
                 ОКРУЖЕНИЕ\n  SCOMBER_LANG=ru|en — язык; иначе language из settings.toml, иначе LANG.\n  \
                 XDG_CONFIG_HOME, XDG_DATA_HOME, XDG_STATE_HOME, XDG_RUNTIME_DIR — где лежат файлы.\n\n\
                 Точные пути показывает `scomber paths`.",
                "FILES\n  ~/.config/scomber/library.toml — targets and tunnels (fine to edit by hand)\n  \
                 ~/.config/scomber/settings.toml — settings (language = auto|ru|en and others)\n  \
                 ~/.local/state/scomber/scomber.db — journal, audit, candidates; logs/ — ssh logs\n  \
                 ~/.local/share/scomber/vault.age — passwords (age; `age -d` opens it too)\n  \
                 $XDG_RUNTIME_DIR/scomber/daemon.sock — the daemon's socket\n\n\
                 ENVIRONMENT\n  SCOMBER_LANG=ru|en — the language; otherwise language in settings.toml, otherwise LANG.\n  \
                 XDG_CONFIG_HOME, XDG_DATA_HOME, XDG_STATE_HOME, XDG_RUNTIME_DIR — where the files are.\n\n\
                 `scomber paths` shows the exact paths."
            ));
        clap_mangen::generate_to(root, &out)?;
    }
    i18n::set(Lang::En);
    for (name, text) in [
        ("scomber.svg", include_str!("../packaging/scomber.svg")),
        ("scomber.desktop", include_str!("../packaging/scomber.desktop")),
        ("scomber.service", include_str!("../packaging/systemd/scomber.service")),
    ] {
        std::fs::write(dir.join(name), text)?;
    }
    let out = dir.join("completions");
    std::fs::create_dir_all(&out)?;
    for shell in [
        clap_complete::Shell::Bash,
        clap_complete::Shell::Zsh,
        clap_complete::Shell::Fish,
    ] {
        clap_complete::generate_to(shell, &mut cli_command(), "scomber", &out)?;
    }
    Ok(())
}

/// Answers that mean yes, in both languages.
const YES: &[&str] = &["y", "Y", "yes", "д", "Д", "да"]; // i18n: data

fn keys_command(paths: &Paths, library_path: &std::path::Path, action: KeysCmd) -> anyhow::Result<ExitCode> {
    use scomber::keys;
    let ssh_dir = paths.home.join(".ssh");
    let settings = scomber::settings::Settings::load(&paths.settings_file())?;
    let all = keys::list(&ssh_dir);
    let key_of = |name: &str| {
        keys::find(&all, &ssh_dir, name).ok_or_else(|| {
            anyhow::anyhow!(tf!(
                "ключ «{name}» не найден (путь, имя файла в ~/.ssh или отпечаток SHA256:…)",
                "key \"{name}\" not found (a path, a file name in ~/.ssh or a SHA256:… fingerprint)"
            ))
        })
    };
    let target_of = |name: &str| -> anyhow::Result<scomber::model::Target> {
        let lib = Library::load(library_path)?;
        let key: scomber::model::TargetKey = name.parse().map_err(|e: String| anyhow::anyhow!(e))?;
        Ok(lib
            .target(&key)
            .cloned()
            .unwrap_or_else(|| scomber::model::Target::new(key)))
    };
    let log = || {
        let dir = paths.ssh_log_dir();
        let _ = scomber::fsutil::ensure_private_dir(&dir);
        dir.join(format!("keys-{}.log", std::process::id()))
    };
    let db = Db::open(&paths.database_file()).ok();
    let started = scomber::daemon::now();
    let report = |o: keys::Outcome, target: &scomber::model::Target, kind: &str| {
        if let Some(db) = &db {
            keys::journal(db, &target.key, kind, started, &o);
        }
        if o.ok {
            println!("{}", o.message);
            Ok(ExitCode::SUCCESS)
        } else {
            eprintln!("scomber: {}", o.message);
            Ok(ExitCode::FAILURE)
        }
    };
    match action {
        KeysCmd::List => {
            let usage = db.as_ref().and_then(|d| d.key_usage().ok()).unwrap_or_default();
            if all.is_empty() {
                println!(
                    "{}",
                    t!(
                        "Ключей нет: ни в ~/.ssh, ни в agent.",
                        "No keys: none in ~/.ssh or in the agent."
                    )
                );
            }
            for k in &all {
                let mut flags = Vec::new();
                if k.in_agent {
                    flags.push(t!("в agent", "in agent"));
                }
                match k.encrypted {
                    Some(true) => flags.push(t!("с фразой", "passphrase")),
                    Some(false) => flags.push(t!("без фразы", "no passphrase")),
                    None => {}
                }
                println!(
                    "{:<28} {:<8} {}  {}  [{}]",
                    k.name(),
                    k.key_type,
                    k.fingerprint,
                    k.comment,
                    flags.join(", ")
                );
                for (_, target, n, last) in usage.iter().filter(|u| u.0 == k.fingerprint) {
                    println!(
                        "{:<28} {}",
                        "",
                        tf!(
                            "пускал на {target}: {n} раз, последний {}",
                            "got in to {target}: {n} times, last {}",
                            scomber::ui::fmt_date(*last)
                        )
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        KeysCmd::New { file, comment } => {
            let file = scomber::paths::expand_tilde(&file.to_string_lossy());
            if file.exists() {
                anyhow::bail!(tf!("{} уже существует", "{} already exists", file.display()));
            }
            let comment = comment.unwrap_or_else(|| {
                let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
                format!("{}@{}", std::env::var("USER").unwrap_or_default(), host.trim())
            });
            let st = std::process::Command::new("ssh-keygen")
                .args(["-t", "ed25519", "-C", &comment, "-f"])
                .arg(&file)
                .status()?;
            Ok(if st.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        KeysCmd::Install { target, key } => {
            let (t, k) = (target_of(&target)?, key_of(&key)?);
            report(
                keys::install(&t, &settings, &keys::Asking::Terminal, &log(), &k),
                &t,
                "copy-id",
            )
        }
        KeysCmd::Check { target, key } => {
            let (t, k) = (target_of(&target)?, key_of(&key)?);
            report(
                keys::verify(&t, &settings, &keys::Asking::Terminal, &log(), &k),
                &t,
                "key-check",
            )
        }
        KeysCmd::Revoke { target, key, yes } => {
            let (t, k) = (target_of(&target)?, key_of(&key)?);
            if !yes {
                eprint!(
                    "{} ",
                    tf!(
                        "Убрать ключ {} из authorized_keys на {}? Если это единственный способ входа, доступ пропадёт. [y/N]",
                        "Remove key {} from authorized_keys on {}? If it is the only way in, access is lost. [y/N]",
                        k.name(),
                        t.key
                    )
                );
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !YES.contains(&answer.trim()) {
                    println!("{}", t!("Отменено.", "Cancelled."));
                    return Ok(ExitCode::FAILURE);
                }
            }
            report(
                keys::revoke(&t, &settings, &keys::Asking::Terminal, &log(), &k),
                &t,
                "key-revoke",
            )
        }
    }
}

// i18n: russian overlay begin
fn localize(cmd: clap::Command) -> clap::Command {
    if scomber::i18n::en() {
        return cmd;
    }
    let sub = |name: &str, about: &'static str| {
        let name = name.to_string();
        move |c: clap::Command| c.mut_subcommand(name.clone(), |s| s.about(about))
    };
    let mut cmd = cmd
        .about("Менеджер SSH-целей, туннелей и сессий")
        .help_template("{about-with-newline}\nИспользование: {usage}\n\n{all-args}{after-help}")
        .subcommand_help_heading("Команды")
        .next_help_heading("Параметры")
        .mut_arg("library", |a| {
            a.help("Другой файл библиотеки вместо ~/.config/scomber/library.toml")
                .help_heading("Параметры")
        })
        .mut_arg("help", |a| a.help("Показать справку").help_heading("Параметры"))
        .mut_arg("version", |a| a.help("Показать версию").help_heading("Параметры"));
    for (name, about) in [
        ("list", "Показать цели и туннели с комментариями"),
        ("check", "Проверить library.toml и показать все ошибки с номерами строк"),
        (
            "import-tynec",
            "Перенести туннели из config.json Tynec (пароли не переносятся)",
        ),
        ("paths", "Показать, где Scomber хранит файлы"),
        (
            "daemon",
            "Запустить демон в этом терминале (для systemd: `scomber daemon`)",
        ),
        ("status", "Состояние туннелей"),
        (
            "up",
            "Поднять туннель: user@host#bind, номер локального порта или цель с одним туннелем",
        ),
        ("down", "Остановить туннель"),
        ("restart", "Перезапустить туннель (например, после правки библиотеки)"),
        ("reload", "Перечитать library.toml в работающем демоне"),
        ("shutdown", "Остановить демон и все его туннели"),
        ("candidates", "Адреса, куда вы ходили, которых ещё нет в библиотеке"),
        (
            "keys",
            "Ключи SSH: список, создание, установка на цель, проверка, отзыв",
        ),
        (
            "keytest",
            "Показать, что терминал присылает на каждое нажатие (Ctrl+Esc, Ctrl+] …)",
        ),
    ] {
        cmd = sub(name, about)(cmd);
    }
    let names: Vec<String> = cmd.get_subcommands().map(|s| s.get_name().to_string()).collect();
    for name in names {
        cmd = cmd.mut_subcommand(name, |s| {
            s.help_template("{about-with-newline}\nИспользование: {usage}\n\n{all-args}{after-help}")
                .mut_args(|a| {
                    let heading = if a.is_positional() {
                        "Аргументы"
                    } else {
                        "Параметры"
                    };
                    a.help_heading(heading)
                })
        });
    }
    let cmd = cmd.mut_subcommand("candidates", |s| s.mut_arg("all", |a| a.help("Показать и скрытые")));
    let cmd = cmd.mut_subcommand("keys", |k| {
        let mut k = k
            .help_template("{about-with-newline}\nИспользование: {usage}\n\n{all-args}{after-help}")
            .subcommand_help_heading("Команды");
        for (name, about) in [
            ("list", "Ключи на этой машине и в agent, и куда каждый пускал"),
            ("new", "Создать ключ ed25519 (парольную фразу спросит ssh-keygen)"),
            ("install", "Установить ключ на цель, как ssh-copy-id"),
            ("check", "Проверить, что цель пускает по одному этому ключу"),
            ("revoke", "Убрать ключ из authorized_keys цели"),
        ] {
            k = k.mut_subcommand(name, |s| {
                s.about(about)
                    .help_template("{about-with-newline}\nИспользование: {usage}\n\n{all-args}{after-help}")
                    .mut_args(|a| {
                        let heading = if a.is_positional() {
                            "Аргументы"
                        } else {
                            "Параметры"
                        };
                        a.help_heading(heading)
                    })
            });
        }
        k.mut_subcommand("new", |s| {
            s.mut_arg("file", |a| a.help("Файл ключа, например ~/.ssh/id_ed25519_work"))
                .mut_arg("comment", |a| {
                    a.help("Комментарий в ключе; по умолчанию user@host этой машины")
                })
        })
        .mut_subcommand("revoke", |s| {
            s.mut_arg("yes", |a| a.help("Не спрашивать подтверждения"))
        })
    });
    cmd.mut_subcommand("import-tynec", |s| {
        s.mut_arg("file", |a| {
            a.help("Путь к config.json; по умолчанию ~/.config/tynec/config.json")
        })
        .mut_arg("dry_run", |a| {
            a.help("Только показать, что будет добавлено, ничего не записывая")
        })
    })
}

// i18n: russian overlay end

/// Language: SCOMBER_LANG, then `language` in settings.toml, then the locale.
fn choose_language() {
    let setting = Paths::from_env()
        .ok()
        .and_then(|p| scomber::settings::Settings::load(&p.settings_file()).ok())
        .map(|s| s.language);
    scomber::i18n::set(scomber::i18n::from_env(setting.as_deref()));
}

fn main() -> ExitCode {
    // Run by ssh as SSH_ASKPASS: one argument, the prompt; the token says it is ours.
    if std::env::var_os(scomber::askpass::TOKEN_ENV).is_some() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if let [prompt] = args.as_slice()
            && !prompt.starts_with('-')
            && Cli::command().find_subcommand(prompt).is_none()
        {
            return ExitCode::from(scomber::askpass::run_client(prompt) as u8);
        }
    }
    choose_language();
    // Packaging: `scomber __generate DIR` (not a visible command, not in completions).
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.len() == 3 && args[1] == "__generate" {
        return match generate(std::path::Path::new(&args[2])) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("scomber: {e:#}");
                ExitCode::FAILURE
            }
        };
    }
    let cli = match Cli::from_arg_matches(&cli_command().get_matches()) {
        Ok(c) => c,
        Err(e) => e.exit(),
    };
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("scomber: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let paths = Paths::from_env()?;
    let library_path = cli.library.clone().unwrap_or_else(|| paths.library_file());

    match cli.command {
        None => {
            scomber::ui::run(paths, library_path)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Paths) => {
            println!("{}", tf!("библиотека : {}", "library  : {}", library_path.display()));
            println!(
                "{}",
                tf!("настройки  : {}", "settings : {}", paths.settings_file().display())
            );
            println!(
                "{}",
                tf!("хранилище  : {}", "vault    : {}", paths.vault_file().display())
            );
            println!(
                "{}",
                tf!("журнал     : {}", "journal  : {}", paths.database_file().display())
            );
            println!(
                "{}",
                tf!("логи ssh   : {}", "ssh logs : {}", paths.ssh_log_dir().display())
            );
            println!(
                "{}",
                tf!("сокет      : {}", "socket   : {}", paths.daemon_socket().display())
            );
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Check) => {
            let lib = Library::load(&library_path)?;
            if !lib.exists_on_disk() {
                println!(
                    "{}",
                    tf!(
                        "{}: файла нет — библиотека пуста",
                        "{}: no file — the library is empty",
                        library_path.display()
                    )
                );
            } else {
                let tunnels: usize = lib.targets().iter().map(|t| t.tunnels.len()).sum();
                println!(
                    "{}",
                    tf!(
                        "{}: ошибок нет; целей {}, туннелей {}",
                        "{}: no errors; {} targets, {} tunnels",
                        library_path.display(),
                        lib.targets().len(),
                        tunnels
                    )
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Keytest) => {
            scomber::ui::keytest()?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Keys { action }) => keys_command(&paths, &library_path, action.unwrap_or(KeysCmd::List)),
        Some(Command::Candidates { all }) => {
            let lib = Library::load(&library_path)?;
            let settings = scomber::settings::Settings::load(&paths.settings_file())?;
            let db = Db::open(&paths.database_file()).ok();
            let stored = db.as_ref().and_then(|d| d.candidates_stored().ok()).unwrap_or_default();
            let marks = db.as_ref().and_then(|d| d.candidate_marks().ok()).unwrap_or_default();
            let found = scomber::candidates::collect(&settings.ssh_program, &paths.home, lib.targets(), stored);
            let mut shown = 0;
            for c in &found {
                let hidden = marks.get(&c.key).is_some_and(|m| m.hides(c));
                if hidden && !all {
                    continue;
                }
                shown += 1;
                let sources: Vec<&str> = c.sources.iter().map(|s| s.label()).collect();
                let last = c.last.map(scomber::ui::fmt_date).unwrap_or_else(|| "—".into());
                let mark = if hidden { t!(" [скрыт]", " [hidden]") } else { "" };
                println!(
                    "{:<36} {:>4}  {:<16} {}{mark}",
                    c.suggest,
                    c.count,
                    last,
                    sources.join(", ")
                );
                if c.suggest != c.key {
                    println!("{:<36} = {}", "", c.key);
                }
            }
            if shown == 0 {
                println!("{}", t!("Кандидатов нет.", "No candidates."));
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::List) => {
            let lib = Library::load(&library_path)?;
            let db = Db::open(&paths.database_file()).ok();
            if lib.targets().is_empty() {
                println!(
                    "{}",
                    tf!(
                        "Библиотека пуста ({}).",
                        "The library is empty ({}).",
                        library_path.display()
                    )
                );
            }
            for t in lib.targets() {
                let usage = db
                    .as_ref()
                    .and_then(|db| db.usage(&t.key.to_string()).ok().flatten())
                    .map(|(last, n)| tf!("  [{n} раз, последний {}]", "  [{n} times, last {}]", fmt_time(last)))
                    .unwrap_or_default();
                println!("{}{usage}", t.key);
                print_comment(&t.comment, "    ");
                for tn in &t.tunnels {
                    let flags = [
                        tn.knock.as_ref().map(|_| "knock"),
                        tn.autostart.then_some("autostart"),
                        (!tn.reconnect).then_some("no-reconnect"),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>();
                    let flags = if flags.is_empty() {
                        String::new()
                    } else {
                        format!("  ({})", flags.join(", "))
                    };
                    println!("  ├─ {}{flags}", tn.route());
                    print_comment(&tn.comment, "  │    ");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Daemon) => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(daemon::run(paths, library_path))?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Status) => {
            let Some(mut c) = connect(&paths, false, &library_path)? else {
                println!(
                    "{}",
                    tf!(
                        "Демон не запущен. Туннели поднимает `scomber up …` (демон стартует сам).",
                        "The daemon is not running. `scomber up …` brings tunnels up (the daemon starts by itself)."
                    )
                );
                return Ok(ExitCode::SUCCESS);
            };
            print_status(&status(&mut c)?);
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Up { selector }) => {
            let mut c = connect(&paths, true, &library_path)?.expect("autostart");
            let msg = expect_ok(c.request(&Request::Up {
                selector: selector.clone(),
            })?)?;
            wait_for(&mut c, &msg, true)
        }
        Some(Command::Restart { selector }) => {
            let mut c = connect(&paths, true, &library_path)?.expect("autostart");
            let msg = expect_ok(c.request(&Request::Restart { selector })?)?;
            wait_for(&mut c, &msg, true)
        }
        Some(Command::Down { selector }) => {
            let Some(mut c) = connect(&paths, false, &library_path)? else {
                anyhow::bail!(tf!(
                    "демон не запущен — значит, и туннелей нет",
                    "the daemon is not running — so there are no tunnels"
                ));
            };
            let msg = expect_ok(c.request(&Request::Down { selector })?)?;
            wait_for(&mut c, &msg, false)
        }
        Some(Command::Reload) => {
            let Some(mut c) = connect(&paths, false, &library_path)? else {
                anyhow::bail!(tf!("демон не запущен", "the daemon is not running"));
            };
            println!("{}", expect_ok(c.request(&Request::Reload)?)?);
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Shutdown) => {
            let Some(mut c) = connect(&paths, false, &library_path)? else {
                println!("{}", tf!("Демон не запущен.", "The daemon is not running."));
                return Ok(ExitCode::SUCCESS);
            };
            println!("{}", expect_ok(c.request(&Request::Shutdown)?)?);
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::ImportTynec { file, dry_run }) => {
            let file = file.or_else(Paths::tynec_config).context(t!(
                "не удалось определить путь к config.json Tynec; укажите его явно",
                "cannot find the Tynec config.json; give its path"
            ))?;
            let json = std::fs::read_to_string(&file)
                .with_context(|| tf!("не удалось прочитать {}", "cannot read {}", file.display()))?;
            let mut lib = Library::load(&library_path)?;
            let report = import_tynec::import(&json, &mut lib)?;
            for t in &report.targets_added {
                println!("{}", tf!("+ цель    {t}", "+ target  {t}"));
            }
            for t in &report.tunnels_added {
                println!("{}", tf!("+ туннель {t}", "+ tunnel  {t}"));
            }
            for s in &report.skipped {
                println!("{}", tf!("= пропущено: {s}", "= skipped: {s}"));
            }
            for w in &report.warnings {
                println!("! {w}");
            }
            if report.targets_added.is_empty() && report.tunnels_added.is_empty() {
                println!("{}", tf!("Нечего добавлять.", "Nothing to add."));
            } else if dry_run {
                println!(
                    "{}",
                    tf!(
                        "--dry-run: {} не изменён.",
                        "--dry-run: {} not changed.",
                        library_path.display()
                    )
                );
            } else {
                lib.save()?;
                println!("{}", tf!("Записано в {}.", "Written to {}.", library_path.display()));
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn print_comment(comment: &str, indent: &str) {
    for line in comment.trim_end().lines() {
        println!("{indent}{}", line.trim_end());
    }
}

fn fmt_time(unix: i64) -> String {
    // Phase 1: plain UTC date; localized time comes with the TUI.
    let days = unix.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{d:02}.{m:02}.{y}")
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Connect to the daemon; with `autostart`, start it in the background first if needed.
fn connect(paths: &Paths, autostart: bool, library: &std::path::Path) -> anyhow::Result<Option<Client>> {
    let r = scomber::ipc::connect_or_spawn(paths, library, autostart)?;
    if let Some((_, true)) = &r {
        eprintln!(
            "{}",
            tf!(
                "(демон запущен в фоне, журнал: {})",
                "(daemon started in the background, log: {})",
                paths.state_dir.join("daemon.log").display()
            )
        );
    }
    Ok(r.map(|(c, _)| c))
}

fn status(c: &mut Client) -> anyhow::Result<DaemonStatus> {
    match c.request(&Request::Status)? {
        Response::Status(s) => Ok(s),
        Response::Error { message } => anyhow::bail!(message),
        other => anyhow::bail!(tf!(
            "неожиданный ответ демона: {other:?}",
            "unexpected daemon answer: {other:?}"
        )),
    }
}

fn expect_ok(r: Response) -> anyhow::Result<String> {
    match r {
        Response::Ok { message } => Ok(message),
        Response::Error { message } => anyhow::bail!(message),
        other => anyhow::bail!(tf!(
            "неожиданный ответ демона: {other:?}",
            "unexpected daemon answer: {other:?}"
        )),
    }
}

/// After up/down/restart: poll until the tunnel settles and report how it went.
fn wait_for(c: &mut Client, started: &str, up: bool) -> anyhow::Result<ExitCode> {
    let id = started.split(": ").next().unwrap_or(started).to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    // A restart passes through Stopped before starting again; ignore it briefly.
    let mut grace = 10;
    loop {
        let st = status(c)?;
        let Some(t) = st.tunnels.iter().find(|t| t.id.0 == id) else {
            println!(
                "{}",
                tf!(
                    "{id}: туннель исчез из списка",
                    "{id}: the tunnel disappeared from the list"
                )
            );
            return Ok(ExitCode::FAILURE);
        };
        let settled = match (up, t.phase) {
            (true, Phase::Up) => {
                let how = t
                    .auth
                    .as_ref()
                    .map(|a| tf!(", вход: {}", ", login: {}", a.describe()))
                    .unwrap_or_default();
                println!("{}", tf!("{id}: работает, {}{how}", "{id}: up, {}{how}", t.route));
                return Ok(ExitCode::SUCCESS);
            }
            (true, Phase::Failed) | (true, Phase::Backoff) => {
                println!(
                    "{}",
                    tf!(
                        "{id}: не поднялся: {}",
                        "{id}: did not come up: {}",
                        t.last_error
                            .as_deref()
                            .unwrap_or(t!("причина неизвестна", "reason unknown"))
                    )
                );
                return Ok(ExitCode::FAILURE);
            }
            (true, Phase::Stopped) => {
                grace -= 1;
                grace <= 0
            }
            (false, Phase::Stopped) | (false, Phase::Failed) => true,
            _ => false,
        };
        if settled {
            println!("{id}: {}", t.phase.label());
            return Ok(if up { ExitCode::FAILURE } else { ExitCode::SUCCESS });
        }
        if std::time::Instant::now() > deadline {
            println!(
                "{}",
                tf!(
                    "{id}: всё ещё «{}», смотрите scomber status",
                    "{id}: still \"{}\", see scomber status",
                    t.phase.label()
                )
            );
            return Ok(ExitCode::FAILURE);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn print_status(st: &DaemonStatus) {
    println!(
        "{}",
        tf!(
            "демон PID {}, версия {}, библиотека {}",
            "daemon PID {}, version {}, library {}",
            st.pid,
            st.version,
            st.library
        )
    );
    if let Some(e) = &st.library_error {
        println!(
            "{}",
            tf!(
                "! библиотека не перечитана, используется прежняя:\n{e}",
                "! library not reloaded, the previous one is in use:\n{e}"
            )
        );
    }
    if st.tunnels.is_empty() {
        println!("{}", tf!("Туннелей нет.", "No tunnels."));
    }
    let now = daemon::now();
    for t in &st.tunnels {
        let age = fmt_duration(now - t.since);
        let mut line = format!("{:<16} {:<40} {}", t.phase.label(), t.id.0, t.route);
        match t.phase {
            Phase::Up => {
                let how = t
                    .auth
                    .as_ref()
                    .map(|a| a.describe())
                    .unwrap_or_else(|| t!("вход: ?", "login: ?").into());
                line += &format!("  [{age}, {how}, PID {}]", t.pid.unwrap_or(0));
            }
            Phase::Backoff => {
                let wait = t.retry_at.map(|r| (r - now).max(0)).unwrap_or(0);
                line += &tf!(
                    "  [повтор через {wait} с, попытка {}]",
                    "  [retry in {wait} s, attempt {}]",
                    t.attempt
                );
            }
            _ => {}
        }
        println!("{line}");
        if let Some(s) = &t.stale {
            println!("{:16} ! {s}", "");
        }
        if let Some(e) = t.last_error.as_ref().filter(|_| t.phase != Phase::Up) {
            println!("{:16} ! {e}", "");
        }
        if let Some(c) = t.comment.lines().next().filter(|c| !c.is_empty()) {
            println!("{:16}   {c}", "");
        }
    }
}

fn fmt_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 86_400 {
        tf!("{}д {:02}ч", "{}d {:02}h", s / 86_400, s % 86_400 / 3600)
    } else {
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    }
}
