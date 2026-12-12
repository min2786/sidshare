//! 네트워크 진단: 방화벽, 네트워크 목록, 연결 테스트

use serde::Serialize;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

#[derive(Serialize, Clone)]
pub struct Iface {
    pub name: String,
    pub ip: String,
    /// wired | wifi | vpn | other
    pub kind: &'static str,
}

pub fn interfaces() -> Vec<Iface> {
    let mut v: Vec<Iface> = local_ip_address::list_afinet_netifas()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(name, ip)| match ip {
            IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() => Some(Iface { kind: kind_of(&name, &v4.to_string()), name, ip: v4.to_string() }),
            _ => None,
        })
        .collect();
    v.sort_by_key(|i| match i.kind { "wired" => 0, "wifi" => 1, "other" => 2, _ => 3 });
    v
}

fn kind_of(name: &str, ip: &str) -> &'static str {
    let n = name.to_lowercase();
    if n.contains("vpn") || n.contains("tap") || n.contains("tun") || n.contains("wireguard") || n.contains("zerotier") || n.contains("tailscale") || n.starts_with("utun") || ip.starts_with("100.") {
        "vpn"
    } else if n.contains("wi-fi") || n.contains("wifi") || n.contains("wireless") || n.contains("wlan") || n.starts_with("wl") || n.contains("무선") {
        "wifi"
    } else if n.contains("vethernet") || n.contains("virtualbox") || n.contains("vmware") || n.contains("docker") || n.contains("hyper-v") || n.starts_with("br-") || n.starts_with("veth") {
        "vpn"
    } else if n.contains("ethernet") || n.contains("이더넷") || n.starts_with("eth") || n.starts_with("en") || n.contains("로컬 영역") || n.contains("local area") {
        "wired"
    } else {
        "other"
    }
}

/// ok | missing | unknown
pub fn firewall_status() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("netsh")
            .args(["advfirewall", "firewall", "show", "rule", "name=SID Share"])
            .creation_flags(0x0800_0000)
            .output();
        match out {
            Ok(o) if o.status.success() && String::from_utf8_lossy(&o.stdout).contains("SID Share") => "ok",
            Ok(_) => "missing",
            Err(_) => "unknown",
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        "ok"
    }
}

/// 관리자 권한으로 방화벽 규칙 다시 등록 (Windows에서 확인 창이 한 번 뜬다)
pub fn fix_firewall() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe.to_string_lossy().replace('\'', "''");
        let cmd = format!(
            "netsh advfirewall firewall delete rule name=\"SID Share\" & \
             netsh advfirewall firewall add rule name=\"SID Share\" dir=in action=allow program=\"{exe}\" enable=yes profile=any & \
             netsh advfirewall firewall add rule name=\"SID Share\" dir=in action=allow protocol=TCP localport=53317 enable=yes profile=any & \
             netsh advfirewall firewall add rule name=\"SID Share\" dir=in action=allow protocol=TCP localport=53319-53328 enable=yes profile=any & \
             netsh advfirewall firewall add rule name=\"SID Share\" dir=in action=allow protocol=UDP localport=53318 enable=yes profile=any"
        );
        let ps = format!("Start-Process -FilePath cmd.exe -ArgumentList '/c {}' -Verb RunAs -WindowStyle Hidden -Wait", cmd.replace('\'', "''"));
        let st = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .creation_flags(0x0800_0000)
            .status()
            .map_err(|e| e.to_string())?;
        if st.success() { Ok(()) } else { Err("관리자 권한 확인이 취소됐어요".into()) }
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("macOS는 처음 실행할 때 뜨는 '들어오는 연결 허용' 창에서 허용하면 돼요. 시스템 설정 → 네트워크 → 방화벽에서도 바꿀 수 있어요.".into())
    }
}

/// 상대 PC의 SID Share에 연결되는지 (걸린 시간 ms)
pub async fn probe(addr: SocketAddr) -> Result<u64, String> {
    let t = Instant::now();
    match tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect(addr)).await {
        Ok(Ok(_)) => Ok(t.elapsed().as_millis() as u64),
        Ok(Err(e)) => Err(format!("연결 안 됨: {e}")),
        Err(_) => Err("응답 없음 (3초)".into()),
    }
}
