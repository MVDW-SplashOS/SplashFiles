//! Search below a folder: by name, and by what is in the files.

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

/// Files that say it, or show it: what `splash-search` knows of this folder.
/// The best first; those with the words in their name are left to [`find`].
pub fn inside(dir: &Path, text: &str, stop: &AtomicBool) -> Vec<PathBuf> {
    use splash_search_client::{available, Answer, Search, Why};
    if !available() {
        return vec![];
    }
    let (to, answers) = std::sync::mpsc::channel();
    let Some(mut s) = Search::start(move |a| drop(to.send(a))) else { return vec![] };
    if s.ask(text, Some(dir), 200).is_none() {
        return vec![];
    }
    let end = Instant::now() + Duration::from_secs(15);
    while !stop.load(Relaxed) && Instant::now() < end {
        match answers.recv_timeout(Duration::from_millis(100)) {
            Ok(Answer::Found { found, last: true, .. }) => return found.into_iter().filter(|f| f.why != Why::Name).map(|f| f.path).collect(),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
    vec![]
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

    #[test]
    fn finds_what_is_inside() {
        let d = temp("inside");
        let program = d.join("search");
        let one = |p: &str, why: &str| format!(r#"{{"path":"{}/{p}","kind":"other","why":"{why}"}}"#, d.display());
        let answer = |n: &str, last: bool| format!(r#"{{"n":1,"found":[{n}],"last":{last}}}"#);
        let (first, all) = (answer(&one("named", "name"), false), answer(&[one("named", "name"), one("said", "text"), one("seen", "seen")].join(","), true));
        std::fs::write(&program, format!("#!/bin/sh\nread q; echo \"$q\" > {}/asked\ncat <<'E'\n{first}\n{all}\nE\nread end\n", d.display())).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::env::set_var("SPLASH_SEARCH", &program);
        assert_eq!(inside(&d, "a cat", &AtomicBool::new(false)), [d.join("said"), d.join("seen")]);
        let asked = std::fs::read_to_string(d.join("asked")).unwrap();
        assert!(asked.contains("\"a cat\"") && asked.contains(d.to_str().unwrap()), "{asked}");
        assert!(inside(&d, "a cat", &AtomicBool::new(true)).is_empty());
        std::env::set_var("SPLASH_SEARCH", d.join("none"));
        assert!(inside(&d, "a cat", &AtomicBool::new(false)).is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }
}
