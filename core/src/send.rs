//! 보내기. 디스크 읽기·해시 계산(별도 스레드)과 네트워크 전송을 겹쳐서 진행하고,
//! 연결이 끊기면 같은 작업 ID로 다시 접속해 받는 쪽이 알려준 지점부터 이어 보낸다.

use crate::protocol::*;
use crate::scan::ScanItem;
use crate::{Progress, CHUNK_SIZE};
use anyhow::{bail, Context, Result};
use std::io::{Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader, BufWriter};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub struct SendJob {
    /// 보내는 쪽 앱 버전
    pub app_version: String,
    pub job_id: String,
    pub from_id: String,
    pub from_name: String,
    pub items: Vec<ScanItem>,
}

/// 받는 쪽이 거절한 경우 등 다시 시도해도 소용없는 오류
#[derive(Debug)]
pub struct Fatal(pub String);
impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Fatal {}

/// 전송 프로토콜 버전이 달라 주고받을 수 없음 (다시 시도해도 소용없음)
#[derive(Debug, Clone)]
pub struct Incompatible {
    /// 상대 앱 버전 (모르면 None)
    pub peer_version: Option<String>,
    /// true: 상대가 옛 버전 / false: 이 PC가 옛 버전
    pub peer_older: bool,
}
impl std::fmt::Display for Incompatible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.peer_version.as_deref().map(|v| format!("v{v}")).unwrap_or_else(|| "옛 버전".into());
        if self.peer_older {
            write!(f, "상대 PC의 SID Share({v})와 버전이 달라 주고받을 수 없어요 · 상대 PC에서 업데이트해야 해요")
        } else {
            write!(f, "이 PC의 SID Share가 옛 버전이라 주고받을 수 없어요 (상대 {v}) · 업데이트한 뒤 다시 보내세요")
        }
    }
}
impl std::error::Error for Incompatible {}

/// 암호화 연결(TLS) 단계에서 실패: 상대가 옛 버전(암호화 없음)일 가능성
#[derive(Debug)]
struct HandshakeFailed(String);
impl std::fmt::Display for HandshakeFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "암호화 연결 실패: {}", self.0)
    }
}
impl std::error::Error for HandshakeFailed {}

/// 끊기면 자동 재시도 (`max_attempts` = 0이면 무제한)
pub async fn send_with_retry(
    addr: SocketAddr,
    job: &SendJob,
    progress: mpsc::UnboundedSender<Progress>,
    max_attempts: u32,
) -> Result<()> {
    let start = Instant::now();
    let mut attempt = 0u32;
    let mut handshake_fails = 0u32;
    loop {
        attempt += 1;
        match send_once(addr, job, &progress).await {
            Ok(bytes) => {
                let _ = progress.send(Progress::Finished { bytes, secs: start.elapsed().as_secs_f64() });
                return Ok(());
            }
            Err(e) if e.downcast_ref::<Fatal>().is_some() || e.downcast_ref::<Incompatible>().is_some() => return Err(e),
            Err(e) => {
                // 연결은 되는데 암호화 연결만 두 번 연속 실패 → 상대가 옛 버전(v0.1.x)
                if e.downcast_ref::<HandshakeFailed>().is_some() {
                    handshake_fails += 1;
                    if handshake_fails >= 2 {
                        return Err(Incompatible { peer_version: None, peer_older: true }.into());
                    }
                } else {
                    handshake_fails = 0;
                }
                if max_attempts != 0 && attempt >= max_attempts {
                    return Err(e);
                }
                let wait = [2u64, 4, 8, 15, 30][(attempt as usize - 1).min(4)];
                let _ = progress.send(Progress::Retrying { attempt, wait_secs: wait, reason: format!("{e:#}") });
                tokio::time::sleep(Duration::from_secs(wait)).await;
            }
        }
    }
}

enum Msg {
    Start(u32, u64),
    Chunk(Vec<u8>, [u8; 32]),
    End,
}

async fn send_once(addr: SocketAddr, job: &SendJob, progress: &mpsc::UnboundedSender<Progress>) -> Result<u64> {
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr))
        .await
        .context("연결 시간 초과")??;
    stream.set_nodelay(true)?;
    let tls = match tokio::time::timeout(Duration::from_secs(10), crate::tls::connector()?.connect(crate::tls::server_name(), stream)).await {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return Err(HandshakeFailed(e.to_string()).into()),
        Err(_) => bail!("암호화 연결 시간 초과"),
    };
    let (rd, wr) = tokio::io::split(tls);
    let mut rd = BufReader::new(rd);
    let mut wr = BufWriter::with_capacity(1 << 20, wr);

    wr.write_all(MAGIC).await?;
    let entries: Vec<Entry> = job.items.iter().map(|i| i.entry.clone()).collect();
    let total: u64 = entries.iter().map(|e| e.size).sum();
    write_json(
        &mut wr,
        &Offer {
            job_id: job.job_id.clone(),
            from_id: job.from_id.clone(),
            from_name: job.from_name.clone(),
            entries,
            total_bytes: total,
            app_version: job.app_version.clone(),
            proto: crate::PROTOCOL,
        },
    )
    .await?;

    let (mut offsets, verify) = match read_json::<_, Reply>(&mut rd).await? {
        Reply::Accept { offsets, verify } => (offsets, verify),
        Reply::Decline { reason } => return Err(Fatal(format!("상대가 거절함: {reason}")).into()),
        Reply::Incompatible { receiver_version, receiver_proto } => {
            return Err(Incompatible { peer_version: Some(receiver_version), peer_older: receiver_proto < crate::PROTOCOL }.into())
        }
    };
    if offsets.len() != job.items.len() {
        bail!("받는 쪽 응답 형식 오류");
    }
    // 받는 쪽에 이미 있는 같은 이름·크기 파일: 해시가 같으면 건너뛰고 다르면 처음부터
    if !verify.is_empty() {
        let paths: Vec<(usize, std::path::PathBuf, String)> = verify
            .into_iter()
            .filter(|v| (v.index as usize) < job.items.len())
            .map(|v| (v.index as usize, job.items[v.index as usize].abs.clone(), v.hash))
            .collect();
        let differ = tokio::task::spawn_blocking(move || {
            paths.into_iter().filter(|(_, p, h)| hash_file(p).map(|x| &x != h).unwrap_or(true)).map(|(i, _, _)| i).collect::<Vec<_>>()
        })
        .await?;
        for i in differ {
            offsets[i] = 0;
        }
    }
    let mut done: u64 = job
        .items
        .iter()
        .zip(&offsets)
        .map(|(i, &o)| if o == SKIP { i.entry.size } else { o.min(i.entry.size) })
        .sum();
    let _ = progress.send(Progress::Accepted { total_bytes: total, skipped_bytes: done });

    // 읽기 스레드: 파일 읽기 + 조각 해시. 채널 깊이 4 → 메모리 최대 약 16MB
    let (tx, mut rx) = mpsc::channel::<Result<Msg>>(4);
    let plan: Vec<(u32, std::path::PathBuf, u64)> = job
        .items
        .iter()
        .zip(&offsets)
        .enumerate()
        .filter(|(_, (_, &o))| o != SKIP)
        .map(|(i, (it, &o))| (i as u32, it.abs.clone(), o))
        .collect();
    let reader = tokio::task::spawn_blocking(move || {
        let run = || -> Result<()> {
            for (idx, path, offset) in plan {
                let mut f = std::fs::File::open(&path).with_context(|| format!("열 수 없음: {}", path.display()))?;
                f.seek(SeekFrom::Start(offset))?;
                if tx.blocking_send(Ok(Msg::Start(idx, offset))).is_err() {
                    return Ok(());
                }
                loop {
                    let mut buf = vec![0u8; CHUNK_SIZE];
                    let n = read_full(&mut f, &mut buf)?;
                    if n == 0 {
                        break;
                    }
                    buf.truncate(n);
                    let h = *blake3::hash(&buf).as_bytes();
                    if tx.blocking_send(Ok(Msg::Chunk(buf, h))).is_err() {
                        return Ok(());
                    }
                }
                if tx.blocking_send(Ok(Msg::End)).is_err() {
                    return Ok(());
                }
            }
            Ok(())
        };
        if let Err(e) = run() {
            let _ = tx.blocking_send(Err(e));
        }
    });

    let mut last_report = Instant::now();
    let mut cur: Option<u32> = None;
    while let Some(m) = rx.recv().await {
        match m? {
            Msg::Start(idx, off) => {
                cur = Some(idx);
                wr.write_u8(TAG_FILE_START).await?;
                wr.write_u32(idx).await?;
                wr.write_u64(off).await?;
            }
            Msg::Chunk(buf, h) => {
                wr.write_u8(TAG_CHUNK).await?;
                wr.write_u32(buf.len() as u32).await?;
                wr.write_all(&buf).await?;
                wr.write_all(&h).await?;
                done += buf.len() as u64;
                if last_report.elapsed() > Duration::from_millis(250) {
                    last_report = Instant::now();
                    let _ = progress.send(Progress::Bytes { done, total });
                }
            }
            Msg::End => {
                wr.write_u8(TAG_FILE_END).await?;
                if let Some(i) = cur.take() {
                    let _ = progress.send(Progress::FileDone { index: i as usize, path: job.items[i as usize].entry.path.clone() });
                }
            }
        }
    }
    reader.await?;
    wr.write_u8(TAG_JOB_END).await?;
    wr.flush().await?;
    let _ = progress.send(Progress::Bytes { done, total });

    let d: Done = read_json(&mut rd).await.context("완료 확인을 받지 못함")?;
    if !d.ok {
        bail!("받는 쪽 오류: {}", d.message);
    }
    Ok(total)
}

fn read_full(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}
