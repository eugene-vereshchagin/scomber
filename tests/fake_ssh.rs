//! The fake ssh must behave like OpenSSH where the daemon tests rely on it.

use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn wait_listening(port: u16, within: Duration) -> bool {
    let end = Instant::now() + within;
    while Instant::now() < end {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn opens_forward_and_logs_auth() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ssh.log");
    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_scomber-fake-ssh"))
        .args([
            "-E",
            log.to_str().unwrap(),
            "-p",
            "2222",
            "-N",
            "-L",
            &format!("127.0.0.1:{port}:127.0.0.1:80"),
            "--",
            "root@lab",
        ])
        .env("SCOMBER_FAKE_SSH", "auth=publickey:/k/laba")
        .spawn()
        .unwrap();
    assert!(wait_listening(port, Duration::from_secs(3)));
    child.kill().unwrap();
    child.wait().unwrap();
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("Server accepts key: /k/laba ED25519"), "{text}");
    assert!(
        text.contains("Authenticated to lab ([192.0.2.1]:2222) using \"publickey\"."),
        "{text}"
    );
}

#[test]
fn busy_port_fails_like_exit_on_forward_failure() {
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let out = Command::new(env!("CARGO_BIN_EXE_scomber-fake-ssh"))
        .args(["-N", "-L", &format!("{port}:x:1"), "u@h"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(255));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Address already in use"));
}

#[test]
fn fail_directive() {
    let out = Command::new(env!("CARGO_BIN_EXE_scomber-fake-ssh"))
        .args(["-N", "u@h"])
        .env("SCOMBER_FAKE_SSH", "fail=10")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(255));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Connection refused"));
}

#[test]
fn flood_fills_a_pipe_nobody_reads() {
    // This is the failure mode of Tynec's review bug #3: stderr is a pipe
    // nobody drains, so ssh blocks. The daemon tests will prove Scomber
    // drains it; here we only prove the fake really floods.
    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_scomber-fake-ssh"))
        .args(["-N", "-L", &format!("{port}:x:1"), "u@h"])
        .env("SCOMBER_FAKE_SSH", "flood")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0;
    while total < buf.len() {
        let n = stderr.read(&mut buf[total..]).unwrap();
        assert!(n > 0);
        total += n;
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(total >= 1 << 20);
}
