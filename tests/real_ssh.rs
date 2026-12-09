//! Against real OpenSSH: an unprivileged sshd on a random port, key auth.
//! Slow-ish and needs /usr/sbin/sshd, so it is opt-in:
//!     cargo test --test real_ssh -- --ignored

use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use scomber::ipc::{Client, Request, Response, TunnelStatus};
use scomber::tunnel::Phase;

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn run(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn keygen(path: &Path) {
    run(Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "scomber-test", "-f"])
        .arg(path));
}

struct Sshd(Child);
impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct Daemon(Child, std::path::PathBuf);
impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut c) = Client::connect(&self.1) {
            let _ = c.request(&Request::Shutdown);
        }
        std::thread::sleep(Duration::from_millis(300));
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "needs /usr/sbin/sshd; run with --ignored"]
fn real_openssh_local_and_remote_forwards() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout)
        .unwrap()
        .trim()
        .to_string();

    // --- sshd as this user ---
    let ssh_port = free_port();
    keygen(&d.join("host_key"));
    keygen(&d.join("client_key"));
    fs::copy(d.join("client_key.pub"), d.join("authorized_keys")).unwrap();
    fs::write(
        d.join("sshd_config"),
        format!(
            "Port {ssh_port}\nListenAddress 127.0.0.1\nHostKey {dir}/host_key\nPidFile {dir}/sshd.pid\n\
             AuthorizedKeysFile {dir}/authorized_keys\nStrictModes no\nUsePAM no\nPasswordAuthentication no\n\
             KbdInteractiveAuthentication no\nAllowTcpForwarding yes\nLogLevel ERROR\n",
            dir = d.display()
        ),
    )
    .unwrap();
    let _sshd = Sshd(
        Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(d.join("sshd_config"))
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    // --- client side, isolated from the real ~/.ssh ---
    let host_pub = fs::read_to_string(d.join("host_key.pub")).unwrap();
    fs::write(d.join("known_hosts"), format!("[127.0.0.1]:{ssh_port} {host_pub}")).unwrap();
    fs::write(
        d.join("ssh_config"),
        format!(
            "Host *\n  UserKnownHostsFile {0}/known_hosts\n  IdentitiesOnly yes\n  IdentityAgent none\n",
            d.display()
        ),
    )
    .unwrap();

    let (lport, rport, echo_port) = (free_port(), free_port(), free_port());
    // Something for the forwards to reach.
    let echo = TcpListener::bind(("127.0.0.1", echo_port)).unwrap();
    let home = d.join("home");
    fs::create_dir_all(home.join(".config/scomber")).unwrap();
    fs::create_dir_all(home.join("run")).unwrap();
    fs::write(
        home.join(".config/scomber/library.toml"),
        format!(
            "[[target]]\nuser = \"{user}\"\nhost = \"127.0.0.1\"\nport = {ssh_port}\nidentity = [\"{key}\"]\n\
             [[target.tunnel]]\nkind = \"local\"\nbind = \"{lport}\"\ndest = \"127.0.0.1:{echo_port}\"\n\
             [[target.tunnel]]\nkind = \"remote\"\nbind = \"127.0.0.1:{rport}\"\ndest = \"127.0.0.1:{echo_port}\"\n",
            key = d.join("client_key").display()
        ),
    )
    .unwrap();
    fs::write(
        home.join(".config/scomber/settings.toml"),
        format!("ssh_extra_args = [\"-F\", \"{}\"]\n", d.join("ssh_config").display()),
    )
    .unwrap();

    let socket = home.join("run/scomber/daemon.sock");
    let _daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_scomber"))
            .arg("daemon")
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", home.join("run"))
            .env_remove("SSH_AUTH_SOCK")
            .stderr(fs::File::create(home.join("daemon.log")).unwrap())
            .spawn()
            .unwrap(),
        socket.clone(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while Client::connect(&socket).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let ask = |r: Request| Client::connect(&socket).unwrap().request(&r).unwrap();
    let wait_up = |port: u16| -> TunnelStatus {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Response::Status(st) = ask(Request::Status) {
                let t = st
                    .tunnels
                    .into_iter()
                    .find(|t| t.id.0.ends_with(&format!(":{port}")))
                    .unwrap();
                match t.phase {
                    Phase::Up if t.auth.is_some() => return t,
                    Phase::Failed => panic!("{t:#?}\n{}", fs::read_to_string(home.join("daemon.log")).unwrap()),
                    _ => {}
                }
            }
            assert!(
                Instant::now() < deadline,
                "{}",
                fs::read_to_string(home.join("daemon.log")).unwrap()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    assert!(matches!(
        ask(Request::Up {
            selector: lport.to_string()
        }),
        Response::Ok { .. }
    ));
    let local = wait_up(lport);
    let auth = local.auth.unwrap();
    assert_eq!(auth.method, "publickey");
    assert_eq!(auth.key.as_deref(), Some(d.join("client_key").to_str().unwrap()));
    assert_eq!(auth.key_type.as_deref(), Some("ED25519"));
    assert!(auth.fingerprint.unwrap().starts_with("SHA256:"));
    std::net::TcpStream::connect(("127.0.0.1", lport)).unwrap();
    echo.set_nonblocking(false).unwrap();
    echo.accept().expect("local forward reached the destination");

    assert!(matches!(
        ask(Request::Up {
            selector: format!("{user}@127.0.0.1:{ssh_port}#127.0.0.1:{rport}")
        }),
        Response::Ok { .. }
    ));
    wait_up(rport);
    std::net::TcpStream::connect(("127.0.0.1", rport)).unwrap();
    echo.accept().expect("remote forward reached the destination");
}
