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
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncWriteExt, BufWriter},
    sync::{mpsc, watch},
};
use tower::ServiceExt;

pub const PORT: u16 = 53319;
const CODE_LIFE: u64 = 10 * 60;
/// 앱 재접속 확인용 임시 값의 수명
const NONCE_LIFE: Duration = Duration::from_secs(60);
/// 이만큼 데이터가 없으면 올리기 요청을 끊는다 (휴대폰은 이어서 다시 보낸다)
const IDLE: Duration = Duration::from_secs(60);
/// 앱은 켜져 있는 동안 5초마다 소식을 보낸다. 이만큼 없으면 꺼진 것으로 본다
const ALIVE: Duration = Duration::from_secs(12);
/// 새 소식이 없을 때 /api/state 가 기다려 주는 시간
const HOLD: Duration = Duration::from_secs(5);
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
    /// 등록한 앱 목록이 바뀜 (설정에 저장)
    Registered(Vec<Registered>),
    /// 휴대폰으로 보내기
    OutProgress { id: String, done: u64 },
    OutDone { id: String },
    OutDeclined { id: String },
}

/// 휴대폰으로 보낼 파일 하나
pub struct OutFile {
    pub path: PathBuf,
    /// 폴더 구조를 담은 이름 ("폴더/사진.jpg")
    pub name: String,
    pub size: u64,
}

/// 휴대폰으로 보내는 작업. 휴대폰이 목록을 보고 가져간다.
struct Out {
    device: String,
    title: String,
    files: Vec<OutFile>,
    done: Vec<u64>,
    /// 휴대폰이 저장까지 끝냄
    saved: Vec<bool>,
    active: Option<Instant>,
    paused: bool,
}

/// PC 기기 목록에 보일 휴대폰
pub struct PhonePeer {
    pub device: String,
    pub name: String,
    pub online: bool,
    pub registered: bool,
}

/// 한 번 등록한 휴대폰 앱. 이후에는 코드 없이 비밀 키로 다시 연결한다.
#[derive(Serialize, Deserialize, Clone)]
pub struct Registered {
    device: String,
    name: String,
    /// 32바이트 (16진수). 등록할 때 한 번만 보내고, 재접속 때는 키로 만든 서명만 오간다.
    key: String,
}

struct Pending {
    id: String,
    device: String,
    name: String,
    ip: String,
    /// None: 기다리는 중 / Some(true): 허용 / Some(false): 거절
    answer: Option<bool>,
    token: Option<String>,
    /// 앱 등록 요청 (허용하면 비밀 키를 준다)
    app: bool,
    key: Option<String>,
    at: Instant,
    /// 앱을 켜서 목록에만 보이는 상태 (아직 묻지 않음)
    quiet: bool,
    seen: Instant,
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
    /// 저장할 이름 (다 받았을 때 겹치면 번호를 붙인다)
    name: String,
    path: PathBuf,
    /// 받는 중인 조각 파일
    part: PathBuf,
    done: u64,
    complete: bool,
}

/// 조각 파일 하나에는 한 요청만 쓴다. 새 요청이 오면 앞 요청은 물러난다.
struct Writer {
    turn: watch::Sender<u64>,
    lock: tokio::sync::Mutex<()>,
}

impl Default for Writer {
    fn default() -> Self {
        Self { turn: watch::channel(0).0, lock: Default::default() }
    }
}

struct Peer {
    device: String,
    name: String,
}

/// 기록 검색용 파일 이름
fn file_names(files: &[UpFile]) -> Vec<String> {
    files.iter().take(crate::history::MAX_NAMES).filter_map(|f| f.path.file_name().map(|n| n.to_string_lossy().into_owned())).collect()
}

struct Upload {
    device: String,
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
    registered: Vec<Registered>,
    nonces: HashMap<String, (String, Instant)>,
    uploads: HashMap<String, Upload>,
    writers: HashMap<PathBuf, Arc<Writer>>,
    outs: HashMap<String, Out>,
    qr: (String, String),
}

pub struct Hub {
    inner: Mutex<Inner>,
    /// 동시에 두 번 켜지 않게
    opening: tokio::sync::Mutex<()>,
    /// 휴대폰에 알릴 것이 바뀔 때마다 1씩 는다
    rev: watch::Sender<u64>,
    pc_id: String,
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
    /// 웹으로 허용했지만 지금은 연결되지 않은 휴대폰 수
    web_idle: usize,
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

fn random_hex() -> String {
    let mut b = [0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("random");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

fn clean_device(s: &str) -> Option<String> {
    let d: String = s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(64).collect();
    (d.len() >= 8).then_some(d)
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

/// 조각 파일은 기기·이름·크기마다 따로 둔다 (다른 휴대폰의 같은 이름 파일과 섞이지 않게)
fn part_of(dir: &Path, device: &str, name: &str, size: u64, nth: usize) -> PathBuf {
    let mut h = blake3::Hasher::new();
    for b in [device.as_bytes(), name.as_bytes()] {
        h.update(&(b.len() as u64).to_le_bytes());
        h.update(b);
    }
    h.update(&size.to_le_bytes());
    h.update(&(nth as u64).to_le_bytes());
    dir.join(format!("{}.sidpart", &h.finalize().to_hex()[..24]))
}

/// "이름.확장자", "이름 (1).확장자", …
fn candidates<'a>(dir: &'a Path, name: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (0..).map(move |n| if n == 0 { dir.join(name) } else { dir.join(format!("{stem} ({n}){ext}")) })
}

/// 이미 받은 같은 이름·크기의 파일
fn find_done(dir: &Path, name: &str, size: u64, taken: &HashSet<PathBuf>) -> Option<PathBuf> {
    for p in candidates(dir, name) {
        let m = std::fs::metadata(&p).ok()?;
        if m.len() == size && !taken.contains(&p) {
            return Some(p);
        }
    }
    None
}

fn qr_svg(text: &str) -> String {
    use qrcode::{render::svg, EcLevel, QrCode};
    QrCode::with_error_correction_level(text, EcLevel::H)
        .map(|c| c.render::<svg::Color>().quiet_zone(false).min_dimensions(200, 200).dark_color(svg::Color("#2B2D2F")).light_color(svg::Color("#FFFFFF")).build())
        .unwrap_or_default()
}

impl Hub {
    pub fn new(pc_id: String, pc_name: String, root: PathBuf, ask_new: bool, trusted: Vec<String>, registered: Vec<Registered>) -> (Arc<Self>, mpsc::UnboundedReceiver<Event>) {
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
                registered,
                nonces: HashMap::new(),
                uploads: HashMap::new(),
                writers: HashMap::new(),
                outs: HashMap::new(),
                qr: (String::new(), String::new()),
            }),
            opening: Default::default(),
            rev: watch::channel(1).0,
            pc_id,
            ev: tx,
        });
        (hub, rx)
    }

    /// 웹 서버 켜기 (이미 켜져 있으면 그대로). 코드가 끝났으면 새로 만든다.
    pub async fn open(self: &Arc<Self>) -> Result<u16, String> {
        let _one = self.opening.lock().await;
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
            for (id, o) in g.outs.iter_mut() {
                if o.active.is_some_and(|t| t.elapsed() > Duration::from_secs(15)) {
                    o.active = None;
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

    pub fn port(&self) -> Option<u16> {
        self.inner.lock().unwrap().port
    }

    pub fn set_name(&self, n: String) {
        self.inner.lock().unwrap().pc_name = n;
        self.bump();
    }
    pub fn set_root(&self, p: PathBuf) {
        self.inner.lock().unwrap().root = p;
    }
    pub fn set_ask(&self, on: bool) {
        self.inner.lock().unwrap().ask_new = on;
    }

    fn bump(&self) {
        self.rev.send_modify(|r| *r += 1);
    }

    /// 앱을 쓰는 휴대폰들: 등록한 것 + 지금 앱을 켜 둔 처음 보는 것
    pub fn peers(&self) -> Vec<PhonePeer> {
        let g = self.inner.lock().unwrap();
        let live = |d: &str| g.devices.iter().any(|x| x.device == d && x.seen.elapsed() < ALIVE);
        let mut v: Vec<PhonePeer> = g.registered.iter().map(|r| PhonePeer { device: r.device.clone(), name: r.name.clone(), online: live(&r.device), registered: true }).collect();
        for p in g.pending.iter().filter(|p| p.app && p.answer.is_none() && p.seen.elapsed() < ALIVE) {
            if !v.iter().any(|x| x.device == p.device) {
                v.push(PhonePeer { device: p.device.clone(), name: p.name.clone(), online: true, registered: false });
            }
        }
        v.sort_by(|a, b| a.name.cmp(&b.name).then(a.device.cmp(&b.device)));
        v
    }

    /// 휴대폰으로 보낸다. 처음 보는 휴대폰이면 PC에서 직접 고른 것이므로 허용한 것으로 본다.
    pub fn send_out(&self, id: &str, device: &str, title: String, files: Vec<OutFile>) {
        let ask = self.inner.lock().unwrap().pending.iter().find(|p| p.app && p.device == device && p.answer.is_none() && p.seen.elapsed() < ALIVE).map(|p| p.id.clone());
        if let Some(p) = ask {
            self.decide(&p, true);
        }
        let n = files.len();
        self.inner.lock().unwrap().outs.insert(id.into(), Out { device: device.into(), title, files, done: vec![0; n], saved: vec![false; n], active: None, paused: false });
        self.bump();
    }

    /// 멈추기·이어 보내기. 휴대폰으로 보내는 작업이 아니면 false
    pub fn pause_out(&self, id: &str, on: bool) -> bool {
        let mut g = self.inner.lock().unwrap();
        let Some(o) = g.outs.get_mut(id) else { return false };
        (o.paused, o.active) = (on, None);
        drop(g);
        self.bump();
        true
    }

    pub fn cancel_out(&self, id: &str) {
        if self.inner.lock().unwrap().outs.remove(id).is_some() {
            self.bump();
        }
    }

    pub fn decide(&self, id: &str, allow: bool) {
        let mut g = self.inner.lock().unwrap();
        let Some(i) = g.pending.iter().position(|p| p.id == id && p.answer.is_none()) else { return };
        g.pending[i].answer = Some(allow);
        if !allow {
            return;
        }
        let (device, name, ip, app) = (g.pending[i].device.clone(), g.pending[i].name.clone(), g.pending[i].ip.clone(), g.pending[i].app);
        g.pending[i].token = Some(g.connect(&device, &name, &ip));
        if app {
            g.pending[i].key = Some(self.register(&mut g, &device, &name));
        } else if !g.trusted.contains(&device) {
            g.trusted.push(device);
            let _ = self.ev.send(Event::Trusted(g.trusted.clone()));
        }
    }

    fn register(&self, g: &mut Inner, device: &str, name: &str) -> String {
        let key = random_hex();
        g.registered.retain(|r| r.device != device);
        g.registered.push(Registered { device: device.into(), name: name.into(), key: key.clone() });
        let _ = self.ev.send(Event::Registered(g.registered.clone()));
        key
    }

    /// 연결을 끊고 허용·등록도 지운다
    pub fn disconnect(&self, device: &str) {
        let mut g = self.inner.lock().unwrap();
        g.devices.retain(|d| d.device != device);
        g.trusted.retain(|d| d != device);
        g.registered.retain(|r| r.device != device);
        let gone: Vec<String> = g.outs.iter().filter(|(_, o)| o.device == device).map(|(id, _)| id.clone()).collect();
        for id in gone {
            g.outs.remove(&id);
            let _ = self.ev.send(Event::OutDeclined { id });
        }
        self.bump();
        let _ = self.ev.send(Event::Trusted(g.trusted.clone()));
        let _ = self.ev.send(Event::Registered(g.registered.clone()));
    }

    /// 지금 연결되지 않은 웹 휴대폰의 허용을 모두 지운다
    pub fn forget_web(&self) {
        let mut g = self.inner.lock().unwrap();
        let on: HashSet<String> = g.devices.iter().map(|d| d.device.clone()).collect();
        g.trusted.retain(|d| on.contains(d));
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
        drop(g);
        self.bump();
    }
    pub fn remove_shared(&self, i: usize) {
        let mut g = self.inner.lock().unwrap();
        if i < g.shared.len() {
            g.shared.remove(i);
        }
        drop(g);
        self.bump();
    }

    pub fn view(&self, ip: &str) -> PhoneView {
        let mut g = self.inner.lock().unwrap();
        let port = g.port.unwrap_or(PORT);
        let url = format!("http://{ip}:{port}/j/{}", g.code);
        if g.qr.0 != url {
            g.qr = (url.clone(), qr_svg(&url));
        }
        let jobs: HashMap<String, String> = g.uploads.iter().filter(|(_, u)| !u.finished).map(|(id, u)| (u.device.clone(), id.clone())).collect();
        let offline: Vec<DeviceView> = g.registered.iter().filter(|r| !g.devices.iter().any(|d| d.device == r.device)).map(|r| DeviceView { id: r.device.clone(), name: r.name.clone(), ip: String::new(), active: false, job: None }).collect();
        PhoneView {
            running: g.port.is_some(),
            port,
            code: g.code.clone(),
            code_until: g.code_until,
            url,
            qr: g.qr.1.clone(),
            pending: g.pending.iter().filter(|p| p.answer.is_none() && !p.quiet).map(|p| PendingView { id: p.id.clone(), name: p.name.clone(), ip: p.ip.clone() }).collect(),
            devices: g
                .devices
                .iter()
                .map(|d| DeviceView { id: d.device.clone(), name: d.name.clone(), ip: d.ip.clone(), active: d.seen.elapsed() < Duration::from_secs(20), job: jobs.get(&d.device).cloned() })
                .chain(offline)
                .collect(),
            shared: g.shared.iter().map(|p| SharedView { name: file_name(p), size: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0) }).collect(),
            dir: g.root.to_string_lossy().into_owned(),
            ask: g.ask_new,
            web_idle: g.trusted.iter().filter(|t| !g.devices.iter().any(|d| d.device == **t)).count(),
        }
    }

    fn auth(&self, headers: &HeaderMap, q: &HashMap<String, String>) -> Option<Peer> {
        let t = headers.get("x-sid").and_then(|v| v.to_str().ok()).map(String::from).or_else(|| q.get("t").cloned())?;
        let mut g = self.inner.lock().unwrap();
        let d = g.devices.iter_mut().find(|d| d.token == t)?;
        d.seen = Instant::now();
        Some(Peer { device: d.device.clone(), name: d.name.clone() })
    }

    /// 받은 크기를 적고 화면에 알린다
    fn touch(&self, g: &mut Inner, id: &str, idx: usize, len: u64) {
        let Some(u) = g.uploads.get_mut(id) else { return };
        let Some(f) = u.files.get_mut(idx) else { return };
        f.done = len;
        u.active = Instant::now();
        u.stalled = false;
        self.progress(id, u);
    }

    /// 모두 받은 올리기를 끝낸다
    fn settle(&self, g: &mut Inner) {
        for (id, u) in g.uploads.iter_mut().filter(|(_, u)| !u.finished && u.files.iter().all(|f| f.complete)) {
            u.finished = true;
            let _ = self.ev.send(Event::Done { id: id.clone(), peer: u.peer.clone(), files: u.files.len(), total: u.total, dest: u.dir.to_string_lossy().into_owned(), names: file_names(&u.files) });
        }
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

impl Inner {
    /// 연결 토큰. 이미 연결돼 있으면 쓰던 토큰을 그대로 준다 (전송 중인 요청이 끊기지 않게).
    fn connect(&mut self, device: &str, name: &str, ip: &str) -> String {
        if let Some(d) = self.devices.iter_mut().find(|d| d.device == device) {
            (d.name, d.ip, d.seen) = (name.into(), ip.into(), Instant::now());
            return d.token.clone();
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        self.devices.push(Device { token: token.clone(), device: device.into(), name: name.into(), ip: ip.into(), seen: Instant::now() });
        token
    }

    /// 다 받은 조각 파일을 원래 이름으로 바꾼다
    fn finalize(&mut self, part: &Path) -> std::io::Result<()> {
        let Some(f) = self.uploads.values().flat_map(|u| &u.files).find(|f| f.part == part) else { return Ok(()) };
        if f.complete {
            return Ok(());
        }
        let dir = part.parent().unwrap_or(Path::new(""));
        let path = candidates(dir, &f.name).find(|p| !p.exists()).unwrap();
        std::fs::rename(part, &path)?;
        self.writers.remove(part);
        for f in self.uploads.values_mut().flat_map(|u| &mut u.files).filter(|f| f.part == part) {
            f.path = path.clone();
            f.done = f.size;
            f.complete = true;
        }
        Ok(())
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
        .route("/api/auth/start", post(auth_start))
        .route("/api/auth", post(auth_finish))
        .route("/api/state", get(state))
        .route("/api/up", post(up_start))
        .route("/api/up/{id}/{idx}", put(up_chunk))
        .route("/api/dl/{idx}", get(download))
        .route("/api/inbox/{id}", get(inbox_files))
        .route("/api/inbox/{id}/no", post(inbox_no))
        .route("/api/inbox/{id}/{idx}", get(inbox_get).post(inbox_saved))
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
    /// 앱은 비워도 된다 (자동으로 찾은 PC: 코드 대신 PC에서 꼭 허용해야 한다)
    #[serde(default)]
    code: String,
    device: String,
    /// 화면에 보일 기기 이름 (없으면 브라우저 정보로 짓는다)
    #[serde(default)]
    name: Option<String>,
    /// 앱이면 true: 허용할 때 재접속용 비밀 키도 준다
    #[serde(default)]
    app: bool,
    /// true면 PC에 묻지 않고 기기 목록에만 보인다
    #[serde(default)]
    quiet: bool,
    /// 앞서 받은 요청 ID (그 요청을 이어서 쓴다)
    #[serde(default)]
    wait: Option<String>,
}

async fn join(State(hub): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(r): Json<JoinReq>) -> Response {
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let given: String = r.name.unwrap_or_default().chars().filter(|c| !c.is_control()).take(40).collect();
    let name = if given.trim().is_empty() { device_name(ua) } else { given.trim().to_string() };
    let ip = addr.ip().to_string();
    let Some(device) = clean_device(&r.device) else { return err(StatusCode::BAD_REQUEST, "device") };
    let mut g = hub.inner.lock().unwrap();
    let code = r.code.trim().to_uppercase().replace(' ', "");
    let code = if code.is_ascii() && code.len() == 8 && !code.contains('-') { format!("{}-{}", &code[..4], &code[4..]) } else { code };
    let no_code = r.app && code.is_empty();
    if !no_code && (code != g.code || now() > g.code_until) {
        return err(StatusCode::FORBIDDEN, "code");
    }
    // 앱 등록은 오래 쓰는 키를 주므로, 웹에서 허용한 적이 있어도 다시 묻는다
    if !no_code && (!g.ask_new || (!r.app && g.trusted.contains(&device))) {
        let token = g.connect(&device, &name, &ip);
        let key = r.app.then(|| hub.register(&mut g, &device, &name));
        return Json(json!({ "token": token, "pc": g.pc_name, "pc_id": hub.pc_id, "key": key })).into_response();
    }
    g.pending.retain(|p| p.at.elapsed() < Duration::from_secs(CODE_LIFE) || p.seen.elapsed() < ALIVE);
    if r.app {
        // 요청 ID를 아는 휴대폰만 앞 요청을 이어 쓴다 (기기 ID만 아는 다른 기기가 가로채지 못하게)
        if let Some(p) = g.pending.iter_mut().find(|p| p.app && p.device == device && r.wait.as_ref() == Some(&p.id)) {
            p.seen = Instant::now();
            if p.quiet && !r.quiet && p.answer.is_none() {
                p.quiet = false;
                let _ = hub.ev.send(Event::Ask { name });
            }
            return Json(json!({ "wait": p.id })).into_response();
        }
        g.pending.retain(|p| !(p.app && p.device == device && p.answer.is_none()));
        g.pending.retain(|p| !p.quiet || p.answer.is_some() || p.seen.elapsed() < ALIVE);
        // 한꺼번에 너무 많이 묻거나 목록을 채우지 못하게
        if g.pending.iter().filter(|p| p.answer.is_none()).count() >= 50 {
            return err(StatusCode::TOO_MANY_REQUESTS, "busy");
        }
    } else if let Some(p) = g.pending.iter().find(|p| p.device == device && !p.app && p.answer.is_none()) {
        // 같은 휴대폰이 다시 요청하면 기존 요청을 쓴다
        return Json(json!({ "wait": p.id })).into_response();
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    g.pending.push(Pending { id: id.clone(), device, name: name.clone(), ip, answer: None, token: None, app: r.app, key: None, at: Instant::now(), quiet: r.quiet && r.app, seen: Instant::now() });
    if !(r.quiet && r.app) {
        let _ = hub.ev.send(Event::Ask { name });
    }
    Json(json!({ "wait": id })).into_response()
}

async fn join_state(State(hub): S, UrlPath(id): UrlPath<String>) -> Response {
    let mut g = hub.inner.lock().unwrap();
    if let Some(p) = g.pending.iter_mut().find(|p| p.id == id) {
        p.seen = Instant::now();
    }
    match g.pending.iter().find(|p| p.id == id) {
        None => err(StatusCode::NOT_FOUND, "gone"),
        Some(p) => match p.answer {
            None => Json(json!({ "state": "wait" })).into_response(),
            Some(false) => Json(json!({ "state": "no" })).into_response(),
            Some(true) => Json(json!({ "state": "ok", "token": p.token, "pc": g.pc_name, "pc_id": hub.pc_id, "key": p.key })).into_response(),
        },
    }
}

#[derive(Deserialize)]
struct AuthStart {
    device: String,
}

/// 등록한 앱의 재접속 1: 한 번만 쓰는 값을 준다
async fn auth_start(State(hub): S, Json(r): Json<AuthStart>) -> Response {
    let Some(device) = clean_device(&r.device) else { return err(StatusCode::BAD_REQUEST, "device") };
    let nonce = random_hex();
    let mut g = hub.inner.lock().unwrap();
    g.nonces.retain(|_, (_, at)| at.elapsed() < NONCE_LIFE);
    if g.nonces.len() >= 1000 {
        return err(StatusCode::TOO_MANY_REQUESTS, "busy");
    }
    g.nonces.insert(nonce.clone(), (device, Instant::now()));
    Json(json!({ "nonce": nonce, "pc_id": hub.pc_id })).into_response()
}

#[derive(Deserialize)]
struct AuthReq {
    device: String,
    nonce: String,
    /// 앱이 만든 값 (PC의 답이 재사용된 것이 아님을 앱이 확인)
    cnonce: String,
    /// HMAC-SHA256(키, "sidshare-app-v1\n{nonce}\n{cnonce}\n{device}")
    mac: String,
}

/// 재접속 2: 서명이 맞으면 토큰을 주고, PC도 키를 안다는 것을 proof로 증명한다
async fn auth_finish(State(hub): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, Json(r): Json<AuthReq>) -> Response {
    let no = || err(StatusCode::UNAUTHORIZED, "auth");
    let mut g = hub.inner.lock().unwrap();
    let Some((device, at)) = g.nonces.remove(&r.nonce) else { return no() };
    if device != r.device || at.elapsed() >= NONCE_LIFE {
        return no();
    }
    let Some(reg) = g.registered.iter().find(|x| x.device == device).cloned() else { return no() };
    let (Some(key), Some(mac)) = (unhex(&reg.key), unhex(&r.mac)) else { return no() };
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &key);
    let msg = format!("sidshare-app-v1\n{}\n{}\n{}", r.nonce, r.cnonce, device);
    if ring::hmac::verify(&key, msg.as_bytes(), &mac).is_err() {
        return no();
    }
    let token = g.connect(&device, &reg.name, &addr.ip().to_string());
    let proof = ring::hmac::sign(&key, format!("sidshare-pc-v1\n{}\n{}\n{token}", r.nonce, r.cnonce).as_bytes());
    let proof: String = proof.as_ref().iter().map(|x| format!("{x:02x}")).collect();
    Json(json!({ "token": token, "pc": g.pc_name, "proof": proof })).into_response()
}

/// 공유 파일 구분값 (목록 순서가 바뀌거나 파일이 바뀐 것을 알 수 있게)
fn shared_id(p: &Path) -> String {
    let mut h = blake3::Hasher::new();
    h.update(p.to_string_lossy().as_bytes());
    if let Ok(m) = std::fs::metadata(p) {
        h.update(&m.len().to_le_bytes());
        let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
        h.update(&t.as_nanos().to_le_bytes());
    }
    h.finalize().to_hex()[..24].to_string()
}

async fn state(State(hub): S, headers: HeaderMap, Query(q): Q) -> Response {
    if hub.auth(&headers, &q).is_none() {
        return err(StatusCode::UNAUTHORIZED, "auth");
    }
    // ?rev= 가 지금과 같으면 새 소식이 생길 때까지 잠깐 기다린다 (자주 묻지 않고도 바로 알게)
    if let Some(known) = q.get("rev").and_then(|r| r.parse::<u64>().ok()) {
        let mut rx = hub.rev.subscribe();
        let _ = tokio::time::timeout(HOLD, rx.wait_for(|r| *r != known)).await;
    }
    let Some(peer) = hub.auth(&headers, &q) else { return err(StatusCode::UNAUTHORIZED, "auth") };
    let g = hub.inner.lock().unwrap();
    let rev = *hub.rev.borrow();
    let inbox: Vec<_> = g
        .outs
        .iter()
        .filter(|(_, o)| o.device == peer.device && !o.paused)
        .map(|(id, o)| json!({ "id": id, "title": o.title, "files": o.files.len(), "total": o.files.iter().map(|f| f.size).sum::<u64>() }))
        .collect();
    let shared: Vec<_> = g.shared.iter().map(|p| json!({ "name": file_name(p), "size": std::fs::metadata(p).map(|m| m.len()).unwrap_or(0), "id": shared_id(p) })).collect();
    Json(json!({ "pc": g.pc_name, "shared": shared, "inbox": inbox, "rev": rev })).into_response()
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
    h.update(peer.device.as_bytes());
    h.update(day.as_bytes());
    for f in &r.files {
        h.update(f.name.as_bytes());
        h.update(&f.size.to_le_bytes());
    }
    let id = h.finalize().to_hex()[..16].to_string();
    let total: u64 = r.files.iter().map(|f| f.size).sum();
    let mut g = hub.inner.lock().unwrap();
    // 이번 목록 안에서 같은 이름이 겹치지 않게
    let mut taken: HashSet<PathBuf> = HashSet::new();
    let mut seen: HashMap<(String, u64), usize> = HashMap::new();
    let mut full = vec![];
    let files: Vec<UpFile> = r
        .files
        .iter()
        .map(|f| {
            let name = clean_name(&f.name);
            let nth = seen.entry((name.clone(), f.size)).or_default();
            let part = part_of(&dir, &peer.device, &name, f.size, *nth);
            *nth += 1;
            let have = std::fs::metadata(&part).ok().map(|m| m.len());
            if have.is_none() {
                if let Some(path) = find_done(&dir, &name, f.size, &taken) {
                    taken.insert(path.clone());
                    return UpFile { size: f.size, name, path, part, done: f.size, complete: true };
                }
            }
            let done = have.unwrap_or(0);
            // 빈 파일이거나, 다 받고 이름만 못 바꾼 경우
            if done == f.size {
                full.push(part.clone());
            }
            UpFile { size: f.size, path: dir.join(&name), name, part, done, complete: false }
        })
        .collect();
    let title = match files.len() {
        1 => files[0].name.clone(),
        n => format!("{} 외 {}개", files[0].name, n - 1),
    };
    let up = Upload { device: peer.device, peer: peer.name, dir: dir.clone(), title, files, total, active: Instant::now(), finished: false, stalled: false };
    hub.progress(&id, &up);
    g.uploads.insert(id.clone(), up);
    for part in full {
        let made = std::fs::OpenOptions::new().create(true).append(true).open(&part).map(|_| ());
        if let Err(e) = made.and_then(|_| g.finalize(&part)) {
            return err(StatusCode::INSUFFICIENT_STORAGE, &e.to_string());
        }
    }
    hub.settle(&mut g);
    let offsets: Vec<u64> = g.uploads[&id].files.iter().map(|f| f.done).collect();
    Json(json!({ "id": id, "offsets": offsets, "dest": dir.to_string_lossy() })).into_response()
}

/// 파일 한 조각 받기: ?off=지금까지 받은 크기 (다르면 409와 실제 크기)
async fn up_chunk(State(hub): S, headers: HeaderMap, Query(q): Q, UrlPath((id, idx)): UrlPath<(String, usize)>, body: Body) -> Response {
    let Some(peer) = hub.auth(&headers, &q) else { return err(StatusCode::UNAUTHORIZED, "auth") };
    let off: u64 = q.get("off").and_then(|s| s.parse().ok()).unwrap_or(0);
    // 받을 파일. 이미 끝났으면 크기만 알려준다
    let find = |g: &Inner| match g.uploads.get(&id).filter(|u| u.device == peer.device).and_then(|u| u.files.get(idx)) {
        None => Err(err(StatusCode::NOT_FOUND, "upload")),
        Some(f) if f.complete => Err(Json(json!({ "len": f.size })).into_response()),
        Some(f) => Ok((f.part.clone(), f.size)),
    };
    let (part, size, writer) = {
        let mut g = hub.inner.lock().unwrap();
        let (part, size) = match find(&g) {
            Ok(x) => x,
            Err(res) => return res,
        };
        let w = g.writers.entry(part.clone()).or_default().clone();
        (part, size, w)
    };
    // 끊긴 줄 모르고 남아 있던 앞 요청을 물러나게 하고, 다 쓸 때까지 기다린다
    let mut mine = 0;
    writer.turn.send_modify(|t| {
        *t += 1;
        mine = *t;
    });
    let _guard = writer.lock.lock().await;
    if let Err(res) = find(&hub.inner.lock().unwrap()) {
        return res;
    }
    let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have != off || *writer.turn.borrow() != mine {
        return (StatusCode::CONFLICT, Json(json!({ "len": have }))).into_response();
    }
    let mut file = match tokio::fs::OpenOptions::new().create(true).append(true).open(&part).await {
        Ok(f) => BufWriter::with_capacity(1024 * 1024, f),
        Err(e) => return err(StatusCode::INSUFFICIENT_STORAGE, &e.to_string()),
    };
    let mut turn = writer.turn.subscribe();
    let replaced = async move {
        let _ = turn.wait_for(|t| *t != mine).await;
    };
    tokio::pin!(replaced);
    let mut len = have;
    let mut stream = body.into_data_stream();
    let mut last = Instant::now();
    let mut stop = None;
    use futures_util::StreamExt;
    loop {
        let next = tokio::select! {
            _ = &mut replaced => break,
            n = tokio::time::timeout(IDLE, stream.next()) => n,
        };
        let Ok(Some(Ok(chunk))) = next else { break };
        if len + chunk.len() as u64 > size {
            stop = Some(err(StatusCode::BAD_REQUEST, "too big"));
            break;
        }
        if let Err(e) = file.write_all(&chunk).await {
            return err(StatusCode::INSUFFICIENT_STORAGE, &e.to_string());
        }
        len += chunk.len() as u64;
        if last.elapsed() > Duration::from_millis(250) {
            last = Instant::now();
            let mut g = hub.inner.lock().unwrap();
            // 보내는 도중 PC에서 연결을 끊음
            if !g.devices.iter().any(|d| d.device == peer.device) {
                stop = Some(err(StatusCode::UNAUTHORIZED, "auth"));
                break;
            }
            hub.touch(&mut g, &id, idx, len);
        }
    }
    // 디스크에 다 쓴 것을 확인한 뒤에만 받았다고 답한다
    if let Err(e) = file.flush().await {
        return err(StatusCode::INSUFFICIENT_STORAGE, &e.to_string());
    }
    drop(file);
    if let Some(res) = stop {
        return res;
    }
    let mut g = hub.inner.lock().unwrap();
    hub.touch(&mut g, &id, idx, len);
    if len == size {
        if let Err(e) = g.finalize(&part) {
            return err(StatusCode::INSUFFICIENT_STORAGE, &e.to_string());
        }
        hub.settle(&mut g);
    }
    Json(json!({ "len": len })).into_response()
}

/// PC에서 받기 (이어받기 Range 지원)
async fn download(State(hub): S, headers: HeaderMap, Query(q): Q, UrlPath(idx): UrlPath<usize>, req: Request) -> Response {
    if hub.auth(&headers, &q).is_none() {
        return err(StatusCode::UNAUTHORIZED, "auth");
    }
    // ?id= 가 있으면 순서가 아니라 구분값으로 찾는다
    let path = {
        let g = hub.inner.lock().unwrap();
        match q.get("id") {
            Some(id) => g.shared.iter().find(|p| shared_id(p) == *id).cloned(),
            None => g.shared.get(idx).cloned(),
        }
    };
    let Some(path) = path else { return err(StatusCode::NOT_FOUND, "file") };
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

/// PC가 보낸 작업의 파일 목록 (saved: 이미 저장한 파일)
async fn inbox_files(State(hub): S, headers: HeaderMap, Query(q): Q, UrlPath(id): UrlPath<String>) -> Response {
    let Some(peer) = hub.auth(&headers, &q) else { return err(StatusCode::UNAUTHORIZED, "auth") };
    let g = hub.inner.lock().unwrap();
    let Some(o) = g.outs.get(&id).filter(|o| o.device == peer.device) else { return err(StatusCode::NOT_FOUND, "gone") };
    let files: Vec<_> = o.files.iter().zip(&o.saved).map(|(f, saved)| json!({ "name": f.name, "size": f.size, "saved": saved })).collect();
    Json(json!({ "files": files })).into_response()
}

async fn inbox_no(State(hub): S, headers: HeaderMap, Query(q): Q, UrlPath(id): UrlPath<String>) -> Response {
    let Some(peer) = hub.auth(&headers, &q) else { return err(StatusCode::UNAUTHORIZED, "auth") };
    let mut g = hub.inner.lock().unwrap();
    if g.outs.get(&id).is_none_or(|o| o.device != peer.device) {
        return err(StatusCode::NOT_FOUND, "gone");
    }
    g.outs.remove(&id);
    drop(g);
    hub.bump();
    let _ = hub.ev.send(Event::OutDeclined { id });
    Json(json!({})).into_response()
}

/// 파일 하나 가져가기 (Range로 이어받기)
async fn inbox_get(State(hub): S, headers: HeaderMap, Query(q): Q, UrlPath((id, idx)): UrlPath<(String, usize)>, req: Request) -> Response {
    use futures_util::StreamExt;
    let Some(peer) = hub.auth(&headers, &q) else { return err(StatusCode::UNAUTHORIZED, "auth") };
    let path = hub.inner.lock().unwrap().outs.get(&id).filter(|o| o.device == peer.device && !o.paused).and_then(|o| o.files.get(idx)).map(|f| f.path.clone());
    let Some(path) = path else { return err(StatusCode::NOT_FOUND, "gone") };
    let Ok(res) = tower_http::services::ServeFile::new(&path).with_buf_chunk_size(256 * 1024).oneshot(req).await;
    let mut sent: u64 = res.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("bytes ")?.split('-').next()?.parse().ok()).unwrap_or(0);
    let mut last = Instant::now();
    res.map(|b| {
        Body::from_stream(Body::new(b).into_data_stream().map(move |c| {
            let c = c?;
            sent += c.len() as u64;
            if last.elapsed() > Duration::from_millis(250) {
                last = Instant::now();
                let mut g = hub.inner.lock().unwrap();
                // 멈춤·취소·연결 해제하면 도중에 끊는다
                match g.outs.get_mut(&id).filter(|o| !o.paused) {
                    Some(o) => {
                        o.done[idx] = sent.min(o.files[idx].size);
                        o.active = Some(Instant::now());
                        let _ = hub.ev.send(Event::OutProgress { id: id.clone(), done: o.done.iter().sum() });
                    }
                    None => return Err(axum::Error::new(std::io::Error::other("stopped"))),
                }
            }
            Ok(c)
        }))
    })
}

/// 휴대폰이 파일을 저장까지 마쳤다고 알림
async fn inbox_saved(State(hub): S, headers: HeaderMap, Query(q): Q, UrlPath((id, idx)): UrlPath<(String, usize)>) -> Response {
    let Some(peer) = hub.auth(&headers, &q) else { return err(StatusCode::UNAUTHORIZED, "auth") };
    let mut g = hub.inner.lock().unwrap();
    let Some(o) = g.outs.get_mut(&id).filter(|o| o.device == peer.device && idx < o.files.len()) else { return err(StatusCode::NOT_FOUND, "gone") };
    o.saved[idx] = true;
    o.done[idx] = o.files[idx].size;
    o.active = Some(Instant::now());
    let _ = hub.ev.send(Event::OutProgress { id: id.clone(), done: o.done.iter().sum() });
    if o.saved.iter().all(|s| *s) {
        g.outs.remove(&id);
        drop(g);
        hub.bump();
        let _ = hub.ev.send(Event::OutDone { id });
    }
    Json(json!({})).into_response()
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

/// 실제 라우터에 요청을 넣어 보는 시험
#[cfg(test)]
mod api_tests {
    use super::*;
    use axum::{body::Bytes, extract::connect_info::MockConnectInfo};
    use serde_json::Value;

    struct T {
        hub: Arc<Hub>,
        app: Router,
        rx: mpsc::UnboundedReceiver<Event>,
        dir: tempfile::TempDir,
    }

    fn setup(ask: bool, registered: Vec<Registered>) -> T {
        let dir = tempfile::tempdir().unwrap();
        let (hub, rx) = Hub::new("pc-1".into(), "PC".into(), dir.path().join("recv"), ask, vec![], registered);
        let app = router(hub.clone()).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))));
        T { hub, app, rx, dir }
    }

    impl T {
        async fn call(&self, method: &str, path: &str, token: &str, body: Body) -> (u16, Value) {
            let req = Request::builder().method(method).uri(path).header("x-sid", token).header("content-type", "application/json").body(body).unwrap();
            let res = self.app.clone().oneshot(req).await.unwrap();
            let st = res.status().as_u16();
            let b = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
            (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
        }
        async fn post(&self, path: &str, token: &str, v: Value) -> (u16, Value) {
            self.call("POST", path, token, v.to_string().into()).await
        }
        fn code(&self) -> String {
            self.hub.inner.lock().unwrap().code.clone()
        }
        /// 앱 등록 → (토큰, 키)
        async fn register(&self, device: &str) -> (String, String) {
            let (st, j) = self.post("/api/join", "", json!({ "code": self.code(), "device": device, "name": "내 폰", "app": true })).await;
            assert_eq!(st, 200);
            if let Some(id) = j["wait"].as_str() {
                self.hub.decide(id, true);
                let (_, j) = self.call("GET", &format!("/api/join/{id}"), "", Body::empty()).await;
                return (j["token"].as_str().unwrap().into(), j["key"].as_str().unwrap().into());
            }
            (j["token"].as_str().unwrap().into(), j["key"].as_str().unwrap().into())
        }
        async fn up(&self, token: &str, files: &[(&str, usize)]) -> (String, Vec<u64>) {
            let list: Vec<_> = files.iter().map(|(n, s)| json!({ "name": n, "size": s })).collect();
            let (st, j) = self.post("/api/up", token, json!({ "files": list })).await;
            assert_eq!(st, 200, "{j}");
            (j["id"].as_str().unwrap().into(), j["offsets"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect())
        }
        async fn put(&self, token: &str, id: &str, idx: usize, off: usize, data: &[u8]) -> (u16, Value) {
            self.call("PUT", &format!("/api/up/{id}/{idx}?off={off}"), token, data.to_vec().into()).await
        }
        async fn login(&self, device: &str, key: &str) -> (u16, Value, String) {
            let (_, j) = self.post("/api/auth/start", "", json!({ "device": device })).await;
            let nonce = j["nonce"].as_str().unwrap().to_string();
            let (st, j) = self.post("/api/auth", "", json!({ "device": device, "nonce": nonce, "cnonce": "abc", "mac": sign(key, &format!("sidshare-app-v1\n{nonce}\nabc\n{device}")) })).await;
            (st, j, nonce)
        }
        /// 받은 파일 내용들 (정렬)
        fn got(&self) -> Vec<(String, Vec<u8>)> {
            let mut v: Vec<_> = walk(&self.dir.path().join("recv")).into_iter().map(|p| (file_name(&p), std::fs::read(&p).unwrap())).collect();
            v.sort();
            v
        }
        fn done_events(&mut self) -> usize {
            std::iter::from_fn(|| self.rx.try_recv().ok()).filter(|e| matches!(e, Event::Done { .. })).count()
        }
    }

    fn sign(key: &str, msg: &str) -> String {
        let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &unhex(key).unwrap());
        ring::hmac::sign(&k, msg.as_bytes()).as_ref().iter().map(|x| format!("{x:02x}")).collect()
    }

    const A: &str = "device-aaaa";
    const B: &str = "device-bbbb";

    #[tokio::test]
    async fn registered_app_reconnects_after_restart() {
        let t = setup(true, vec![]);
        let (_, key) = t.register(A).await;
        let saved = t.hub.inner.lock().unwrap().registered.clone();
        // 설정 파일을 거쳐 다시 켠 PC
        let saved: Vec<Registered> = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        let t = setup(true, saved);
        assert!(t.hub.peers()[0].registered && !t.hub.peers()[0].online);
        let (st, j, nonce) = t.login(A, &key).await;
        assert_eq!(st, 200);
        let token = j["token"].as_str().unwrap();
        assert_eq!(j["proof"].as_str().unwrap(), sign(&key, &format!("sidshare-pc-v1\n{nonce}\nabc\n{token}")));
        assert_eq!(t.call("GET", "/api/state", token, Body::empty()).await.0, 200);
        // 전송 중에 다시 연결해도 토큰이 바뀌지 않는다
        assert_eq!(t.login(A, &key).await.1["token"].as_str().unwrap(), token);
        // 같은 서명을 다시 쓰면 거절
        let again = t.post("/api/auth", "", json!({ "device": A, "nonce": nonce, "cnonce": "abc", "mac": sign(&key, &format!("sidshare-app-v1\n{nonce}\nabc\n{A}")) })).await;
        assert_eq!(again.0, 401);
        // 등록 해제하면 토큰도 키도 못 쓴다
        t.hub.disconnect(A);
        assert_eq!(t.call("GET", "/api/state", token, Body::empty()).await.0, 401);
        assert_eq!(t.login(A, &key).await.0, 401);
    }

    #[tokio::test]
    async fn device_id_alone_is_not_enough() {
        let t = setup(true, vec![]);
        t.register(A).await;
        assert_eq!(t.login(A, &random_hex()).await.0, 401);
        assert_eq!(t.login(B, &random_hex()).await.0, 401);
        // 웹에서 허용한 적이 있어도 앱 등록은 다시 묻는다
        t.hub.inner.lock().unwrap().trusted.push(B.into());
        let (_, j) = t.post("/api/join", "", json!({ "code": t.code(), "device": B, "app": true })).await;
        assert!(j["wait"].is_string() && j["key"].is_null());
    }

    #[tokio::test]
    async fn web_join_is_unchanged() {
        let t = setup(true, vec![]);
        assert_eq!(t.post("/api/join", "", json!({ "code": "XXXX-XXXX", "device": A })).await.0, 403);
        let (_, j) = t.post("/api/join", "", json!({ "code": t.code(), "device": A })).await;
        let id = j["wait"].as_str().unwrap();
        t.hub.decide(id, true);
        let (_, j) = t.call("GET", &format!("/api/join/{id}"), "", Body::empty()).await;
        assert_eq!(j["state"], "ok");
        assert!(j["key"].is_null());
        assert!(t.hub.inner.lock().unwrap().registered.is_empty());
        let (_, j) = t.post("/api/join", "", json!({ "code": t.code(), "device": A })).await;
        assert!(j["token"].is_string());
    }

    #[tokio::test]
    async fn same_name_from_two_phones_never_mixes() {
        let mut t = setup(false, vec![]);
        let (a, b) = (t.register(A).await.0, t.register(B).await.0);
        let f = [("IMG_0001.HEIC", 6)];
        let (ia, oa) = t.up(&a, &f).await;
        assert_eq!(oa, [0]);
        t.put(&a, &ia, 0, 0, b"aaa").await;
        let (ib, ob) = t.up(&b, &f).await;
        assert_ne!(ia, ib);
        assert_eq!(ob, [0], "다른 휴대폰의 조각을 이어받으면 안 된다");
        assert_eq!(t.put(&b, &ia, 0, 3, b"bbb").await.0, 404);
        t.put(&b, &ib, 0, 0, b"bbbbbb").await;
        assert_eq!(t.up(&a, &f).await.1, [3], "자기 조각은 이어받는다");
        t.put(&a, &ia, 0, 3, b"aaa").await;
        assert_eq!(t.got(), [("IMG_0001 (1).HEIC".into(), b"aaaaaa".to_vec()), ("IMG_0001.HEIC".into(), b"bbbbbb".to_vec())]);
        assert_eq!(t.done_events(), 2);
    }

    #[tokio::test]
    async fn empty_and_duplicate_names_finish() {
        let mut t = setup(false, vec![]);
        let k = t.register(A).await.0;
        let f = [("빈.txt", 0), ("a.jpg", 2), ("a.jpg", 2), ("a.jpg", 3)];
        let (id, o) = t.up(&k, &f).await;
        assert_eq!(o, [0, 0, 0, 0]);
        // 순서를 섞어 받아도 된다
        for (i, d) in [(3, &b"333"[..]), (1, b"11"), (2, b"22")] {
            assert_eq!(t.put(&k, &id, i, 0, d).await.0, 200);
        }
        assert_eq!(t.done_events(), 1);
        assert_eq!(t.got().len(), 4);
        // 다시 보내면 모두 건너뛴다
        assert_eq!(t.up(&k, &f).await.1, [0, 2, 2, 3]);
        assert_eq!(t.got().len(), 4);
    }

    #[tokio::test]
    async fn full_part_left_by_crash_is_finished() {
        let t = setup(false, vec![]);
        let k = t.register(A).await.0;
        let (_, _) = t.up(&k, &[("v.mov", 4)]).await;
        let day = walk_dirs(&t.dir.path().join("recv"));
        std::fs::write(part_of(&day, A, "v.mov", 4, 0), b"1234").unwrap();
        assert_eq!(t.up(&k, &[("v.mov", 4)]).await.1, [4]);
        assert_eq!(t.got(), [("v.mov".into(), b"1234".to_vec())]);
    }

    fn walk_dirs(root: &Path) -> PathBuf {
        std::fs::read_dir(root).unwrap().next().unwrap().unwrap().path()
    }

    #[tokio::test]
    async fn retry_takes_over_a_stuck_request() {
        let t = setup(false, vec![]);
        let k = t.register(A).await.0;
        let (id, _) = t.up(&k, &[("v.mov", 6)]).await;
        // 앞부분만 오고 끊기지 않은 채 멈춘 요청
        let (tx, rx) = mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
        let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) }));
        let req = Request::builder().method("PUT").uri(format!("/api/up/{id}/0?off=0")).header("x-sid", &k).body(body).unwrap();
        let old = tokio::spawn(t.app.clone().oneshot(req));
        tx.send(Ok(Bytes::from_static(b"111"))).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (st, j) = tokio::time::timeout(Duration::from_secs(5), t.put(&k, &id, 0, 0, b"222222")).await.expect("멈춘 요청에 막히면 안 된다");
        assert_eq!((st, j["len"].as_u64()), (409, Some(3)));
        assert_eq!(t.put(&k, &id, 0, 3, b"222").await.0, 200);
        let _ = tx.send(Ok(Bytes::from_static(b"999")));
        old.await.unwrap().unwrap();
        assert_eq!(t.got(), [("v.mov".into(), b"111222".to_vec())]);
    }

    #[tokio::test]
    async fn found_phone_shows_up_and_needs_approval() {
        let mut t = setup(false, vec![]); // '허용 묻기'를 꺼도 코드가 없으면 묻는다
        let join = |quiet: bool, wait: Value| json!({ "device": A, "name": "내 폰", "app": true, "quiet": quiet, "wait": wait });
        let (_, j) = t.post("/api/join", "", join(true, Value::Null)).await;
        let id = j["wait"].as_str().unwrap().to_string();
        assert!(t.rx.try_recv().is_err(), "목록에만 보이고 묻지 않는다");
        assert!(t.hub.peers()[0].online && !t.hub.peers()[0].registered);
        assert!(t.hub.view("1.1.1.1").pending.is_empty());
        // 휴대폰에서 PC를 고르면 그때 묻는다
        let (_, j) = t.post("/api/join", "", join(false, json!(id))).await;
        assert_eq!(j["wait"], json!(id));
        assert!(matches!(t.rx.try_recv(), Ok(Event::Ask { .. })));
        assert_eq!(t.call("GET", &format!("/api/join/{id}"), "", Body::empty()).await.1["state"], "wait");
        // 기기 ID만 아는 다른 기기는 앞 요청을 물려받지 못한다
        let (_, j) = t.post("/api/join", "", join(true, Value::Null)).await;
        assert_ne!(j["wait"], json!(id));
        // 웹은 코드 없이 요청할 수 없다
        assert_eq!(t.post("/api/join", "", json!({ "device": B })).await.0, 403);
    }

    #[tokio::test]
    async fn pc_sends_to_phone() {
        let mut t = setup(true, vec![]);
        let src = t.dir.path().join("a.txt");
        std::fs::write(&src, "hello").unwrap();
        let file = || vec![OutFile { path: src.clone(), name: "폴더/a.txt".into(), size: 5 }];
        let (_, j) = t.post("/api/join", "", json!({ "device": A, "name": "내 폰", "app": true, "quiet": true })).await;
        let wait = j["wait"].as_str().unwrap().to_string();
        // PC에서 골라 보내면 허용한 것
        t.hub.send_out("j1", A, "a.txt".into(), file());
        let (_, j) = t.call("GET", &format!("/api/join/{wait}"), "", Body::empty()).await;
        let k = j["token"].as_str().unwrap().to_string();
        assert!(j["key"].is_string());
        let (_, j) = t.call("GET", "/api/state", &k, Body::empty()).await;
        assert_eq!((j["inbox"][0]["id"].as_str(), j["inbox"][0]["total"].as_u64()), (Some("j1"), Some(5)));
        let (_, l) = t.call("GET", "/api/inbox/j1", &k, Body::empty()).await;
        assert_eq!(l["files"][0]["name"], "폴더/a.txt");
        // 다른 휴대폰은 볼 수 없다
        let other = t.register(B).await.0;
        assert_eq!(t.call("GET", "/api/inbox/j1", &other, Body::empty()).await.0, 404);
        assert_eq!(t.call("GET", "/api/inbox/j1/0", &other, Body::empty()).await.0, 404);
        let res = t.app.clone().oneshot(Request::builder().uri("/api/inbox/j1/0").header("x-sid", &k).header("range", "bytes=2-").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(&axum::body::to_bytes(res.into_body(), 100).await.unwrap()[..], b"llo");
        // 멈추면 못 가져가고, 저장했다고 알리면 끝난다
        t.hub.pause_out("j1", true);
        assert_eq!(t.call("GET", "/api/inbox/j1/0", &k, Body::empty()).await.0, 404);
        t.hub.pause_out("j1", false);
        assert_eq!(t.call("POST", "/api/inbox/j1/0", &k, Body::empty()).await.0, 200);
        let evs: Vec<Event> = std::iter::from_fn(|| t.rx.try_recv().ok()).collect();
        assert!(evs.iter().any(|e| matches!(e, Event::OutDone { id } if id == "j1")));
        t.hub.send_out("j2", A, "a.txt".into(), file());
        assert_eq!(t.call("POST", "/api/inbox/j2/no", &k, Body::empty()).await.0, 200);
        assert!(std::iter::from_fn(|| t.rx.try_recv().ok()).any(|e| matches!(e, Event::OutDeclined { .. })));
    }

    #[tokio::test]
    async fn state_waits_for_news() {
        let t = setup(false, vec![]);
        let k = t.register(A).await.0;
        let rev = t.call("GET", "/api/state", &k, Body::empty()).await.1["rev"].as_u64().unwrap();
        let hub = t.hub.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            hub.send_out("j", A, "x".into(), vec![]);
        });
        let at = Instant::now();
        let (_, j) = t.call("GET", &format!("/api/state?rev={rev}"), &k, Body::empty()).await;
        assert!(at.elapsed() >= Duration::from_millis(90) && at.elapsed() < Duration::from_secs(2));
        assert_eq!(j["inbox"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn download_by_id_survives_reorder() {
        let t = setup(false, vec![]);
        let k = t.register(A).await.0;
        for n in ["1.txt", "2.txt"] {
            std::fs::write(t.dir.path().join(n), n).unwrap();
        }
        t.hub.add_shared(vec![t.dir.path().join("1.txt"), t.dir.path().join("2.txt")]);
        let (_, j) = t.call("GET", "/api/state", &k, Body::empty()).await;
        let id = j["shared"][1]["id"].as_str().unwrap().to_string();
        t.hub.remove_shared(0);
        let get = |path: String| t.app.clone().oneshot(Request::builder().uri(path).header("x-sid", &k).header("range", "bytes=2-").body(Body::empty()).unwrap());
        let res = get(format!("/api/dl/1?id={id}")).await.unwrap();
        assert_eq!(res.status(), 206);
        assert_eq!(&axum::body::to_bytes(res.into_body(), 100).await.unwrap()[..], b"txt");
        t.hub.remove_shared(0);
        assert_eq!(get(format!("/api/dl/0?id={id}")).await.unwrap().status(), 404);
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
        let (hub, mut rx) = Hub::new("test-pc-id-0001".into(), "TEST-PC".into(), root.join("recv"), true, vec![], crate::history::load(&root.join("registered.json")));
        let port = hub.open().await.unwrap();
        crate::mdns::advertise("test-pc-id-0001", "TEST-PC", port).unwrap();
        hub.add_shared(vec![root.join("share")]);
        let code = hub.inner.lock().unwrap().code.clone();
        std::fs::write(root.join("code.txt"), format!("{port} {code}")).unwrap();
        let h2 = hub.clone();
        let root2 = root.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let ids: Vec<String> = h2.inner.lock().unwrap().pending.iter().filter(|p| p.answer.is_none() && !p.quiet).map(|p| p.id.clone()).collect();
                // root/push 에 파일을 두면 보이는 첫 휴대폰으로 보낸다
                let push = root2.join("push");
                if let (Some(p), true) = (h2.peers().into_iter().find(|p| p.online), push.is_dir()) {
                    let _ = std::fs::rename(&push, root2.join("pushed"));
                    let files: Vec<OutFile> = walk(&root2.join("pushed")).into_iter().map(|p| OutFile { name: format!("보낸 폴더/{}", file_name(&p)), size: std::fs::metadata(&p).unwrap().len(), path: p }).collect();
                    println!("PUSH {} → {}", files.len(), p.name);
                    h2.send_out("push-1", &p.device, "시험 파일".into(), files);
                }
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
                Ok(Some(Event::Registered(r))) => {
                    println!("REGISTERED {}", r.len());
                    crate::history::save(&root.join("registered.json"), &r);
                }
                Ok(Some(Event::OutDone { id })) => println!("OUT DONE {id}"),
                Ok(Some(Event::OutDeclined { id })) => println!("OUT NO {id}"),
                Ok(Some(Event::Trusted(t))) => println!("TRUSTED {}", t.len()),
                _ => {}
            }
        }
        crate::mdns::stop();
    }
}
