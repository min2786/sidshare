//! 아이폰 앱이 이 PC를 자동으로 찾게 Bonjour(mDNS)로 알린다.
//! PC끼리 쓰는 멀티캐스트(core/discovery.rs)는 iOS에서 별도 승인이 필요해 따로 둔다.

use mdns_sd::{ServiceDaemon, ServiceInfo};
use std::net::IpAddr;
use std::sync::{Mutex, Once};
use std::time::Duration;

const TYPE: &str = "_sidshare._tcp.local.";

#[derive(Clone, PartialEq)]
struct Ad {
    id: String,
    name: String,
    port: u16,
    ips: String,
}

struct On {
    daemon: ServiceDaemon,
    full: String,
    ad: Ad,
}

static ON: Mutex<Option<On>> = Mutex::new(None);

/// 이 PC의 IPv4 주소들. 앱이 이름 풀이 없이 바로 붙게 광고에 넣는다.
fn ips() -> String {
    let mut v: Vec<String> = local_ip_address::list_afinet_netifas()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_, ip)| match ip {
            IpAddr::V4(a) if !a.is_loopback() && !a.is_link_local() => Some(a.to_string()),
            _ => None,
        })
        .collect();
    v.sort();
    v.dedup();
    v.truncate(12); // TXT 한 항목은 255바이트까지
    v.join(",")
}

/// 알리기 시작한다. 이름이나 포트가 바뀌면 다시 부르면 되고, IP가 바뀌면 스스로 다시 알린다.
pub fn advertise(id: &str, name: &str, port: u16) -> Result<(), String> {
    static WATCH: Once = Once::new();
    WATCH.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(5));
            let mut on = ON.lock().unwrap();
            if let Some(ad) = on.as_ref().map(|o| o.ad.clone()) {
                let _ = register(&mut on, Ad { ips: ips(), ..ad });
            }
        });
    });
    register(&mut ON.lock().unwrap(), Ad { id: id.into(), name: name.into(), port, ips: ips() })
}

fn register(on: &mut Option<On>, ad: Ad) -> Result<(), String> {
    if on.as_ref().is_some_and(|o| o.ad == ad) {
        return Ok(());
    }
    let short: String = ad.id.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
    let port = ad.port.to_string();
    let props = [("id", ad.id.as_str()), ("name", ad.name.as_str()), ("port", port.as_str()), ("ip", ad.ips.as_str())];
    let info = ServiceInfo::new(TYPE, &format!("sidshare-{short}"), &format!("sidshare-{short}.local."), "", ad.port, &props[..])
        .map_err(|e| e.to_string())?
        .enable_addr_auto();
    let full = info.get_fullname().to_string();
    let daemon = match on.as_ref() {
        Some(o) => o.daemon.clone(),
        None => ServiceDaemon::new().map_err(|e| e.to_string())?,
    };
    // 같은 이름으로 다시 등록하면 새 내용으로 바뀐다
    daemon.register(info).map_err(|e| e.to_string())?;
    *on = Some(On { daemon, full, ad });
    Ok(())
}

/// 앱을 끌 때 목록에서 바로 사라지게
pub fn stop() {
    if let Some(On { daemon: d, full, .. }) = ON.lock().unwrap().take() {
        if let Ok(r) = d.unregister(&full) {
            let _ = r.recv_timeout(Duration::from_millis(300));
        }
        let _ = d.shutdown();
    }
}
