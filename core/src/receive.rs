//! 받기. 앱(또는 CLI)이 요청마다 수락 여부와 저장 위치를 정한다.
//!
//! - 받는 중인 파일은 `이름.sidpart`로 쓰고, 다 받으면 원래 이름으로 바꾼다.
//! - 진행 상태는 저장 폴더의 `.sidshare/<작업ID>.json`에 기록한다. 같은 작업이
//!   다시 들어오면 이 기록을 보고 파일별로 이어받을 위치를 알려준다.
//! - 조각마다 BLAKE3 해시를 확인한다. 깨진 조각이 오면 연결을 끊고, 보내는 쪽은
//!   마지막으로 검증된 지점부터 다시 보낸다.
//! - 디스크 쓰기는 별도 스레드에서 해서 네트워크 수신과 겹쳐 진행한다.

use crate::protocol::*;
use crate::{Progress, CHUNK_SIZE};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, BufReader, BufWriter};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

/// 수락할 때 정하는 것
#[derive(Debug, Clone)]
pub struct AcceptOpts {
    pub dest: PathBuf,
    /// 이미 있는 같은 파일(이름·크기·해시 일치)은 건너뛰기
    pub skip_identical: bool,
}

pub enum Incoming {
    /// 새 전송 요청. `respond`로 수락(저장 위치) 또는 None(거절)을 보낸다.
    Request { offer: Offer, from: SocketAddr, respond: oneshot::Sender<Option<AcceptOpts>> },
    /// 이전에 수락한 작업이 다시 연결되어 묻지 않고 이어받기 시작
    Resumed { offer: Offer, dest: PathBuf },
    Progress { job_id: String, progress: Progress },
    Failed { job_id: String, error: String },
    /// 버전이 달라 받지 못함. `sender_older`: 보낸 PC가 옛 버전인지
    Incompatible { from_name: String, from: SocketAddr, sender_version: String, sender_older: bool },
}

/// 이전에 수락한 작업은 다시 묻지 않고 같은 폴더로 이어받는다.
/// 파일을 지정하면 프로그램을 다시 켜도 기억한다.
#[derive(Clone, Default)]
pub struct ResumeBook {
    map: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, PathBuf>>>,
    file: Option<PathBuf>,
}

impl ResumeBook {
    pub fn with_file(file: PathBuf) -> Self {
        let map = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { map: std::sync::Arc::new(std::sync::Mutex::new(map)), file: Some(file) }
    }
    pub fn get(&self, job: &str) -> Option<PathBuf> {
        self.map.lock().unwrap().get(job).cloned()
    }
    fn update(&self, f: impl FnOnce(&mut std::collections::HashMap<String, PathBuf>)) {
        let mut m = self.map.lock().unwrap();
        f(&mut m);
        if let Some(file) = &self.file {
            if let Some(p) = file.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::write(file, serde_json::to_vec(&*m).unwrap_or_default());
        }
    }
    pub fn insert(&self, job: &str, dest: PathBuf) {
        self.update(|m| { m.insert(job.to_string(), dest); });
    }
    pub fn remove(&self, job: &str) {
        self.update(|m| { m.remove(job); });
    }
}

/// 이 PC의 앱 버전 (버전이 다른 상대에게 알려주는 데 쓴다)
static APP_VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn set_app_version(v: &str) {
    let _ = APP_VERSION.set(v.to_string());
}

fn app_version() -> String {
    APP_VERSION.get().cloned().unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// v0.1.x(암호화 없음)가 보내려고 할 때: 요청을 읽고 "업데이트 필요"로 거절한다.
/// v0.1.x 화면에는 "상대가 거절함: …" 으로 이 안내가 보인다.
async fn reject_v1(sock: TcpStream, from: SocketAddr, ev: &mpsc::UnboundedSender<Incoming>) -> Result<()> {
    let (rd, wr) = sock.into_split();
    let mut rd = BufReader::new(rd);
    let mut wr = BufWriter::new(wr);
    let mut magic = [0u8; 8];
    rd.read_exact(&mut magic).await?;
    let offer: Offer = read_json(&mut rd).await?;
    let reason = format!("받는 PC의 SID Share가 새 버전(v{})이에요. 이 PC의 SID Share를 업데이트한 뒤 다시 보내세요", app_version());
    write_json(&mut wr, &Reply::Decline { reason }).await?;
    let _ = ev.send(Incoming::Incompatible { from_name: offer.from_name, from, sender_version: "0.1.x".into(), sender_older: true });
    Ok(())
}

pub async fn serve(port: u16, events: mpsc::UnboundedSender<Incoming>, book: ResumeBook) -> Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", port)).await.with_context(|| format!("포트 {port}를 열 수 없음"))?;
    let acceptor = crate::tls::acceptor()?;
    loop {
        let (sock, from) = listener.accept().await?;
        let ev = events.clone();
        let book = book.clone();
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            let mut job_id = String::new();
            let r = async {
                sock.set_nodelay(true)?;
                // 옛 버전(v0.1.x)인지 첫 8바이트로 확인
                let mut head = [0u8; 8];
                let n = tokio::time::timeout(Duration::from_secs(10), sock.peek(&mut head)).await.context("응답 없음")??;
                if n >= 8 && &head == MAGIC_V1 {
                    return reject_v1(sock, from, &ev).await;
                }
                let tls = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(sock)).await.context("암호화 연결 시간 초과")?.context("암호화 연결 실패")?;
                handle(tls, from, &ev, &book, &mut job_id).await
            }
            .await;
            if let Err(e) = r {
                let _ = ev.send(Incoming::Failed { job_id, error: format!("{e:#}") });
            }
        });
    }
}

#[derive(Serialize, Deserialize)]
struct JobState {
    job_id: String,
    /// 파일별로 검증 완료된 바이트 수 (`SKIP` = 완료)
    offsets: Vec<u64>,
}

fn state_path(dest: &Path, job_id: &str) -> PathBuf {
    let safe: String = job_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    dest.join(".sidshare").join(format!("{safe}.json"))
}

fn part_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".sidpart");
    PathBuf::from(s)
}

fn load_offsets(dest: &Path, offer: &Offer, paths: &[PathBuf]) -> Vec<u64> {
    let st: Option<JobState> = std::fs::read(state_path(dest, &offer.job_id))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|s: &JobState| s.offsets.len() == offer.entries.len());
    let Some(st) = st else { return vec![0; offer.entries.len()] };
    offer
        .entries
        .iter()
        .zip(paths)
        .zip(st.offsets)
        .map(|((e, p), off)| {
            let final_ok = std::fs::metadata(p).map(|m| m.len() == e.size).unwrap_or(false);
            if off == SKIP || (off >= e.size && final_ok) {
                return if final_ok { SKIP } else { 0 };
            }
            let part_len = std::fs::metadata(part_path(p)).map(|m| m.len()).unwrap_or(0);
            if part_len == 0 { 0 } else { off.min(e.size) }
        })
        .collect()
}

async fn handle<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    sock: S,
    from: SocketAddr,
    ev: &mpsc::UnboundedSender<Incoming>,
    book: &ResumeBook,
    job_id_out: &mut String,
) -> Result<()> {
    let (rd, wr) = tokio::io::split(sock);
    let mut rd = BufReader::with_capacity(1 << 20, rd);
    let mut wr = BufWriter::new(wr);

    let mut magic = [0u8; 8];
    rd.read_exact(&mut magic).await?;
    if &magic == crate::speed::MAGIC_SPEED {
        // 속도 측정: 수락을 묻지 않고 메모리 데이터만 주고받는다
        let _ = crate::speed::serve(&mut rd, &mut wr).await;
        return Ok(());
    }
    if &magic != MAGIC {
        bail!("SID Share 연결이 아님");
    }
    let offer: Offer = read_json(&mut rd).await?;
    *job_id_out = offer.job_id.clone();
    if offer.proto != crate::PROTOCOL {
        write_json(&mut wr, &Reply::Incompatible { receiver_version: app_version(), receiver_proto: crate::PROTOCOL }).await?;
        let _ = ev.send(Incoming::Incompatible {
            from_name: offer.from_name.clone(),
            from,
            sender_version: offer.app_version.clone(),
            sender_older: offer.proto < crate::PROTOCOL,
        });
        return Ok(());
    }
    let paths: Vec<PathBuf> = offer.entries.iter().map(|e| sanitize_rel_path(&e.path)).collect::<Result<_>>()?;

    let known = book.get(&offer.job_id);
    let opts = match known {
        Some(d) => {
            let _ = ev.send(Incoming::Resumed { offer: offer.clone(), dest: d.clone() });
            Some(AcceptOpts { dest: d, skip_identical: false })
        }
        None => {
            let (tx, rx) = oneshot::channel();
            let _ = ev.send(Incoming::Request { offer: offer.clone(), from, respond: tx });
            rx.await.unwrap_or(None)
        }
    };
    let Some(AcceptOpts { dest, skip_identical }) = opts else {
        write_json(&mut wr, &Reply::Decline { reason: "받는 사람이 거절함".into() }).await?;
        return Ok(());
    };
    book.insert(&offer.job_id, dest.clone());

    let abs: Vec<PathBuf> = paths.iter().map(|p| dest.join(p)).collect();
    let fresh = !state_path(&dest, &offer.job_id).exists();
    let mut offsets = load_offsets(&dest, &offer, &abs);
    let mut verify = Vec::new();
    if fresh && skip_identical {
        // 같은 이름·크기 파일이 이미 있으면 해시를 보내 보내는 쪽에서 비교하게 한다
        let cands: Vec<(usize, PathBuf)> = offer.entries.iter().zip(&abs).enumerate()
            .filter(|(_, (e, p))| std::fs::metadata(p).map(|m| m.is_file() && m.len() == e.size).unwrap_or(false))
            .map(|(i, (_, p))| (i, p.clone()))
            .collect();
        let hashed = tokio::task::spawn_blocking(move || {
            cands.into_iter().filter_map(|(i, p)| hash_file(&p).ok().map(|h| (i, h))).collect::<Vec<_>>()
        }).await?;
        for (i, h) in hashed {
            offsets[i] = SKIP;
            verify.push(Verify { index: i as u32, hash: h });
        }
    }
    write_json(&mut wr, &Reply::Accept { offsets: offsets.clone(), verify }).await?;

    let skipped: u64 = offer.entries.iter().zip(&offsets).map(|(e, &o)| if o == SKIP { e.size } else { o }).sum();
    let total = offer.total_bytes;
    let _ = ev.send(Incoming::Progress { job_id: offer.job_id.clone(), progress: Progress::Accepted { total_bytes: total, skipped_bytes: skipped } });

    // 디스크 쓰기 스레드
    let (wtx, wrx) = mpsc::channel::<WriteCmd>(4);
    let writer = {
        let st = JobState { job_id: offer.job_id.clone(), offsets };
        let sizes: Vec<u64> = offer.entries.iter().map(|e| e.size).collect();
        let dest = dest.clone();
        tokio::task::spawn_blocking(move || write_loop(wrx, dest, abs, sizes, st))
    };

    let started = Instant::now();
    let mut done = skipped;
    let mut last_report = Instant::now();
    let net = async {
        loop {
            match rd.read_u8().await? {
                TAG_FILE_START => {
                    let idx = rd.read_u32().await? as usize;
                    let off = rd.read_u64().await?;
                    if idx >= offer.entries.len() {
                        bail!("잘못된 파일 번호");
                    }
                    wtx.send(WriteCmd::Start(idx, off)).await.ok();
                }
                TAG_CHUNK => {
                    let len = rd.read_u32().await? as usize;
                    if len > CHUNK_SIZE {
                        bail!("조각 크기 오류");
                    }
                    let mut buf = vec![0u8; len];
                    rd.read_exact(&mut buf).await?;
                    let mut h = [0u8; 32];
                    rd.read_exact(&mut h).await?;
                    done += len as u64;
                    if wtx.send(WriteCmd::Chunk(buf, h)).await.is_err() {
                        bail!("쓰기 중단");
                    }
                    if last_report.elapsed() > Duration::from_millis(250) {
                        last_report = Instant::now();
                        let _ = ev.send(Incoming::Progress { job_id: offer.job_id.clone(), progress: Progress::Bytes { done, total } });
                    }
                }
                TAG_FILE_END => {
                    wtx.send(WriteCmd::End).await.ok();
                }
                TAG_JOB_END => return Ok::<_, anyhow::Error>(()),
                t => bail!("알 수 없는 데이터 ({t})"),
            }
        }
    };
    let net_res = net.await;
    drop(wtx);
    let write_res = writer.await?;

    match (net_res, write_res) {
        (Ok(()), Ok(true)) => {
            let _ = std::fs::remove_file(state_path(&dest, &offer.job_id));
            let _ = std::fs::remove_dir(dest.join(".sidshare"));
            book.remove(&offer.job_id);
            write_json(&mut wr, &Done { ok: true, message: String::new() }).await?;
            let _ = ev.send(Incoming::Progress { job_id: offer.job_id.clone(), progress: Progress::Finished { bytes: total, secs: started.elapsed().as_secs_f64() } });
            Ok(())
        }
        (Ok(()), Ok(false)) => {
            write_json(&mut wr, &Done { ok: false, message: "일부 파일이 완료되지 않음".into() }).await?;
            bail!("일부 파일이 완료되지 않음")
        }
        (_, Err(e)) => {
            let _ = write_json(&mut wr, &Done { ok: false, message: format!("{e:#}") }).await;
            Err(e)
        }
        (Err(e), _) => Err(e.context("연결 끊김 · 받은 부분은 저장됨")),
    }
}

enum WriteCmd {
    Start(usize, u64),
    Chunk(Vec<u8>, [u8; 32]),
    End,
}

/// 반환값: 모든 파일이 완료됐으면 true
fn write_loop(mut rx: mpsc::Receiver<WriteCmd>, dest: PathBuf, abs: Vec<PathBuf>, sizes: Vec<u64>, mut st: JobState) -> Result<bool> {
    let sp = state_path(&dest, &st.job_id);
    std::fs::create_dir_all(sp.parent().unwrap())?;
    let save = |st: &JobState| -> Result<()> {
        let tmp = sp.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(st)?)?;
        std::fs::rename(&tmp, &sp)?;
        Ok(())
    };
    save(&st)?;
    let mut last_save = Instant::now();
    let mut cur: Option<(usize, std::fs::File, u64)> = None;

    let result = (|| -> Result<()> {
        while let Some(cmd) = rx.blocking_recv() {
            match cmd {
                WriteCmd::Start(idx, off) => {
                    let target = &abs[idx];
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent).with_context(|| format!("폴더를 만들 수 없음: {}", parent.display()))?;
                    }
                    let part = part_path(target);
                    let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&part)
                        .with_context(|| format!("파일을 만들 수 없음: {}", part.display()))?;
                    if off == 0 {
                        f.set_len(0)?;
                        f.set_len(sizes[idx]).context("저장 공간 부족 또는 쓰기 실패")?; // 미리 공간 확보
                    }
                    f.seek(SeekFrom::Start(off))?;
                    cur = Some((idx, f, off));
                }
                WriteCmd::Chunk(buf, h) => {
                    let Some((idx, f, off)) = cur.as_mut() else { bail!("순서 오류") };
                    if blake3::hash(&buf).as_bytes() != &h {
                        bail!("조각 검증 실패 (데이터 손상) · 해당 지점부터 다시 받음");
                    }
                    f.write_all(&buf).context("디스크 쓰기 실패")?;
                    *off += buf.len() as u64;
                    st.offsets[*idx] = *off;
                    if last_save.elapsed() > Duration::from_millis(500) {
                        save(&st)?;
                        last_save = Instant::now();
                    }
                }
                WriteCmd::End => {
                    let Some((idx, f, off)) = cur.take() else { bail!("순서 오류") };
                    if off != sizes[idx] {
                        bail!("파일 크기 불일치: {}", abs[idx].display());
                    }
                    f.set_len(off)?;
                    drop(f);
                    std::fs::rename(part_path(&abs[idx]), &abs[idx])?;
                    st.offsets[idx] = SKIP;
                    if last_save.elapsed() > Duration::from_millis(500) {
                        save(&st)?;
                        last_save = Instant::now();
                    }
                }
            }
        }
        Ok(())
    })();
    save(&st)?;
    result?;
    Ok(st.offsets.iter().all(|&o| o == SKIP))
}
