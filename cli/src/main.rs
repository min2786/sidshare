//! SID Share 명령줄 도구 (0단계: 엔진 검증용)
//!
//!   sidshare peers                      주변 기기 찾기
//!   sidshare listen --dir D:\받기        받기 대기 (요청이 오면 자동 수락)
//!   sidshare send <이름|IP:포트> <파일·폴더>…

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use sidshare_core::{discovery, receive, scan, send, sequence, Progress, DEFAULT_PORT, DISCOVERY_PORT};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Parser)]
#[command(name = "sidshare", version, about = "SID Share — 사내 대용량 파일 전송")]
struct Cli {
    /// 이 기기 이름 (기본: PC 이름)
    #[arg(long, global = true)]
    name: Option<String>,
    #[arg(long, global = true, default_value_t = DEFAULT_PORT)]
    port: u16,
    #[arg(long, global = true, default_value_t = DISCOVERY_PORT)]
    discovery_port: u16,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 주변 기기 목록
    Peers,
    /// 받기 대기
    Listen {
        /// 저장 폴더
        #[arg(long)]
        dir: PathBuf,
    },
    /// 보내기
    Send {
        /// 받는 기기 이름 또는 IP:포트
        to: String,
        paths: Vec<PathBuf>,
        /// 이어받기 테스트용 작업 ID (기본: 새로 생성)
        #[arg(long)]
        job_id: Option<String>,
    },
}

fn fmt_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 { format!("{:.1} GB", b / 1e9) } else if b >= 1e6 { format!("{:.1} MB", b / 1e6) } else { format!("{:.0} KB", b / 1e3) }
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::init();
    let cli = Cli::parse();
    let name = cli.name.clone().unwrap_or_else(sidshare_core::this_device_name);
    let id = uuid::Uuid::new_v4().to_string();

    match cli.cmd {
        Cmd::Peers => {
            let t = discovery::start(discovery::announce_for(&id, &name, cli.port, env!("CARGO_PKG_VERSION")), cli.discovery_port, Ipv4Addr::UNSPECIFIED).await?;
            println!("주변 기기를 찾는 중… (3초)");
            tokio::time::sleep(Duration::from_secs(3)).await;
            let peers = t.list();
            if peers.is_empty() {
                println!("찾은 기기 없음. 방화벽이나 공유기 설정을 확인하세요.");
            }
            for p in peers {
                println!("{:<24} {:<8} {:<22} v{}{}", p.name, p.os, p.addr, p.ver, if p.compatible() { "" } else { "  (버전 달라 전송 불가)" });
            }
        }
        Cmd::Listen { dir } => {
            std::fs::create_dir_all(&dir)?;
            let _t = discovery::start(discovery::announce_for(&id, &name, cli.port, env!("CARGO_PKG_VERSION")), cli.discovery_port, Ipv4Addr::UNSPECIFIED).await?;
            let (tx, mut rx) = mpsc::unbounded_channel();
            let port = cli.port;
            tokio::spawn(async move {
                if let Err(e) = receive::serve(port, tx, receive::ResumeBook::default()).await {
                    eprintln!("받기 서버 오류: {e:#}");
                    std::process::exit(1);
                }
            });
            println!("'{name}' 받기 대기 중 · 포트 {port} · 저장 위치 {}", dir.display());
            while let Some(ev) = rx.recv().await {
                match ev {
                    receive::Incoming::Request { offer, from, respond, .. } => {
                        let files: Vec<(String, u64)> = offer.entries.iter().map(|e| (e.path.clone(), e.size)).collect();
                        println!("\n요청: {} ({}) · {}개 파일 · {}", offer.from_name, from.ip(), offer.entries.len(), fmt_bytes(offer.total_bytes));
                        print_groups(&files);
                        let _ = respond.send(Some(receive::AcceptOpts { dest: dir.clone(), skip_identical: true }));
                    }
                    receive::Incoming::Progress { progress, .. } => print_progress(&progress),
                    receive::Incoming::Failed { error, .. } => println!("\n중단: {error}"),
                    receive::Incoming::Resumed { offer, .. } => println!("\n이어받기: {}", offer.from_name),
                    receive::Incoming::Incompatible { from_name, sender_version, .. } => println!("\n버전이 달라 거절: {from_name} (v{sender_version})"),
                }
            }
        }
        Cmd::Send { to, paths, job_id } => {
            if paths.is_empty() {
                bail!("보낼 파일이나 폴더를 지정하세요");
            }
            let addr: SocketAddr = match to.parse() {
                Ok(a) => a,
                Err(_) => {
                    let t = discovery::start(discovery::announce_for(&id, &name, cli.port, env!("CARGO_PKG_VERSION")), cli.discovery_port, Ipv4Addr::UNSPECIFIED).await?;
                    let mut found = None;
                    for _ in 0..12 {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        if let Some(p) = t.find(&to) { found = Some(p.addr); break; }
                    }
                    found.ok_or_else(|| anyhow::anyhow!("'{to}' 기기를 찾을 수 없음"))?
                }
            };
            let items = scan::scan(&paths)?;
            let files: Vec<(String, u64)> = items.iter().map(|i| (i.entry.path.clone(), i.entry.size)).collect();
            println!("보낼 항목 · {}개 파일 · {}", items.len(), fmt_bytes(files.iter().map(|f| f.1).sum()));
            print_groups(&files);
            let job = send::SendJob {
                app_version: env!("CARGO_PKG_VERSION").into(),
                job_id: job_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                from_id: id,
                from_name: name,
                items,
            };
            let (tx, mut rx) = mpsc::unbounded_channel();
            let printer = tokio::spawn(async move { while let Some(p) = rx.recv().await { print_progress(&p) } });
            let r = send::send_with_retry(addr, &job, tx, 0).await;
            printer.await?;
            r?;
        }
    }
    Ok(())
}

fn print_groups(files: &[(String, u64)]) {
    for g in sequence::group(files, 3).iter().take(20) {
        match g {
            sequence::Group::Sequence(s) => {
                let miss = if s.missing.is_empty() { String::new() } else {
                    format!(" · 누락 {}프레임 {:?}", s.missing_count(), s.missing)
                };
                let dir = if s.dir.is_empty() { String::new() } else { format!("{}/", s.dir) };
                println!("  [시퀀스] {dir}{} · {}프레임 · {}{miss}", s.label(), s.count, fmt_bytes(s.bytes));
            }
            sequence::Group::File { path, bytes } => println!("  {path} · {}", fmt_bytes(*bytes)),
        }
    }
}

fn print_progress(p: &Progress) {
    use std::io::Write;
    match p {
        Progress::Accepted { total_bytes, skipped_bytes } if *skipped_bytes > 0 => {
            println!("이어받기: {} / {} 이미 받음", fmt_bytes(*skipped_bytes), fmt_bytes(*total_bytes))
        }
        Progress::Accepted { .. } => println!("수락됨 · 전송 시작"),
        Progress::Bytes { done, total } => {
            print!("\r  {:>5.1}%  {} / {}   ", *done as f64 * 100.0 / (*total).max(1) as f64, fmt_bytes(*done), fmt_bytes(*total));
            let _ = std::io::stdout().flush();
        }
        Progress::FileDone { .. } => {}
        Progress::Retrying { attempt, wait_secs, reason } => println!("\n연결 끊김 ({reason}) · {wait_secs}초 후 다시 시도 ({attempt}회)"),
        Progress::Finished { bytes, secs } => println!("\n완료 · {} · {:.1}초 · 평균 {:.0} MB/s", fmt_bytes(*bytes), secs, *bytes as f64 / 1e6 / secs.max(0.001)),
    }
}
