//! Port knocking without the external `knock` tool.
//!
//! knockd only needs to see a TCP SYN (or a UDP datagram) on each port in
//! order, so a connect attempt that is abandoned after a moment is enough.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::{TcpStream, UdpSocket, lookup_host};

use crate::model::{Knock, KnockProto};

/// How long to wait on one TCP hit: a firewalled port drops the SYN and never answers.
const HIT_TIMEOUT: Duration = Duration::from_millis(150);

pub async fn send(knock: &Knock) -> Result<String, String> {
    let addr: SocketAddr = lookup_host((knock.host.as_str(), 0))
        .await
        .map_err(|e| {
            tf!(
                "knock: не удалось разрешить {}: {e}",
                "knock: cannot resolve {}: {e}",
                knock.host
            )
        })?
        .next()
        .ok_or_else(|| {
            tf!(
                "knock: {} не разрешается в адрес",
                "knock: {} does not resolve to an address",
                knock.host
            )
        })?;

    for (i, hit) in knock.sequence.iter().enumerate() {
        if i > 0 && knock.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(knock.delay_ms.into())).await;
        }
        let target = SocketAddr::new(addr.ip(), hit.port);
        match hit.proto {
            KnockProto::Tcp => {
                // Refused, timed out or connected: knockd saw the SYN either way.
                let _ = tokio::time::timeout(HIT_TIMEOUT, TcpStream::connect(target)).await;
            }
            KnockProto::Udp => {
                let bind = if target.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
                let sock = UdpSocket::bind(bind)
                    .await
                    .map_err(|e| tf!("knock: UDP-сокет: {e}", "knock: UDP socket: {e}"))?;
                sock.send_to(&[0u8], target)
                    .await
                    .map_err(|e| format!("knock: {target}/udp: {e}"))?;
            }
        }
    }
    if knock.wait_after_ms > 0 {
        tokio::time::sleep(Duration::from_millis(knock.wait_after_ms.into())).await;
    }
    Ok(tf!(
        "knock: {} ударов по {} отправлено",
        "knock: {} knocks sent to {}",
        knock.sequence.len(),
        knock.host
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::KnockHit;
    use std::time::Instant;

    #[tokio::test]
    async fn hits_ports_in_order_with_delays() {
        let a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let u = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let knock = Knock {
            host: "127.0.0.1".into(),
            sequence: vec![
                KnockHit {
                    port: a.local_addr().unwrap().port(),
                    proto: KnockProto::Tcp,
                },
                KnockHit {
                    port: u.local_addr().unwrap().port(),
                    proto: KnockProto::Udp,
                },
                KnockHit {
                    port: b.local_addr().unwrap().port(),
                    proto: KnockProto::Tcp,
                },
            ],
            delay_ms: 100,
            wait_after_ms: 50,
        };
        let started = Instant::now();
        let sender = tokio::spawn(async move { send(&knock).await });

        let t0 = {
            a.accept().await.unwrap();
            Instant::now()
        };
        let mut buf = [0u8; 4];
        let t1 = {
            u.recv_from(&mut buf).await.unwrap();
            Instant::now()
        };
        let t2 = {
            b.accept().await.unwrap();
            Instant::now()
        };
        sender.await.unwrap().unwrap();

        assert!(t1 >= t0 && t2 >= t1, "order");
        assert!(
            t2 - t0 >= Duration::from_millis(190),
            "two 100 ms delays, got {:?}",
            t2 - t0
        );
        assert!(
            started.elapsed() >= Duration::from_millis(240),
            "delays plus wait_after"
        );
    }

    #[tokio::test]
    async fn unresolvable_host_is_an_error() {
        let knock = Knock {
            host: "no-such-host.invalid".into(),
            sequence: vec![],
            delay_ms: 0,
            wait_after_ms: 0,
        };
        assert!(send(&knock).await.unwrap_err().contains("no-such-host.invalid"));
    }
}
