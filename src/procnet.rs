//! Who listens on which TCP port, from `/proc` (Linux).
//!
//! Used to decide that a tunnel is ready only when *its own* ssh process
//! listens on the bind port (Tynec review bug #5), and to name the process
//! that already holds a port.

use std::collections::HashSet;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub addr: IpAddr,
    pub port: u16,
    pub inode: u64,
}

const TCP_LISTEN: &str = "0A";

/// All listening TCP sockets of this network namespace.
pub fn tcp_listeners() -> Vec<Listener> {
    let mut out = Vec::new();
    for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        if let Ok(text) = fs::read_to_string(file) {
            out.extend(text.lines().skip(1).filter_map(|l| parse_tcp_line(l, v6)));
        }
    }
    out
}

fn parse_tcp_line(line: &str, v6: bool) -> Option<Listener> {
    let f: Vec<&str> = line.split_whitespace().collect();
    if f.len() < 10 || f[3] != TCP_LISTEN {
        return None;
    }
    let (addr_hex, port_hex) = f[1].split_once(':')?;
    let port = u16::from_str_radix(port_hex, 16).ok()?;
    let addr = if v6 {
        parse_v6(addr_hex)?
    } else {
        IpAddr::V4(parse_v4(addr_hex)?)
    };
    Some(Listener {
        addr,
        port,
        inode: f[9].parse().ok()?,
    })
}

/// `/proc/net/tcp` prints the address as a host-order (little-endian) u32.
fn parse_v4(hex: &str) -> Option<Ipv4Addr> {
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(Ipv4Addr::from(n.to_le_bytes()))
}

fn parse_v6(hex: &str) -> Option<IpAddr> {
    if hex.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for word in 0..4 {
        let n = u32::from_str_radix(&hex[word * 8..word * 8 + 8], 16).ok()?;
        bytes[word * 4..word * 4 + 4].copy_from_slice(&n.to_le_bytes());
    }
    let v6 = Ipv6Addr::from(bytes);
    Some(match v6.to_ipv4_mapped() {
        Some(v4) => IpAddr::V4(v4),
        None => IpAddr::V6(v6),
    })
}

/// Socket inodes held open by a process (needs the same user, or root).
pub fn socket_inodes(pid: u32) -> HashSet<u64> {
    let mut set = HashSet::new();
    if let Ok(dir) = fs::read_dir(format!("/proc/{pid}/fd")) {
        for entry in dir.flatten() {
            if let Ok(target) = fs::read_link(entry.path())
                && let Some(s) = target.to_str()
                && let Some(inode) = s.strip_prefix("socket:[").and_then(|r| r.strip_suffix(']'))
                && let Ok(n) = inode.parse()
            {
                set.insert(n);
            }
        }
    }
    set
}

/// Does process `pid` itself listen on TCP `port`?
pub fn pid_listens_on(pid: u32, port: u16) -> bool {
    let inodes = socket_inodes(pid);
    !inodes.is_empty()
        && tcp_listeners()
            .iter()
            .any(|l| l.port == port && inodes.contains(&l.inode))
}

/// Which process holds a listening socket on `port`: `(pid, command name)`.
/// `None` if nobody listens; `Some((None, _))` if it belongs to another user.
pub fn port_holder(port: u16) -> Option<(Option<u32>, String)> {
    let inodes: HashSet<u64> = tcp_listeners()
        .into_iter()
        .filter(|l| l.port == port)
        .map(|l| l.inode)
        .collect();
    if inodes.is_empty() {
        return None;
    }
    let procs = fs::read_dir("/proc").ok()?;
    for entry in procs.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if !socket_inodes(pid).is_disjoint(&inodes) {
            let comm = fs::read_to_string(format!("/proc/{pid}/comm"))
                .unwrap_or_default()
                .trim()
                .to_string();
            return Some((Some(pid), comm));
        }
    }
    Some((
        None,
        t!("процесс другого пользователя", "another user's process").into(),
    ))
}

/// Bytes a process has read and written (`rchar`, `wchar` from `/proc/<pid>/io`).
/// For ssh this approximates the traffic through the connection.
pub fn process_io(pid: u32) -> Option<(u64, u64)> {
    let text = fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key).and_then(|v| v.trim().parse::<u64>().ok()))
    };
    Some((get("rchar:")?, get("wchar:")?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_proc_lines() {
        let v4 = "   0: 0100007F:1F91 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 123456 1 0000000000000000 100 0 0 10 0";
        assert_eq!(
            parse_tcp_line(v4, false),
            Some(Listener {
                addr: "127.0.0.1".parse().unwrap(),
                port: 8081,
                inode: 123456
            })
        );
        let v6 = "   1: 00000000000000000000000001000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 777 1 0000000000000000 100 0 0 10 0";
        assert_eq!(parse_tcp_line(v6, true).unwrap().addr, "::1".parse::<IpAddr>().unwrap());
        let established = v4.replace(" 0A ", " 01 ");
        assert_eq!(parse_tcp_line(&established, false), None);
    }

    #[test]
    fn finds_own_listener_and_holder() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let me = std::process::id();
        assert!(pid_listens_on(me, port));
        assert!(!pid_listens_on(1, port));
        let (pid, _) = port_holder(port).unwrap();
        assert_eq!(pid, Some(me));
        drop(l);
        assert!(port_holder(port).is_none());
    }

    #[test]
    fn reads_own_io() {
        assert!(process_io(std::process::id()).is_some());
    }
}
