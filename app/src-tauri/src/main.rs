#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! SID Share 앱: 전송 엔진(sidshare-core) + 트레이 + 알림 + 화면(ui/)

use serde::{Deserialize, Serialize};
use sidshare_core::{discovery, protocol::Offer, receive, scan, send, sequence, Progress, DEFAULT_PORT, DISCOVERY_PORT};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use tokio::sync::{mpsc, oneshot};

// ───────────────────────── 설정 ─────────────────────────

#[derive(Serialize, Deserialize, Default, Clone)]
struct Config {
    id: String,
    name: String,
    recent_dirs: Vec<String>,
    /// 보낸 사람 ID → 기억한 저장 위치
    remember: HashMap<String, String>,
    manual_peers: Vec<ManualPeer>,
}

#[derive(Serialize, Deserialize, Clone)]
struct ManualPeer {
    name: String,
    addr: String,
}

// ───────────────────────── 화면에 보내는 데이터 ─────────────────────────

#[derive(Serialize, Clone)]
struct JobView {
    id: String,
    kind: &'static str, // "send" | "recv"
    peer: String,
    title: String,
    files: usize,
    total: u64,
    done: u64,
    speed: f64,
    /// asking | connecting | running | retrying | paused | interrupted | done | declined | failed
    state: &'static str,
    message: String,
    dest: Option<String>,
    warn: Option<String>,
    #[serde(skip)]
    notified_problem: bool,
}

#[derive(Serialize, Clone)]
struct GroupView {
    tag: &'static str, // SEQ | DIR | FILE
    label: String,
    detail: String,
    bytes: u64,
    warn: Option<String>,
}

#[derive(Serialize, Clone)]
struct RequestView {
    id: String,
    from_name: String,
    from_id: String,
    from_ip: String,
    files: usize,
    total: u64,
    groups: Vec<GroupView>,
    suggested: Option<String>,
}

#[derive(Serialize)]
struct PeerView {
    id: String,
    name: String,
    os: String,
    addr: String,
    manual: bool,
}

#[derive(Serialize)]
struct DirView {
    path: String,
    free: Option<u64>,
}

#[derive(Serialize)]
struct Snapshot {
    me: MeView,
    peers: Vec<PeerView>,
    jobs: Vec<JobView>,
    requests: Vec<RequestView>,
    recent_dirs: Vec<DirView>,
    staged: Vec<String>,
    listen_error: Option<String>,
}

#[derive(Serialize)]
struct MeView {
    name: String,
    ip: String,
    port: u16,
    version: String,
}

// ───────────────────────── 앱 상태 ─────────────────────────

struct SendCtl {
    job: Arc<send::SendJob>,
    addr: SocketAddr,
    handle: Option<tauri::async_runtime::JoinHandle<()>>,
}

struct Inner {
    cfg: Config,
    jobs: Vec<JobView>,
    sends: HashMap<String, SendCtl>,
    requests: Vec<(RequestView, oneshot::Sender<Option<PathBuf>>)>,
    staged: Vec<String>,
    listen_error: Option<String>,
}

struct AppState {
    inner: Mutex<Inner>,
    cfg_path: PathBuf,
    peers: discovery::PeerTable,
}

impl AppState {
    fn save_cfg(&self, cfg: &Config) {
        if let Some(p) = self.cfg_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let _ = std::fs::write(&self.cfg_path, serde_json::to_vec_pretty(cfg).unwrap_or_default());
    }
    fn with_job(&self, id: &str, f: impl FnOnce(&mut JobView)) {
        let mut g = self.inner.lock().unwrap();
        if let Some(j) = g.jobs.iter_mut().find(|j| j.id == id) {
            f(j);
        }
    }
}

fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn fmt_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 { format!("{:.1} GB", b / 1e9) } else if b >= 1e6 { format!("{:.1} MB", b / 1e6) } else { format!("{:.0} KB", b / 1e3) }
}

fn fmt_secs(s: f64) -> String {
    let s = s.round() as u64;
    if s >= 60 { format!("{}분 {}초", s / 60, s % 60) } else { format!("{}초", s) }
}

/// 파일 목록을 화면용 묶음으로: 시퀀스는 한 줄, 나머지는 최상위 폴더별 한 줄
fn summarize(files: &[(String, u64)]) -> (Vec<GroupView>, String, Option<String>) {
    let mut out = Vec::new();
    let mut dirs: Vec<(String, usize, u64)> = Vec::new();
    let mut warns = Vec::new();
    for g in sequence::group(files, 3) {
        match g {
            sequence::Group::Sequence(s) => {
                let warn = if s.missing.is_empty() {
                    None
                } else {
                    let ranges: Vec<String> = s.missing.iter().take(3)
                        .map(|(a, b)| if a == b { format!("{a:0w$}", w = s.pad) } else { format!("{a:0w$}–{b:0w$}", w = s.pad) })
                        .collect();
                    let w = format!("{}프레임 중 {} 누락 ({}프레임)", s.count as u64 + s.missing_count(), ranges.join(", "), s.missing_count());
                    warns.push(format!("{} {}", s.label(), w));
                    Some(w)
                };
                out.push(GroupView {
                    tag: "SEQ",
                    label: s.label(),
                    detail: format!("{}프레임{}", s.count, if s.dir.is_empty() { String::new() } else { format!(" · {}", s.dir) }),
                    bytes: s.bytes,
                    warn,
                });
            }
            sequence::Group::File { path, bytes } => match path.split_once('/') {
                Some((top, _)) => match dirs.iter_mut().find(|d| d.0 == top) {
                    Some(d) => { d.1 += 1; d.2 += bytes; }
                    None => dirs.push((top.to_string(), 1, bytes)),
                },
                None => out.push(GroupView { tag: "FILE", label: path, detail: "파일".into(), bytes, warn: None }),
            },
        }
    }
    for (name, n, b) in dirs {
        out.push(GroupView { tag: "DIR", label: format!("{name} 폴더"), detail: format!("{n}개 파일 · 폴더 구조 그대로"), bytes: b, warn: None });
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    let title = match out.len() {
        0 => "(빈 항목)".into(),
        1 => out[0].label.clone(),
        n => format!("{} 외 {}개", out[0].label, n - 1),
    };
    let warn = if warns.is_empty() { None } else { Some(warns.join(" / ")) };
    (out, title, warn)
}

// ───────────────────────── 보내기 ─────────────────────────

fn start_send(app: AppHandle, id: String) {
    let st = app.state::<Arc<AppState>>().inner().clone();
    let (job, addr) = {
        let g = st.inner.lock().unwrap();
        let Some(c) = g.sends.get(&id) else { return };
        (c.job.clone(), c.addr)
    };
    st.with_job(&id, |j| { j.state = "connecting"; j.message = "연결 중".into(); j.speed = 0.0; });

    let (tx, mut rx) = mpsc::unbounded_channel::<Progress>();
    // 진행 상황 → 화면 상태
    {
        let st = st.clone();
        let app = app.clone();
        let id = id.clone();
        tauri::async_runtime::spawn(async move {
            let mut last = (Instant::now(), 0u64);
            while let Some(p) = rx.recv().await {
                match p {
                    Progress::Accepted { skipped_bytes, .. } => st.with_job(&id, |j| {
                        j.state = "running";
                        j.done = skipped_bytes;
                        j.message = if skipped_bytes > 0 { format!("{}부터 이어서 보내는 중", fmt_bytes(skipped_bytes)) } else { String::new() };
                        last = (Instant::now(), skipped_bytes);
                    }),
                    Progress::Bytes { done, .. } => st.with_job(&id, |j| {
                        let dt = last.0.elapsed().as_secs_f64();
                        if dt > 0.2 {
                            let inst = (done.saturating_sub(last.1)) as f64 / dt;
                            j.speed = if j.speed == 0.0 { inst } else { j.speed * 0.7 + inst * 0.3 };
                            last = (Instant::now(), done);
                        }
                        j.done = done;
                        j.state = "running";
                    }),
                    Progress::Retrying { wait_secs, .. } => {
                        let mut first = false;
                        let mut name = String::new();
                        st.with_job(&id, |j| {
                            j.state = "retrying";
                            j.speed = 0.0;
                            j.message = format!("연결 끊김 · {wait_secs}초 후 다시 시도 (다시 연결되면 자동 재개)");
                            first = !j.notified_problem;
                            j.notified_problem = true;
                            name = j.title.clone();
                        });
                        if first {
                            notify(&app, "연결이 끊겨 잠시 멈췄어요", &format!("{name} · 다시 연결되면 이어서 보냅니다"));
                        }
                    }
                    Progress::Finished { bytes, secs } => {
                        let mut t = String::new();
                        st.with_job(&id, |j| {
                            j.state = "done";
                            j.done = j.total;
                            j.speed = 0.0;
                            j.message = format!("{} · 평균 {:.0} MB/s · 검증 완료", fmt_secs(secs), bytes as f64 / 1e6 / secs.max(0.001));
                            t = format!("{} 님에게 전송 완료", j.peer);
                            j.notified_problem = false;
                        });
                        let body = st.inner.lock().unwrap().jobs.iter().find(|j| j.id == id).map(|j| format!("{} · {}", j.title, j.message)).unwrap_or_default();
                        notify(&app, &t, &body);
                    }
                    Progress::FileDone { .. } => {}
                }
            }
        });
    }

    let st2 = st.clone();
    let app2 = app.clone();
    let id2 = id.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let r = send::send_with_retry(addr, &job, tx, 0).await;
        if let Err(e) = r {
            let declined = e.downcast_ref::<send::Fatal>().is_some();
            let msg = format!("{e:#}");
            let mut title = String::new();
            st2.with_job(&id2, |j| {
                j.state = if declined { "declined" } else { "failed" };
                j.speed = 0.0;
                j.message = msg.clone();
                title = j.title.clone();
            });
            notify(&app2, if declined { "전송이 거절됐어요" } else { "전송 실패" }, &format!("{title} · {msg}"));
        }
    });
    let mut g = st.inner.lock().unwrap();
    if let Some(c) = g.sends.get_mut(&id) {
        c.handle = Some(handle);
    }
}

// ───────────────────────── 명령 (화면 → 앱) ─────────────────────────

#[tauri::command]
fn get_state(st: State<Arc<AppState>>) -> Snapshot {
    let peers_live = st.peers.list();
    let mut g = st.inner.lock().unwrap();
    let staged = std::mem::take(&mut g.staged);
    let mut peers: Vec<PeerView> = peers_live
        .into_iter()
        .map(|p| PeerView { id: p.id, name: p.name, os: p.os, addr: p.addr.to_string(), manual: false })
        .collect();
    for m in &g.cfg.manual_peers {
        if !peers.iter().any(|p| p.addr == m.addr) {
            peers.push(PeerView { id: format!("manual:{}", m.addr), name: m.name.clone(), os: "manual".into(), addr: m.addr.clone(), manual: true });
        }
    }
    Snapshot {
        me: MeView {
            name: g.cfg.name.clone(),
            ip: local_ip_address::local_ip().map(|i| i.to_string()).unwrap_or_else(|_| "-".into()),
            port: DEFAULT_PORT,
            version: env!("CARGO_PKG_VERSION").into(),
        },
        peers,
        jobs: g.jobs.iter().rev().cloned().collect(),
        requests: g.requests.iter().map(|r| r.0.clone()).collect(),
        recent_dirs: g.cfg.recent_dirs.iter().map(|d| DirView { path: d.clone(), free: fs2::available_space(d).ok() }).collect(),
        staged,
        listen_error: g.listen_error.clone(),
    }
}

#[tauri::command]
async fn send_paths(app: AppHandle, peer_name: String, peer_addr: String, paths: Vec<String>) -> Result<String, String> {
    let st = app.state::<Arc<AppState>>().inner().clone();
    let addr: SocketAddr = peer_addr.parse().map_err(|_| "받는 기기 주소가 올바르지 않아요".to_string())?;
    let inputs: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let items = tauri::async_runtime::spawn_blocking(move || scan::scan(&inputs))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))?;
    if items.is_empty() {
        return Err("보낼 파일이 없어요 (빈 폴더)".into());
    }
    let files: Vec<(String, u64)> = items.iter().map(|i| (i.entry.path.clone(), i.entry.size)).collect();
    let (_, title, warn) = summarize(&files);
    let id = uuid::Uuid::new_v4().to_string();
    let (me_id, me_name) = {
        let g = st.inner.lock().unwrap();
        (g.cfg.id.clone(), g.cfg.name.clone())
    };
    let job = send::SendJob { job_id: id.clone(), from_id: me_id, from_name: me_name, items };
    {
        let mut g = st.inner.lock().unwrap();
        g.jobs.push(JobView {
            id: id.clone(),
            kind: "send",
            peer: peer_name,
            title,
            files: files.len(),
            total: files.iter().map(|f| f.1).sum(),
            done: 0,
            speed: 0.0,
            state: "connecting",
            message: "상대가 수락하기를 기다리는 중".into(),
            dest: None,
            warn,
            notified_problem: false,
        });
        g.sends.insert(id.clone(), SendCtl { job: Arc::new(job), addr, handle: None });
    }
    start_send(app, id.clone());
    Ok(id)
}

#[tauri::command]
fn pause_job(app: AppHandle, id: String) {
    let st = app.state::<Arc<AppState>>();
    let h = st.inner.lock().unwrap().sends.get_mut(&id).and_then(|c| c.handle.take());
    if let Some(h) = h {
        h.abort();
    }
    st.with_job(&id, |j| { j.state = "paused"; j.speed = 0.0; j.message = "일시정지됨 · 받은 부분은 상대 PC에 저장돼 있어요".into(); });
}

#[tauri::command]
fn resume_job(app: AppHandle, id: String) {
    start_send(app, id);
}

#[tauri::command]
fn remove_job(app: AppHandle, id: String) {
    let st = app.state::<Arc<AppState>>();
    let mut g = st.inner.lock().unwrap();
    if let Some(mut c) = g.sends.remove(&id) {
        if let Some(h) = c.handle.take() {
            h.abort();
        }
    }
    g.jobs.retain(|j| j.id != id);
}

#[tauri::command]
fn respond(app: AppHandle, id: String, dir: Option<String>, remember: bool) -> Result<(), String> {
    let st = app.state::<Arc<AppState>>();
    let mut g = st.inner.lock().unwrap();
    let Some(pos) = g.requests.iter().position(|r| r.0.id == id) else { return Err("이미 처리된 요청이에요".into()) };
    let (req, tx) = g.requests.remove(pos);
    match dir {
        Some(d) => {
            std::fs::create_dir_all(&d).map_err(|e| format!("폴더를 만들 수 없어요: {e}"))?;
            g.cfg.recent_dirs.retain(|x| x != &d);
            g.cfg.recent_dirs.insert(0, d.clone());
            g.cfg.recent_dirs.truncate(6);
            if remember {
                g.cfg.remember.insert(req.from_id.clone(), d.clone());
            }
            let cfg = g.cfg.clone();
            if let Some(j) = g.jobs.iter_mut().find(|j| j.id == id) {
                j.state = "running";
                j.message = String::new();
                j.dest = Some(d.clone());
            }
            drop(g);
            st.save_cfg(&cfg);
            let _ = tx.send(Some(PathBuf::from(d)));
        }
        None => {
            if let Some(j) = g.jobs.iter_mut().find(|j| j.id == id) {
                j.state = "declined";
                j.message = "거절함".into();
            }
            let _ = tx.send(None);
        }
    }
    Ok(())
}

#[tauri::command]
fn reveal(app: AppHandle, path: String) {
    let _ = app.opener().reveal_item_in_dir(&path).or_else(|_| app.opener().open_path(&path, None::<&str>));
}

#[tauri::command]
fn set_name(app: AppHandle, name: String) {
    let st = app.state::<Arc<AppState>>();
    let cfg = {
        let mut g = st.inner.lock().unwrap();
        g.cfg.name = name.trim().chars().take(40).collect();
        g.cfg.clone()
    };
    st.save_cfg(&cfg);
}

#[tauri::command]
fn add_manual_peer(app: AppHandle, name: String, addr: String) -> Result<(), String> {
    let addr = if addr.contains(':') { addr } else { format!("{addr}:{DEFAULT_PORT}") };
    addr.parse::<SocketAddr>().map_err(|_| "IP 주소 형식이 올바르지 않아요 (예: 192.168.0.31)".to_string())?;
    let st = app.state::<Arc<AppState>>();
    let cfg = {
        let mut g = st.inner.lock().unwrap();
        g.cfg.manual_peers.retain(|p| p.addr != addr);
        g.cfg.manual_peers.push(ManualPeer { name: if name.trim().is_empty() { addr.clone() } else { name }, addr });
        g.cfg.clone()
    };
    st.save_cfg(&cfg);
    Ok(())
}

#[tauri::command]
fn free_space(path: String) -> Option<u64> {
    fs2::available_space(&path).ok()
}

// ───────────────────────── 받기 ─────────────────────────

fn handle_incoming(app: AppHandle, mut rx: mpsc::UnboundedReceiver<receive::Incoming>) {
    let st = app.state::<Arc<AppState>>().inner().clone();
    tauri::async_runtime::spawn(async move {
        let mut speed_marks: HashMap<String, (Instant, u64)> = HashMap::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                receive::Incoming::Request { offer, from, respond } => {
                    let view = request_view(&st, &offer, from);
                    {
                        let mut g = st.inner.lock().unwrap();
                        g.jobs.retain(|j| j.id != offer.job_id);
                        g.jobs.push(JobView {
                            id: offer.job_id.clone(),
                            kind: "recv",
                            peer: offer.from_name.clone(),
                            title: view.groups.first().map(|_| summarize(&offer.entries.iter().map(|e| (e.path.clone(), e.size)).collect::<Vec<_>>()).1).unwrap_or_default(),
                            files: offer.entries.len(),
                            total: offer.total_bytes,
                            done: 0,
                            speed: 0.0,
                            state: "asking",
                            message: "수락을 기다리는 중".into(),
                            dest: None,
                            warn: view.groups.iter().find_map(|g| g.warn.clone()),
                            notified_problem: false,
                        });
                        g.requests.push((view, respond));
                    }
                    notify(&app, &format!("{} 님의 전송 요청", offer.from_name), &format!("{}개 파일 · {}", offer.entries.len(), fmt_bytes(offer.total_bytes)));
                    show_main(&app);
                }
                receive::Incoming::Resumed { offer, dest } => {
                    let mut g = st.inner.lock().unwrap();
                    if !g.jobs.iter().any(|j| j.id == offer.job_id) {
                        let files: Vec<(String, u64)> = offer.entries.iter().map(|e| (e.path.clone(), e.size)).collect();
                        let (_, title, warn) = summarize(&files);
                        g.jobs.push(JobView {
                            id: offer.job_id.clone(), kind: "recv", peer: offer.from_name.clone(), title, files: files.len(),
                            total: offer.total_bytes, done: 0, speed: 0.0, state: "running", message: String::new(),
                            dest: Some(dest.to_string_lossy().into_owned()), warn, notified_problem: false,
                        });
                    }
                    if let Some(j) = g.jobs.iter_mut().find(|j| j.id == offer.job_id) {
                        j.state = "running";
                        j.message = "다시 연결됨 · 이어서 받는 중".into();
                        j.notified_problem = false;
                    }
                }
                receive::Incoming::Progress { job_id, progress } => match progress {
                    Progress::Accepted { skipped_bytes, .. } => {
                        speed_marks.insert(job_id.clone(), (Instant::now(), skipped_bytes));
                        st.with_job(&job_id, |j| {
                            j.done = skipped_bytes;
                            if skipped_bytes > 0 {
                                j.message = format!("{}부터 이어서 받는 중", fmt_bytes(skipped_bytes));
                            }
                        });
                    }
                    Progress::Bytes { done, .. } => {
                        let mark = speed_marks.entry(job_id.clone()).or_insert((Instant::now(), done));
                        let dt = mark.0.elapsed().as_secs_f64();
                        let mut inst = None;
                        if dt > 0.2 {
                            inst = Some(done.saturating_sub(mark.1) as f64 / dt);
                            *mark = (Instant::now(), done);
                        }
                        st.with_job(&job_id, |j| {
                            if let Some(i) = inst {
                                j.speed = if j.speed == 0.0 { i } else { j.speed * 0.7 + i * 0.3 };
                            }
                            j.done = done;
                            j.state = "running";
                        });
                    }
                    Progress::Finished { bytes, secs } => {
                        speed_marks.remove(&job_id);
                        let mut info = (String::new(), String::new());
                        st.with_job(&job_id, |j| {
                            j.state = "done";
                            j.done = j.total;
                            j.speed = 0.0;
                            j.message = format!("{} · 평균 {:.0} MB/s · 검증 완료", fmt_secs(secs), bytes as f64 / 1e6 / secs.max(0.001));
                            info = (format!("{} 님에게서 받기 완료", j.peer), format!("{} · {}", j.title, fmt_bytes(j.total)));
                        });
                        notify(&app, &info.0, &info.1);
                    }
                    _ => {}
                },
                receive::Incoming::Failed { job_id, error } => {
                    let mut first = None;
                    st.with_job(&job_id, |j| {
                        if j.state == "done" || j.state == "declined" {
                            return;
                        }
                        j.state = "interrupted";
                        j.speed = 0.0;
                        j.message = format!("{error} · 다시 연결되면 자동 재개");
                        if !j.notified_problem {
                            j.notified_problem = true;
                            first = Some(format!("{} · 받은 부분은 저장됐어요", j.title));
                        }
                    });
                    if let Some(body) = first {
                        notify(&app, "연결이 끊겨 잠시 멈췄어요", &body);
                    }
                }
            }
        }
    });
}

fn request_view(st: &AppState, offer: &Offer, from: SocketAddr) -> RequestView {
    let files: Vec<(String, u64)> = offer.entries.iter().map(|e| (e.path.clone(), e.size)).collect();
    let (mut groups, _, _) = summarize(&files);
    groups.truncate(30);
    let g = st.inner.lock().unwrap();
    RequestView {
        id: offer.job_id.clone(),
        from_name: offer.from_name.clone(),
        from_id: offer.from_id.clone(),
        from_ip: from.ip().to_string(),
        files: offer.entries.len(),
        total: offer.total_bytes,
        groups,
        suggested: g.cfg.remember.get(&offer.from_id).cloned().or_else(|| g.cfg.recent_dirs.first().cloned()),
    }
}

// ───────────────────────── 시작 ─────────────────────────

fn staged_from_args<I: IntoIterator<Item = String>>(args: I) -> Vec<String> {
    args.into_iter().skip(1).filter(|a| !a.starts_with('-') && std::path::Path::new(a).exists()).collect()
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let paths = staged_from_args(argv);
            if !paths.is_empty() {
                if let Some(st) = app.try_state::<Arc<AppState>>() {
                    st.inner.lock().unwrap().staged.extend(paths);
                }
            }
            show_main(app);
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = app.path().app_config_dir()?;
            let cfg_path = dir.join("config.json");
            let mut cfg: Config = std::fs::read(&cfg_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            if cfg.id.is_empty() {
                cfg.id = uuid::Uuid::new_v4().to_string();
            }
            if cfg.name.is_empty() {
                cfg.name = sidshare_core::this_device_name();
            }

            let announce = discovery::announce_for(&cfg.id, &cfg.name, DEFAULT_PORT);
            let (peers, disc_err) = match tauri::async_runtime::block_on(discovery::start(announce, DISCOVERY_PORT, Ipv4Addr::UNSPECIFIED)) {
                Ok(t) => (t, None),
                Err(e) => (discovery::PeerTable::default(), Some(format!("기기 자동 발견을 시작하지 못했어요: {e:#}"))),
            };

            let state = Arc::new(AppState {
                inner: Mutex::new(Inner {
                    cfg: cfg.clone(),
                    jobs: Vec::new(),
                    sends: HashMap::new(),
                    requests: Vec::new(),
                    staged: staged_from_args(std::env::args()),
                    listen_error: disc_err,
                }),
                cfg_path,
                peers,
            });
            state.save_cfg(&cfg);
            app.manage(state.clone());

            // 받기 서버
            let (tx, rx) = mpsc::unbounded_channel();
            handle_incoming(handle.clone(), rx);
            let book = receive::ResumeBook::with_file(dir.join("resume.json"));
            let st2 = state.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = receive::serve(DEFAULT_PORT, tx, book).await {
                    st2.inner.lock().unwrap().listen_error = Some(format!("{e:#} · 다른 SID Share가 이미 실행 중인지 확인하세요"));
                }
            });

            // 트레이
            let open = MenuItem::with_id(app, "open", "SID Share 열기", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "종료", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            let idle_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
            let busy_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-active.png"))?;
            let tray = TrayIconBuilder::with_id("main")
                .icon(idle_icon.clone())
                .tooltip("SID Share")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "open" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;

            // 트레이 아이콘·툴팁: 전송 중이면 표시
            let st3 = state.clone();
            tauri::async_runtime::spawn(async move {
                let mut busy_prev = false;
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let (busy, up, down) = {
                        let g = st3.inner.lock().unwrap();
                        let run = |k: &str| g.jobs.iter().filter(|j| j.kind == k && j.state == "running").map(|j| j.speed).sum::<f64>();
                        let busy = g.jobs.iter().any(|j| matches!(j.state, "running" | "connecting" | "retrying" | "interrupted" | "asking"));
                        (busy, run("send"), run("recv"))
                    };
                    let tip = if busy { format!("SID Share · 보내기 {:.0} MB/s · 받기 {:.0} MB/s", up / 1e6, down / 1e6) } else { "SID Share".into() };
                    let _ = tray.set_tooltip(Some(&tip));
                    if busy != busy_prev {
                        let _ = tray.set_icon(Some(if busy { busy_icon.clone() } else { idle_icon.clone() }));
                        busy_prev = busy;
                    }
                }
            });
            Ok(())
        })
        .on_window_event(|w, e| {
            // 창을 닫아도 트레이에 남아 계속 받기
            if let WindowEvent::CloseRequested { api, .. } = e {
                api.prevent_close();
                let _ = w.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state, send_paths, pause_job, resume_job, remove_job, respond, reveal, set_name, add_manual_peer, free_space
        ])
        .run(tauri::generate_context!())
        .expect("SID Share 실행 실패");
}
