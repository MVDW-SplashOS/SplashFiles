//! The trash, read straight from its folders (the freedesktop.org trash
//! specification): the one in the home folder, and one per drive.

use crate::ops::{self, Progress, Report, Taken};
use gtk::glib;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// in the trash
    pub path: PathBuf,
    info: PathBuf,
    /// where it was
    pub origin: PathBuf,
    /// 2026-12-12T12:00:00, on the clocks here
    pub deleted: String,
}

/// The trash folders there are now.
pub fn dirs() -> Vec<PathBuf> {
    let uid = fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX);
    let mut out = vec![glib::user_data_dir().join("Trash")];
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    for m in mounts.lines().filter_map(|l| l.split(' ').nth(1)) {
        // spaces are \040
        let top = PathBuf::from(m.replace("\\040", " "));
        // nothing of ours goes to a trash there, and looking takes time
        if crate::remote::is_remote(&top) {
            continue;
        }
        for t in [top.join(format!(".Trash-{uid}")), top.join(".Trash").join(uid.to_string())] {
            // ours, and a real folder: a link could lead anywhere
            if t.symlink_metadata().is_ok_and(|m| m.is_dir() && m.uid() == uid) && !out.contains(&t) {
                out.push(t);
            }
        }
    }
    out
}

pub fn list(dirs: &[PathBuf]) -> Vec<Item> {
    let mut out: Vec<Item> = dirs.iter().flat_map(|d| list_one(d)).collect();
    // the last one first
    out.sort_by(|a, b| b.deleted.cmp(&a.deleted).then(a.path.cmp(&b.path)));
    out
}

fn list_one(dir: &Path) -> Vec<Item> {
    let files = fs::read_dir(dir.join("files")).into_iter().flatten().flatten();
    files
        .map(|e| {
            let name = e.file_name();
            let mut info_name = name.clone();
            info_name.push(".trashinfo");
            let info = dir.join("info").join(info_name);
            let text = fs::read_to_string(&info).unwrap_or_default();
            let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.trim_start().strip_prefix('=')).map(str::trim);
            let origin = get("Path").and_then(|p| glib::Uri::unescape_string(p, None)).map(|p| PathBuf::from(p.as_str()));
            let origin = match origin {
                Some(p) if p.is_absolute() => p,
                // relative to the drive
                Some(p) => top_of(dir).join(p),
                None => PathBuf::from(&name),
            };
            Item { path: e.path(), info, origin, deleted: get("DeletionDate").unwrap_or("").to_string() }
        })
        .collect()
}

fn top_of(trash: &Path) -> PathBuf {
    let parent = trash.parent().unwrap_or(trash);
    if parent.ends_with(".Trash") { parent.parent().unwrap_or(parent).into() } else { parent.into() }
}

/// Back to where they were; next to what took their place.
pub fn restore(items: &[Item], p: &Progress) -> Report {
    let mut all = Report::default();
    for i in items {
        let Some(dir) = i.origin.parent().filter(|_| i.origin.is_absolute() && !i.origin.components().any(|c| c == std::path::Component::ParentDir)) else {
            all.errors.push(format!("It is not known where “{}” was", i.origin.display()));
            continue;
        };
        // the folder may be gone too
        if let Err(e) = fs::create_dir_all(dir) {
            all.errors.push(format!("“{}”: {}", dir.display(), ops::explain(&e)));
            continue;
        }
        let to = ops::free_name(&i.origin);
        let r = match ops::rename(&i.path, &to) {
            Ok(()) => Ok(to.clone()),
            // the home trash also has things from other filesystems
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                let r = ops::transfer(&[i.path.clone()], dir, true, Taken::KeepBoth, p);
                match r.moved.into_iter().next() {
                    Some((_, at)) => {
                        // it has the name it got in the trash
                        let named = if at != to && ops::rename(&at, &to).is_ok() { to.clone() } else { at };
                        Ok(named)
                    }
                    None => Err(r.errors.join(", ")),
                }
            }
            Err(e) => Err(format!("“{}”: {}", i.origin.file_name().unwrap_or_default().to_string_lossy(), ops::explain(&e))),
        };
        match r {
            Ok(to) => {
                let _ = fs::remove_file(&i.info);
                all.moved.push((i.path.clone(), to));
            }
            Err(e) => all.errors.push(e),
        }
    }
    all
}

/// Gone for good, with what was written about them.
pub fn delete(items: &[Item], p: &Progress) -> Report {
    let paths: Vec<PathBuf> = items.iter().map(|i| i.path.clone()).collect();
    let r = ops::delete(&paths, p);
    for i in items.iter().filter(|i| i.path.symlink_metadata().is_err()) {
        let _ = fs::remove_file(&i.info);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::tests::temp;

    fn trashed(dir: &Path, name: &str, path: &str, date: &str) {
        fs::create_dir_all(dir.join("files")).unwrap();
        fs::create_dir_all(dir.join("info")).unwrap();
        fs::write(dir.join("files").join(name), name).unwrap();
        fs::write(dir.join("info").join(format!("{name}.trashinfo")), format!("[Trash Info]\nPath={path}\nDeletionDate={date}\n")).unwrap();
    }

    #[test]
    fn lists_restores_and_empties() {
        let d = temp("trash");
        let t = d.join("Trash");
        let home = d.join("home");
        trashed(&t, "a.2.txt", &format!("{}/new%20dir/a.txt", home.display()), "2026-12-01T10:00:00");
        trashed(&t, "b.txt", &format!("{}/b.txt", home.display()), "2026-12-02T10:00:00");
        trashed(&t, "odd", &format!("{}/../../odd", home.display()), "");
        fs::write(t.join("files/orphan"), "o").unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("b.txt"), "another").unwrap();
        let items = list(&[t.clone(), d.join("none")]);
        assert_eq!(items.iter().map(|i| i.path.file_name().unwrap().to_str().unwrap()).collect::<Vec<_>>(), ["b.txt", "a.2.txt", "odd", "orphan"]);
        assert_eq!(items[1].origin, home.join("new dir/a.txt"));

        let r = restore(&items, &Progress::default());
        assert_eq!((r.moved.len(), r.errors.len()), (2, 2), "{:?}", r.errors);
        assert_eq!(fs::read_to_string(home.join("new dir/a.txt")).unwrap(), "a.2.txt");
        assert_eq!(fs::read_to_string(home.join("b.txt")).unwrap(), "another");
        assert_eq!(fs::read_to_string(home.join("b (2).txt")).unwrap(), "b.txt");
        assert!(!t.join("info/b.txt.trashinfo").exists());

        let rest = list(&[t.clone()]);
        assert_eq!(rest.len(), 2);
        delete(&rest, &Progress::default());
        assert!(list(&[t.clone()]).is_empty() && !t.join("info/odd.trashinfo").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn drives_have_relative_paths() {
        let d = temp("drive");
        trashed(&d.join(".Trash-1000"), "x", "photos/x", "");
        trashed(&d.join(".Trash/1000"), "y", "photos/y", "");
        assert_eq!(list(&[d.join(".Trash-1000")])[0].origin, d.join("photos/x"));
        assert_eq!(list(&[d.join(".Trash/1000")])[0].origin, d.join("photos/y"));
        fs::remove_dir_all(d).unwrap();
    }
}
