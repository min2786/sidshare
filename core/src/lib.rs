//! SID Share 전송 엔진.
//!
//! - `discovery`: 같은 네트워크의 기기를 UDP 멀티캐스트로 자동 발견
//! - `scan`: 보낼 파일·폴더를 훑어 전송 목록 생성 (폴더 구조 유지)
//! - `sequence`: 렌더 시퀀스(shot_0001.png …) 묶음 인식과 누락 프레임 검출
//! - `send` / `receive`: 묶음 스트림 전송, 조각 단위 검증(BLAKE3), 이어받기

pub mod discovery;
pub mod protocol;
pub mod receive;
pub mod scan;
pub mod send;
pub mod sequence;
pub mod speed;
pub mod tls;

pub const DEFAULT_PORT: u16 = 53317;
pub const DISCOVERY_PORT: u16 = 53318;
pub const CHUNK_SIZE: usize = 4 * 1024 * 1024;

/// 전송 프로토콜 버전. 다르면 서로 파일을 주고받을 수 없다.
/// 1 = v0.1.x (암호화 없음), 2 = v0.2.x부터 (TLS)
pub const PROTOCOL: u32 = 2;

/// "0.2.10" > "0.2.9" 처럼 숫자로 비교
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let p = |v: &str| v.split(['.', '-']).map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    p(a).cmp(&p(b))
}

/// 전송 진행 상황. 앱 UI·알림이 이 이벤트를 받아 표시한다.
#[derive(Debug, Clone)]
pub enum Progress {
    /// 상대가 수락함. `skipped_bytes`는 이미 받아둔(이어받기) 용량.
    Accepted { total_bytes: u64, skipped_bytes: u64 },
    Bytes { done: u64, total: u64 },
    FileDone { index: usize, path: String },
    /// 연결이 끊겨 재시도 대기 중
    Retrying { attempt: u32, wait_secs: u64, reason: String },
    Finished { bytes: u64, secs: f64 },
}

pub fn this_device_name() -> String {
    hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .unwrap_or_else(|| "SID-PC".into())
}

pub fn this_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}
