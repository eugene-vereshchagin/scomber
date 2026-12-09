//! Russian and English. Every user-visible text is written in both, side by side:
//!
//! ```ignore
//! t!("Библиотека", "Library")                       // &'static str
//! tf!("ключ {key} не подошёл", "key {key} was rejected", key = k)  // String, like format!
//! ```
//!
//! The compiler checks both templates against the arguments, so a translation
//! cannot fall behind the code. The language is chosen once at start:
//! `SCOMBER_LANG`, then `language` in settings.toml, then the locale
//! (`LC_ALL`, `LC_MESSAGES`, `LANG`: `ru*` is Russian, anything else English).

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ru,
    En,
}

impl Lang {
    /// `ru`, `ru_RU.UTF-8`, `en`, `C`… ; `auto` and empty give None.
    pub fn parse(s: &str) -> Option<Lang> {
        let s = s.trim().to_ascii_lowercase();
        if s.is_empty() || s == "auto" {
            return None;
        }
        Some(if s.starts_with("ru") { Lang::Ru } else { Lang::En })
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::Ru => "ru",
            Lang::En => "en",
        }
    }
}

/// 0: not chosen yet, 1: Russian, 2: English.
static LANG: AtomicU8 = AtomicU8::new(0);

#[cfg(test)]
thread_local! {
    static THREAD: std::cell::Cell<Option<Lang>> = const { std::cell::Cell::new(None) };
}

/// The language from the environment alone (`SCOMBER_LANG`, then the locale).
pub fn from_env(setting: Option<&str>) -> Lang {
    if let Some(l) = std::env::var("SCOMBER_LANG").ok().as_deref().and_then(Lang::parse) {
        return l;
    }
    if let Some(l) = setting.and_then(Lang::parse) {
        return l;
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return if v.to_ascii_lowercase().starts_with("ru") {
                Lang::Ru
            } else {
                Lang::En
            };
        }
    }
    Lang::En
}

/// Choose the language for the rest of the process.
pub fn set(lang: Lang) {
    LANG.store(if lang == Lang::Ru { 1 } else { 2 }, Ordering::Relaxed);
}

pub fn current() -> Lang {
    #[cfg(test)]
    if let Some(l) = THREAD.with(|c| c.get()) {
        return l;
    }
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::Ru,
        2 => Lang::En,
        // Unit tests speak Russian unless a test asks otherwise.
        _ if cfg!(test) => Lang::Ru,
        _ => {
            let l = from_env(None);
            set(l);
            l
        }
    }
}

#[inline]
pub fn en() -> bool {
    current() == Lang::En
}

/// Run `f` with `lang` on this thread only (tests).
#[cfg(test)]
pub fn with<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    THREAD.with(|c| c.set(Some(lang)));
    let r = f();
    THREAD.with(|c| c.set(None));
    r
}

/// A text in both languages kept as data (menus in statics); `.get()` picks one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tx {
    pub ru: &'static str,
    pub en: &'static str,
}

impl Tx {
    pub const fn new(ru: &'static str, en: &'static str) -> Self {
        Tx { ru, en }
    }
    pub fn get(self) -> &'static str {
        if en() { self.en } else { self.ru }
    }
}

/// `Tx` for statics and consts.
#[macro_export]
macro_rules! tx {
    ($ru:literal, $en:literal $(,)?) => {
        $crate::i18n::Tx::new($ru, $en)
    };
}

/// A text in both languages: `&'static str`.
#[macro_export]
macro_rules! t {
    ($ru:literal, $en:literal $(,)?) => {
        if $crate::i18n::en() { $en } else { $ru }
    };
}

/// `format!` in both languages.
#[macro_export]
macro_rules! tf {
    ($ru:literal, $en:literal $(, $($a:tt)*)?) => {
        if $crate::i18n::en() { format!($en $(, $($a)*)?) } else { format!($ru $(, $($a)*)?) }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        assert_eq!(Lang::parse("ru_RU.UTF-8"), Some(Lang::Ru));
        assert_eq!(Lang::parse("C.UTF-8"), Some(Lang::En));
        assert_eq!(Lang::parse("auto"), None);
        let key = "root@lab";
        assert_eq!(with(Lang::En, || tf!("цель {key}", "target {key}")), "target root@lab");
        assert_eq!(tf!("цель {key}", "target {key}"), "цель root@lab");
        assert_eq!(with(Lang::En, || t!("Библиотека", "Library")), "Library");
    }

    /// Every Cyrillic string in working code is the Russian half of a t!/tf!,
    /// so nothing is left untranslated. Test modules and comments are exempt;
    /// a line marked `i18n: data` holds data, not text (a keyboard layout);
    /// `i18n: russian overlay begin … end` marks a Russian table for an English source.
    #[test]
    fn no_untranslated_strings() {
        let mut files = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs")
                    && !p.ends_with("ui/tests.rs")
                    && !p.ends_with("i18n.rs")
                {
                    files.push(p);
                }
            }
        }
        let mut bad = Vec::new();
        for p in files {
            let src = std::fs::read_to_string(&p).unwrap();
            let code = src.split("\n#[cfg(test)]\nmod tests").next().unwrap_or(&src);
            // The Russian overlay of the CLI help is a translation table itself.
            let overlay: Vec<(usize, usize)> = code
                .match_indices("i18n: russian overlay begin")
                .filter_map(|(b, _)| code[b..].find("i18n: russian overlay end").map(|e| (b, b + e)))
                .collect();
            for (start, body) in string_literals(code) {
                if overlay.iter().any(|&(b, e)| (b..e).contains(&start)) {
                    continue;
                }
                if !body.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')) {
                    continue;
                }
                let before = code[..start].trim_end();
                let line_no = code[..start].matches('\n').count() + 1;
                let line = code.lines().nth(line_no - 1).unwrap_or("");
                if ["t!(", "tf!(", "tx!("].iter().any(|m| before.ends_with(m)) || line.contains("i18n: data") {
                    continue;
                }
                bad.push(format!("{}:{line_no}: {}", p.display(), line.trim()));
            }
        }
        assert!(bad.is_empty(), "text without an English half:\n{}", bad.join("\n"));
    }

    /// (offset, body) of every "…" and r#"…"# literal outside comments.
    fn string_literals(src: &str) -> Vec<(usize, &str)> {
        let b = src.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if src[i..].starts_with("//") {
                i = src[i..].find('\n').map_or(b.len(), |j| i + j);
            } else if src[i..].starts_with("/*") {
                i = src[i..].find("*/").map_or(b.len(), |j| i + j + 2);
            } else if b[i] == b'\'' {
                // A char literal ('x', '\n', '"') or a lifetime.
                let rest = &src[i + 1..];
                let mut chars = rest.char_indices();
                match chars.next() {
                    Some((_, '\\')) => i += 1 + rest[1..].find('\'').map_or(rest.len(), |j| j + 2),
                    Some((_, c)) if rest[c.len_utf8()..].starts_with('\'') => i += 2 + c.len_utf8(),
                    _ => i += 1,
                }
            } else if b[i] == b'r' && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) && {
                let h = src[i + 1..].bytes().take_while(|&c| c == b'#').count();
                src[i + 1 + h..].starts_with('"')
            } {
                let h = src[i + 1..].bytes().take_while(|&c| c == b'#').count();
                let body = i + 2 + h;
                let close = format!("\"{}", "#".repeat(h));
                let end = src[body..].find(&close).map_or(b.len(), |j| body + j);
                out.push((i, &src[body..end]));
                i = end + close.len();
            } else if b[i] == b'"' {
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                out.push((i, &src[i + 1..j]));
                i = j + 1;
            } else {
                i += 1;
            }
        }
        out
    }
}
