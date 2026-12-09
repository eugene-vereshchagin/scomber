//! The library model: SSH targets (`user@host:port` + comment) and their tunnels.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub const DEFAULT_SSH_PORT: u16 = 22;

/// Identity of a target. There is deliberately no separate "name": the user
/// sees `user@host[:port]` and writes what it is for in the comment.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TargetKey {
    pub user: String,
    pub host: String,
    pub port: u16,
}

impl TargetKey {
    pub fn new(user: impl Into<String>, host: impl Into<String>, port: u16) -> Self {
        Self {
            user: user.into(),
            host: host.into(),
            port,
        }
    }

    /// `user@host` as ssh takes it as the destination argument.
    pub fn destination(&self) -> String {
        format!("{}@{}", self.user, self.host)
    }
}

impl fmt::Display for TargetKey {
    /// `user@host`, `user@host:2222`, `user@[::1]:2222`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == DEFAULT_SSH_PORT {
            write!(f, "{}@{}", self.user, host)
        } else {
            write!(f, "{}@{}:{}", self.user, host, self.port)
        }
    }
}

impl FromStr for TargetKey {
    type Err = String;

    /// Parse `user@host`, `user@host:port`, `user@[v6]:port`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (user, rest) = s.split_once('@').ok_or_else(|| {
            tf!(
                "«{s}»: ожидается user@host[:port]",
                "\"{s}\": expected user@host[:port]"
            )
        })?;
        let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
            let (host, tail) = v6.split_once(']').ok_or_else(|| {
                tf!(
                    "«{s}»: не закрыта скобка IPv6-адреса",
                    "\"{s}\": the IPv6 address bracket is not closed"
                )
            })?;
            let port = match tail {
                "" => DEFAULT_SSH_PORT,
                t => parse_port(
                    t.strip_prefix(':')
                        .ok_or_else(|| tf!("«{s}»: после ] ожидается :port", "\"{s}\": expected :port after ]"))?,
                )?,
            };
            (host.to_string(), port)
        } else {
            match rest.rsplit_once(':') {
                Some((h, p)) if !h.contains(':') => (h.to_string(), parse_port(p)?),
                _ => (rest.to_string(), DEFAULT_SSH_PORT),
            }
        };
        validate_user(user)?;
        validate_host(&host, "host")?;
        Ok(Self::new(user, host, port))
    }
}

fn parse_port(s: &str) -> Result<u16, String> {
    match s.parse::<u16>() {
        Ok(0) | Err(_) => Err(tf!(
            "порт «{s}» должен быть числом 1–65535",
            "port \"{s}\" must be a number 1–65535"
        )),
        Ok(p) => Ok(p),
    }
}

/// Characters that would let a value be taken as an ssh option or break the
/// command line. Values come from the user's own file, but a typo must not
/// turn into `-oProxyCommand=…`.
fn check_word(value: &str, field: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(tf!("поле {field} не может быть пустым", "{field} cannot be empty"));
    }
    if value.starts_with('-') {
        return Err(tf!(
            "поле {field} не может начинаться с «-»: «{value}»",
            "{field} cannot start with \"-\": \"{value}\""
        ));
    }
    if let Some(c) = value.chars().find(|c| c.is_whitespace() || c.is_control()) {
        return Err(tf!(
            "поле {field} содержит недопустимый символ {c:?}: «{value}»",
            "{field} contains a forbidden character {c:?}: \"{value}\""
        ));
    }
    Ok(())
}

pub fn validate_user(user: &str) -> Result<(), String> {
    check_word(user, "user")?;
    if user.contains('@') || user.contains(':') {
        return Err(tf!(
            "поле user не может содержать «@» или «:»: «{user}»",
            "user cannot contain \"@\" or \":\": \"{user}\""
        ));
    }
    Ok(())
}

pub fn validate_host(host: &str, field: &str) -> Result<(), String> {
    check_word(host, field)?;
    if host.contains('@') || host.contains('/') || host.contains('[') || host.contains(']') {
        return Err(tf!(
            "поле {field}: «{host}» не похоже на имя хоста или IP",
            "{field}: \"{host}\" does not look like a host name or IP"
        ));
    }
    Ok(())
}

/// `host:port` on one side of a forward. The host may be omitted for a
/// local bind (`8081` means `127.0.0.1:8081`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    pub fn parse(s: &str, default_host: Option<&str>) -> Result<Self, String> {
        let s = s.trim();
        if let Some(v6) = s.strip_prefix('[') {
            let (host, tail) = v6
                .split_once("]:")
                .ok_or_else(|| tf!("«{s}»: ожидается [IPv6]:port", "\"{s}\": expected [IPv6]:port"))?;
            host.parse::<IpAddr>()
                .map_err(|_| tf!("«{host}» не IPv6-адрес", "\"{host}\" is not an IPv6 address"))?;
            return Ok(Self {
                host: host.to_string(),
                port: parse_port(tail)?,
            });
        }
        match s.rsplit_once(':') {
            Some((host, port)) => {
                if host.contains(':') {
                    return Err(tf!(
                        "«{s}»: IPv6-адрес пишется в скобках: [::1]:port",
                        "\"{s}\": write an IPv6 address in brackets: [::1]:port"
                    ));
                }
                validate_host(host, t!("адрес", "address"))?;
                Ok(Self {
                    host: host.to_string(),
                    port: parse_port(port)?,
                })
            }
            None => match default_host {
                Some(host) => Ok(Self {
                    host: host.to_string(),
                    port: parse_port(s)?,
                }),
                None => Err(tf!("«{s}»: ожидается host:port", "\"{s}\": expected host:port")),
            },
        }
    }

    /// The form ssh expects inside `-L`/`-R`/`-D` arguments.
    pub fn ssh_form(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.ssh_form())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TunnelKind {
    /// `-L bind:dest`: a port on this machine leads to `dest` as seen from the server.
    Local,
    /// `-R bind:dest`: a port on the server leads to `dest` as seen from this machine.
    Remote,
    /// `-D bind`: a SOCKS proxy on this machine.
    Socks,
}

impl TunnelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
            Self::Socks => "socks",
        }
    }
    /// The bind is on this machine (so it competes for local ports).
    pub fn binds_locally(self) -> bool {
        !matches!(self, Self::Remote)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KnockProto {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KnockHit {
    pub port: u16,
    pub proto: KnockProto,
}

impl FromStr for KnockHit {
    type Err = String;
    /// `41001`, `41001:tcp`, `41002:udp`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (port, proto) = match s.split_once(':') {
            None => (s, KnockProto::Tcp),
            Some((p, proto)) => (
                p,
                match proto.to_ascii_lowercase().as_str() {
                    "tcp" => KnockProto::Tcp,
                    "udp" => KnockProto::Udp,
                    other => {
                        return Err(tf!(
                            "протокол knock «{other}»: ожидается tcp или udp",
                            "knock protocol \"{other}\": expected tcp or udp"
                        ));
                    }
                },
            ),
        };
        Ok(Self {
            port: parse_port(port)?,
            proto,
        })
    }
}

impl fmt::Display for KnockHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let proto = match self.proto {
            KnockProto::Tcp => "tcp",
            KnockProto::Udp => "udp",
        };
        write!(f, "{}:{}", self.port, proto)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Knock {
    pub host: String,
    pub sequence: Vec<KnockHit>,
    pub delay_ms: u32,
    pub wait_after_ms: u32,
}

impl Knock {
    pub const DEFAULT_DELAY_MS: u32 = 300;
    pub const DEFAULT_WAIT_AFTER_MS: u32 = 1000;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tunnel {
    pub kind: TunnelKind,
    pub bind: Endpoint,
    /// Absent for SOCKS.
    pub dest: Option<Endpoint>,
    pub autostart: bool,
    pub reconnect: bool,
    pub comment: String,
    pub knock: Option<Knock>,
}

impl Tunnel {
    /// The forwarding option for ssh: `["-L", "127.0.0.1:8081:127.0.0.1:8080"]`.
    pub fn ssh_forward_args(&self) -> [String; 2] {
        match (self.kind, &self.dest) {
            (TunnelKind::Local, Some(d)) => ["-L".into(), format!("{}:{}", self.bind.ssh_form(), d.ssh_form())],
            (TunnelKind::Remote, Some(d)) => ["-R".into(), format!("{}:{}", self.bind.ssh_form(), d.ssh_form())],
            (TunnelKind::Socks, _) => ["-D".into(), self.bind.ssh_form()],
            (_, None) => unreachable!("validated: local/remote tunnels always have dest"),
        }
    }

    /// Short human form: `L 127.0.0.1:8081 → 127.0.0.1:8080`.
    pub fn route(&self) -> String {
        match (self.kind, &self.dest) {
            (TunnelKind::Local, Some(d)) => format!("L {} → {}", self.bind, d),
            (TunnelKind::Remote, Some(d)) => format!("R {} ← {}", self.bind, d),
            (TunnelKind::Socks, _) => format!("D {} (SOCKS)", self.bind),
            (_, None) => format!("? {}", self.bind),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub key: TargetKey,
    pub identity: Vec<String>,
    pub jump: Option<String>,
    pub comment: String,
    pub tunnels: Vec<Tunnel>,
}

impl Target {
    pub fn new(key: TargetKey) -> Self {
        Self {
            key,
            identity: Vec::new(),
            jump: None,
            comment: String::new(),
            tunnels: Vec::new(),
        }
    }

    /// First line of the comment, for list views.
    pub fn summary(&self) -> &str {
        first_line(&self.comment)
    }
}

pub fn first_line(text: &str) -> &str {
    text.trim_start().lines().next().unwrap_or("").trim_end()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_key_round_trip() {
        for s in [
            "root@192.168.0.150",
            "karal@vps178:24896",
            "me@[::1]:2222",
            "me@host.example",
        ] {
            let key: TargetKey = s.parse().unwrap();
            assert_eq!(key.to_string(), s);
        }
        let k: TargetKey = "u@h:22".parse().unwrap();
        assert_eq!(k.to_string(), "u@h");
    }

    #[test]
    fn target_key_rejects_option_injection_and_garbage() {
        for s in [
            "-oProxyCommand=x@host",
            "user@-oProxyCommand=x",
            "user",
            "user@",
            "u@h:0",
            "u@h:70000",
            "a b@h",
            "u@[::1",
        ] {
            assert!(s.parse::<TargetKey>().is_err(), "{s} should fail");
        }
    }

    #[test]
    fn endpoint_forms() {
        assert_eq!(
            Endpoint::parse("8081", Some("127.0.0.1")).unwrap().to_string(),
            "127.0.0.1:8081"
        );
        assert_eq!(Endpoint::parse("[::1]:80", None).unwrap().to_string(), "[::1]:80");
        assert_eq!(Endpoint::parse("db.lan:5432", None).unwrap().host, "db.lan");
        assert!(Endpoint::parse("8081", None).is_err());
        assert!(Endpoint::parse("::1:80", None).is_err());
        assert!(Endpoint::parse("-x:80", None).is_err());
    }

    #[test]
    fn forward_args() {
        let t = Tunnel {
            kind: TunnelKind::Local,
            bind: Endpoint::parse("8081", Some("127.0.0.1")).unwrap(),
            dest: Some(Endpoint::parse("127.0.0.1:8080", None).unwrap()),
            autostart: false,
            reconnect: true,
            comment: String::new(),
            knock: None,
        };
        assert_eq!(
            t.ssh_forward_args(),
            ["-L".to_string(), "127.0.0.1:8081:127.0.0.1:8080".to_string()]
        );
    }

    #[test]
    fn knock_hits() {
        assert_eq!("41001".parse::<KnockHit>().unwrap().to_string(), "41001:tcp");
        assert_eq!("41002:UDP".parse::<KnockHit>().unwrap().to_string(), "41002:udp");
        assert!("41003:icmp".parse::<KnockHit>().is_err());
    }
}
