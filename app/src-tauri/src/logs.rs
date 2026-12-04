//! 로그 기록: 앱 설정 폴더의 logs/sidshare.log (한 줄에 JSON 하나)
//! 5MB를 넘으면 sidshare.old.log로 넘기고 새로 시작한다.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

#[derive(Serialize, Deserialize, Clone)]
pub struct LogEntry {
    pub t: String,
    /// err | warn | info
    pub lv: String,
    pub code: String,
    pub msg: String,
    #[serde(default)]
    pub raw: String,
}

pub struct Logger {
    pub dir: PathBuf,
    path: PathBuf,
    file: Mutex<Option<std::fs::File>>,
    /// 로그 화면을 연 뒤 새로 생긴 오류 수
    pub unseen_errors: AtomicUsize,
}

impl Logger {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sidshare.log");
        if std::fs::metadata(&path).map(|m| m.len() > 5 * 1024 * 1024).unwrap_or(false) {
            let _ = std::fs::rename(&path, dir.join("sidshare.old.log"));
        }
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok();
        Self { dir, path, file: Mutex::new(file), unseen_errors: AtomicUsize::new(0) }
    }

    pub fn write(&self, lv: &str, code: &str, msg: impl Into<String>, raw: impl Into<String>) {
        let e = LogEntry {
            t: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            lv: lv.into(),
            code: code.into(),
            msg: msg.into(),
            raw: raw.into(),
        };
        if lv == "err" {
            self.unseen_errors.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(f) = self.file.lock().unwrap().as_mut() {
            if let Ok(line) = serde_json::to_string(&e) {
                let _ = writeln!(f, "{line}");
            }
        }
    }
    pub fn info(&self, code: &str, msg: impl Into<String>) {
        self.write("info", code, msg, "");
    }
    pub fn warn(&self, code: &str, msg: impl Into<String>, raw: impl Into<String>) {
        self.write("warn", code, msg, raw);
    }
    pub fn err(&self, code: &str, msg: impl Into<String>, raw: impl Into<String>) {
        self.write("err", code, msg, raw);
    }

    /// 최근 것부터 최대 `limit`개
    pub fn recent(&self, limit: usize) -> Vec<LogEntry> {
        let mut out: Vec<LogEntry> = Vec::new();
        for p in [self.dir.join("sidshare.old.log"), self.path.clone()] {
            if let Ok(s) = std::fs::read_to_string(&p) {
                out.extend(s.lines().filter_map(|l| serde_json::from_str(l).ok()));
            }
        }
        out.reverse();
        out.truncate(limit);
        out
    }

    /// 사람이 읽기 좋은 텍스트로 내보내기 (관리자 전달용)
    pub fn export_text(&self, header: &str) -> String {
        let mut s = String::from(header);
        s.push_str("\n\n");
        let mut all = self.recent(100_000);
        all.reverse();
        for e in all {
            s.push_str(&format!("[{}] {:<4} {:<11} {}\n", e.t, e.lv.to_uppercase(), e.code, e.msg));
            for l in e.raw.lines() {
                s.push_str(&format!("        {l}\n"));
            }
        }
        s
    }
}

/// 엔진 오류 문구로 오류 코드 고르기
pub fn classify(err: &str) -> (&'static str, &'static str) {
    let e = err.to_lowercase();
    if e.contains("공간") || e.contains("space") || e.contains("os error 112") || e.contains("os error 28") {
        ("err", "E-DISK-001")
    } else if e.contains("권한") || e.contains("access is denied") || e.contains("permission denied") || e.contains("os error 5)") || e.contains("os error 13") {
        ("err", "E-DISK-002")
    } else if e.contains("거절") {
        ("warn", "W-SEND-002")
    } else if e.contains("refused") || e.contains("시간 초과") || e.contains("timed out") || e.contains("reset") || e.contains("끊김") || e.contains("eof") || e.contains("broken pipe") {
        ("warn", "W-NET-004")
    } else if e.contains("검증") {
        ("warn", "W-DATA-001")
    } else {
        ("err", "E-GEN-001")
    }
}
