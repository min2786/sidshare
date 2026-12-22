//! 휴대폰과 주고받기 — 같은 와이파이의 휴대폰 브라우저가 앱 설치 없이 접속하는 작은 웹 서버
//!
//! 흐름: PC가 QR(주소 + 일회용 코드)을 보여줌 → 휴대폰이 열어서 코드로 연결 요청
//! → 처음 보는 휴대폰이면 PC에서 허용 → 연결 토큰으로 올리기(이어받기 가능)·받기

use axum::{
    body::Body,
    extract::{ConnectInfo, DefaultBodyLimit, Path as UrlPath, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{io::AsyncWriteExt, sync::mpsc};
use tower::ServiceExt;

pub const PORT: u16 = 53319;
const CODE_LIFE: u64 = 10 * 60;
const PAGE: &str = include_str!("../../ui-phone/index.html");
const LOGO: &[u8] = include_bytes!("../../ui/assets/sid-logo.png");

/// PC 화면 쪽으로 알리는 일
pub enum Event {
    /// 처음 보는 휴대폰이 연결을 요청함
    Ask { name: String },
    /// 받는 중 (화면의 작업 한 줄)
    Progress { id: String, peer: String, title: String, files: usize, total: u64, done: u64, dest: String },
    Done { id: String, peer: String, files: usize, total: u64, dest: String, names: Vec<String> },
    /// 한동안 아무것도 오지 않음 (화면을 껐거나 와이파이가 끊김)
    Stalled { id: String },
    /// 허용한 휴대폰 목록이 바뀜 (설정에 저장)
    Trusted(Vec<String>),
}

struct Pending {
    id: String,
    device: String,
    name: String,
    ip: String,
    /// None: 기다리는 중 / Some(true): 허용 / Some(false): 거절
    answer: Option<bool>,
    token: Option<String>,
}

struct Device {
    token: String,
    device: String,
    name: String,
    ip: String,
    seen: Instant,
}

struct UpFile {
    size: u64,
    path: PathBuf,
    done: u64,
    complete: bool,
}

/// 기록 검색용 파일 이름
fn file_names(files: &[UpFile]) -> Vec<String> {
    files.iter().take(crate::history::MAX_NAMES).filter_map(|f| f.path.file_name().map(|n| n.to_string_lossy().into_owned())).collect()
}

struct Upload {
    peer: String,
    dir: PathBuf,
    title: String,
    files: Vec<UpFile>,
    total: u64,
    active: Instant,
    finished: bool,
    stalled: bool,
}

struct Inner {
    port: Option<u16>,
    code: String,
    code_until: u64,
    pc_name: String,
    pending: Vec<Pending>,
    devices: Vec<Device>,
    shared: Vec<PathBuf>,
    root: PathBuf,
    ask_new: bool,
    trusted: Vec<String>,
    uploads: HashMap<String, Upload>,
    qr: (String, String),
}

pub struct Hub {
    inner: Mutex<Inner>,
    ev: mpsc::UnboundedSender<Event>,
}

#[derive(Serialize)]
pub struct PhoneView {
    running: bool,
    port: u16,
    code: String,
    /// 코드가 끝나는 시각 (유닉스 초)
    code_until: u64,
    url: String,
    qr: String,
    pending: Vec<PendingView>,
    devices: Vec<DeviceView>,
    shared: Vec<SharedView>,
    dir: String,
    ask: bool,
}
#[derive(Serialize)]
struct PendingView {
    id: String,
    name: String,
    ip: String,
}
#[derive(Serialize)]
struct DeviceView {
    id: String,
    name: String,
    ip: String,
    active: bool,
    /// 이 휴대폰에서 받는 중인 작업
    job: Option<String>,
}
#[derive(Serialize)]
struct SharedView {
    name: String,
    size: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn new_code() -> String {
    const ABC: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let b = uuid::Uuid::new_v4().into_bytes();
    let s: String = b.iter().take(8).map(|x| ABC[(*x as usize) % ABC.len()] as char).collect();
    format!("{}-{}", &s[..4], &s[4..])
}

/// 브라우저 정보로 휴대폰 이름 짓기
fn device_name(ua: &str) -> String {
    let browser = if ua.contains("SamsungBrowser") {
        "삼성 인터넷"
    } else if ua.contains("CriOS") || ua.contains("Chrome") {
        "Chrome"
    } else if ua.contains("FxiOS") || ua.contains("Firefox") {
        "Firefox"
    } else if ua.contains("Safari") {
        "Safari"
    } else {
        "브라우저"
    };
    let dev = if ua.contains("iPad") {
        "iPad".to_string()
    } else if ua.contains("iPhone") {
        "iPhone".to_string()
    } else if let Some(i) = ua.find("Android") {
        // "Android 14; SM-S918N)" → 모델명
        ua[i..].split(';').nth(1).map(|m| m.split(')').next().unwrap_or("").split(" Build").next().unwrap_or("").trim().to_string()).filter(|m| !m.is_empty() && m != "K").unwrap_or_else(|| "Android".into())
    } else {
        "휴대폰".to_string()
    };
    format!("{dev} · {browser}")
}

/// 윈도우·맥에서 못 쓰는 글자 빼기
fn clean_name(n: &str) -> String {
    let base = n.rsplit(['/', '\\']).next().unwrap_or(n);
    let s: String = base.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c }).collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() { "파일".into() } else { s }
}

/// 같은 이름이 있으면: 이어받던 조각 → 이어서 / 같은 크기 → 이미 받음 / 아니면 "이름 (1).확장자"
fn pick_target(dir: &Path, name: &str, size: u64) -> (PathBuf, u64, bool) {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 0..1000 {
        let cand = if n == 0 { name.to_string() } else { format!("{stem} ({n}){ext}") };
        let p = dir.join(&cand);
        let part = part_of(&p);
        if let Ok(m) = std::fs::metadata(&part) {
            return (p, m.len().min(size), false);
        }
        match std::fs::metadata(&p) {
            Ok(m) if m.len() == size => return (p, size, true),
            Ok(_) => continue,
            Err(_) => return (p, 0, false),
        }
    }
    (dir.join(name), 0, false)
}

fn part_of(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".sidpart");
    PathBuf::from(s)
}

fn qr_svg(text: &str) -> String {
    use qrcode::{render::svg, EcLevel, QrCode};
    QrCode::with_error_correction_level(text, EcLevel::H)
        .map(|c| c.render::<svg::Color>().quiet_zone(false).min_dimensions(200, 200).dark_color(svg::Color("#2B2D2F")).light_color(svg::Color("#FFFFFF")).build())
        .unwrap_or_default()
}

impl Hub {
    pub fn new(pc_name: String, root: PathBuf, ask_new: bool, trusted: Vec<String>) -> (Arc<Self>, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let hub = Arc::new(Self {
            inner: Mutex::new(Inner {
                port: None,
                code: new_code(),
                code_until: now() + CODE_LIFE,
                pc_name,
                pending: vec![],
                devices: vec![],
                shared: vec![],
                root,
                ask_new,
                trusted,
                uploads: HashMap::new(),
                qr: (String::new(), String::new()),
            }),
            ev: tx,
        });
        (hub, rx)
    }

    /// 웹 서버 켜기 (이미 켜져 있으면 그대로). 코드가 끝났으면 새로 만든다.
    pub async fn open(self: &Arc<Self>) -> Result<u16, String> {
        {
            let mut g = self.inner.lock().unwrap();
            if g.code_until <= now() + 30 {
                g.code = new_code();
                g.code_until = now() + CODE_LIFE;
            }
            if let Some(p) = g.port {
                return Ok(p);
            }
        }
        let mut last = String::new();
        for port in PORT..PORT + 10 {
            match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
                Ok(l) => {
                    self.inner.lock().unwrap().port = Some(port);
                    let app = router(self.clone());
                    tokio::spawn(async move {
                        let _ = axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>()).await;
                    });
                    let me = self.clone();
                    tokio::spawn(async move { me.watch().await });
                    return Ok(port);
                }
                Err(e) => last = e.to_string(),
            }
        }
        Err(format!("휴대폰 연결용 포트를 열지 못했어요 ({last})"))
    }

    /// 올리기가 한동안 멈추면 알린다
    async fn watch(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let mut g = self.inner.lock().unwrap();
            for (id, u) in g.uploads.iter_mut() {
                if !u.finished && !u.stalled && u.active.elapsed() > Duration::from_secs(15) {
                    u.stalled = true;
                    let _ = self.ev.send(Event::Stalled { id: id.clone() });
                }
            }
        }
    }

    pub fn new_code(&self) {
        let mut g = self.inner.lock().unwrap();
        g.code = new_code();
        g.code_until = now() + CODE_LIFE;
    }

    pub fn set_name(&self, n: String) {
        self.inner.lock().unwrap().pc_name = n;
    }
    pub fn set_root(&self, p: PathBuf) {
        self.inner.lock().unwrap().root = p;
    }
    pub fn set_ask(&self, on: bool) {
        self.inner.lock().unwrap().ask_new = on;
    }

    pub fn decide(&self, id: &str, allow: bool) {
        let mut g = self.inner.lock().unwrap();
        let Some(i) = g.pending.iter().position(|p| p.id == id && p.answer.is_none()) else { return };
        let (device, name, ip) = (g.pending[i].device.clone(), g.pending[i].name.clone(), g.pending[i].ip.clone());
        g.pending[i].answer = Some(allow);
        if allow {
            let token = uuid::Uuid::new_v4().simple().to_string();
            g.pending[i].token = Some(token.clone());
            g.devices.retain(|d| d.device != device);
            g.devices.push(Device { token, device: device.clone(), name, ip, seen: Instant::now() });
            if !g.trusted.contains(&device) {
                g.trusted.push(device);
                let _ = self.ev.send(Event::Trusted(g.trusted.clone()));
            }
        }
    }

    pub fn disconnect(&self, device: &str) {
        let mut g = self.inner.lock().unwrap();
        g.devices.retain(|d| d.device != device);
        g.trusted.retain(|d| d != device);
        let _ = self.ev.send(Event::Trusted(g.trusted.clone()));
    }

    pub fn add_shared(&self, paths: Vec<PathBuf>) {
        let mut g = self.inner.lock().unwrap();
        for p in paths {
            let files: Vec<PathBuf> = if p.is_dir() {
                walk(&p)
            } else {
                vec![p]
            };
            for f in files {
                if !g.shared.contains(&f) {
                    g.shared.push(f);
                }
            }
        }
    }
    pub fn remove_shared(&self, i: usize) {
        let mut g = self.inner.lock().unwrap();
        if i < g.shared.len() {
            g.shared.remove(i);
        }
    }

    pub fn view(&self, ip: &str) -> PhoneView {
        let mut g = self.inner.lock().unwrap();
        let port = g.port.unwrap_or(PORT);
        let url = format!("http://{ip}:{port}/j/{}", g.code);
        if g.qr.0 != url {
            g.qr = (url.clone(), qr_svg(&url));
        }
        let jobs: HashMap<String, String> = g.uploads.iter().filter(|(_, u)| !u.finished).map(|(id, u)| (u.peer.clone(), id.clone())).collect();
        PhoneView {
            running: g.port.is_some(),
            port,
            code: g.code.clone(),
            code_until: g.code_until,
            url,
            qr: g.qr.1.clone(),
            pending: g.pending.iter().filter(|p| p.answer.is_none()).map(|p| PendingView { id: p.id.clone(), name: p.name.clone(), ip: p.ip.clone() }).collect(),
            devices: g
                .devices
                .iter()
                .map(|d| DeviceView { id: d.device.clone(), name: d.name.clone(), ip: d.ip.clone(), active: d.seen.elapsed() < Duration::from_secs(20), job: jobs.get(&d.name).cloned() })
                .collect(),
            shared: g.shared.iter().map(|p| SharedView { name: file_name(p), size: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0) }).collect(),
            dir: g.root.to_string_lossy().into_owned(),
            ask: g.ask_new,
        }
    }

    fn auth(&self, headers: &HeaderMap, q: &HashMap<String, String>) -> Option<String> {
        let t = headers.get("x-sid").and_then(|v| v.to_str().ok()).map(String::from).or_else(|| q.get("t").cloned())?;
        let mut g = self.inner.lock().unwrap();
        let d = g.devices.iter_mut().find(|d| d.token == t)?;
        d.seen = Instant::now();
        Some(d.name.clone())
    }

    fn progress(&self, id: &str, u: &Upload) {
        let done = u.files.iter().map(|f| f.done).sum();
        let _ = self.ev.send(Event::Progress {
            id: id.into(),
            peer: u.peer.clone(),
            title: u.title.clone(),
            files: u.files.len(),
            total: u.total,
            done,
            dest: u.dir.to_string_lossy().into_owned(),
        });
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out
}

// ───────────────────────── 웹 서버 ─────────────────────────

type S = State<Arc<Hub>>;
type Q = Query<HashMap<String, String>>;

fn router(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/j/{code}", get(page))
        .route("/logo.png", get(|| async { ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=86400")], LOGO) }))
        .route("/api/join", post(join))
        .route("/api/join/{id}", get(join_state))
        .route("/api/state", get(state))
        .route("/api/up", post(up_start))
        .route("/api/up/{id}/{idx}", put(up_chunk))
        .route("/api/dl/{idx}", get(download))
        .layer(DefaultBodyLimit::disable())
        .with_state(hub)
}

async fn page() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], Html(PAGE))
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "error": msg }))).into_response()
}

#[derive(Deserialize)]
struct JoinReq {
    code: String,
    device: String,
}

async fn join(State(hub): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(r): Json<JoinReq>) -> Response {
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = device_name(ua);
    let ip = addr.ip().to_string();
    let device: String = r.device.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(64).collect();
    if device.len() < 8 {
        return err(StatusCode::BAD_REQUEST, "device");
    }
    let mut g = hub.inner.lock().unwrap();
    let code = r.code.trim().to_uppercase().replace(' ', "");
    let code = if code.len() == 8 && !code.contains('-') { format!("{}-{}", &code[..4], &code[4..]) } else { code };
    if code != g.code || now() > g.code_until {
        return err(StatusCode::FORBIDDEN, "code");
    }
    if !g.ask_new || g.trusted.contains(&device) {
        let token = uuid::Uuid::new_v4().simple().to_string();
        g.devices.retain(|d| d.device != device);
        g.devices.push(Device { token: token.clone(), device, name, ip, seen: Instant::now() });
        let pc = g.pc_name.clone();
        return Json(json!({ "token": token, "pc": pc })).into_response();
    }
    // 같은 휴대폰이 다시 요청하면 기존 요청을 쓴다
    if let Some(p) = g.pending.iter().find(|p| p.device == device && p.answer.is_none()) {
        return Json(json!({ "wait": p.id })).into_response();
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    g.pending.push(Pending { id: id.clone(), device, name: name.clone(), ip, answer: None, token: None });
    let _ = hub.ev.send(Event::Ask { name });
    Json(json!({ "wait": id })).into_response()
}

async fn join_state(State(hub): S, UrlPath(id): UrlPath<String>) -> Response {
    let g = hub.inner.lock().unwrap();
    match g.pending.iter().find(|p| p.id == id) {
        None => err(StatusCode::NOT_FOUND, "gone"),
        Some(p) => match p.answer {
            None => Json(json!({ "state": "wait" })).into_response(),
            Some(false) => Json(json!({ "state": "no" })).into_response(),
            Some(true) => Json(json!({ "state": "ok", "token": p.token, "pc": g.pc_name })).into_response(),
        },
    }
}

async fn state(State(hub): S, headers: HeaderMap, Query(q): Q) -> Response {
    if hub.auth(&headers, &q).is_none() {
        return err(StatusCode::UNAUTHORIZED, "auth");
    }
    let g = hub.inner.lock().unwrap();
    let shared: Vec<_> = g.shared.iter().map(|p| json!({ "name": file_name(p), "size": std::fs::metadata(p).map(|m| m.len()).unwrap_or(0) })).collect();
    Json(json!({ "pc": g.pc_name, "shared": shared })).into_response()
}

#[derive(Deserialize)]
struct UpFileReq {
    name: String,
    size: u64,
}
#[derive(Deserialize)]
struct UpReq {
    files: Vec<UpFileReq>,
}

/// 올리기 시작 (같은 파일들로 다시 부르면 이어서 받을 위치를 알려준다)
async fn up_start(State(hub): S, headers: HeaderMap, Query(q): Q, Json(r): Json<UpReq>) -> Response {
    let Some(peer) = hub.auth(&headers, &q) else { return err(StatusCode::UNAUTHORIZED, "auth") };
    if r.files.is_empty() {
        return err(StatusCode::BAD_REQUEST, "empty");
    }
    let root = hub.inner.lock().unwrap().root.clone();
    let day = chrono::Local::now().format("%Y-%m-%d").to_string();
    let dir = root.join(&day);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return err(StatusCode::INSUFFICIENT_STORAGE, &format!("저장 폴더를 만들지 못했어요: {e}"));
    }
    let mut h = blake3::Hasher::new();
    h.update(peer.as_bytes());
    h.update(day.as_bytes());
    for f in &r.files {
        h.update(f.name.as_bytes());
        h.update(&f.size.to_le_bytes());
    }
    let id = h.finalize().to_hex()[..16].to_string();
    let total: u64 = r.files.iter().map(|f| f.size).sum();
    // 이번 목록 안에서 같은 이름이 겹치지 않게
    let mut taken: Vec<PathBuf> = vec![];
    let files: Vec<UpFile> = r
        .files
        .iter()
        .map(|f| {
            let name = clean_name(&f.name);
            let (mut path, mut done, mut complete) = pick_target(&dir, &name, f.size);
            let mut n = 1;
            while taken.contains(&path) {
                let alt = match name.rfind('.') {
                    Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
                    _ => format!("{name} ({n})"),
                };
                (path, done, complete) = pick_target(&dir, &alt, f.size);
                n += 1;
            }
            taken.push(path.clone());
            UpFile { size: f.size, path, done, complete }
        })
        .collect();
    let offsets: Vec<u64> = files.iter().map(|f| f.done).collect();
    let title = match files.len() {
        1 => file_name(&files[0].path),
        n => format!("{} 외 {}개", file_name(&files[0].path), n - 1),
    };
    let finished = files.iter().all(|f| f.complete);
    let up = Upload { peer, dir: dir.clone(), title, files, total, active: Instant::now(), finished, stalled: false };
    hub.progress(&id, &up);
    if finished {
        let _ = hub.ev.send(Event::Done { id: id.clone(), peer: up.peer.clone(), files: up.files.len(), total, dest: dir.to_string_lossy().into_owned(), names: file_names(&up.files) });
    }
    hub.inner.lock().unwrap().uploads.insert(id.clone(), up);
    Json(json!({ "id": id, "offsets": offsets, "dest": dir.to_string_lossy() })).into_response()
}

/// 파일 한 조각 받기: ?off=지금까지 받은 크기 (다르면 409와 실제 크기)
async fn up_chunk(State(hub): S, headers: HeaderMap, Query(q): Q, UrlPath((id, idx)): UrlPath<(String, usize)>, body: Body) -> Response {
    if hub.auth(&headers, &q).is_none() {
        return err(StatusCode::UNAUTHORIZED, "auth");
    }
    let off: u64 = q.get("off").and_then(|s| s.parse().ok()).unwrap_or(0);
    let (path, size) = {
        let g = hub.inner.lock().unwrap();
        let Some(f) = g.uploads.get(&id).and_then(|u| u.files.get(idx)) else { return err(StatusCode::NOT_FOUND, "upload") };
        if f.complete {
            return Json(json!({ "len": f.size })).into_response();
        }
        (f.path.clone(), f.size)
    };
    let part = part_of(&path);
    let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have != off {
        return (StatusCode::CONFLICT, Json(json!({ "len": have }))).into_response();
    }
    let mut file = match tokio::fs::OpenOptions::new().create(true).append(true).open(&part).await {
        Ok(f) => f,
        Err(e) => return err(StatusCode::INSUFFICIENT_STORAGE, &e.to_string()),
    };
    let mut len = have;
    let mut stream = body.into_data_stream();
    let mut last = Instant::now();
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else { break };
        if len + chunk.len() as u64 > size {
            return err(StatusCode::BAD_REQUEST, "too big");
        }
        if let Err(e) = file.write_all(&chunk).await {
            let _ = file.flush().await;
            return err(StatusCode::INSUFFICIENT_STORAGE, &e.to_string());
        }
        len += chunk.len() as u64;
        if last.elapsed() > Duration::from_millis(250) {
            last = Instant::now();
            let mut g = hub.inner.lock().unwrap();
            if let Some(u) = g.uploads.get_mut(&id) {
                u.files[idx].done = len;
                u.active = Instant::now();
                u.stalled = false;
                hub.progress(&id, u);
            }
        }
    }
    let _ = file.flush().await;
    drop(file);
    let complete = len == size;
    if complete {
        if let Err(e) = tokio::fs::rename(&part, &path).await {
            return err(StatusCode::INSUFFICIENT_STORAGE, &e.to_string());
        }
    }
    let mut g = hub.inner.lock().unwrap();
    if let Some(u) = g.uploads.get_mut(&id) {
        u.files[idx].done = len;
        u.files[idx].complete = complete;
        u.active = Instant::now();
        u.stalled = false;
        hub.progress(&id, u);
        if !u.finished && u.files.iter().all(|f| f.complete) {
            u.finished = true;
            let _ = hub.ev.send(Event::Done { id: id.clone(), peer: u.peer.clone(), files: u.files.len(), total: u.total, dest: u.dir.to_string_lossy().into_owned(), names: file_names(&u.files) });
        }
    }
    Json(json!({ "len": len })).into_response()
}

/// PC에서 받기 (이어받기 Range 지원)
async fn download(State(hub): S, headers: HeaderMap, Query(q): Q, UrlPath(idx): UrlPath<usize>, req: Request) -> Response {
    if hub.auth(&headers, &q).is_none() {
        return err(StatusCode::UNAUTHORIZED, "auth");
    }
    let Some(path) = hub.inner.lock().unwrap().shared.get(idx).cloned() else { return err(StatusCode::NOT_FOUND, "file") };
    let name = file_name(&path);
    let mut res = match tower_http::services::ServeFile::new(&path).oneshot(req).await {
        Ok(r) => r.map(Body::new),
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "read"),
    };
    let enc: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{enc}")) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name("../a:b?.jpg"), "a_b_.jpg");
        assert!(qr_svg("http://192.168.0.24:53319/j/7F3K-92QD").contains("<svg"));
        assert_eq!(device_name("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1"), "iPhone · Safari");
        assert_eq!(device_name("Mozilla/5.0 (Linux; Android 14; SM-S918N) AppleWebKit/537.36 Chrome/120 Mobile Safari/537.36"), "SM-S918N · Chrome");
        assert_eq!(device_name("Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 Chrome/120 Mobile Safari/537.36"), "Android · Chrome");
    }
}

/// 손으로 돌리는 확인용 서버: SID_PHONE_TEST=<폴더> cargo test serve_for_manual -- --ignored --nocapture
#[cfg(test)]
mod manual {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn serve_for_manual() {
        let root = PathBuf::from(std::env::var("SID_PHONE_TEST").unwrap());
        let (hub, mut rx) = Hub::new("TEST-PC".into(), root.join("recv"), true, vec![]);
        let port = hub.open().await.unwrap();
        hub.add_shared(vec![root.join("share")]);
        let code = hub.inner.lock().unwrap().code.clone();
        std::fs::write(root.join("code.txt"), format!("{port} {code}")).unwrap();
        let h2 = hub.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let ids: Vec<String> = h2.inner.lock().unwrap().pending.iter().filter(|p| p.answer.is_none()).map(|p| p.id.clone()).collect();
                for id in ids {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    println!("ALLOW {id}");
                    h2.decide(&id, true);
                }
            }
        });
        let end = Instant::now() + Duration::from_secs(std::env::var("SID_PHONE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(120));
        while Instant::now() < end {
            match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
                Ok(Some(Event::Ask { name })) => println!("ASK {name}"),
                Ok(Some(Event::Done { files, total, dest, .. })) => println!("DONE {files} {total} {dest}"),
                Ok(Some(Event::Stalled { id })) => println!("STALLED {id}"),
                Ok(Some(Event::Trusted(t))) => println!("TRUSTED {}", t.len()),
                _ => {}
            }
        }
    }
}
