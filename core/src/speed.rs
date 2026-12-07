//! 기기 간 속도 측정
//!
//! 파일 전송과 같은 암호화 연결을 쓰고, 첫 8바이트를 `SIDSPD02`로 보내 측정 요청임을 알린다.
//! 받는 쪽은 수락을 묻지 않고, 디스크에 아무것도 쓰지 않는다 (메모리 데이터만 주고받음).
//!
//! - ping: 1바이트를 주고받아 응답 시간 측정
//! - up:   보내는 쪽이 정해진 시간 동안 보내고, 받는 쪽이 실제로 받은 양을 알려준다
//! - down: 받는 쪽(상대)이 정해진 시간 동안 보내고, 보내는 쪽이 받은 양을 센다

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::protocol::{read_json, write_json};

pub const MAGIC_SPEED: &[u8; 8] = b"SIDSPD02";
const BUF: usize = 1 << 20;
/// 한 번에 측정하는 최대 시간 (받는 쪽 보호)
const MAX_MS: u64 = 8000;

#[derive(Serialize, Deserialize)]
struct Req {
    mode: String,
    ms: u64,
}

#[derive(Serialize, Deserialize)]
struct UpResult {
    bytes: u64,
    ms: u64,
}

/// 받는 쪽: 측정 요청 처리 (오류는 조용히 끝낸다)
pub async fn serve<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(rd: &mut R, wr: &mut W) -> Result<()> {
    let req: Req = read_json(rd).await?;
    let ms = req.ms.min(MAX_MS);
    match req.mode.as_str() {
        "ping" => {
            let mut b = [0u8; 1];
            while rd.read_exact(&mut b).await.is_ok() {
                wr.write_all(&b).await?;
                wr.flush().await?;
            }
        }
        "up" => {
            let mut buf = vec![0u8; BUF];
            let mut bytes = 0u64;
            let mut start: Option<Instant> = None;
            loop {
                // 상대가 보내기를 끝내면 0 (연결이 바로 끊긴 경우도 끝으로 본다)
                let n = rd.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                start.get_or_insert_with(Instant::now);
                bytes += n as u64;
            }
            let ms = start.map(|s| s.elapsed().as_millis() as u64).unwrap_or(0).max(1);
            write_json(wr, &UpResult { bytes, ms }).await?;
        }
        "down" => {
            let buf = vec![0x5Au8; BUF];
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                if wr.write_all(&buf).await.is_err() {
                    break;
                }
            }
            let _ = wr.flush().await;
            let _ = wr.shutdown().await;
        }
        m => bail!("알 수 없는 측정 방식: {m}"),
    }
    Ok(())
}

async fn connect(addr: SocketAddr) -> Result<(tokio_rustls::client::TlsStream<TcpStream>, std::net::IpAddr)> {
    let tcp = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect(addr)).await.context("연결 시간 초과")??;
    tcp.set_nodelay(true)?;
    let local = tcp.local_addr()?.ip();
    let mut tls = tokio::time::timeout(Duration::from_secs(6), crate::tls::connector()?.connect(crate::tls::server_name(), tcp))
        .await
        .context("암호화 연결 시간 초과")?
        .context("상대 PC가 속도 측정을 지원하지 않아요 (상대도 v0.2.4 이상이어야 해요)")?;
    tls.write_all(MAGIC_SPEED).await?;
    Ok((tls, local))
}

/// 응답 시간 (ms, 중간값)
pub async fn ping(addr: SocketAddr, count: usize) -> Result<(f64, std::net::IpAddr)> {
    let (mut s, local) = connect(addr).await?;
    write_json(&mut s, &Req { mode: "ping".into(), ms: 0 }).await?;
    let mut times = Vec::new();
    let mut b = [7u8; 1];
    for _ in 0..count {
        let t = Instant::now();
        s.write_all(&b).await?;
        s.flush().await?;
        tokio::time::timeout(Duration::from_secs(3), s.read_exact(&mut b)).await.context("응답 없음")??;
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let _ = s.shutdown().await;
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Ok((times[times.len() / 2], local))
}

/// 보내기 속도 (바이트/초). `live`에 실시간으로 보낸 양을 더한다.
pub async fn upload(addr: SocketAddr, streams: usize, ms: u64, live: Arc<AtomicU64>) -> Result<f64> {
    let mut tasks = Vec::new();
    for _ in 0..streams {
        let live = live.clone();
        tasks.push(tokio::spawn(async move {
            let (mut s, _) = connect(addr).await?;
            write_json(&mut s, &Req { mode: "up".into(), ms }).await?;
            let buf = vec![0xA5u8; BUF];
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                s.write_all(&buf).await?;
                live.fetch_add(BUF as u64, Ordering::Relaxed);
            }
            s.flush().await?;
            // 보내기를 끝냈다고 알리고, 상대가 실제로 받은 양을 받는다
            s.shutdown().await.ok();
            let r: UpResult = tokio::time::timeout(Duration::from_secs(10), read_json(&mut s)).await.context("결과를 받지 못함")??;
            Ok::<_, anyhow::Error>((r.bytes, r.ms))
        }));
    }
    let mut bytes = 0u64;
    let mut max_ms = 1u64;
    for t in tasks {
        let (b, m) = t.await??;
        bytes += b;
        max_ms = max_ms.max(m);
    }
    Ok(bytes as f64 / (max_ms as f64 / 1000.0))
}

/// 받기 속도 (바이트/초)
pub async fn download(addr: SocketAddr, streams: usize, ms: u64, live: Arc<AtomicU64>) -> Result<f64> {
    let start = Instant::now();
    let mut tasks = Vec::new();
    for _ in 0..streams {
        let live = live.clone();
        tasks.push(tokio::spawn(async move {
            let (mut s, _) = connect(addr).await?;
            write_json(&mut s, &Req { mode: "down".into(), ms }).await?;
            let mut buf = vec![0u8; BUF];
            let mut bytes = 0u64;
            loop {
                let n = match tokio::time::timeout(Duration::from_millis(ms + 5000), s.read(&mut buf)).await {
                    Ok(Ok(n)) => n,
                    Ok(Err(_)) | Err(_) => 0, // 상대가 끝내면서 연결을 닫음
                };
                if n == 0 {
                    break;
                }
                bytes += n as u64;
                live.fetch_add(n as u64, Ordering::Relaxed);
            }
            Ok::<_, anyhow::Error>(bytes)
        }));
    }
    let mut bytes = 0u64;
    for t in tasks {
        bytes += t.await??;
    }
    Ok(bytes as f64 / start.elapsed().as_secs_f64().max(0.001))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receive;

    #[tokio::test]
    async fn measures_against_local_receiver() {
        let port = 53399;
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(receive::serve(port, tx, receive::ResumeBook::default()));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let (rtt, _) = ping(addr, 5).await.unwrap();
        assert!(rtt < 50.0);
        let live = Arc::new(AtomicU64::new(0));
        let up = upload(addr, 2, 600, live.clone()).await.unwrap();
        let down = download(addr, 2, 600, live.clone()).await.unwrap();
        assert!(up > 10e6, "up {up}");
        assert!(down > 10e6, "down {down}");
        assert!(live.load(Ordering::Relaxed) > 0);
    }
}
