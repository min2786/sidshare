//! 전송 프로토콜 (TCP 한 연결 = 전송 작업 하나)
//!
//! 1. 보내는 쪽 → `Offer` (JSON 프레임): 작업 ID, 파일 목록
//! 2. 받는 쪽 → `Reply` (JSON 프레임): 수락 + 파일별 이어받기 시작 위치 / 거절
//! 3. 보내는 쪽 → 바이너리 스트림: 파일 사이에 왕복 없이 연속 전송
//!    `FILE_START(index, offset)` → `CHUNK(len, data, blake3)`… → `FILE_END` … → `JOB_END`
//! 4. 받는 쪽 → `Done` (JSON 프레임)

use anyhow::{bail, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAGIC: &[u8; 8] = b"SIDSHR02";
/// v0.1.x가 암호화 없이 보내는 첫 8바이트
pub const MAGIC_V1: &[u8; 8] = b"SIDSHR01";
pub const MAX_JSON: usize = 256 * 1024 * 1024; // 파일 수십만 개 목록까지 허용

pub const TAG_FILE_START: u8 = 1;
pub const TAG_CHUNK: u8 = 2;
pub const TAG_FILE_END: u8 = 3;
pub const TAG_JOB_END: u8 = 4;

/// 이 파일은 받을 필요 없음 (이미 완료)
pub const SKIP: u64 = u64::MAX;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    /// '/'로 구분된 상대 경로 (예: "shot010/shot010_0001.png")
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Offer {
    pub job_id: String,
    pub from_id: String,
    pub from_name: String,
    pub entries: Vec<Entry>,
    pub total_bytes: u64,
    /// 보내는 쪽 앱 버전
    #[serde(default)]
    pub app_version: String,
    /// 보내는 쪽 전송 프로토콜 버전
    #[serde(default = "default_proto")]
    pub proto: u32,
}

fn default_proto() -> u32 {
    crate::PROTOCOL
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    /// `offsets[i]`: i번째 파일을 어디서부터 보낼지 (`SKIP`이면 건너뜀)
    Accept {
        offsets: Vec<u64>,
        /// 받는 쪽에 같은 이름·크기 파일이 이미 있음: 해시가 같으면 건너뛰고, 다르면 처음부터 보낸다
        #[serde(default)]
        verify: Vec<Verify>,
    },
    Decline { reason: String },
    /// 전송 프로토콜 버전이 달라 주고받을 수 없음
    Incompatible { receiver_version: String, receiver_proto: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verify {
    pub index: u32,
    /// BLAKE3 해시 (16진수)
    pub hash: String,
}

pub fn hash_file(path: &std::path::Path) -> std::io::Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(std::fs::File::open(path)?)?;
    Ok(h.finalize().to_hex().to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Done {
    pub ok: bool,
    pub message: String,
}

pub async fn write_json<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, v: &T) -> Result<()> {
    let buf = serde_json::to_vec(v)?;
    w.write_u32(buf.len() as u32).await?;
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_json<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R) -> Result<T> {
    let len = r.read_u32().await? as usize;
    if len > MAX_JSON {
        bail!("메시지가 너무 큼: {len} bytes");
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    serde_json::from_slice(&buf).context("메시지 해석 실패")
}

/// 받는 쪽이 디스크에 쓸 상대 경로를 검증한다. 상위 폴더 탈출(`..`), 절대 경로,
/// 드라이브 문자, 윈도우 금지 문자가 들어간 경로는 거부한다.
pub fn sanitize_rel_path(p: &str) -> Result<std::path::PathBuf> {
    let mut out = std::path::PathBuf::new();
    if p.is_empty() || p.starts_with('/') || p.starts_with('\\') {
        bail!("잘못된 경로: {p}");
    }
    for part in p.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            bail!("잘못된 경로: {p}");
        }
        if part.contains(['\\', ':', '*', '?', '"', '<', '>', '|', '\0']) {
            bail!("허용되지 않는 문자가 있는 경로: {p}");
        }
        out.push(part);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_escape() {
        assert!(sanitize_rel_path("../x").is_err());
        assert!(sanitize_rel_path("a/../../x").is_err());
        assert!(sanitize_rel_path("/etc/passwd").is_err());
        assert!(sanitize_rel_path("C:/x").is_err());
        assert!(sanitize_rel_path("a//b").is_err());
        assert!(sanitize_rel_path("shot/shot_0001.png").is_ok());
    }
}
