use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};

use scomber::daemon;
use scomber::db::Db;
use scomber::import_tynec;
use scomber::ipc::{Client, DaemonStatus, Request, Response};
use scomber::library::Library;
use scomber::paths::Paths;
use scomber::tunnel::Phase;

#[derive(Parser)]
#[command(name = "scomber", version, about = "Менеджер SSH-целей, туннелей и сессий")]
struct Cli {
    /// Другой файл библиотеки вместо ~/.config/scomber/library.toml
    #[arg(long, global = true, value_name = "FILE")]
    library: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Показать цели и туннели с комментариями
    List,
    /// Проверить library.toml и показать все ошибки с номерами строк
    Check,
    /// Перенести туннели из config.json Tynec (пароли не переносятся)
    ImportTynec {
        /// Путь к config.json; по умолчанию ~/.config/tynec/config.json
        file: Option<PathBuf>,
        /// Только показать, что будет добавлено, ничего не записывая
        #[arg(long)]
        dry_run: bool,
    },
    /// Показать, где Scomber хранит файлы
    Paths,
    /// Запустить демон в этом терминале (для systemd: `scomber daemon`)
    Daemon,
    /// Состояние туннелей
    Status,
    /// Поднять туннель: user@host#bind, номер локального порта или цель с одним туннелем
    Up { selector: String },
    /// Остановить туннель
    Down { selector: String },
    /// Перезапустить туннель (например, после правки библиотеки)
    Restart { selector: String },
    /// Перечитать library.toml в работающем демоне
    Reload,
    /// Остановить демон и все его туннели
    Shutdown,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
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
            eprintln!("Интерфейс появится на этапе 3. Сейчас доступны: list, check, import-tynec, paths (см. --help).");
            Ok(ExitCode::from(2))
        }
        Some(Command::Paths) => {
            println!("библиотека : {}", library_path.display());
            println!("настройки  : {}", paths.settings_file().display());
            println!("хранилище  : {}", paths.vault_file().display());
            println!("журнал     : {}", paths.database_file().display());
            println!("логи ssh   : {}", paths.ssh_log_dir().display());
            println!("сокет      : {}", paths.daemon_socket().display());
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Check) => {
            let lib = Library::load(&library_path)?;
            if !lib.exists_on_disk() {
                println!("{}: файла нет — библиотека пуста", library_path.display());
            } else {
                let tunnels: usize = lib.targets().iter().map(|t| t.tunnels.len()).sum();
                println!(
                    "{}: ошибок нет; целей {}, туннелей {}",
                    library_path.display(),
                    lib.targets().len(),
                    tunnels
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::List) => {
            let lib = Library::load(&library_path)?;
            let db = Db::open(&paths.database_file()).ok();
            if lib.targets().is_empty() {
                println!("Библиотека пуста ({}).", library_path.display());
            }
            for t in lib.targets() {
                let usage = db
                    .as_ref()
                    .and_then(|db| db.usage(&t.key.to_string()).ok().flatten())
                    .map(|(last, n)| format!("  [{n} раз, последний {}]", fmt_time(last)))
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
                println!("Демон не запущен. Туннели поднимает `scomber up …` (демон стартует сам).");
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
                anyhow::bail!("демон не запущен — значит, и туннелей нет");
            };
            let msg = expect_ok(c.request(&Request::Down { selector })?)?;
            wait_for(&mut c, &msg, false)
        }
        Some(Command::Reload) => {
            let Some(mut c) = connect(&paths, false, &library_path)? else {
                anyhow::bail!("демон не запущен");
            };
            println!("{}", expect_ok(c.request(&Request::Reload)?)?);
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Shutdown) => {
            let Some(mut c) = connect(&paths, false, &library_path)? else {
                println!("Демон не запущен.");
                return Ok(ExitCode::SUCCESS);
            };
            println!("{}", expect_ok(c.request(&Request::Shutdown)?)?);
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::ImportTynec { file, dry_run }) => {
            let file = file
                .or_else(Paths::tynec_config)
                .context("не удалось определить путь к config.json Tynec; укажите его явно")?;
            let json =
                std::fs::read_to_string(&file).with_context(|| format!("не удалось прочитать {}", file.display()))?;
            let mut lib = Library::load(&library_path)?;
            let report = import_tynec::import(&json, &mut lib)?;
            for t in &report.targets_added {
                println!("+ цель    {t}");
            }
            for t in &report.tunnels_added {
                println!("+ туннель {t}");
            }
            for s in &report.skipped {
                println!("= пропущено: {s}");
            }
            for w in &report.warnings {
                println!("! {w}");
            }
            if report.targets_added.is_empty() && report.tunnels_added.is_empty() {
                println!("Нечего добавлять.");
            } else if dry_run {
                println!("--dry-run: {} не изменён.", library_path.display());
            } else {
                lib.save()?;
                println!("Записано в {}.", library_path.display());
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
    let socket = paths.daemon_socket();
    if let Ok(c) = Client::connect(&socket) {
        return Ok(Some(c));
    }
    if !autostart {
        return Ok(None);
    }
    let exe = std::env::current_exe()?;
    scomber::fsutil::ensure_private_dir(&paths.state_dir)?;
    let log_path = paths.state_dir.join("daemon.log");
    let log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path)?;
    use std::os::unix::process::CommandExt;
    std::process::Command::new(exe)
        .arg("--library")
        .arg(library)
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .context("не удалось запустить демон")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if let Ok(c) = Client::connect(&socket) {
            eprintln!("(демон запущен в фоне, журнал: {})", log_path.display());
            return Ok(Some(c));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    anyhow::bail!("демон не ответил за 5 с; см. {}", log_path.display())
}

fn status(c: &mut Client) -> anyhow::Result<DaemonStatus> {
    match c.request(&Request::Status)? {
        Response::Status(s) => Ok(s),
        Response::Error { message } => anyhow::bail!(message),
        other => anyhow::bail!("неожиданный ответ демона: {other:?}"),
    }
}

fn expect_ok(r: Response) -> anyhow::Result<String> {
    match r {
        Response::Ok { message } => Ok(message),
        Response::Error { message } => anyhow::bail!(message),
        other => anyhow::bail!("неожиданный ответ демона: {other:?}"),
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
            println!("{id}: туннель исчез из списка");
            return Ok(ExitCode::FAILURE);
        };
        let settled = match (up, t.phase) {
            (true, Phase::Up) => {
                let how = t
                    .auth
                    .as_ref()
                    .map(|a| format!(", вход: {}", a.describe()))
                    .unwrap_or_default();
                println!("{id}: работает, {}{how}", t.route);
                return Ok(ExitCode::SUCCESS);
            }
            (true, Phase::Failed) | (true, Phase::Backoff) => {
                println!(
                    "{id}: не поднялся: {}",
                    t.last_error.as_deref().unwrap_or("причина неизвестна")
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
            println!("{id}: всё ещё «{}», смотрите scomber status", t.phase.label());
            return Ok(ExitCode::FAILURE);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn print_status(st: &DaemonStatus) {
    println!("демон PID {}, версия {}, библиотека {}", st.pid, st.version, st.library);
    if let Some(e) = &st.library_error {
        println!("! библиотека не перечитана, используется прежняя:\n{e}");
    }
    if st.tunnels.is_empty() {
        println!("Туннелей нет.");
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
                    .unwrap_or_else(|| "вход: ?".into());
                line += &format!("  [{age}, {how}, PID {}]", t.pid.unwrap_or(0));
            }
            Phase::Backoff => {
                let wait = t.retry_at.map(|r| (r - now).max(0)).unwrap_or(0);
                line += &format!("  [повтор через {wait} с, попытка {}]", t.attempt);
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
        format!("{}д {:02}ч", s / 86_400, s % 86_400 / 3600)
    } else {
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    }
}
