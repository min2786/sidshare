//! 기기 자동 발견: 각 기기가 2초마다 멀티캐스트로 자기 정보를 알리고,
//! 8초 이상 소식이 없는 기기는 목록에서 뺀다.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 77, 77);
const PROTO: &str = "sidshare/1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Announce {
    pub proto: String,
    pub id: String,
    pub name: String,
    pub os: String,
    pub port: u16,
    /// 앱 버전 (v0.1.x는 보내지 않음)
    #[serde(default)]
    pub ver: String,
    /// 전송 프로토콜 버전 (v0.1.x는 보내지 않음 = 1)
    #[serde(default)]
    pub pv: u32,
}

#[derive(Debug, Clone)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub os: String,
    pub addr: SocketAddr,
    pub last_seen: Instant,
    /// 상대 앱 버전 ("0.1.x" = 버전을 알리지 않는 옛 버전)
    pub ver: String,
    /// 상대 전송 프로토콜 버전
    pub pv: u32,
}

impl Peer {
    /// 서로 파일을 주고받을 수 있는지
    pub fn compatible(&self) -> bool {
        self.pv == crate::PROTOCOL
    }
}

#[derive(Clone, Default)]
pub struct PeerTable(Arc<Mutex<HashMap<String, Peer>>>);

impl PeerTable {
    pub fn list(&self) -> Vec<Peer> {
        let mut m = self.0.lock().unwrap();
        m.retain(|_, p| p.last_seen.elapsed() < Duration::from_secs(8));
        let mut v: Vec<Peer> = m.values().cloned().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
    pub fn find(&self, name_or_id: &str) -> Option<Peer> {
        let q = name_or_id.to_lowercase();
        self.list().into_iter().find(|p| p.id == name_or_id || p.name.to_lowercase() == q)
    }
}

fn bind_multicast(port: u16, iface: Ipv4Addr) -> Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(all(unix, not(target_os = "solaris")))]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    s.join_multicast_v4(&GROUP, &iface)?;
    s.set_multicast_loop_v4(true)?;
    s.set_multicast_if_v4(&iface)?;
    s.set_nonblocking(true)?;
    Ok(UdpSocket::from_std(s.into())?)
}

/// 알림 보내기 + 듣기를 백그라운드로 실행하고 기기 목록을 돌려준다.
/// `iface`: 사용할 네트워크 (UNSPECIFIED = 자동)
pub async fn start(me: Announce, discovery_port: u16, iface: Ipv4Addr) -> Result<PeerTable> {
    let sock = Arc::new(bind_multicast(discovery_port, iface)?);
    let table = PeerTable::default();

    let tx = sock.clone();
    let msg = serde_json::to_vec(&me)?;
    tokio::spawn(async move {
        let dst = SocketAddr::V4(SocketAddrV4::new(GROUP, discovery_port));
        loop {
            let _ = tx.send_to(&msg, dst).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });

    let t = table.clone();
    let my_id = me.id.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
            let Ok(a) = serde_json::from_slice::<Announce>(&buf[..n]) else { continue };
            // 옛 버전도 목록에는 보여주고(버전 표시), 전송만 막는다
            if !a.proto.starts_with("sidshare/") || a.id == my_id {
                continue;
            }
            let ip: IpAddr = from.ip();
            t.0.lock().unwrap().insert(
                a.id.clone(),
                Peer {
                    id: a.id,
                    name: a.name,
                    os: a.os,
                    addr: SocketAddr::new(ip, a.port),
                    last_seen: Instant::now(),
                    ver: if a.ver.is_empty() { "0.1.x".into() } else { a.ver },
                    pv: if a.pv == 0 { 1 } else { a.pv },
                },
            );
        }
    });
    Ok(table)
}

pub fn announce_for(id: &str, name: &str, port: u16, ver: &str) -> Announce {
    Announce { proto: PROTO.into(), id: id.into(), name: name.into(), os: crate::this_os().into(), port, ver: ver.into(), pv: crate::PROTOCOL }
}
