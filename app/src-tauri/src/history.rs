//! 전송 기록(검색용)과 한 번 본 기기 목록(부재중 예약 전송용). 둘 다 설정 폴더의 JSON 파일.

use serde::{Deserialize, Serialize};
use std::path::Path;

const MAX_RECORDS: usize = 1000;
/// 한 기록에 남기는 파일 이름 수 (묶음 이름은 따로 모두 남음)
pub const MAX_NAMES: usize = 300;
/// 이 기간 동안 안 보인 기기는 예약 대상에서 뺀다
const KEEP_DAYS: i64 = 30;

#[derive(Serialize, Deserialize, Clone)]
pub struct Record {
    pub id: String,
    pub when: String,
    pub kind: String,
    pub peer: String,
    pub title: String,
    pub files: usize,
    pub total: u64,
    pub state: String,
    /// 받기: 저장 폴더 / 보내기: 원본 첫 항목
    pub dest: Option<String>,
    #[serde(default)]
    pub names: Vec<String>,
}

#[derive(Serialize)]
pub struct Hit {
    #[serde(flatten)]
    pub rec: Record,
    /// 검색어가 파일 이름에서 걸렸을 때 그 이름
    pub hit: Option<String>,
}

#[derive(Serialize)]
pub struct SearchResult {
    pub total: usize,
    pub items: Vec<Hit>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct KnownPeer {
    pub id: String,
    pub name: String,
    pub os: String,
    pub addr: String,
    /// 마지막으로 본 날 (YYYY-MM-DD)
    pub seen: String,
}

impl KnownPeer {
    pub fn recent(&self) -> bool {
        let today = chrono::Local::now().date_naive();
        chrono::NaiveDate::parse_from_str(&self.seen, "%Y-%m-%d").map(|d| (today - d).num_days() <= KEEP_DAYS).unwrap_or(false)
    }
}

pub fn load<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// 쓰다가 꺼져도 기존 파일이 깨지지 않게 임시 파일에 쓰고 바꾼다
pub fn save<T: Serialize>(path: &Path, value: &T) {
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, serde_json::to_vec(value).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// 같은 작업은 한 줄만 (다시 보내기 등), 오래된 것부터 버린다
pub fn push(list: &mut Vec<Record>, rec: Record) {
    list.retain(|r| r.id != rec.id);
    list.push(rec);
    if list.len() > MAX_RECORDS {
        let n = list.len() - MAX_RECORDS;
        list.drain(0..n);
    }
}

/// 띄어 쓴 낱말이 모두 들어 있는 기록을 최신순으로
pub fn search(list: &[Record], q: &str, kind: &str) -> SearchResult {
    let terms: Vec<String> = q.to_lowercase().split_whitespace().map(String::from).collect();
    let mut total = 0;
    let mut items = Vec::new();
    for r in list.iter().rev() {
        if !kind.is_empty() && kind != "all" && r.kind != kind {
            continue;
        }
        let head = format!("{}\n{}\n{}", r.title, r.peer, r.when).to_lowercase();
        let lower: Vec<String> = r.names.iter().map(|n| n.to_lowercase()).collect();
        if !terms.iter().all(|t| head.contains(t) || lower.iter().any(|n| n.contains(t))) {
            continue;
        }
        total += 1;
        if items.len() < 200 {
            let hit = terms
                .iter()
                .find(|t| !head.contains(*t))
                .and_then(|t| lower.iter().position(|n| n.contains(t)))
                .map(|i| r.names[i].clone());
            // 화면에는 이름 목록을 보내지 않는다
            let rec = Record { names: Vec::new(), ..r.clone() };
            items.push(Hit { rec, hit });
        }
    }
    SearchResult { total, items }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, kind: &str, peer: &str, title: &str, names: &[&str]) -> Record {
        Record { id: id.into(), when: "2026-12-22 09:00".into(), kind: kind.into(), peer: peer.into(), title: title.into(), files: names.len(), total: 1, state: "done".into(), dest: None, names: names.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn search_by_name_peer_and_kind() {
        let mut list = Vec::new();
        push(&mut list, rec("1", "send", "MIN-WS01", "Tex 폴더", &["Tex/wood_diffuse.png"]));
        push(&mut list, rec("2", "recv", "JIEUN", "final.mov", &["final.mov"]));
        assert_eq!(search(&list, "", "all").total, 2);
        assert_eq!(search(&list, "", "all").items[0].rec.id, "2");
        let r = search(&list, "WOOD min", "all");
        assert_eq!(r.total, 1);
        assert_eq!(r.items[0].hit.as_deref(), Some("Tex/wood_diffuse.png"));
        assert_eq!(search(&list, "wood", "recv").total, 0);
        push(&mut list, rec("1", "send", "MIN-WS01", "다시", &[]));
        assert_eq!(list.len(), 2);
    }
}
