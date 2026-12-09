use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};

use scomber::db::Db;
use scomber::import_tynec;
use scomber::library::Library;
use scomber::paths::Paths;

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
