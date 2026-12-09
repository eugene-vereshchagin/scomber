//! `library.toml`: the user's SSH targets and tunnels.
//!
//! The file belongs to the user: they edit it by hand and write comments in
//! it. Reading goes through `toml` (with spans, so errors name the line);
//! every change goes through `toml_edit`, so the user's formatting and `#`
//! comments survive. A save never clobbers edits made outside Scomber.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml::Spanned;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value};

use crate::fsutil;
use crate::model::{DEFAULT_SSH_PORT, Endpoint, Knock, KnockHit, Target, TargetKey, Tunnel, TunnelKind, validate_host};

/// One problem in the file, with its 1-based line number when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub line: Option<usize>,
    pub message: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(l) => write!(f, "{}", tf!("строка {l}: {}", "line {l}: {}", self.message)),
            None => f.write_str(&self.message),
        }
    }
}

#[derive(Debug)]
pub enum LibraryError {
    Io { path: PathBuf, source: std::io::Error },
    Invalid { path: PathBuf, issues: Vec<Issue> },
    ChangedOnDisk(PathBuf),
    Edit(String),
    Other(anyhow::Error),
}

impl std::fmt::Display for LibraryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LibraryError::Io { path, source } => {
                let path = path.display();
                f.write_str(&tf!(
                    "не удалось прочитать {path}: {source}",
                    "cannot read {path}: {source}"
                ))
            }
            LibraryError::Invalid { path, issues } => {
                let list = issues.iter().map(|i| format!("  {i}")).collect::<Vec<_>>().join("\n");
                let path = path.display();
                f.write_str(&tf!("{path} содержит ошибки:\n{list}", "{path} has errors:\n{list}"))
            }
            LibraryError::ChangedOnDisk(p) => f.write_str(&tf!(
                "{} изменён вне Scomber после загрузки; перечитайте его, прежде чем сохранять",
                "{} changed outside Scomber after loading; reload it before saving",
                p.display()
            )),
            LibraryError::Edit(m) => f.write_str(m),
            LibraryError::Other(e) => std::fmt::Display::fmt(e, f),
        }
    }
}

impl std::error::Error for LibraryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LibraryError::Io { source, .. } => Some(source),
            LibraryError::Other(e) => Some(e.as_ref()),
            _ => None,
        }
    }
}

impl From<anyhow::Error> for LibraryError {
    fn from(e: anyhow::Error) -> Self {
        LibraryError::Other(e)
    }
}

// ---- raw file shape -------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default, rename = "target")]
    targets: Vec<Spanned<RawTarget>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTarget {
    user: String,
    host: String,
    #[serde(default = "default_port")]
    port: u32,
    #[serde(default)]
    identity: Vec<String>,
    #[serde(default)]
    jump: Option<String>,
    #[serde(default)]
    comment: String,
    #[serde(default, rename = "tunnel")]
    tunnels: Vec<Spanned<RawTunnel>>,
}

fn default_port() -> u32 {
    DEFAULT_SSH_PORT as u32
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTunnel {
    kind: TunnelKind,
    bind: String,
    #[serde(default)]
    dest: Option<String>,
    #[serde(default)]
    autostart: bool,
    #[serde(default = "yes")]
    reconnect: bool,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    knock: Option<RawKnock>,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKnock {
    host: String,
    sequence: Vec<String>,
    #[serde(default)]
    delay_ms: Option<u32>,
    #[serde(default)]
    wait_after_ms: Option<u32>,
}

// ---- parsing & validation -------------------------------------------------

fn line_of(text: &str, span: &Range<usize>) -> usize {
    text[..span.start.min(text.len())]
        .bytes()
        .filter(|b| *b == b'\n')
        .count()
        + 1
}

/// Parse and validate library text. All problems are reported, not just the first.
pub fn parse(text: &str) -> Result<Vec<Target>, Vec<Issue>> {
    let raw: RawFile = toml::from_str(text).map_err(|e| {
        vec![Issue {
            line: e.span().map(|s| line_of(text, &s)),
            message: e.message().trim_end().to_string(),
        }]
    })?;

    let mut issues = Vec::new();
    let mut targets = Vec::new();
    let mut seen_targets: HashMap<TargetKey, usize> = HashMap::new();
    let mut local_binds: HashMap<(String, u16), (usize, String)> = HashMap::new();

    for spanned in raw.targets {
        let line = line_of(text, &spanned.span());
        let rt = spanned.into_inner();
        let mut err = |message: String, at: usize| {
            issues.push(Issue {
                line: Some(at),
                message,
            })
        };

        let port = match u16::try_from(rt.port) {
            Ok(p) if p != 0 => p,
            _ => {
                err(
                    tf!("port = {}: ожидается 1–65535", "port = {}: expected 1–65535", rt.port),
                    line,
                );
                continue;
            }
        };
        let key = TargetKey::new(rt.user.clone(), rt.host.clone(), port);
        if let Err(m) = crate::model::validate_user(&rt.user).and_then(|_| validate_host(&rt.host, "host")) {
            err(m, line);
            continue;
        }
        if let Some(prev) = seen_targets.insert(key.clone(), line) {
            err(
                tf!(
                    "цель {key} уже описана в строке {prev}",
                    "target {key} is already described on line {prev}"
                ),
                line,
            );
            continue;
        }
        if let Some(jump) = &rt.jump {
            for hop in jump.split(',') {
                let hop_host = hop.rsplit_once('@').map_or(hop, |(_, h)| h);
                let hop_host = hop_host.split(':').next().unwrap_or(hop_host);
                if let Err(m) = validate_host(hop_host, "jump").and_then(|_| {
                    if hop.starts_with('-') {
                        Err(tf!(
                            "поле jump не может начинаться с «-»: «{hop}»",
                            "jump cannot start with \"-\": \"{hop}\""
                        ))
                    } else {
                        Ok(())
                    }
                }) {
                    err(m, line);
                }
            }
        }
        for id in &rt.identity {
            if id.trim().is_empty() || id.starts_with('-') {
                err(
                    tf!(
                        "identity: «{id}» не похоже на путь к ключу",
                        "identity: \"{id}\" does not look like a key path"
                    ),
                    line,
                );
            }
        }

        let mut target = Target {
            key: key.clone(),
            identity: rt.identity,
            jump: rt.jump.filter(|j| !j.is_empty()),
            comment: rt.comment,
            tunnels: Vec::new(),
        };
        let mut remote_binds: HashSet<Endpoint> = HashSet::new();

        for st in rt.tunnels {
            let tline = line_of(text, &st.span());
            let raw = st.into_inner();
            match build_tunnel(raw) {
                Err(m) => err(tf!("туннель цели {key}: {m}", "tunnel of {key}: {m}"), tline),
                Ok(t) => {
                    if t.kind.binds_locally() {
                        let bind_key = (t.bind.host.clone(), t.bind.port);
                        // 127.0.0.1:8081 and localhost:8081 clash too: compare by port when either is loopback.
                        let clash = local_binds.iter().find(|((h, p), _)| {
                            *p == t.bind.port
                                && (h == &bind_key.0
                                    || is_loopback(h)
                                    || is_loopback(&bind_key.0)
                                    || is_any(h)
                                    || is_any(&bind_key.0))
                        });
                        if let Some((_, (prev_line, prev_target))) = clash {
                            err(
                                tf!(
                                    "порт {} уже занят туннелем цели {prev_target} (строка {prev_line})",
                                    "port {} is already used by a tunnel of {prev_target} (line {prev_line})",
                                    t.bind
                                ),
                                tline,
                            );
                            continue;
                        }
                        local_binds.insert(bind_key, (tline, key.to_string()));
                    } else if !remote_binds.insert(t.bind.clone()) {
                        err(
                            tf!(
                                "удалённый порт {} у цели {key} указан дважды",
                                "remote port {} is given twice for {key}",
                                t.bind
                            ),
                            tline,
                        );
                        continue;
                    }
                    target.tunnels.push(t);
                }
            }
        }
        targets.push(target);
    }

    if issues.is_empty() { Ok(targets) } else { Err(issues) }
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
fn is_any(host: &str) -> bool {
    host == "*" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_unspecified())
}

fn build_tunnel(raw: RawTunnel) -> Result<Tunnel, String> {
    let bind_default = match raw.kind {
        TunnelKind::Remote => None,
        _ => Some("127.0.0.1"),
    };
    let bind = Endpoint::parse(&raw.bind, bind_default).map_err(|m| format!("bind: {m}"))?;
    let dest = match (raw.kind, raw.dest) {
        (TunnelKind::Socks, Some(_)) => {
            return Err(t!(
                "у SOCKS-туннеля (kind = \"socks\") не бывает dest",
                "a SOCKS tunnel (kind = \"socks\") has no dest"
            )
            .into());
        }
        (TunnelKind::Socks, None) => None,
        (_, None) => {
            return Err(tf!(
                "для kind = \"{}\" нужно поле dest = \"host:port\"",
                "kind = \"{}\" needs dest = \"host:port\"",
                raw.kind.as_str()
            ));
        }
        (_, Some(d)) => Some(Endpoint::parse(&d, None).map_err(|m| format!("dest: {m}"))?),
    };
    let knock = match raw.knock {
        None => None,
        Some(k) => {
            validate_host(&k.host, "knock.host")?;
            if k.sequence.is_empty() {
                return Err(t!("knock.sequence не может быть пустым", "knock.sequence cannot be empty").into());
            }
            let sequence = k
                .sequence
                .iter()
                .map(|s| s.parse::<KnockHit>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|m| format!("knock.sequence: {m}"))?;
            Some(Knock {
                host: k.host,
                sequence,
                delay_ms: k.delay_ms.unwrap_or(Knock::DEFAULT_DELAY_MS),
                wait_after_ms: k.wait_after_ms.unwrap_or(Knock::DEFAULT_WAIT_AFTER_MS),
            })
        }
    };
    Ok(Tunnel {
        kind: raw.kind,
        bind,
        dest,
        autostart: raw.autostart,
        reconnect: raw.reconnect,
        comment: raw.comment,
        knock,
    })
}

// ---- the library ----------------------------------------------------------

/// The loaded library plus the document it came from, for format-preserving edits.
#[derive(Debug)]
pub struct Library {
    path: PathBuf,
    /// Text as last read from or written to disk; `None` if the file does not exist yet.
    on_disk: Option<String>,
    doc: DocumentMut,
    targets: Vec<Target>,
}

fn new_file_header() -> String {
    t!(
        "\
# Библиотека Scomber: SSH-цели и туннели.
# Цель — это user@host[:port]; что это и зачем, пишите в comment.
# Файл можно править руками; Scomber сохраняет ваше форматирование и комментарии.
",
        "\
# Scomber library: SSH targets and tunnels.
# A target is user@host[:port]; write what it is and what for in comment.
# Edit the file by hand if you like; Scomber keeps your formatting and comments.
"
    )
    .to_string()
}

impl Library {
    /// Load from `path`; a missing file is an empty library (nothing is written until `save`).
    pub fn load(path: &Path) -> Result<Self, LibraryError> {
        let on_disk = match fs::read_to_string(path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => {
                return Err(LibraryError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let text = on_disk.clone().unwrap_or_else(new_file_header);
        let targets = parse(&text).map_err(|issues| LibraryError::Invalid {
            path: path.to_path_buf(),
            issues,
        })?;
        let doc = text
            .parse::<DocumentMut>()
            .map_err(|e| LibraryError::Edit(e.to_string()))?;
        Ok(Self {
            path: path.to_path_buf(),
            on_disk,
            doc,
            targets,
        })
    }

    /// An empty library bound to `path`, for when the file cannot be loaded.
    pub fn empty(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            on_disk: None,
            doc: new_file_header().parse().expect("header parses"),
            targets: Vec::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn targets(&self) -> &[Target] {
        &self.targets
    }
    pub fn target(&self, key: &TargetKey) -> Option<&Target> {
        self.targets.iter().find(|t| &t.key == key)
    }
    /// The document text as it would be saved.
    pub fn render(&self) -> String {
        self.doc.to_string()
    }
    pub fn exists_on_disk(&self) -> bool {
        self.on_disk.is_some()
    }

    /// Write the library; refuses if the file changed on disk since it was loaded.
    pub fn save(&mut self) -> Result<(), LibraryError> {
        let current = match fs::read_to_string(&self.path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(source) => {
                return Err(LibraryError::Io {
                    path: self.path.clone(),
                    source,
                });
            }
        };
        if current != self.on_disk {
            return Err(LibraryError::ChangedOnDisk(self.path.clone()));
        }
        let text = self.render();
        fsutil::atomic_write(&self.path, text.as_bytes())?;
        self.on_disk = Some(text);
        Ok(())
    }

    /// Re-validate after an edit; roll the document back if it became invalid.
    fn commit(&mut self, before: DocumentMut) -> Result<(), LibraryError> {
        match parse(&self.doc.to_string()) {
            Ok(targets) => {
                self.targets = targets;
                Ok(())
            }
            Err(issues) => {
                self.doc = before;
                Err(LibraryError::Edit(
                    issues.iter().map(|i| i.message.clone()).collect::<Vec<_>>().join("; "),
                ))
            }
        }
    }

    fn targets_aot(&mut self) -> &mut ArrayOfTables {
        if !self.doc.contains_key("target") {
            self.doc.insert("target", Item::ArrayOfTables(ArrayOfTables::new()));
        }
        self.doc["target"]
            .as_array_of_tables_mut()
            .expect("validated: target is an array of tables")
    }

    fn target_table_mut(&mut self, key: &TargetKey) -> Result<&mut Table, LibraryError> {
        let idx = self.targets.iter().position(|t| &t.key == key).ok_or_else(|| {
            LibraryError::Edit(tf!("цели {key} нет в библиотеке", "target {key} is not in the library"))
        })?;
        // Targets are parsed in document order, so the index matches the array position.
        Ok(self.targets_aot().get_mut(idx).expect("index from parse"))
    }

    pub fn add_target(&mut self, target: &Target) -> Result<(), LibraryError> {
        if self.target(&target.key).is_some() {
            return Err(LibraryError::Edit(tf!(
                "цель {} уже есть в библиотеке",
                "target {} is already in the library",
                target.key
            )));
        }
        let before = self.doc.clone();
        let mut table = Table::new();
        table.insert("user", toml_edit::value(target.key.user.as_str()));
        table.insert("host", toml_edit::value(target.key.host.as_str()));
        if target.key.port != DEFAULT_SSH_PORT {
            table.insert("port", toml_edit::value(i64::from(target.key.port)));
        }
        if !target.identity.is_empty() {
            let arr: toml_edit::Array = target.identity.iter().map(String::as_str).collect();
            table.insert("identity", toml_edit::value(arr));
        }
        if let Some(jump) = &target.jump {
            table.insert("jump", toml_edit::value(jump.as_str()));
        }
        if !target.comment.is_empty() {
            table.insert("comment", Item::Value(comment_value(&target.comment)));
        }
        if !target.tunnels.is_empty() {
            let mut aot = ArrayOfTables::new();
            for t in &target.tunnels {
                aot.push(tunnel_table(t));
            }
            table.insert("tunnel", Item::ArrayOfTables(aot));
        }
        let first = self.targets.is_empty();
        if first {
            // A fresh or emptied file keeps its comment-only header in the document
            // trailer, which toml_edit prints after the tables. Move it in front.
            let header = self.doc.trailing().as_str().unwrap_or("").to_string();
            if !header.trim().is_empty() {
                table
                    .decor_mut()
                    .set_prefix(format!("{}\n", header.trim_end_matches('\n')) + "\n");
                self.doc.set_trailing("");
            }
        }
        self.targets_aot().push(table);
        self.commit(before)
    }

    pub fn remove_target(&mut self, key: &TargetKey) -> Result<(), LibraryError> {
        let idx = self.targets.iter().position(|t| &t.key == key).ok_or_else(|| {
            LibraryError::Edit(tf!("цели {key} нет в библиотеке", "target {key} is not in the library"))
        })?;
        let before = self.doc.clone();
        // The file header (comments above the first [[target]], up to a blank line)
        // is stored with that table; keep it when the first target goes away.
        let header = if idx == 0 {
            self.take_file_header()
        } else {
            String::new()
        };
        let aot = self.targets_aot();
        aot.remove(idx);
        if !header.is_empty() {
            match aot.get_mut(0) {
                Some(next) => {
                    let rest = next.decor().prefix().and_then(|p| p.as_str()).unwrap_or("").to_string();
                    next.decor_mut().set_prefix(format!("{header}{rest}"));
                }
                None => {
                    let trailing = self.doc.trailing().as_str().unwrap_or("").to_string();
                    self.doc.set_trailing(format!("{header}{trailing}"));
                }
            }
        }
        self.commit(before)
    }

    /// Comment lines above the first target that are separated from it by a
    /// blank line: the user's notes about the whole file, not about the target.
    fn take_file_header(&mut self) -> String {
        let Some(first) = self.targets_aot().get_mut(0) else {
            return String::new();
        };
        let prefix = first
            .decor()
            .prefix()
            .and_then(|p| p.as_str())
            .unwrap_or("")
            .to_string();
        match prefix.rfind("\n\n") {
            Some(cut) => {
                let (header, own) = prefix.split_at(cut + 2);
                first.decor_mut().set_prefix(own.to_string());
                header.to_string()
            }
            None => String::new(),
        }
    }

    pub fn add_tunnel(&mut self, key: &TargetKey, tunnel: &Tunnel) -> Result<(), LibraryError> {
        let before = self.doc.clone();
        let table = self.target_table_mut(key)?;
        if !table.contains_key("tunnel") {
            table.insert("tunnel", Item::ArrayOfTables(ArrayOfTables::new()));
        }
        table["tunnel"]
            .as_array_of_tables_mut()
            .ok_or_else(|| {
                LibraryError::Edit(
                    t!(
                        "tunnel должен быть массивом таблиц [[target.tunnel]]",
                        "tunnel must be an array of tables [[target.tunnel]]"
                    )
                    .into(),
                )
            })?
            .push(tunnel_table(tunnel));
        self.commit(before)
    }

    pub fn remove_tunnel(&mut self, key: &TargetKey, bind: &Endpoint) -> Result<(), LibraryError> {
        let idx = self
            .target(key)
            .and_then(|t| t.tunnels.iter().position(|tn| &tn.bind == bind))
            .ok_or_else(|| LibraryError::Edit(tf!("у цели {key} нет туннеля {bind}", "{key} has no tunnel {bind}")))?;
        let before = self.doc.clone();
        let table = self.target_table_mut(key)?;
        let aot = table["tunnel"].as_array_of_tables_mut().expect("validated");
        aot.remove(idx);
        if aot.is_empty() {
            table.remove("tunnel");
        }
        self.commit(before)
    }

    /// Set the comment of a target (`bind = None`) or of one of its tunnels.
    pub fn set_comment(&mut self, key: &TargetKey, bind: Option<&Endpoint>, comment: &str) -> Result<(), LibraryError> {
        let tunnel_idx = match bind {
            None => None,
            Some(b) => Some(
                self.target(key)
                    .and_then(|t| t.tunnels.iter().position(|tn| &tn.bind == b))
                    .ok_or_else(|| {
                        LibraryError::Edit(tf!("у цели {key} нет туннеля {b}", "{key} has no tunnel {b}"))
                    })?,
            ),
        };
        let before = self.doc.clone();
        let mut table = self.target_table_mut(key)?;
        if let Some(i) = tunnel_idx {
            table = table["tunnel"]
                .as_array_of_tables_mut()
                .expect("validated")
                .get_mut(i)
                .expect("validated");
        }
        if comment.is_empty() {
            table.remove("comment");
        } else {
            table.insert("comment", Item::Value(comment_value(comment)));
        }
        self.commit(before)
    }

    /// Change a target's address, keys, jump host and comment in place
    /// (its tunnels and the user's formatting stay). Renaming is allowed.
    pub fn update_target(&mut self, key: &TargetKey, new: &Target) -> Result<(), LibraryError> {
        if &new.key != key && self.target(&new.key).is_some() {
            return Err(LibraryError::Edit(tf!(
                "цель {} уже есть в библиотеке",
                "target {} is already in the library",
                new.key
            )));
        }
        let before = self.doc.clone();
        let table = self.target_table_mut(key)?;
        put(table, "user", Some(new.key.user.as_str().into()));
        put(table, "host", Some(new.key.host.as_str().into()));
        put(
            table,
            "port",
            (new.key.port != DEFAULT_SSH_PORT).then(|| i64::from(new.key.port).into()),
        );
        let ids: toml_edit::Array = new.identity.iter().map(String::as_str).collect();
        put(
            table,
            "identity",
            (!new.identity.is_empty()).then_some(Value::Array(ids)),
        );
        put(
            table,
            "jump",
            new.jump.as_deref().filter(|j| !j.is_empty()).map(Into::into),
        );
        put(
            table,
            "comment",
            (!new.comment.is_empty()).then(|| comment_value(&new.comment)),
        );
        self.commit(before)
    }

    /// Replace one tunnel's settings in place.
    pub fn replace_tunnel(&mut self, key: &TargetKey, bind: &Endpoint, new: &Tunnel) -> Result<(), LibraryError> {
        let idx = self
            .target(key)
            .and_then(|t| t.tunnels.iter().position(|tn| &tn.bind == bind))
            .ok_or_else(|| LibraryError::Edit(tf!("у цели {key} нет туннеля {bind}", "{key} has no tunnel {bind}")))?;
        let before = self.doc.clone();
        let table = self.target_table_mut(key)?;
        let t = table["tunnel"]
            .as_array_of_tables_mut()
            .expect("validated")
            .get_mut(idx)
            .expect("validated");
        fill_tunnel_table(t, new);
        self.commit(before)
    }
}

fn tunnel_table(t: &Tunnel) -> Table {
    let mut table = Table::new();
    fill_tunnel_table(&mut table, t);
    table
}

/// Set `key` to `value` (or remove it), keeping the user's inline `# comment`
/// and spacing around an existing value.
fn put(table: &mut Table, key: &str, value: Option<Value>) {
    match value {
        None => {
            table.remove(key);
        }
        Some(mut v) => match table.get_mut(key) {
            // Replace the value inside the existing entry: the key keeps its
            // spacing (`user    =`) and the value its `# comment`.
            Some(item) => {
                if let Some(old) = item.as_value() {
                    *v.decor_mut() = old.decor().clone();
                }
                *item = Item::Value(v);
            }
            None => {
                table.insert(key, Item::Value(v));
            }
        },
    }
}

fn fill_tunnel_table(table: &mut Table, t: &Tunnel) {
    put(table, "kind", Some(t.kind.as_str().into()));
    put(table, "bind", Some(t.bind.ssh_form().into()));
    put(table, "dest", t.dest.as_ref().map(|d| d.ssh_form().into()));
    put(table, "autostart", t.autostart.then(|| true.into()));
    put(table, "reconnect", (!t.reconnect).then(|| false.into()));
    put(
        table,
        "comment",
        (!t.comment.is_empty()).then(|| comment_value(&t.comment)),
    );
    let knock = t.knock.as_ref().map(|k| {
        let mut kt = toml_edit::InlineTable::new();
        kt.insert("host", k.host.as_str().into());
        let seq: toml_edit::Array = k.sequence.iter().map(|h| h.to_string()).collect();
        kt.insert("sequence", Value::Array(seq));
        if k.delay_ms != Knock::DEFAULT_DELAY_MS {
            kt.insert("delay_ms", i64::from(k.delay_ms).into());
        }
        if k.wait_after_ms != Knock::DEFAULT_WAIT_AFTER_MS {
            kt.insert("wait_after_ms", i64::from(k.wait_after_ms).into());
        }
        Value::InlineTable(kt)
    });
    put(table, "knock", knock);
}

/// Comments are free text and often multi-line: write them as `"""…"""`
/// blocks the user can keep editing by hand, not as one line full of `\n`.
fn comment_value(text: &str) -> Value {
    if !text.contains('\n') {
        return Value::from(text);
    }
    let mut escaped = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' | '\t' => escaped.push(c),
            '\r' => escaped.push_str("\\r"),
            c if c.is_control() => escaped.push_str(&format!("\\u{:04X}", c as u32)),
            c => escaped.push(c),
        }
    }
    let trailing = if text.ends_with('\n') { "" } else { "\n" };
    format!("\"\"\"\n{escaped}{trailing}\"\"\"")
        .parse::<Value>()
        .unwrap_or_else(|_| Value::from(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"# мои цели
[[target]]
user = "root"
host = "192.168.0.150"
identity = ["~/.ssh/laba"]
comment = """
Alpine в лаборатории.
Метрики на 8080.
"""

  # туннель к метрикам
  [[target.tunnel]]
  kind = "local"
  bind = "8081"
  dest = "127.0.0.1:8080"

[[target]]
user = "karal"
host = "vps178"
port = 24896
"#;

    #[test]
    fn parses_sample() {
        let targets = parse(SAMPLE).unwrap();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].key.to_string(), "root@192.168.0.150");
        assert_eq!(targets[0].summary(), "Alpine в лаборатории.");
        assert_eq!(targets[0].tunnels[0].bind.to_string(), "127.0.0.1:8081");
        assert!(targets[0].tunnels[0].reconnect);
        assert_eq!(targets[1].key.to_string(), "karal@vps178:24896");
    }

    #[test]
    fn errors_name_the_line_and_collect_all_problems() {
        let text = r#"[[target]]
user = "a"
host = "h"

  [[target.tunnel]]
  kind = "local"
  bind = "8081"

[[target]]
user = "-oProxyCommand=touch /tmp/x"
host = "h2"

[[target]]
user = "a"
host = "h"
"#;
        let issues = parse(text).unwrap_err();
        let lines: Vec<_> = issues.iter().map(|i| i.line).collect();
        assert_eq!(lines, vec![Some(5), Some(9), Some(13)], "{issues:#?}");
        assert!(issues[0].message.contains("dest"));
        assert!(issues[1].message.contains("«-»"));
        assert!(issues[2].message.contains("строке 1"));
    }

    #[test]
    fn syntax_error_has_line() {
        let issues = parse("[[target]]\nuser = \"a\"\nhost = \n").unwrap_err();
        assert_eq!(issues[0].line, Some(3));
    }

    #[test]
    fn unknown_field_is_rejected() {
        let issues = parse("[[target]]\nuser = \"a\"\nhost = \"h\"\nname = \"x\"\n").unwrap_err();
        assert!(issues[0].message.contains("name"), "{issues:?}");
    }

    #[test]
    fn local_port_clash_across_targets() {
        let text = r#"[[target]]
user = "a"
host = "h1"
[[target.tunnel]]
kind = "local"
bind = "127.0.0.1:9000"
dest = "x:1"
[[target]]
user = "b"
host = "h2"
[[target.tunnel]]
kind = "socks"
bind = "localhost:9000"
"#;
        let issues = parse(text).unwrap_err();
        assert!(issues[0].message.contains("уже занят"), "{issues:?}");
        assert_eq!(issues[0].line, Some(11));
    }
}
