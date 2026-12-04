//! 보낼 항목을 훑어 전송 목록을 만든다. 폴더는 폴더 이름부터 구조를 유지한다.

use crate::protocol::Entry;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ScanItem {
    pub entry: Entry,
    pub abs: PathBuf,
}

pub fn scan(inputs: &[PathBuf]) -> Result<Vec<ScanItem>> {
    let mut out = Vec::new();
    for input in inputs {
        let meta = std::fs::metadata(input).with_context(|| format!("찾을 수 없음: {}", input.display()))?;
        let base_name = input
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "root".into());
        if meta.is_file() {
            out.push(ScanItem { entry: Entry { path: base_name, size: meta.len() }, abs: input.clone() });
            continue;
        }
        let mut items: Vec<ScanItem> = Vec::new();
        for e in walkdir::WalkDir::new(input).follow_links(false) {
            let e = e?;
            if !e.file_type().is_file() {
                continue;
            }
            let rel = e.path().strip_prefix(input)?;
            let rel = to_slash(&Path::new(&base_name).join(rel));
            items.push(ScanItem { entry: Entry { path: rel, size: e.metadata()?.len() }, abs: e.path().to_path_buf() });
        }
        // 렌더 프레임이 번호 순서대로 도착하도록 정렬
        items.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
        out.extend(items);
    }
    Ok(out)
}

fn to_slash(p: &Path) -> String {
    p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}
