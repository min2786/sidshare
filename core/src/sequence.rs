//! 렌더 시퀀스 인식: `shot010_0001.png … shot010_2400.png` 를
//! "shot010_[0001-2400].png · 2400프레임" 한 줄로 묶고 누락 프레임을 찾는다.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Sequence {
    pub dir: String,
    pub prefix: String,
    pub ext: String,
    pub pad: usize,
    pub first: u64,
    pub last: u64,
    pub count: usize,
    pub bytes: u64,
    /// 누락 구간 (시작, 끝) 포함
    pub missing: Vec<(u64, u64)>,
}

impl Sequence {
    pub fn label(&self) -> String {
        format!(
            "{}[{:0w$}-{:0w$}]{}",
            self.prefix, self.first, self.last, self.ext, w = self.pad
        )
    }
    pub fn missing_count(&self) -> u64 {
        self.missing.iter().map(|(a, b)| b - a + 1).sum()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Group {
    Sequence(Sequence),
    File { path: String, bytes: u64 },
}

/// 같은 폴더·접두어·자릿수·확장자의 번호 파일이 `min_len`개 이상이면 시퀀스로 묶는다.
pub fn group(files: &[(String, u64)], min_len: usize) -> Vec<Group> {
    type Key = (String, String, String, usize);
    let mut seqs: BTreeMap<Key, Vec<(u64, u64)>> = BTreeMap::new();
    let mut singles = Vec::new();
    for (path, bytes) in files {
        match split_frame(path) {
            Some((dir, prefix, num, pad, ext)) => {
                seqs.entry((dir, prefix, ext, pad)).or_default().push((num, *bytes))
            }
            None => singles.push(Group::File { path: path.clone(), bytes: *bytes }),
        }
    }
    let mut out = Vec::new();
    for ((dir, prefix, ext, pad), mut frames) in seqs {
        if frames.len() < min_len {
            for (n, b) in frames {
                let name = format!("{prefix}{n:0pad$}{ext}");
                let path = if dir.is_empty() { name } else { format!("{dir}/{name}") };
                out.push(Group::File { path, bytes: b });
            }
            continue;
        }
        frames.sort();
        let mut missing = Vec::new();
        for w in frames.windows(2) {
            if w[1].0 > w[0].0 + 1 {
                missing.push((w[0].0 + 1, w[1].0 - 1));
            }
        }
        out.push(Group::Sequence(Sequence {
            dir,
            prefix,
            ext,
            pad,
            first: frames[0].0,
            last: frames[frames.len() - 1].0,
            count: frames.len(),
            bytes: frames.iter().map(|f| f.1).sum(),
            missing,
        }));
    }
    out.extend(singles);
    out
}

/// "a/b/shot010_0001.exr" → ("a/b", "shot010_", 1, 4, ".exr")
fn split_frame(path: &str) -> Option<(String, String, u64, usize, String)> {
    let (dir, name) = match path.rfind('/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    };
    let dot = name.rfind('.')?;
    let (stem, ext) = (&name[..dot], &name[dot..]);
    let digits = stem.chars().rev().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let split = stem.len() - digits;
    let num: u64 = stem[split..].parse().ok()?;
    Some((dir.to_string(), stem[..split].to_string(), num, digits, ext.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_and_finds_missing() {
        let mut files: Vec<(String, u64)> = (1..=2400)
            .filter(|n| !(1203..=1204).contains(n))
            .map(|n| (format!("shot010/shot010_{n:04}.png"), 10))
            .collect();
        files.push(("shot010/notes.txt".into(), 5));
        let g = group(&files, 3);
        let seq = g.iter().find_map(|g| if let Group::Sequence(s) = g { Some(s) } else { None }).unwrap();
        assert_eq!(seq.label(), "shot010_[0001-2400].png");
        assert_eq!(seq.count, 2398);
        assert_eq!(seq.missing, vec![(1203, 1204)]);
        assert_eq!(seq.missing_count(), 2);
        assert!(g.iter().any(|g| matches!(g, Group::File { path, .. } if path == "shot010/notes.txt")));
    }
}
