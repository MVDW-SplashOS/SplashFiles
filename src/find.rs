//! Search by name below a folder.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const MOST: usize = 1000;

/// Files whose name has every word, the near ones first. Gives up after
/// `MOST` finds or ten seconds.
pub fn find(dir: &Path, text: &str, hidden: bool, stop: &AtomicBool) -> Vec<PathBuf> {
    let words: Vec<String> = text.to_lowercase().split_whitespace().map(Into::into).collect();
    let mut out = Vec::new();
    let end = Instant::now() + Duration::from_secs(10);
    let mut todo = VecDeque::from([dir.to_path_buf()]);
    while let Some(d) = todo.pop_front() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !hidden && name.starts_with('.') {
                continue;
            }
            if words.iter().all(|w| name.contains(w)) {
                out.push(e.path());
            }
            if out.len() >= MOST || stop.load(Relaxed) || Instant::now() > end {
                return out;
            }
            // links are not followed: they could go round
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                todo.push_back(e.path());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::tests::temp;

    #[test]
    fn finds_names() {
        let d = temp("find");
        for f in ["Holiday photo.jpg", "a/b/photo of holiday.png", ".hidden/photo holiday", "a/other"] {
            std::fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            std::fs::write(d.join(f), "").unwrap();
        }
        std::os::unix::fs::symlink(&d, d.join("a/round")).unwrap();
        let go = |t: &str, h: bool| find(&d, t, h, &AtomicBool::new(false)).into_iter().map(|p| p.strip_prefix(&d).unwrap().display().to_string()).collect::<Vec<_>>();
        assert_eq!(go("photo HOLI", false), ["Holiday photo.jpg", "a/b/photo of holiday.png"]);
        assert_eq!(go("photo", true).len(), 3);
        assert!(find(&d, "photo", false, &AtomicBool::new(true)).len() <= 1);
        std::fs::remove_dir_all(d).unwrap();
    }
}
