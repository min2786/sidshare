#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! SID Share 앱: 전송 엔진(sidshare-core) + 트레이 + 알림 + 로그 + 네트워크 진단 + 자동 업데이트

mod history;
mod logs;
mod net;
mod mdns;
mod phone;
mod shellmenu;

use serde::{Deserialize, Serialize};
use sidshare_core::{discovery, protocol::Offer, receive, scan, send, sequence, Progress, DEFAULT_PORT, DISCOVERY_PORT};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::UpdaterExt;
use tokio::sync::{mpsc, oneshot};

// ───────────────────────── 설정 ─────────────────────────

#[derive(Serialize, Deserialize, Clone)]
struct Config {
    id: String,
    name: String,
    recent_dirs: Vec<String>,
    /// 보낸 사람 ID → 기억한 저장 위치
    remember: HashMap<String, String>,
    manual_peers: Vec<ManualPeer>,
    /// 기기 찾기에 쓸 네트워크 IP (없으면 자동)
    #[serde(default)]
    iface: Option<String>,
    /// notify: 자동 확인 후 알림 / auto_idle: 쉴 때 자동 설치 / manual: 직접 확인할 때만
    #[serde(default = "default_update_mode")]
    update_mode: String,
    /// 마지막으로 업데이트를 확인한 시각
    #[serde(default)]
    last_checked: Option<String>,
    /// 지금 버전을 처음 실행한 날 (설치일로 표시)
    #[serde(default)]
    version_since: Option<(String, String)>,
    /// 컴퓨터를 켤 때 자동 실행 (기본: 켬)
    #[serde(default = "yes")]
    autostart: bool,
    /// 휴대폰에서 받은 파일 저장 위치 (없으면 다운로드\SID Share 휴대폰)
    #[serde(default)]
    phone_dir: Option<String>,
    /// 처음 보는 휴대폰은 허용 묻기
    #[serde(default = "yes")]
    phone_ask: bool,
    /// 한 번 허용한 휴대폰 (브라우저 저장소의 기기 ID)
    #[serde(default)]
    phone_trusted: Vec<String>,
    /// 등록한 휴대폰 앱 (비밀 키 포함, 화면이나 로그에 내보내지 않는다)
    #[serde(default)]
    phone_registered: Vec<phone::Registered>,
}

fn yes() -> bool {
    true
}

fn default_update_mode() -> String {
    "notify".into()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            recent_dirs: Vec::new(),
            remember: HashMap::new(),
            manual_peers: Vec::new(),
            iface: None,
            update_mode: default_update_mode(),
            last_checked: None,
            version_since: None,
            autostart: true,
            phone_dir: None,
            phone_ask: true,
            phone_trusted: Vec::new(),
            phone_registered: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct ManualPeer {
    name: String,
    addr: String,
}

/// 앱을 다시 켜도 이어서 보낼 수 있도록 저장하는 보내기 작업
#[derive(Serialize, Deserialize, Clone)]
struct SavedSend {
    id: String,
    peer: String,
    addr: String,
    paths: Vec<String>,
    title: String,
    files: usize,
    total: u64,
    done: u64,
    warn: Option<String>,
    /// 업데이트 직후 자동으로 이어 보내기
    #[serde(default)]
    auto_resume: bool,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    peer_id: Option<String>,
    /// 상대가 켜지기를 기다리는 예약 전송
    #[serde(default)]
    waiting: bool,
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
    /// waiting(예약) | asking | connecting | running | retrying | paused | interrupted | done | declined | failed
    state: &'static str,
    message: String,
    dest: Option<String>,
    warn: Option<String>,
    /// 여러 명에게 한꺼번에 보낸 작업 묶음
    group: Option<String>,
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

/// 속도 측정 기록 (speedtests.json)
#[derive(Serialize, Deserialize, Clone)]
struct SpeedRecord {
    when: String,
    peer_key: String,
    peer_name: String,
    /// 응답 시간 ms
    rtt: f64,
    /// 보내기 (연결 1개 / 4개), 받기 — 바이트/초
    up1: f64,
    upn: f64,
    down: f64,
    /// 이 PC 쪽 연결 방식: wired | wifi | vpn | other
    link: String,
    disk_path: Option<String>,
    /// 디스크 쓰기 바이트/초
    disk_write: Option<f64>,
}

#[derive(Serialize, Clone, Default)]
struct SpeedView {
    /// idle | ping | up1 | upn | down | disk | done | error
    stage: String,
    peer_name: String,
    live: f64,
    rtt: Option<f64>,
    up1: Option<f64>,
    upn: Option<f64>,
    down: Option<f64>,
    disk_write: Option<f64>,
    error: String,
}

#[derive(Serialize)]
struct PeerView {
    id: String,
    name: String,
    os: String,
    addr: String,
    manual: bool,
    /// 상대 앱 버전 ("" = 모름: IP 직접 연결)
    ver: String,
    /// ok | peer_old | me_old | unknown
    compat: &'static str,
    /// 기록 구분용 (자동 발견 기기는 ID, 직접 연결은 주소)
    key: String,
    /// 이 PC의 연결 방식 (마지막 측정 기준)
    link: Option<String>,
    /// 마지막 측정 보내기 속도 (바이트/초)
    last_speed: Option<f64>,
    /// 평소 속도 (최근 측정 중간값)
    usual_speed: Option<f64>,
    last_tested: Option<String>,
}

fn compat_of(pv: u32) -> &'static str {
    use std::cmp::Ordering::*;
    match pv.cmp(&sidshare_core::PROTOCOL) {
        Equal => "ok",
        Less => "peer_old",
        Greater => "me_old",
    }
}

#[derive(Serialize)]
struct DirView {
    path: String,
    free: Option<u64>,
}

#[derive(Serialize, Clone, Default)]
struct UpdateView {
    /// 새 버전 (없으면 None)
    version: Option<String>,
    notes: String,
    /// idle | downloading | installing | restarting | error
    stage: String,
    got: u64,
    total: u64,
    error: String,
}

#[derive(Serialize)]
struct Snapshot {
    me: MeView,
    peers: Vec<PeerView>,
    jobs: Vec<JobView>,
    requests: Vec<RequestView>,
    recent_dirs: Vec<DirView>,
    staged: Vec<String>,
    /// 최근에 봤지만 지금은 꺼져 있는 기기 (예약 전송 대상)
    offline: Vec<history::KnownPeer>,
    listen_error: Option<String>,
    unseen_errors: usize,
    update: UpdateView,
    /// 이 PC보다 새 버전을 쓰는 PC의 버전 (가장 높은 것)
    newest_peer: Option<String>,
    /// 이 PC가 옛 버전이라 막힌 적이 있으면 상대 버전
    blocked_by_old: Option<String>,
    update_mode: String,
    autostart: bool,
    last_checked: Option<String>,
    installed_on: Option<String>,
    /// 화면을 이 페이지로 열기 (트레이 메뉴 등에서 요청)
    open_view: Option<String>,
    speed: SpeedView,
    speed_history: Vec<SpeedRecord>,
    phone: phone::PhoneView,
}

#[derive(Serialize)]
struct MeView {
    name: String,
    /// 이 PC의 연결 방식: wired | wifi | vpn | other
    link: String,
    ip: String,
    port: u16,
    version: String,
    os: &'static str,
}

// ───────────────────────── 앱 상태 ─────────────────────────

struct SendCtl {
    /// 상대 기기 ID (IP 직접 연결이면 없음)
    peer_id: Option<String>,
    paths: Vec<PathBuf>,
    addr: SocketAddr,
    /// 파일 목록 (앱 재시작 후에는 이어 보낼 때 다시 훑는다)
    job: Option<Arc<send::SendJob>>,
    handle: Option<tauri::async_runtime::JoinHandle<()>>,
}

struct Inner {
    cfg: Config,
    jobs: Vec<JobView>,
    sends: HashMap<String, SendCtl>,
    requests: Vec<(RequestView, oneshot::Sender<Option<receive::AcceptOpts>>)>,
    staged: Vec<String>,
    listen_error: Option<String>,
    discovery_error: Option<String>,
    update: UpdateView,
    blocked_by_old: Option<String>,
    open_view: Option<String>,
    /// 탐색기 "바로 보내기" 요청 모으기: 주소 → (이름, 파일들, 마지막 요청 시각)
    direct: HashMap<String, (String, Vec<String>, Instant)>,
    speed: SpeedView,
    speed_history: Vec<SpeedRecord>,
    known: Vec<history::KnownPeer>,
    history: Vec<history::Record>,
    /// 받는 작업의 파일 이름 (기록 검색용)
    recv_names: HashMap<String, Vec<String>>,
}

/// 화면 새로고침마다 다시 조회하기엔 무거운 값 (5초 캐시)
#[derive(Default)]
struct SlowCache {
    at: Option<Instant>,
    dirs: Vec<String>,
    free: Vec<Option<u64>>,
    ip: String,
    link: String,
}

struct AppState {
    cache: Mutex<SlowCache>,
    inner: Mutex<Inner>,
    dir: PathBuf,
    peers: discovery::PeerTable,
    log: logs::Logger,
    phone: Arc<phone::Hub>,
}

impl AppState {
    /// 설정을 바꾸고 바로 저장한다
    fn edit_cfg(&self, f: impl FnOnce(&mut Config)) -> Config {
        let cfg = {
            let mut g = self.inner.lock().unwrap();
            f(&mut g.cfg);
            g.cfg.clone()
        };
        self.save_cfg(&cfg);
        cfg
    }
    fn save_cfg(&self, cfg: &Config) {
        let _ = std::fs::create_dir_all(&self.dir);
        let _ = std::fs::write(self.dir.join("config.json"), serde_json::to_vec_pretty(cfg).unwrap_or_default());
    }
    fn with_job(&self, id: &str, f: impl FnOnce(&mut JobView)) {
        let mut g = self.inner.lock().unwrap();
        if let Some(j) = g.jobs.iter_mut().find(|j| j.id == id) {
            f(j);
        }
    }
    /// 끝나지 않은 보내기 작업 저장
    fn save_sends(&self, auto_resume: bool) {
        let g = self.inner.lock().unwrap();
        let list: Vec<SavedSend> = g
            .jobs
            .iter()
            .filter(|j| j.kind == "send" && !matches!(j.state, "done" | "declined" | "incompatible"))
            .filter_map(|j| {
                let c = g.sends.get(&j.id)?;
                Some(SavedSend {
                    id: j.id.clone(),
                    peer: j.peer.clone(),
                    addr: c.addr.to_string(),
                    paths: c.paths.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
                    title: j.title.clone(),
                    files: j.files,
                    total: j.total,
                    done: j.done,
                    warn: j.warn.clone(),
                    auto_resume: auto_resume && matches!(j.state, "running" | "connecting" | "retrying"),
                    group: j.group.clone(),
                    peer_id: c.peer_id.clone(),
                    waiting: j.state == "waiting",
                })
            })
            .collect();
        let _ = std::fs::write(self.dir.join("sends.json"), serde_json::to_vec_pretty(&list).unwrap_or_default());
    }
}

/// 끝난 작업을 검색용 기록에 남긴다
fn record(st: &AppState, id: &str) {
    let mut g = st.inner.lock().unwrap();
    let Some(j) = g.jobs.iter().find(|j| j.id == id) else { return };
    let (names, dest) = if j.kind == "send" {
        let c = g.sends.get(id);
        if c.is_none() {
            // 휴대폰으로 보낸 작업
            (g.recv_names.get(id).cloned().unwrap_or_default(), j.dest.clone())
        } else {
        let files: Vec<(String, u64)> = c.and_then(|c| c.job.as_ref()).map(|job| job.items.iter().map(|i| (i.entry.path.clone(), i.entry.size)).collect()).unwrap_or_default();
        (search_names(&files), c.and_then(|c| c.paths.first()).map(|p| p.to_string_lossy().into_owned()))
        }
    } else {
        (g.recv_names.get(id).cloned().unwrap_or_default(), j.dest.clone())
    };
    let rec = history::Record {
        id: id.into(),
        when: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        kind: j.kind.into(),
        peer: j.peer.clone(),
        title: j.title.clone(),
        files: j.files,
        total: j.total,
        state: j.state.into(),
        dest,
        names,
    };
    history::push(&mut g.history, rec);
    history::save(&st.dir.join("history.json"), &g.history);
}

/// 검색에 쓸 이름: 화면에 보이는 묶음 이름 + 파일 경로 일부
fn search_names(files: &[(String, u64)]) -> Vec<String> {
    let mut names: Vec<String> = summarize(files).0.into_iter().map(|g| g.label).collect();
    names.extend(files.iter().take(history::MAX_NAMES).map(|f| f.0.clone()));
    names
}

fn app_state(app: &AppHandle) -> Arc<AppState> {
    app.state::<Arc<AppState>>().inner().clone()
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

fn offer_files(offer: &Offer) -> Vec<(String, u64)> {
    offer.entries.iter().map(|e| (e.path.clone(), e.size)).collect()
}

/// 받는 작업 한 줄 (요청이 왔을 때 / 다시 연결됐을 때)
fn recv_job(offer: &Offer, state: &'static str, message: &str, dest: Option<String>) -> JobView {
    let files = offer_files(offer);
    let (_, title, warn) = summarize(&files);
    JobView {
        id: offer.job_id.clone(), kind: "recv", peer: offer.from_name.clone(), title, files: files.len(),
        total: offer.total_bytes, done: 0, speed: 0.0, state, message: message.into(), dest, warn, group: None, notified_problem: false,
    }
}

/// 속도 표시를 부드럽게 (지수 이동 평균)
fn ema(prev: f64, now: f64) -> f64 {
    if prev == 0.0 { now } else { prev * 0.7 + now * 0.3 }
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
                    let more = if s.missing.len() > 3 { " 외" } else { "" };
                    let w = format!("{}프레임 중 {}{} 누락 ({}프레임)", s.count as u64 + s.missing_count(), ranges.join(", "), more, s.missing_count());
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

async fn build_job(st: &AppState, id: &str, paths: Vec<PathBuf>) -> Result<(send::SendJob, Vec<(String, u64)>), String> {
    let items = tauri::async_runtime::spawn_blocking(move || scan::scan(&paths))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))?;
    if items.is_empty() {
        return Err("보낼 파일이 없어요 (빈 폴더)".into());
    }
    let files: Vec<(String, u64)> = items.iter().map(|i| (i.entry.path.clone(), i.entry.size)).collect();
    let (me_id, me_name) = {
        let g = st.inner.lock().unwrap();
        (g.cfg.id.clone(), g.cfg.name.clone())
    };
    Ok((send::SendJob { app_version: env!("CARGO_PKG_VERSION").into(), job_id: id.to_string(), from_id: me_id, from_name: me_name, items }, files))
}

fn start_send(app: AppHandle, id: String) {
    let st = app_state(&app);
    st.with_job(&id, |j| { j.state = "connecting"; j.message = "연결 중".into(); j.speed = 0.0; });
    tauri::async_runtime::spawn(async move {
        // 앱 재시작 후라면 파일 목록을 다시 만든다 (같은 작업 ID → 받는 쪽이 이어받기)
        let (job, addr, paths) = {
            let g = st.inner.lock().unwrap();
            let Some(c) = g.sends.get(&id) else { return };
            (c.job.clone(), c.addr, c.paths.clone())
        };
        let job = match job {
            Some(j) => j,
            None => match build_job(&st, &id, paths).await {
                Ok((j, _)) => {
                    let j = Arc::new(j);
                    if let Some(c) = st.inner.lock().unwrap().sends.get_mut(&id) {
                        c.job = Some(j.clone());
                    }
                    j
                }
                Err(e) => {
                    st.log.err("E-SEND-003", "보낼 파일을 다시 읽지 못함", e.clone());
                    st.with_job(&id, |j| { j.state = "failed"; j.message = format!("원본 파일을 찾을 수 없어요: {e}"); });
                    return;
                }
            },
        };
        run_send(app, st, id, job, addr);
    });
}

fn run_send(app: AppHandle, st: Arc<AppState>, id: String, job: Arc<send::SendJob>, addr: SocketAddr) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Progress>();
    {
        let st = st.clone();
        let app = app.clone();
        let id = id.clone();
        tauri::async_runtime::spawn(async move {
            let mut last = (Instant::now(), 0u64);
            while let Some(p) = rx.recv().await {
                match p {
                    Progress::Accepted { skipped_bytes, total_bytes } => {
                        let mut peer = String::new();
                        st.with_job(&id, |j| {
                            j.state = "running";
                            j.done = skipped_bytes;
                            j.message = if skipped_bytes >= total_bytes && total_bytes > 0 {
                                "상대 PC에 이미 같은 파일이 있어 건너뜀".into()
                            } else if skipped_bytes > 0 {
                                format!("{} 건너뜀 (이어받기·같은 파일)", fmt_bytes(skipped_bytes))
                            } else {
                                String::new()
                            };
                            last = (Instant::now(), skipped_bytes);
                            peer = j.peer.clone();
                        });
                        st.log.info("I-SEND-000", format!("{peer} 님이 수락 · {} 중 {} 건너뜀", fmt_bytes(total_bytes), fmt_bytes(skipped_bytes)));
                    }
                    Progress::Bytes { done, .. } => st.with_job(&id, |j| {
                        let dt = last.0.elapsed().as_secs_f64();
                        if dt > 0.2 {
                            let inst = (done.saturating_sub(last.1)) as f64 / dt;
                            j.speed = ema(j.speed, inst);
                            last = (Instant::now(), done);
                        }
                        j.done = done.min(j.total);
                        j.state = "running";
                    }),
                    Progress::Retrying { wait_secs, attempt, reason } => {
                        let mut first = false;
                        let mut name = String::new();
                        st.with_job(&id, |j| {
                            j.state = "retrying";
                            j.speed = 0.0;
                            j.message = format!("연결 끊김 · {wait_secs}초 후 다시 시도 (다시 연결되면 자동 재개)");
                            first = !j.notified_problem;
                            j.notified_problem = true;
                            name = format!("{} → {}", j.title, j.peer);
                        });
                        if first {
                            st.log.warn("W-NET-004", format!("연결 끊김 · {name}"), reason);
                            notify(&app, "연결이 끊겨 잠시 멈췄어요", &format!("{name} · 다시 연결되면 이어서 보냅니다"));
                        } else if attempt % 10 == 0 {
                            st.log.warn("W-NET-004", format!("다시 연결 시도 {attempt}회째 · {name}"), reason);
                        }
                    }
                    Progress::Finished { bytes, secs } => {
                        let mut t = (String::new(), String::new());
                        st.with_job(&id, |j| {
                            j.state = "done";
                            j.done = j.total;
                            j.speed = 0.0;
                            j.message = format!("{} · 평균 {:.0} MB/s · 검증 완료", fmt_secs(secs), bytes as f64 / 1e6 / secs.max(0.001));
                            t = (format!("{} 님에게 전송 완료", j.peer), format!("{} · {}", j.title, j.message));
                            j.notified_problem = false;
                        });
                        st.log.info("I-SEND-001", format!("{} · {}", t.0, t.1));
                        record(&st, &id);
                        st.save_sends(false);
                        notify(&app, &t.0, &t.1);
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
        if let Err(e) = send::send_with_retry(addr, &job, tx, 0).await {
            if let Some(inc) = e.downcast_ref::<send::Incompatible>() {
                let inc = inc.clone();
                let msg = inc.to_string();
                let mut title = String::new();
                st2.with_job(&id2, |j| {
                    j.state = "incompatible";
                    j.speed = 0.0;
                    j.message = msg.clone();
                    title = format!("{} → {}", j.title, j.peer);
                });
                if !inc.peer_older {
                    st2.inner.lock().unwrap().blocked_by_old = Some(inc.peer_version.clone().unwrap_or_default());
                    let _ = check_update_inner(&app2, false).await;
                }
                st2.log.warn("W-VER-001", format!("버전이 달라 보내지 못함 · {title}"), msg.clone());
                record(&st2, &id2);
                st2.save_sends(false);
                notify(&app2, if inc.peer_older { "상대 PC 업데이트가 필요해요" } else { "SID Share를 업데이트해 주세요" }, &msg);
                return;
            }
            let declined = e.downcast_ref::<send::Fatal>().is_some();
            let msg = format!("{e:#}");
            let mut title = String::new();
            st2.with_job(&id2, |j| {
                j.state = if declined { "declined" } else { "failed" };
                j.speed = 0.0;
                j.message = msg.clone();
                title = format!("{} → {}", j.title, j.peer);
            });
            let (lv, code) = logs::classify(&msg);
            st2.log.write(lv, code, format!("보내기 {} · {title}", if declined { "거절됨" } else { "실패" }), msg.clone());
            record(&st2, &id2);
            st2.save_sends(false);
            notify(&app2, if declined { "전송이 거절됐어요" } else { "전송 실패" }, &format!("{title} · {msg}"));
        }
    });
    let mut g = st.inner.lock().unwrap();
    if let Some(c) = g.sends.get_mut(&id) {
        c.handle = Some(handle);
    }
}

#[allow(clippy::too_many_arguments)]
fn add_send_job(st: &AppState, id: &str, peer: String, addr: SocketAddr, paths: Vec<PathBuf>, title: String, files: usize, total: u64, done: u64, warn: Option<String>, job: Option<Arc<send::SendJob>>, state: &'static str, message: String, group: Option<String>, peer_id: Option<String>) {
    let mut g = st.inner.lock().unwrap();
    g.jobs.retain(|j| j.id != id);
    g.jobs.push(JobView { id: id.into(), kind: "send", peer, title, files, total, done, speed: 0.0, state, message, dest: None, warn, group, notified_problem: false });
    g.sends.insert(id.into(), SendCtl { peer_id, paths, addr, job, handle: None });
}

// ───────────────────────── 명령 (화면 → 앱) ─────────────────────────

#[tauri::command]
fn get_state(st: State<Arc<AppState>>) -> Snapshot {
    let peers_live = st.peers.list();
    let phones = st.phone.peers();
    let unseen = st.log.unseen_errors.load(Ordering::Relaxed);
    let mut g = st.inner.lock().unwrap();
    let staged = std::mem::take(&mut g.staged);
    let mut peers: Vec<PeerView> = peers_live
        .into_iter()
        .map(|p| PeerView { compat: compat_of(p.pv), key: p.id.clone(), id: p.id, name: p.name, os: p.os, addr: p.addr.to_string(), manual: false, ver: p.ver, link: None, last_speed: None, usual_speed: None, last_tested: None })
        .collect();
    let mut offline: Vec<history::KnownPeer> = g
        .known
        .iter()
        .filter(|k| k.recent() && !peers.iter().any(|p| p.id == k.id) && !g.cfg.manual_peers.iter().any(|m| m.addr == k.addr))
        .cloned()
        .collect();
    for m in &g.cfg.manual_peers {
        if !peers.iter().any(|p| p.addr == m.addr) {
            peers.push(PeerView { id: format!("manual:{}", m.addr), key: m.addr.clone(), name: m.name.clone(), os: "manual".into(), addr: m.addr.clone(), manual: true, ver: String::new(), compat: "unknown", link: None, last_speed: None, usual_speed: None, last_tested: None });
        }
    }
    for p in peers.iter_mut() {
        let recs: Vec<&SpeedRecord> = g.speed_history.iter().filter(|r| r.peer_key == p.key).collect();
        if let Some(last) = recs.last() {
            p.last_speed = Some(last.upn.max(last.up1));
            p.link = Some(last.link.clone());
            p.last_tested = Some(last.when.clone());
            let mut v: Vec<f64> = recs.iter().rev().take(5).map(|r| r.upn.max(r.up1)).collect();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            p.usual_speed = Some(v[v.len() / 2]);
        }
    }
    // SID Share 앱을 켠 아이폰도 기기로 보여준다
    for p in phones {
        let id = format!("{PHONE}{}", p.device);
        if p.online {
            peers.push(PeerView { key: id.clone(), addr: id.clone(), id, name: p.name, os: "ios".into(), manual: false, ver: String::new(), compat: "ok", link: None, last_speed: None, usual_speed: None, last_tested: None });
        } else if p.registered {
            offline.push(history::KnownPeer { addr: id.clone(), id, name: p.name, os: "ios".into(), seen: String::new() });
        }
    }
    // 같은 네트워크에 이 PC보다 새 버전을 쓰는 PC가 있으면 업데이트 권유
    let mine = env!("CARGO_PKG_VERSION");
    let newest_peer = peers
        .iter()
        .filter(|p| !p.ver.is_empty() && p.ver != "0.1.x" && sidshare_core::version_cmp(&p.ver, mine).is_gt())
        .map(|p| p.ver.clone())
        .max_by(|a, b| sidshare_core::version_cmp(a, b));
    let ip = g.cfg.iface.clone().unwrap_or_else(|| local_ip_address::local_ip().map(|i| i.to_string()).unwrap_or_else(|_| "-".into()));
    let (link, free) = {
        let mut c = st.cache.lock().unwrap();
        let stale = c.at.map_or(true, |t| t.elapsed() > Duration::from_secs(5)) || c.ip != ip || c.dirs != g.cfg.recent_dirs;
        if stale {
            c.link = net::interfaces().into_iter().find(|i| i.ip == ip).map(|i| i.kind.to_string()).unwrap_or_else(|| "other".into());
            c.free = g.cfg.recent_dirs.iter().map(|d| fs2::available_space(d).ok()).collect();
            c.dirs = g.cfg.recent_dirs.clone();
            c.ip = ip.clone();
            c.at = Some(Instant::now());
        }
        (c.link.clone(), c.free.clone())
    };
    let ip_for_phone = ip.clone();
    Snapshot {
        me: MeView { link, name: g.cfg.name.clone(), ip, port: DEFAULT_PORT, version: env!("CARGO_PKG_VERSION").into(), os: sidshare_core::this_os() },
        peers,
        jobs: g.jobs.iter().rev().cloned().collect(),
        requests: g.requests.iter().map(|r| r.0.clone()).collect(),
        recent_dirs: g.cfg.recent_dirs.iter().cloned().zip(free).map(|(path, free)| DirView { path, free }).collect(),
        staged,
        offline,
        listen_error: g.listen_error.clone().or_else(|| g.discovery_error.clone()),
        unseen_errors: unseen,
        update: g.update.clone(),
        newest_peer,
        blocked_by_old: g.blocked_by_old.clone(),
        update_mode: g.cfg.update_mode.clone(),
        autostart: g.cfg.autostart,
        last_checked: g.cfg.last_checked.clone(),
        installed_on: g.cfg.version_since.as_ref().filter(|(v, _)| v == env!("CARGO_PKG_VERSION")).map(|(_, d)| d.clone()),
        open_view: g.open_view.take(),
        speed: g.speed.clone(),
        speed_history: g.speed_history.iter().rev().take(20).cloned().collect(),
        phone: st.phone.view(&ip_for_phone),
    }
}

#[tauri::command]
async fn send_paths(app: AppHandle, peer_name: String, peer_addr: String, paths: Vec<String>) -> Result<String, String> {
    let st = app_state(&app);
    if let Some(device) = peer_addr.strip_prefix(PHONE) {
        return send_to_phone(&app, &peer_name, device, paths.iter().map(PathBuf::from).collect(), None).await;
    }
    let addr: SocketAddr = peer_addr.parse().map_err(|_| "받는 기기 주소가 올바르지 않아요".to_string())?;
    let live = st.peers.list().into_iter().find(|p| p.addr == addr);
    let peer_id = live.as_ref().map(|p| p.id.clone());
    if let Some(p) = live {
        if !p.compatible() {
            return Err(send::Incompatible { peer_version: Some(p.ver.clone()), peer_older: p.pv < sidshare_core::PROTOCOL }.to_string());
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let inputs: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let (job, files) = build_job(&st, &id, inputs.clone()).await?;
    let (_, title, warn) = summarize(&files);
    let total = files.iter().map(|f| f.1).sum();
    st.log.info("I-SEND-002", format!("보내기 요청 · {title} → {peer_name} ({peer_addr}) · {}개 파일 · {}", files.len(), fmt_bytes(total)));
    if let Some(w) = &warn {
        st.log.warn("W-SEQ-002", format!("보내는 시퀀스에 누락 프레임 · {w}"), "");
    }
    add_send_job(&st, &id, peer_name, addr, inputs, title, files.len(), total, 0, warn, Some(Arc::new(job)), "connecting", "상대가 수락하기를 기다리는 중".into(), None, peer_id);
    st.save_sends(false);
    start_send(app, id.clone());
    Ok(id)
}

#[derive(Deserialize)]
struct Target {
    name: String,
    addr: String,
    /// 꺼져 있는 기기면 그 기기 ID (켜지면 보낸다)
    #[serde(default)]
    offline_id: Option<String>,
}

/// 여러 명에게 같은 파일을 보낸다. 파일 목록은 한 번만 만들고, 받는 사람마다 작업이 따로 진행된다.
#[tauri::command]
async fn send_paths_multi(app: AppHandle, targets: Vec<Target>, paths: Vec<String>) -> Result<String, String> {
    if targets.len() == 1 && targets[0].offline_id.is_none() {
        let t = &targets[0];
        return send_paths(app, t.name.clone(), t.addr.clone(), paths).await;
    }
    let st = app_state(&app);
    let live = st.peers.list();
    let group = (targets.len() > 1).then(|| uuid::Uuid::new_v4().to_string());
    let (phones, targets): (Vec<Target>, Vec<Target>) = targets.into_iter().partition(|t| t.addr.starts_with(PHONE));
    let mut parsed = Vec::new();
    for t in &targets {
        let addr: SocketAddr = t.addr.parse().map_err(|_| format!("{}의 주소가 올바르지 않아요", t.name))?;
        let found = live.iter().find(|p| p.addr == addr);
        if t.offline_id.is_none() {
            if let Some(p) = found {
                if !p.compatible() {
                    return Err(format!("{}: {}", t.name, send::Incompatible { peer_version: Some(p.ver.clone()), peer_older: p.pv < sidshare_core::PROTOCOL }));
                }
            }
        }
        let peer_id = t.offline_id.clone().or_else(|| found.map(|p| p.id.clone()));
        parsed.push((t.name.clone(), addr, peer_id, t.offline_id.is_some()));
    }
    let inputs: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    for t in &phones {
        send_to_phone(&app, &t.name, &t.addr[PHONE.len()..], inputs.clone(), group.clone()).await?;
    }
    if parsed.is_empty() {
        return Ok(group.unwrap_or_default());
    }
    let (base, files) = build_job(&st, "", inputs.clone()).await?;
    let (_, title, warn) = summarize(&files);
    let total: u64 = files.iter().map(|f| f.1).sum();
    let names: Vec<String> = parsed.iter().map(|p| p.0.clone()).collect();
    st.log.info("I-SEND-004", format!("여러 명에게 보내기 · {title} → {} · {}개 파일 · {}", names.join(", "), files.len(), fmt_bytes(total)));
    let mut ids = Vec::new();
    for (name, addr, peer_id, waiting) in parsed {
        let id = uuid::Uuid::new_v4().to_string();
        let job = send::SendJob { app_version: base.app_version.clone(), job_id: id.clone(), from_id: base.from_id.clone(), from_name: base.from_name.clone(), items: base.items.clone() };
        if waiting {
            // 파일 목록은 보낼 때 다시 읽는다 (그 사이에 바뀔 수 있음)
            st.log.info("I-SEND-006", format!("예약 전송 · {title} → {name} (켜지면 보냄)"));
            add_send_job(&st, &id, name, addr, inputs.clone(), title.clone(), files.len(), total, 0, warn.clone(), None, "waiting", WAIT_MSG.into(), group.clone(), peer_id);
        } else {
            add_send_job(&st, &id, name, addr, inputs.clone(), title.clone(), files.len(), total, 0, warn.clone(), Some(Arc::new(job)), "connecting", "상대가 수락하기를 기다리는 중".into(), group.clone(), peer_id);
            ids.push(id);
        }
    }
    st.save_sends(false);
    for id in ids {
        start_send(app.clone(), id);
    }
    Ok(group.unwrap_or_default())
}

#[derive(Serialize)]
struct PathSummary {
    count: usize,
    files: usize,
    dirs: usize,
    first: String,
}

/// 끌어다 놓는 중 표시용: 몇 개인지, 첫 항목 이름
#[tauri::command]
fn path_summary(paths: Vec<String>) -> PathSummary {
    let dirs = paths.iter().filter(|p| std::path::Path::new(p).is_dir()).count();
    let first = paths.first().map(|p| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone())).unwrap_or_default();
    PathSummary { count: paths.len(), files: paths.len() - dirs, dirs, first }
}

#[tauri::command]
fn pause_job(app: AppHandle, id: String) {
    let st = app_state(&app);
    if st.phone.pause_out(&id, true) {
        st.with_job(&id, |j| { j.state = "paused"; j.speed = 0.0; j.message = "일시정지됨".into(); });
        return;
    }
    let h = st.inner.lock().unwrap().sends.get_mut(&id).and_then(|c| c.handle.take());
    if let Some(h) = h {
        h.abort();
    }
    st.with_job(&id, |j| { j.state = "paused"; j.speed = 0.0; j.message = "일시정지됨 · 받은 부분은 상대 PC에 저장돼 있어요".into(); });
    st.save_sends(false);
}

#[tauri::command]
fn resume_job(app: AppHandle, id: String) {
    let st = app_state(&app);
    if st.phone.pause_out(&id, false) {
        st.with_job(&id, |j| { j.state = "connecting"; j.message = "휴대폰에서 받기를 기다리는 중".into(); });
        return;
    }
    let live = st.peers.list();
    let offline = {
        let g = st.inner.lock().unwrap();
        g.sends.get(&id).and_then(|c| c.peer_id.as_ref()).is_some_and(|pid| !live.iter().any(|p| &p.id == pid))
    };
    if offline {
        st.with_job(&id, |j| { j.state = "waiting"; j.speed = 0.0; j.message = WAIT_MSG.into(); });
        st.save_sends(false);
    } else {
        start_send(app, id);
    }
}

const WAIT_MSG: &str = "상대 PC가 켜지면 자동으로 보내요 (SID Share는 켜 두세요)";

/// 본 기기를 기억하고, 예약한 상대가 켜졌거나 IP가 바뀌었으면 보낸다
fn watch_peers(app: &AppHandle, st: &AppState) {
    let live = st.peers.list();
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut start = Vec::new();
    {
        let mut g = st.inner.lock().unwrap();
        let mut changed = false;
        for p in &live {
            let k = history::KnownPeer { id: p.id.clone(), name: p.name.clone(), os: p.os.clone(), addr: p.addr.to_string(), seen: today.clone() };
            match g.known.iter_mut().find(|x| x.id == p.id) {
                Some(x) if *x == k => {}
                Some(x) => { *x = k; changed = true; }
                None => { g.known.push(k); changed = true; }
            }
        }
        if changed {
            history::save(&st.dir.join("known_peers.json"), &g.known);
        }
        let Inner { jobs, sends, .. } = &mut *g;
        for j in jobs.iter_mut().filter(|j| j.kind == "send" && matches!(j.state, "waiting" | "retrying")) {
            let Some(c) = sends.get_mut(&j.id) else { continue };
            let Some(p) = live.iter().find(|p| Some(&p.id) == c.peer_id.as_ref()) else { continue };
            if j.state == "retrying" && p.addr == c.addr {
                continue;
            }
            if !p.compatible() {
                if j.state == "waiting" {
                    j.message = "상대 PC의 SID Share 버전이 달라 기다리는 중".into();
                }
                continue;
            }
            if let Some(h) = c.handle.take() {
                h.abort();
            }
            c.addr = p.addr;
            let woke = j.state == "waiting";
            j.state = "connecting";
            start.push((j.id.clone(), format!("{} → {}", j.title, j.peer), woke));
        }
    }
    for (id, name, woke) in start {
        if woke {
            st.log.info("I-SEND-007", format!("예약한 상대가 켜짐 · 보내기 시작 · {name}"));
            notify(app, "예약한 전송을 시작해요", &format!("{name} · 상대가 수락하면 보내요"));
        }
        start_send(app.clone(), id);
    }
}

/// 꺼진 기기를 목록에서 지운다 (예약된 작업은 그대로)
#[tauri::command]
fn forget_peer(app: AppHandle, id: String) {
    let st = app_state(&app);
    if let Some(device) = id.strip_prefix(PHONE) {
        st.phone.disconnect(device);
        return;
    }
    let mut g = st.inner.lock().unwrap();
    g.known.retain(|k| k.id != id);
    history::save(&st.dir.join("known_peers.json"), &g.known);
}

#[tauri::command]
fn search_history(app: AppHandle, q: String, kind: String) -> history::SearchResult {
    let st = app_state(&app);
    let g = st.inner.lock().unwrap();
    history::search(&g.history, &q, &kind)
}

#[tauri::command]
fn remove_job(app: AppHandle, id: String) {
    let st = app_state(&app);
    st.phone.cancel_out(&id);
    {
        let mut g = st.inner.lock().unwrap();
        if let Some(mut c) = g.sends.remove(&id) {
            if let Some(h) = c.handle.take() {
                h.abort();
            }
        }
        g.jobs.retain(|j| j.id != id);
    }
    st.save_sends(false);
}

#[tauri::command]
fn respond(app: AppHandle, id: String, dir: Option<String>, remember: bool, skip_identical: bool) -> Result<(), String> {
    let st = app_state(&app);
    let mut g = st.inner.lock().unwrap();
    let Some(pos) = g.requests.iter().position(|r| r.0.id == id) else { return Err("이미 처리된 요청이에요".into()) };
    let (req, tx) = g.requests.remove(pos);
    match dir {
        Some(d) => {
            if let Err(e) = std::fs::create_dir_all(&d) {
                g.requests.insert(pos, (req, tx));
                return Err(format!("폴더를 만들 수 없어요: {e}"));
            }
            g.cfg.recent_dirs.retain(|x| x != &d);
            g.cfg.recent_dirs.insert(0, d.clone());
            g.cfg.recent_dirs.truncate(6);
            if remember {
                g.cfg.remember.insert(req.from_id.clone(), d.clone());
            }
            let cfg = g.cfg.clone();
            if let Some(j) = g.jobs.iter_mut().find(|j| j.id == id) {
                j.state = "running";
                j.message = if skip_identical { "같은 파일 확인 중".into() } else { String::new() };
                j.dest = Some(d.clone());
            }
            drop(g);
            st.save_cfg(&cfg);
            st.log.info("I-RECV-001", format!("{} 님의 요청 수락 · 저장 위치 {d}", req.from_name));
            let _ = tx.send(Some(receive::AcceptOpts { dest: PathBuf::from(d), skip_identical }));
        }
        None => {
            if let Some(j) = g.jobs.iter_mut().find(|j| j.id == id) {
                j.state = "declined";
                j.message = "거절함".into();
            }
            drop(g);
            st.log.info("I-RECV-003", format!("{} 님의 요청 거절", req.from_name));
            record(&st, &id);
            let _ = tx.send(None);
        }
    }
    Ok(())
}

#[tauri::command]
fn reveal(app: AppHandle, path: String) {
    let _ = app.opener().reveal_item_in_dir(&path).or_else(|_| app.opener().open_path(&path, None::<&str>));
}

/// 기기 간 속도 측정 (+ 받을 디스크 쓰기 속도). 약 10~13초.
#[tauri::command]
async fn speed_test(app: AppHandle, peer_key: String, peer_name: String, peer_addr: String, disk_path: Option<String>) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering as AO};
    let st = app_state(&app);
    let addr: SocketAddr = peer_addr.parse().map_err(|_| "주소 형식 오류".to_string())?;
    {
        let mut g = st.inner.lock().unwrap();
        if matches!(g.speed.stage.as_str(), "ping" | "up1" | "upn" | "down" | "disk") {
            return Err("이미 측정 중이에요".into());
        }
        if g.jobs.iter().any(|j| matches!(j.state, "running" | "connecting" | "retrying")) {
            return Err("진행 중인 전송이 있어요. 끝난 뒤에 측정하면 정확해요".into());
        }
        g.speed = SpeedView { stage: "ping".into(), peer_name: peer_name.clone(), ..Default::default() };
    }
    st.log.info("I-SPD-000", format!("속도 측정 시작 · {peer_name} ({peer_addr})"));
    let st2 = st.clone();
    tauri::async_runtime::spawn(async move {
        let set = |f: &dyn Fn(&mut SpeedView)| f(&mut st2.inner.lock().unwrap().speed);
        // 실시간 속도 표시
        let live = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let live = live.clone();
            let stop = stop.clone();
            let st3 = st2.clone();
            tauri::async_runtime::spawn(async move {
                let mut prev = 0u64;
                let mut t = Instant::now();
                while !stop.load(AO::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let now = live.load(AO::Relaxed);
                    let rate = now.saturating_sub(prev) as f64 / t.elapsed().as_secs_f64();
                    prev = now;
                    t = Instant::now();
                    st3.inner.lock().unwrap().speed.live = rate;
                }
            });
        }
        let result: Result<SpeedRecord, String> = async {
            let (rtt, local_ip) = sidshare_core::speed::ping(addr, 10).await.map_err(|e| format!("{e:#}"))?;
            set(&|v| { v.rtt = Some(rtt); v.stage = "up1".into(); });
            let up1 = sidshare_core::speed::upload(addr, 1, 2500, live.clone()).await.map_err(|e| format!("{e:#}"))?;
            set(&|v| { v.up1 = Some(up1); v.stage = "upn".into(); });
            let upn = sidshare_core::speed::upload(addr, 4, 3000, live.clone()).await.map_err(|e| format!("{e:#}"))?;
            set(&|v| { v.upn = Some(upn); v.stage = "down".into(); });
            let down = sidshare_core::speed::download(addr, 4, 3000, live.clone()).await.map_err(|e| format!("{e:#}"))?;
            set(&|v| { v.down = Some(down); v.live = 0.0; });
            let mut disk_write = None;
            if let Some(d) = disk_path.clone() {
                set(&|v| v.stage = "disk".into());
                disk_write = tauri::async_runtime::spawn_blocking(move || disk_write_speed(std::path::Path::new(&d))).await.ok().and_then(|r| r.ok());
                set(&|v| v.disk_write = disk_write);
            }
            let ip = local_ip.to_string();
            let link = net::interfaces().into_iter().find(|i| i.ip == ip).map(|i| i.kind.to_string()).unwrap_or_else(|| "other".into());
            Ok(SpeedRecord {
                when: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
                peer_key: peer_key.clone(),
                peer_name: peer_name.clone(),
                rtt,
                up1,
                upn,
                down,
                link,
                disk_path: disk_path.clone(),
                disk_write,
            })
        }
        .await;
        stop.store(true, AO::Relaxed);
        match result {
            Ok(rec) => {
                st2.log.info("I-SPD-001", format!(
                    "속도 측정 · {} · 보내기 {:.0} MB/s (연결 1개 {:.0}) · 받기 {:.0} MB/s · 응답 {:.1} ms{}",
                    rec.peer_name, rec.upn / 1e6, rec.up1 / 1e6, rec.down / 1e6, rec.rtt,
                    rec.disk_write.map(|d| format!(" · 디스크 쓰기 {:.0} MB/s", d / 1e6)).unwrap_or_default()
                ));
                let mut g = st2.inner.lock().unwrap();
                g.speed.stage = "done".into();
                g.speed.live = 0.0;
                g.speed_history.push(rec);
                let n = g.speed_history.len();
                if n > 200 {
                    g.speed_history.drain(0..n - 200);
                }
                let _ = std::fs::write(st2.dir.join("speedtests.json"), serde_json::to_vec_pretty(&g.speed_history).unwrap_or_default());
            }
            Err(e) => {
                st2.log.warn("W-SPD-001", format!("속도 측정 실패 · {peer_name}"), e.clone());
                let mut g = st2.inner.lock().unwrap();
                g.speed.stage = "error".into();
                g.speed.live = 0.0;
                g.speed.error = e;
            }
        }
    });
    Ok(())
}

/// 디스크 쓰기 속도: 최대 1GB 또는 3초 동안 써서 디스크에 확실히 기록(sync)한 뒤 지운다
fn disk_write_speed(dir: &std::path::Path) -> std::io::Result<f64> {
    use std::io::Write;
    let path = dir.join(".sidshare-speedtest.tmp");
    let buf = vec![0x3Cu8; 8 << 20];
    let start = Instant::now();
    let mut written = 0u64;
    let r = (|| {
        let mut f = std::fs::File::create(&path)?;
        while written < (1u64 << 30) && start.elapsed() < Duration::from_secs(3) {
            f.write_all(&buf)?;
            written += buf.len() as u64;
        }
        f.sync_all()?;
        Ok::<_, std::io::Error>(())
    })();
    let secs = start.elapsed().as_secs_f64();
    let _ = std::fs::remove_file(&path);
    r?;
    Ok(written as f64 / secs.max(0.001))
}

/// 컴퓨터를 켤 때 자동 실행 (윈도우: 시작 프로그램, 맥: 로그인 항목)
fn apply_autostart(app: &AppHandle, on: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let al = app.autolaunch();
    let now = al.is_enabled().unwrap_or(false);
    let r = if on && !now { al.enable() } else if !on && now { al.disable() } else { Ok(()) };
    r.map_err(|e| e.to_string())
}

#[tauri::command]
fn set_autostart(app: AppHandle, on: bool) -> Result<(), String> {
    apply_autostart(&app, on)?;
    let st = app_state(&app);
    st.edit_cfg(|c| c.autostart = on);
    st.log.info("I-APP-004", format!("컴퓨터 켤 때 자동 실행 · {}", if on { "켬" } else { "끔" }));
    Ok(())
}

#[tauri::command]
fn set_update_mode(app: AppHandle, mode: String) -> Result<(), String> {
    if !matches!(mode.as_str(), "notify" | "auto_idle" | "manual") {
        return Err("알 수 없는 방식".into());
    }
    let st = app_state(&app);
    st.edit_cfg(|c| c.update_mode = mode.clone());
    st.log.info("I-UPD-020", format!("업데이트 방식 변경 · {mode}"));
    Ok(())
}

/// 이 PC에 맞는 최신 설치 파일 받기 (버전을 알면 파일로 바로, 아니면 릴리스 페이지)
#[tauri::command]
fn open_installer(app: AppHandle) {
    let ver = app_state(&app).inner.lock().unwrap().update.version.clone();
    let url = match ver {
        Some(v) => {
            let file = if cfg!(target_os = "windows") {
                format!("SID.Share_{v}_x64-setup.exe")
            } else {
                format!("SID.Share_{v}_universal.dmg")
            };
            format!("https://github.com/min2786/sidshare/releases/download/v{v}/{file}")
        }
        None => "https://github.com/min2786/sidshare/releases/latest".into(),
    };
    let _ = app.opener().open_url(url, None::<&str>);
}

#[tauri::command]
fn open_all_releases(app: AppHandle) {
    let _ = app.opener().open_url("https://github.com/min2786/sidshare/releases", None::<&str>);
}

#[tauri::command]
fn open_releases(app: AppHandle) {
    let _ = app.opener().open_url("https://github.com/min2786/sidshare/releases/latest", None::<&str>);
}

#[tauri::command]
fn set_name(app: AppHandle, name: String) {
    let st = app_state(&app);
    let cfg = st.edit_cfg(|c| c.name = name.trim().chars().take(40).collect());
    st.phone.set_name(cfg.name.clone());
    if let Some(port) = st.phone.port() {
        advertise(&st, port);
    }
    st.log.info("I-APP-003", format!("PC 이름 변경 · {}", cfg.name));
}

#[tauri::command]
fn add_manual_peer(app: AppHandle, name: String, addr: String) -> Result<(), String> {
    let addr = if addr.contains(':') { addr } else { format!("{addr}:{DEFAULT_PORT}") };
    addr.parse::<SocketAddr>().map_err(|_| "IP 주소 형식이 올바르지 않아요 (예: 192.168.0.31)".to_string())?;
    app_state(&app).edit_cfg(|c| {
        c.manual_peers.retain(|p| p.addr != addr);
        c.manual_peers.push(ManualPeer { name: if name.trim().is_empty() { addr.clone() } else { name }, addr });
    });
    Ok(())
}

#[tauri::command]
fn remove_manual_peer(app: AppHandle, addr: String) {
    app_state(&app).edit_cfg(|c| c.manual_peers.retain(|p| p.addr != addr));
}

#[tauri::command]
fn free_space(path: String) -> Option<u64> {
    fs2::available_space(&path).ok()
}

// ── 로그 ──

#[tauri::command]
fn get_logs(app: AppHandle) -> Vec<logs::LogEntry> {
    let st = app_state(&app);
    st.log.unseen_errors.store(0, Ordering::Relaxed);
    st.log.recent(2000)
}

fn log_header(st: &AppState) -> String {
    let g = st.inner.lock().unwrap();
    format!(
        "SID Share v{} 로그\nPC: {} · {} · IP {}\n만든 시각: {}",
        env!("CARGO_PKG_VERSION"),
        g.cfg.name,
        sidshare_core::this_os(),
        local_ip_address::local_ip().map(|i| i.to_string()).unwrap_or_default(),
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    )
}

#[tauri::command]
fn open_log_dir(app: AppHandle) {
    let st = app_state(&app);
    let _ = app.opener().open_path(st.log.dir.to_string_lossy(), None::<&str>);
}

#[tauri::command]
fn export_logs(app: AppHandle, path: String) -> Result<(), String> {
    let st = app_state(&app);
    std::fs::write(&path, st.log.export_text(&log_header(&st))).map_err(|e| e.to_string())
}

/// 로그를 텍스트 파일로 만들어 관리자 PC로 보낸다
#[tauri::command]
async fn send_logs(app: AppHandle, peer_name: String, peer_addr: String) -> Result<String, String> {
    let st = app_state(&app);
    let name = {
        let g = st.inner.lock().unwrap();
        g.cfg.name.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>()
    };
    let dir = std::env::temp_dir().join("sidshare-logs");
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(format!("SIDShare-log-{name}-{}.txt", chrono::Local::now().format("%Y%m%d-%H%M")));
    std::fs::write(&file, st.log.export_text(&log_header(&st))).map_err(|e| e.to_string())?;
    send_paths(app, peer_name, peer_addr, vec![file.to_string_lossy().into_owned()]).await
}

// ── 네트워크 진단 ──

#[derive(Serialize)]
struct NetReport {
    firewall: &'static str,
    port_ok: bool,
    port_error: Option<String>,
    discovery_ok: bool,
    discovery_error: Option<String>,
    peers: usize,
    interfaces: Vec<net::Iface>,
    iface: Option<String>,
    current_ip: String,
    os: &'static str,
}

#[tauri::command]
async fn net_check(app: AppHandle) -> NetReport {
    let st = app_state(&app);
    let firewall = tauri::async_runtime::spawn_blocking(net::firewall_status).await.unwrap_or("unknown");
    let peers = st.peers.list().len();
    let g = st.inner.lock().unwrap();
    NetReport {
        firewall,
        port_ok: g.listen_error.is_none(),
        port_error: g.listen_error.clone(),
        discovery_ok: g.discovery_error.is_none(),
        discovery_error: g.discovery_error.clone(),
        peers,
        interfaces: net::interfaces(),
        iface: g.cfg.iface.clone(),
        current_ip: local_ip_address::local_ip().map(|i| i.to_string()).unwrap_or_default(),
        os: sidshare_core::this_os(),
    }
}

#[tauri::command]
async fn fix_firewall(app: AppHandle) -> Result<(), String> {
    let st = app_state(&app);
    let r = tauri::async_runtime::spawn_blocking(net::fix_firewall).await.map_err(|e| e.to_string())?;
    match &r {
        Ok(()) => st.log.info("I-NET-002", "방화벽 규칙 다시 등록"),
        Err(e) => st.log.warn("W-NET-002", "방화벽 규칙 등록 실패", e.clone()),
    }
    r
}

#[tauri::command]
fn set_iface(app: AppHandle, ip: Option<String>) {
    let st = app_state(&app);
    let cfg = st.edit_cfg(|c| c.iface = ip);
    st.log.info("I-NET-003", format!("기기 찾기 네트워크 변경 · {}", cfg.iface.unwrap_or_else(|| "자동".into())));
}

#[tauri::command]
async fn probe(addr: String) -> Result<u64, String> {
    let a: SocketAddr = addr.parse().map_err(|_| "주소 형식 오류".to_string())?;
    net::probe(a).await
}

#[tauri::command]
fn restart_app(app: AppHandle) {
    let st = app_state(&app);
    st.save_sends(true);
    app.restart();
}

// ── 자동 업데이트 ──

async fn check_update_inner(app: &AppHandle, notify_user: bool) -> Result<Option<String>, String> {
    let st = app_state(app);
    let up = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
    let cfg = {
        let mut g = st.inner.lock().unwrap();
        g.cfg.last_checked = Some(chrono::Local::now().format("%Y-%m-%d %H:%M").to_string());
        if up.is_none() {
            g.update.version = None;
        }
        g.cfg.clone()
    };
    st.save_cfg(&cfg);
    let Some(up) = up else { return Ok(None) };
    let first = {
        let mut g = st.inner.lock().unwrap();
        let first = g.update.version.as_deref() != Some(up.version.as_str());
        g.update.version = Some(up.version.clone());
        g.update.notes = up.body.clone().unwrap_or_default();
        first
    };
    if first {
        st.log.info("I-UPD-001", format!("새 버전 v{} 있음", up.version));
        if notify_user {
            notify(app, "SID Share 새 버전이 있어요", &format!("v{} · 창 위쪽의 업데이트 버튼을 누르세요", up.version));
        }
    }
    Ok(Some(up.version))
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Option<String>, String> {
    check_update_inner(&app, false).await
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    let st = app_state(&app);
    let up = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
    let Some(up) = up else { return Err("이미 최신 버전이에요".into()) };
    {
        let mut g = st.inner.lock().unwrap();
        g.update.stage = "downloading".into();
        g.update.got = 0;
        g.update.total = 0;
        g.update.error.clear();
    }
    st.log.info("I-UPD-002", format!("v{} 업데이트 시작", up.version));
    let st2 = st.clone();
    let st3 = st.clone();
    let r = up
        .download_and_install(
            move |chunk, total| {
                let mut g = st2.inner.lock().unwrap();
                g.update.got += chunk as u64;
                g.update.total = total.unwrap_or(0);
            },
            move || {
                // 설치 직전: 전송 상태 저장 (다시 켜지면 이어서)
                st3.inner.lock().unwrap().update.stage = "installing".into();
                st3.save_sends(true);
            },
        )
        .await;
    match r {
        Ok(()) => {
            st.inner.lock().unwrap().update.stage = "restarting".into();
            st.log.info("I-UPD-010", format!("v{} 설치 완료 · 다시 시작", up.version));
            tokio::time::sleep(Duration::from_millis(1500)).await;
            app.restart();
        }
        Err(e) => {
            let msg = e.to_string();
            {
                let mut g = st.inner.lock().unwrap();
                g.update.stage = "error".into();
                g.update.error = msg.clone();
            }
            st.log.err("E-UPD-001", "업데이트 실패", msg.clone());
            Err(msg)
        }
    }
}

// ───────────────────────── 받기 ─────────────────────────

fn handle_incoming(app: AppHandle, mut rx: mpsc::UnboundedReceiver<receive::Incoming>) {
    let st = app_state(&app);
    tauri::async_runtime::spawn(async move {
        let mut speed_marks: HashMap<String, (Instant, u64)> = HashMap::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                receive::Incoming::Request { offer, from, respond } => {
                    let view = request_view(&st, &offer, from);
                    let job = recv_job(&offer, "asking", "수락을 기다리는 중", None);
                    st.log.info("I-RECV-000", format!("{} 님({})의 전송 요청 · {} · {}개 파일 · {}", offer.from_name, from.ip(), job.title, job.files, fmt_bytes(offer.total_bytes)));
                    if let Some(w) = &job.warn {
                        st.log.warn("W-SEQ-002", format!("받을 시퀀스에 누락 프레임 · {w}"), "");
                    }
                    {
                        let mut g = st.inner.lock().unwrap();
                        g.recv_names.insert(offer.job_id.clone(), search_names(&offer_files(&offer)));
                        g.jobs.retain(|j| j.id != offer.job_id);
                        g.jobs.push(job);
                        g.requests.push((view, respond));
                    }
                    notify(&app, &format!("{} 님의 전송 요청", offer.from_name), &format!("{}개 파일 · {}", offer.entries.len(), fmt_bytes(offer.total_bytes)));
                    show_main(&app);
                }
                receive::Incoming::Resumed { offer, dest } => {
                    st.log.info("I-RECV-004", format!("{} 님 다시 연결 · 이어받기 · {}", offer.from_name, dest.display()));
                    let mut g = st.inner.lock().unwrap();
                    g.recv_names.insert(offer.job_id.clone(), search_names(&offer_files(&offer)));
                    if !g.jobs.iter().any(|j| j.id == offer.job_id) {
                        g.jobs.push(recv_job(&offer, "running", "", Some(dest.to_string_lossy().into_owned())));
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
                            j.done = skipped_bytes.min(j.total);
                            j.message = if skipped_bytes > 0 { format!("{} 건너뜀 (이어받기·같은 파일)", fmt_bytes(skipped_bytes)) } else { String::new() };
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
                                j.speed = ema(j.speed, i);
                            }
                            j.done = done.min(j.total);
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
                        st.log.info("I-RECV-002", format!("{} · {}", info.0, info.1));
                        record(&st, &job_id);
                        notify(&app, &info.0, &info.1);
                    }
                    _ => {}
                },
                receive::Incoming::Incompatible { from_name, from, sender_version, sender_older } => {
                    let v = if sender_version.is_empty() { "옛 버전".to_string() } else { format!("v{sender_version}") };
                    let (title, body) = if sender_older {
                        (format!("{from_name} 님의 SID Share 업데이트가 필요해요"), format!("{from_name} 님({v})이 파일을 보내려 했지만 버전이 달라 받을 수 없었어요. 그 PC에서 SID Share를 업데이트하도록 알려주세요."))
                    } else {
                        st.inner.lock().unwrap().blocked_by_old = Some(sender_version.clone());
                        let _ = check_update_inner(&app, false).await;
                        ("SID Share를 업데이트해 주세요".to_string(), format!("{from_name} 님({v})이 파일을 보내려 했지만 이 PC가 옛 버전이라 받을 수 없었어요."))
                    };
                    st.log.warn("W-VER-002", format!("버전이 달라 받지 못함 · {from_name} ({}) {v}", from.ip()), body.clone());
                    notify(&app, &title, &body);
                }
                receive::Incoming::Failed { job_id, error } => {
                    let (lv, code) = logs::classify(&error);
                    let mut first = None;
                    let mut name = String::new();
                    let mut known = false;
                    st.with_job(&job_id, |j| {
                        known = true;
                        name = format!("{} ← {}", j.title, j.peer);
                        if j.state == "done" || j.state == "declined" {
                            return;
                        }
                        let disk = code.starts_with("E-DISK");
                        j.state = if disk { "failed" } else { "interrupted" };
                        j.speed = 0.0;
                        j.message = if disk { format!("{error} · 로그에서 해결 방법 확인") } else { format!("{error} · 다시 연결되면 자동 재개") };
                        if !j.notified_problem {
                            j.notified_problem = true;
                            first = Some((disk, format!("{} · 받은 부분은 저장됐어요", j.title)));
                        }
                    });
                    if !known && error.contains("SID Share 연결이 아님") {
                        continue;
                    }
                    if first.is_some() || !known {
                        st.log.write(lv, code, format!("받기 중단 · {name}"), error.clone());
                    }
                    if let Some((disk, body)) = first {
                        if disk {
                            record(&st, &job_id);
                        }
                        notify(&app, if disk { "받기 실패" } else { "연결이 끊겨 잠시 멈췄어요" }, &body);
                    }
                }
            }
        }
    });
}

// ───────────────────────── 휴대폰과 주고받기 ─────────────────────────

fn default_phone_dir(app: &AppHandle) -> PathBuf {
    app.path().download_dir().unwrap_or_else(|_| std::env::temp_dir()).join("SID Share 휴대폰")
}

/// 휴대폰 웹 서버에서 오는 일을 화면의 작업 목록·알림으로
fn handle_phone(app: AppHandle, mut rx: mpsc::UnboundedReceiver<phone::Event>) {
    tauri::async_runtime::spawn(async move {
        let st = app_state(&app);
        let mut last: HashMap<String, (u64, Instant)> = HashMap::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                phone::Event::Ask { name } => {
                    st.log.info("I-PHONE-001", format!("휴대폰 연결 요청 · {name}"));
                    st.inner.lock().unwrap().open_view = Some("phone".into());
                    notify(&app, "휴대폰 연결 요청", &format!("{name}이(가) 연결하려고 해요. SID Share에서 허용하세요."));
                    show_main(&app);
                }
                phone::Event::Progress { id, peer, title, files, total, done, dest } => {
                    let now = Instant::now();
                    let inst = match last.get(&id) {
                        Some((d, t)) if done > *d && now.duration_since(*t).as_secs_f64() > 0.2 => Some((done - d) as f64 / now.duration_since(*t).as_secs_f64()),
                        _ => None,
                    };
                    if inst.is_some() || !last.contains_key(&id) {
                        last.insert(id.clone(), (done, now));
                    }
                    let mut g = st.inner.lock().unwrap();
                    match g.jobs.iter_mut().find(|j| j.id == id) {
                        Some(j) => {
                            j.done = done;
                            if j.state != "done" {
                                j.state = "running";
                                j.message.clear();
                            }
                            if let Some(i) = inst {
                                j.speed = ema(j.speed, i);
                            }
                        }
                        None => {
                            drop(g);
                            st.log.info("I-PHONE-002", format!("{peer}에서 받기 시작 · {title} · {files}개 · {}", fmt_bytes(total)));
                            g = st.inner.lock().unwrap();
                            g.jobs.push(JobView {
                                id, kind: "recv", peer, title, files, total, done, speed: 0.0, state: "running", message: String::new(),
                                dest: Some(dest), warn: None, group: None, notified_problem: false,
                            });
                        }
                    }
                }
                phone::Event::Done { id, peer, files, total, dest, names } => {
                    last.remove(&id);
                    st.inner.lock().unwrap().recv_names.insert(id.clone(), names);
                    st.with_job(&id, |j| {
                        j.state = "done";
                        j.done = total;
                        j.speed = 0.0;
                        j.message = format!("{dest}에 저장");
                    });
                    record(&st, &id);
                    st.log.info("I-PHONE-003", format!("{peer}에서 받기 완료 · {files}개 · {} · {dest}", fmt_bytes(total)));
                    notify(&app, "휴대폰에서 받기 완료", &format!("{peer} · {files}개 파일 · {}", fmt_bytes(total)));
                }
                phone::Event::Stalled { id } => {
                    st.with_job(&id, |j| {
                        if j.state == "running" {
                            j.state = "interrupted";
                            j.speed = 0.0;
                            j.message = "휴대폰 연결이 멈췄어요 · 휴대폰에서 SID Share 화면을 다시 열면 이어서 받아요".into();
                        }
                    });
                }
                phone::Event::OutProgress { id, done } => {
                    let now = Instant::now();
                    let inst = last.get(&id).and_then(|(d, t)| {
                        let dt = now.duration_since(*t).as_secs_f64();
                        (done > *d && dt > 0.2).then(|| (done - d) as f64 / dt)
                    });
                    if inst.is_some() || !last.contains_key(&id) {
                        last.insert(id.clone(), (done, now));
                    }
                    st.with_job(&id, |j| {
                        j.done = done;
                        if j.state != "paused" {
                            j.state = "running";
                            j.message.clear();
                            if let Some(i) = inst {
                                j.speed = ema(j.speed, i);
                            }
                        }
                    });
                }
                phone::Event::OutDone { id } => {
                    last.remove(&id);
                    let mut what = String::new();
                    st.with_job(&id, |j| {
                        j.state = "done";
                        j.done = j.total;
                        j.speed = 0.0;
                        j.message = "휴대폰에 저장됨".into();
                        what = format!("{} → {}", j.title, j.peer);
                    });
                    record(&st, &id);
                    st.log.info("I-PHONE-006", format!("휴대폰으로 보내기 완료 · {what}"));
                    notify(&app, "보내기 완료", &what);
                }
                phone::Event::OutDeclined { id } => {
                    last.remove(&id);
                    let mut what = String::new();
                    st.with_job(&id, |j| {
                        j.state = "declined";
                        j.speed = 0.0;
                        j.message = "휴대폰에서 받지 않았어요".into();
                        what = format!("{} → {}", j.title, j.peer);
                    });
                    record(&st, &id);
                    st.log.warn("W-PHONE-003", format!("휴대폰에서 거절됨 · {what}"), "");
                }
                phone::Event::Trusted(list) => {
                    st.edit_cfg(|c| c.phone_trusted = list);
                }
                phone::Event::Registered(list) => {
                    st.edit_cfg(|c| c.phone_registered = list);
                }
            }
        }
    });
}

/// 아이폰 앱의 기기 목록에 이 PC가 뜨게 한다
fn advertise(st: &AppState, port: u16) {
    let (id, name) = {
        let g = st.inner.lock().unwrap();
        (g.cfg.id.clone(), g.cfg.name.clone())
    };
    if let Err(e) = mdns::advertise(&id, &name, port) {
        st.log.warn("W-PHONE-002", "아이폰 자동 찾기를 켜지 못함", e);
    }
}

/// 기기 목록에서 휴대폰은 주소 자리에 "phone:기기ID"를 쓴다
const PHONE: &str = "phone:";

/// 휴대폰으로 보내기: 목록에 올려 두면 휴대폰 앱이 가져간다
async fn send_to_phone(app: &AppHandle, name: &str, device: &str, paths: Vec<PathBuf>, group: Option<String>) -> Result<String, String> {
    let st = app_state(app);
    let first = paths.first().map(|p| p.to_string_lossy().into_owned());
    let items = tokio::task::spawn_blocking(move || sidshare_core::scan::scan(&paths)).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))?;
    if items.is_empty() {
        return Err("보낼 파일이 없어요".into());
    }
    let files: Vec<(String, u64)> = items.iter().map(|i| (i.entry.path.clone(), i.entry.size)).collect();
    let (_, title, warn) = summarize(&files);
    let total = files.iter().map(|f| f.1).sum();
    let id = uuid::Uuid::new_v4().to_string();
    let online = st.phone.peers().iter().any(|p| p.device == device && p.online);
    let (state, message) = if online { ("connecting", "휴대폰에서 받기를 기다리는 중") } else { ("waiting", "휴대폰에서 SID Share를 켜면 보내요 (이 PC의 SID Share는 켜 두세요)") };
    st.log.info("I-PHONE-005", format!("휴대폰으로 보내기 · {title} → {name} · {}개 · {}", files.len(), fmt_bytes(total)));
    {
        let mut g = st.inner.lock().unwrap();
        g.recv_names.insert(id.clone(), search_names(&files));
        g.jobs.push(JobView { id: id.clone(), kind: "send", peer: name.into(), title: title.clone(), files: files.len(), total, done: 0, speed: 0.0, state, message: message.into(), dest: first, warn, group, notified_problem: false });
    }
    st.phone.send_out(&id, device, title, items.into_iter().map(|i| phone::OutFile { path: i.abs, name: i.entry.path, size: i.entry.size }).collect());
    Ok(id)
}

#[tauri::command]
async fn phone_open(app: AppHandle) -> Result<(), String> {
    let st = app_state(&app);
    let r = st.phone.open().await;
    match &r {
        Ok(port) => {
            st.log.info("I-PHONE-000", format!("휴대폰 연결 열기 · 포트 {port}"));
            advertise(&st, *port);
        }
        Err(e) => st.log.err("E-PHONE-001", "휴대폰 연결 서버를 열지 못함", e.clone()),
    }
    r.map(|_| ())
}

#[tauri::command]
fn phone_new_code(app: AppHandle) {
    app_state(&app).phone.new_code();
}

#[tauri::command]
fn phone_decide(app: AppHandle, id: String, allow: bool) {
    let st = app_state(&app);
    st.phone.decide(&id, allow);
    st.log.info("I-PHONE-004", if allow { "휴대폰 연결 허용" } else { "휴대폰 연결 거절" }.to_string());
}

#[tauri::command]
fn phone_disconnect(app: AppHandle, id: String) {
    app_state(&app).phone.disconnect(&id);
}

#[tauri::command]
fn phone_forget_web(app: AppHandle) {
    app_state(&app).phone.forget_web();
}

#[tauri::command]
fn phone_add_shared(app: AppHandle, paths: Vec<String>) {
    app_state(&app).phone.add_shared(paths.into_iter().map(PathBuf::from).collect());
}

#[tauri::command]
fn phone_remove_shared(app: AppHandle, index: usize) {
    app_state(&app).phone.remove_shared(index);
}

#[tauri::command]
fn phone_set_dir(app: AppHandle, path: Option<String>) {
    let st = app_state(&app);
    let root = path.clone().map(PathBuf::from).unwrap_or_else(|| default_phone_dir(&app));
    st.phone.set_root(root);
    st.edit_cfg(|c| c.phone_dir = path);
}

#[tauri::command]
fn phone_set_ask(app: AppHandle, on: bool) {
    let st = app_state(&app);
    st.phone.set_ask(on);
    st.edit_cfg(|c| c.phone_ask = on);
}

fn request_view(st: &AppState, offer: &Offer, from: SocketAddr) -> RequestView {
    let (mut groups, _, _) = summarize(&offer_files(offer));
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
    let args: Vec<String> = args.into_iter().collect();
    if shellmenu::parse_send_to(&args).is_some() {
        return Vec::new();
    }
    args.into_iter().skip(1).filter(|a| !a.starts_with('-') && std::path::Path::new(a).exists()).collect()
}

/// 탐색기 "바로 보내기"로 들어온 요청: 잠깐 모았다가(여러 파일 선택) 한 번에 보낸다
fn queue_direct(st: &AppState, args: &[String]) -> bool {
    let Some((addr, name, files)) = shellmenu::parse_send_to(args) else { return false };
    let mut g = st.inner.lock().unwrap();
    let e = g.direct.entry(addr).or_insert_with(|| (name, Vec::new(), Instant::now()));
    for f in files {
        if !e.1.contains(&f) {
            e.1.push(f);
        }
    }
    e.2 = Instant::now();
    true
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(st) = app.try_state::<Arc<AppState>>() {
                if queue_direct(&st, &argv) {
                    return; // 창을 열지 않고 바로 보내기
                }
            }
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
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--autostart"])))
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = app.path().app_config_dir()?;
            let log = logs::Logger::new(dir.join("logs"));
            let mut cfg: Config = std::fs::read(dir.join("config.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            if cfg.id.is_empty() {
                cfg.id = uuid::Uuid::new_v4().to_string();
            }
            if cfg.name.is_empty() {
                cfg.name = sidshare_core::this_device_name();
            }
            if cfg.version_since.as_ref().map(|(v, _)| v.as_str()) != Some(env!("CARGO_PKG_VERSION")) {
                cfg.version_since = Some((env!("CARGO_PKG_VERSION").into(), chrono::Local::now().format("%Y-%m-%d").to_string()));
            }
            log.info("I-APP-001", format!("SID Share v{} 시작 · {} · {}", env!("CARGO_PKG_VERSION"), cfg.name, sidshare_core::this_os()));

            let iface = cfg.iface.as_deref().and_then(|s| s.parse::<Ipv4Addr>().ok()).unwrap_or(Ipv4Addr::UNSPECIFIED);
            receive::set_app_version(env!("CARGO_PKG_VERSION"));
            let announce = discovery::announce_for(&cfg.id, &cfg.name, DEFAULT_PORT, env!("CARGO_PKG_VERSION"));
            let (peers, disc_err) = match tauri::async_runtime::block_on(discovery::start(announce, DISCOVERY_PORT, iface)) {
                Ok(t) => (t, None),
                Err(e) => {
                    log.err("E-NET-001", "기기 자동 발견 시작 실패", format!("{e:#}"));
                    (discovery::PeerTable::default(), Some(format!("기기 자동 발견을 시작하지 못했어요: {e:#}")))
                }
            };

            let phone_root = cfg.phone_dir.clone().map(PathBuf::from).unwrap_or_else(|| default_phone_dir(&handle));
            let (phone_hub, phone_rx) = phone::Hub::new(cfg.id.clone(), cfg.name.clone(), phone_root, cfg.phone_ask, cfg.phone_trusted.clone(), cfg.phone_registered.clone());
            let state = Arc::new(AppState {
                phone: phone_hub,
                cache: Mutex::new(SlowCache::default()),
                inner: Mutex::new(Inner {
                    cfg: cfg.clone(),
                    jobs: Vec::new(),
                    sends: HashMap::new(),
                    requests: Vec::new(),
                    staged: staged_from_args(std::env::args()),
                    listen_error: None,
                    discovery_error: disc_err,
                    update: UpdateView { stage: "idle".into(), ..Default::default() },
                    blocked_by_old: None,
                    open_view: None,
                    direct: HashMap::new(),
                    speed: SpeedView { stage: "idle".into(), ..Default::default() },
                    speed_history: std::fs::read(dir.join("speedtests.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(),
                    known: history::load(&dir.join("known_peers.json")),
                    history: history::load(&dir.join("history.json")),
                    recv_names: HashMap::new(),
                }),
                dir: dir.clone(),
                peers,
                log,
            });
            state.save_cfg(&cfg);
            app.manage(state.clone());
            handle_phone(handle.clone(), phone_rx);
            // 아이폰 앱이 이 PC를 바로 찾을 수 있게 켜 둔다
            let h = handle.clone();
            tauri::async_runtime::spawn(async move {
                let _ = phone_open(h).await;
            });
            let start_args: Vec<String> = std::env::args().collect();
            if let Err(e) = apply_autostart(&handle, cfg.autostart) {
                state.log.warn("W-APP-004", format!("자동 실행 설정 실패 · {e}"), "");
            }
            // 컴퓨터를 켤 때 자동 실행된 경우엔 창 없이 트레이에서 대기
            if !start_args.iter().any(|a| a == "--autostart") {
                show_main(&handle);
            }
            queue_direct(&state, &start_args);

            // 탐색기 "바로 보내기" 요청 처리: 마지막 요청 후 0.7초 동안 더 없으면 묶어서 보낸다
            let st6 = state.clone();
            let h6 = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let ready: Vec<(String, String, Vec<String>)> = {
                        let mut g = st6.inner.lock().unwrap();
                        let keys: Vec<String> = g.direct.iter().filter(|(_, v)| v.2.elapsed() > Duration::from_millis(700)).map(|(k, _)| k.clone()).collect();
                        keys.into_iter().filter_map(|k| g.direct.remove(&k).map(|v| (k, v.0, v.1))).collect()
                    };
                    for (addr, name, files) in ready {
                        let first = std::path::Path::new(&files[0]).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let what = if files.len() > 1 { format!("{first} 외 {}개", files.len() - 1) } else { first };
                        st6.log.info("I-SEND-005", format!("탐색기에서 바로 보내기 · {what} → {name}"));
                        match send_paths(h6.clone(), name.clone(), addr, files).await {
                            Ok(_) => notify(&h6, &format!("{name} 님에게 보내는 중"), &format!("{what} · 상대가 수락하면 시작해요")),
                            Err(e) => {
                                notify(&h6, "보내지 못했어요", &format!("{name} · {e}"));
                                show_main(&h6);
                            }
                        }
                    }
                }
            });

            // 끝나지 않은 보내기 작업 복원 (업데이트 직후면 자동으로 이어 보내기)
            let saved: Vec<SavedSend> = std::fs::read(dir.join("sends.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            for s in saved {
                let Ok(addr) = s.addr.parse::<SocketAddr>() else { continue };
                if s.waiting {
                    add_send_job(&state, &s.id, s.peer.clone(), addr, s.paths.iter().map(PathBuf::from).collect(), s.title.clone(), s.files, s.total, s.done, s.warn.clone(), None, "waiting", WAIT_MSG.into(), s.group.clone(), s.peer_id.clone());
                    continue;
                }
                let msg = if s.auto_resume { "업데이트 후 이어서 보내는 중".to_string() } else { "앱을 다시 켜서 멈춤 · ▶ 눌러 이어서 보내기".to_string() };
                add_send_job(&state, &s.id, s.peer.clone(), addr, s.paths.iter().map(PathBuf::from).collect(), s.title.clone(), s.files, s.total, s.done, s.warn.clone(), None, "paused", msg, s.group.clone(), s.peer_id.clone());
                if s.auto_resume {
                    state.log.info("I-UPD-011", format!("업데이트 후 이어 보내기 · {} → {}", s.title, s.peer));
                    start_send(handle.clone(), s.id.clone());
                }
            }
            state.save_sends(false);

            // 받기 서버
            let (tx, rx) = mpsc::unbounded_channel();
            handle_incoming(handle.clone(), rx);
            let book = receive::ResumeBook::with_file(dir.join("resume.json"));
            let st2 = state.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = receive::serve(DEFAULT_PORT, tx, book).await {
                    st2.log.err("E-PORT-001", format!("받기 포트 {DEFAULT_PORT}를 열지 못함"), format!("{e:#}"));
                    st2.inner.lock().unwrap().listen_error = Some(format!("받기 포트 {DEFAULT_PORT}를 열지 못했어요 · 다른 SID Share가 이미 실행 중인지 확인하세요"));
                }
            });

            // 기기 수 변화 기록 + 업데이트 확인 (시작 15초 후, 이후 6시간마다)
            let st4 = state.clone();
            let h4 = handle.clone();
            tauri::async_runtime::spawn(async move {
                let mut last_peers = usize::MAX;
                let mut tick = 0u64;
                loop {
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    let n = st4.peers.list().len();
                    if n != last_peers {
                        st4.log.info("I-NET-001", format!("주변 기기 {n}대"));
                        last_peers = n;
                    }
                    let mode = st4.inner.lock().unwrap().cfg.update_mode.clone();
                    if mode != "manual" && tick % (6 * 60 * 4) == 0 {
                        if let Err(e) = check_update_inner(&h4, mode == "notify").await {
                            st4.log.warn("W-UPD-001", "업데이트 확인 실패", e);
                        }
                    }
                    // 쉴 때 자동 설치: 새 버전이 있고 진행 중인 전송·요청이 없을 때
                    if mode == "auto_idle" {
                        let ready = {
                            let g = st4.inner.lock().unwrap();
                            let idle = !g.jobs.iter().any(|j| matches!(j.state, "running" | "connecting" | "retrying" | "asking" | "interrupted")) && g.requests.is_empty();
                            idle && g.update.version.is_some() && matches!(g.update.stage.as_str(), "idle" | "")
                        };
                        if ready {
                            let v = st4.inner.lock().unwrap().update.version.clone().unwrap_or_default();
                            st4.log.info("I-UPD-021", format!("쉬는 중 · v{v} 자동 설치"));
                            notify(&h4, "SID Share를 업데이트해요", &format!("v{v} 설치 후 다시 시작해요"));
                            let h5 = h4.clone();
                            tauri::async_runtime::spawn(async move {
                                let _ = install_update(h5).await;
                            });
                        }
                    }
                    tick += 1;
                }
            });

            // 트레이
            // 오른쪽 클릭 메뉴: 버전 정보 + 열기 + 업데이트 확인 + 종료
            let version = MenuItem::with_id(app, "version", format!("SID Share v{}", env!("CARGO_PKG_VERSION")), false, None::<&str>)?;
            let sep1 = tauri::menu::PredefinedMenuItem::separator(app)?;
            let open = MenuItem::with_id(app, "open", "SID Share 열기", true, None::<&str>)?;
            let check = MenuItem::with_id(app, "check_update", "업데이트 확인", true, None::<&str>)?;
            let sep2 = tauri::menu::PredefinedMenuItem::separator(app)?;
            let quit = MenuItem::with_id(app, "quit", "종료", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&version, &sep1, &open, &check, &sep2, &quit])?;
            let version_item = version.clone();
            let idle_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
            let busy_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-active.png"))?;
            let tray = TrayIconBuilder::with_id("main")
                .icon(idle_icon.clone())
                .tooltip("SID Share")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "open" => show_main(app),
                    "check_update" => {
                        // 버전 정보 화면을 열고 바로 확인
                        if let Some(st) = app.try_state::<Arc<AppState>>() {
                            st.inner.lock().unwrap().open_view = Some("about-check".into());
                        }
                        show_main(app);
                    }
                    "quit" => {
                        if let Some(st) = app.try_state::<Arc<AppState>>() {
                            st.save_sends(false);
                            st.log.info("I-APP-002", "SID Share 종료");
                        }
                        app.exit(0)
                    }
                    _ => {}
                })
                // 한 번 클릭은 아무 동작 없음, 두 번 클릭하면 창 열기
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = e {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;

            let st3 = state.clone();
            let h7 = handle.clone();
            tauri::async_runtime::spawn(async move {
                let mut busy_prev = false;
                let mut upd_prev: Option<String> = None;
                let mut menu_prev: Option<Vec<shellmenu::MenuPeer>> = None;
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    watch_peers(&h7, &st3);
                    // 탐색기 오른쪽 클릭 "바로 보내기" 하위 메뉴를 주변 기기로 갱신
                    let mut menu: Vec<shellmenu::MenuPeer> = st3
                        .peers
                        .list()
                        .into_iter()
                        .map(|p| shellmenu::MenuPeer {
                            usable: p.compatible(),
                            meta: match p.os.as_str() { "macos" => "Mac".into(), "windows" => "Windows".into(), o => o.to_string() },
                            name: p.name,
                            addr: p.addr.to_string(),
                        })
                        .collect();
                    {
                        let g = st3.inner.lock().unwrap();
                        for m in &g.cfg.manual_peers {
                            if !menu.iter().any(|p| p.addr == m.addr) {
                                menu.push(shellmenu::MenuPeer { name: m.name.clone(), addr: m.addr.clone(), meta: "IP 직접".into(), usable: true });
                            }
                        }
                    }
                    if menu_prev.as_ref() != Some(&menu) {
                        let m2 = menu.clone();
                        let _ = tauri::async_runtime::spawn_blocking(move || shellmenu::write(&m2)).await;
                        menu_prev = Some(menu);
                    }
                    // 새 버전이 있으면 메뉴의 버전 줄에 표시
                    let upd = st3.inner.lock().unwrap().update.version.clone();
                    if upd != upd_prev {
                        let text = match &upd {
                            Some(v) => format!("SID Share v{} · 새 버전 v{v} 있음", env!("CARGO_PKG_VERSION")),
                            None => format!("SID Share v{}", env!("CARGO_PKG_VERSION")),
                        };
                        let _ = version_item.set_text(text);
                        upd_prev = upd;
                    }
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
            get_state, forget_peer, search_history, send_paths, send_paths_multi, path_summary, pause_job, resume_job, remove_job, respond, reveal, set_name, add_manual_peer, remove_manual_peer, free_space,
            get_logs, open_log_dir, export_logs, send_logs,
            net_check, fix_firewall, set_iface, probe, restart_app,
            set_autostart, check_update, install_update, phone_open, phone_new_code, phone_decide, phone_disconnect, phone_forget_web, phone_add_shared, phone_remove_shared, phone_set_dir, phone_set_ask, open_releases, speed_test, set_update_mode, open_installer, open_all_releases
        ])
        .run(tauri::generate_context!())
        .expect("SID Share 실행 실패");
}
