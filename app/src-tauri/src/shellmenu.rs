//! 탐색기 오른쪽 클릭 "SID Share로 바로 보내기 ›" 하위 메뉴 (Windows)
//!
//! 기기 목록이 바뀔 때마다 현재 사용자 레지스트리(HKCU)에 하위 메뉴를 다시 쓴다.
//! 탐색기는 메뉴를 열 때마다 레지스트리를 읽으므로 바로 반영된다.
//! 항목을 누르면 `sidshare-app.exe --send-to <주소> --peer-name <이름> <파일>`이 실행되고,
//! 이미 떠 있는 SID Share가 받아서 바로 보낸다 (여러 파일을 골랐으면 한 번에 묶어서).
//!
//! Windows 11에서는 "더 많은 옵션 표시" 안에 보인다 (첫 화면은 코드 서명된 앱만 가능).

#[derive(Clone, PartialEq)]
pub struct MenuPeer {
    pub name: String,
    pub addr: String,
    pub meta: String,
    pub usable: bool,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::MenuPeer;
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    const ROOT: &str = "Software\\Classes";
    const VERB: &str = "SIDShare.Send";
    const SUB: &str = "SIDShare.SendMenu";

    fn exe() -> String {
        std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn quote(s: &str) -> String {
        format!("\"{}\"", s.replace('"', "'"))
    }

    pub fn write(peers: &[MenuPeer]) -> std::io::Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let exe = exe();
        // 파일·폴더 오른쪽 클릭에 "SID Share로 바로 보내기 ›"
        for target in ["*", "Directory"] {
            let (k, _) = hkcu.create_subkey(format!("{ROOT}\\{target}\\shell\\{VERB}"))?;
            k.set_value("MUIVerb", &"SID Share로 바로 보내기")?;
            k.set_value("Icon", &exe)?;
            k.set_value("ExtendedSubCommandsKey", &SUB)?;
            k.set_value("MultiSelectModel", &"Player")?;
        }
        // 하위 메뉴: 주변 기기
        let _ = hkcu.delete_subkey_all(format!("{ROOT}\\{SUB}"));
        let base = format!("{ROOT}\\{SUB}\\shell");
        let mut i = 0;
        let mut add = |label: &str, cmd: Option<String>, sep_before: bool, disabled: bool| -> std::io::Result<()> {
            let (k, _) = hkcu.create_subkey(format!("{base}\\{i:02}"))?;
            k.set_value("MUIVerb", &label)?;
            let mut flags: u32 = 0;
            if sep_before {
                flags |= 0x20; // ECF_SEPARATORBEFORE
            }
            if disabled {
                flags |= 0x08; // ECF_ISDISABLED (회색)
            }
            if flags != 0 {
                k.set_value("CommandFlags", &flags)?;
            }
            if let Some(c) = cmd {
                let (ck, _) = k.create_subkey("command")?;
                ck.set_value("", &c)?;
            }
            i += 1;
            Ok(())
        };
        let usable: Vec<&MenuPeer> = peers.iter().take(16).collect();
        if usable.is_empty() {
            add("주변 기기를 찾는 중 · SID Share로 열기", Some(format!("{} \"%1\"", quote(&exe))), false, false)?;
        }
        for p in usable {
            let label = if p.usable { format!("{}  ({})", p.name, p.meta) } else { format!("{}  (업데이트 필요)", p.name) };
            let cmd = format!("{} --send-to {} --peer-name {} \"%1\"", quote(&exe), p.addr, quote(&p.name));
            add(&label, if p.usable { Some(cmd) } else { None }, false, !p.usable)?;
        }
        add("여러 명 고르기…", Some(format!("{} \"%1\"", quote(&exe))), true, false)?;
        Ok(())
    }

    pub fn remove() {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for target in ["*", "Directory"] {
            let _ = hkcu.delete_subkey_all(format!("{ROOT}\\{target}\\shell\\{VERB}"));
        }
        let _ = hkcu.delete_subkey_all(format!("{ROOT}\\{SUB}"));
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::MenuPeer;
    pub fn write(_: &[MenuPeer]) -> std::io::Result<()> {
        Ok(())
    }
    #[allow(dead_code)]
    pub fn remove() {}
}

pub use imp::*;

/// 명령줄에서 "바로 보내기" 요청 꺼내기: (주소, 이름, 파일들)
pub fn parse_send_to(args: &[String]) -> Option<(String, String, Vec<String>)> {
    let i = args.iter().position(|a| a == "--send-to")?;
    let addr = args.get(i + 1)?.clone();
    let name = args.iter().position(|a| a == "--peer-name").and_then(|j| args.get(j + 1)).cloned().unwrap_or_else(|| addr.clone());
    let mut skip = std::collections::HashSet::new();
    for (k, a) in args.iter().enumerate() {
        if a == "--send-to" || a == "--peer-name" {
            skip.insert(k);
            skip.insert(k + 1);
        }
    }
    let files: Vec<String> = args.iter().enumerate().skip(1).filter(|(k, a)| !skip.contains(k) && !a.starts_with("--") && std::path::Path::new(a).exists()).map(|(_, a)| a.clone()).collect();
    if files.is_empty() {
        return None;
    }
    Some((addr, name, files))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_send_to() {
        let tmp = std::env::temp_dir();
        let f = tmp.to_string_lossy().into_owned();
        let args = vec!["app".into(), "--send-to".into(), "192.168.0.40:53317".into(), "--peer-name".into(), "박지은".into(), f.clone()];
        let (a, n, files) = parse_send_to(&args).unwrap();
        assert_eq!(a, "192.168.0.40:53317");
        assert_eq!(n, "박지은");
        assert_eq!(files, vec![f.clone()]);
        assert!(parse_send_to(&["app".into(), f]).is_none());
    }
}
