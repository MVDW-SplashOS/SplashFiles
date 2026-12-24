//! What is in the sidebar: the usual folders, bookmarks and drives.

use gtk::{gio, glib};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// The usual folders: icon, name, path. Always all of them: one that is not
/// there yet is made when you go to it.
pub fn folders() -> Vec<(&'static str, String, PathBuf)> {
    use glib::UserDirectory::*;
    let home = glib::home_dir();
    let mut out = vec![("user-home-symbolic", "Home".to_string(), home.clone())];
    for (dir, icon, usual) in [(Desktop, "user-desktop-symbolic", "Desktop"), (Documents, "folder-documents-symbolic", "Documents"), (Downloads, "folder-download-symbolic", "Downloads"), (Music, "folder-music-symbolic", "Music"), (Pictures, "folder-pictures-symbolic", "Pictures"), (Videos, "folder-videos-symbolic", "Videos")] {
        // the home folder itself: it is turned off, or was not there when
        // the list was made
        let p = glib::user_special_dir(dir).filter(|p| *p != home).unwrap_or_else(|| home.join(usual));
        if dir != Desktop || desktop(&glib::user_config_dir(), Path::new("/usr/share")).unwrap_or_else(|| p.is_dir()) {
            out.push((icon, name(&p), p));
        }
    }
    out
}

/// Whether SplashShell shows the files of the Desktop folder. None: this is
/// another desktop.
fn desktop(config: &Path, share: &Path) -> Option<bool> {
    let read = |d: &Path| -> Option<serde_json::Value> { serde_json::from_slice(&std::fs::read(d.join("splashos/settings/com.splashos.Shell.json")).ok()?).ok() };
    let (schema, set) = (read(share)?, read(config).unwrap_or_default());
    let on = |key: &str, default: bool| {
        let settings = schema["groups"].as_array().into_iter().flatten().flat_map(|g| g["settings"].as_array().into_iter().flatten());
        let preset = settings.filter(|s| s["key"] == key).find_map(|s| s["default"].as_bool());
        set[key].as_bool().or(preset).unwrap_or(default)
    };
    Some(on("desktop-icons", false) && on("desktop-files", true))
}

pub fn name(p: &Path) -> String {
    p.file_name().map_or_else(|| "Computer".into(), |n| n.to_string_lossy().into_owned())
}

/// The bookmarks GTK's file dialog has too.
pub struct Bookmarks(PathBuf);

impl Bookmarks {
    pub fn open(config: &Path) -> Bookmarks {
        Bookmarks(config.join("gtk-3.0").join("bookmarks"))
    }

    fn lines(&self) -> Vec<String> {
        std::fs::read_to_string(&self.0).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).map(Into::into).collect()
    }

    fn path(line: &str) -> Option<PathBuf> {
        use gtk::prelude::FileExt;
        gio::File::for_uri(line.split(' ').next()?).path()
    }

    /// Name and path.
    pub fn list(&self) -> Vec<(String, PathBuf)> {
        let label = |l: &str| l.split_once(' ').map(|(_, n)| n.trim().to_string()).filter(|n| !n.is_empty());
        self.lines().iter().filter_map(|l| Bookmarks::path(l).map(|p| (label(l).unwrap_or_else(|| name(&p)), p))).collect()
    }

    /// Add it, or take it out. Lines of others (network places) stay.
    pub fn set(&self, path: &Path, on: bool) -> std::io::Result<()> {
        use gtk::prelude::FileExt;
        let mut lines = self.lines();
        lines.retain(|l| Bookmarks::path(l).as_deref() != Some(path));
        if on {
            lines.push(gio::File::for_path(path).uri().into());
        }
        std::fs::create_dir_all(self.0.parent().unwrap_or(Path::new(".")))?;
        let tmp = self.0.with_extension("new");
        std::fs::write(&tmp, lines.iter().map(|l| format!("{l}\n")).collect::<String>())?;
        std::fs::rename(tmp, &self.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub device: String,
    pub name: String,
    pub mount: Option<PathBuf>,
    /// can be unplugged
    pub removable: bool,
}

#[derive(Deserialize)]
struct Answer {
    blockdevices: Vec<Device>,
}

#[derive(Clone, Deserialize)]
struct Device {
    path: String,
    label: Option<String>,
    fstype: Option<String>,
    #[serde(default)]
    mountpoints: Vec<Option<String>>,
    #[serde(default)]
    hotplug: bool,
    size: Option<u64>,
    parttypename: Option<String>,
    #[serde(default)]
    children: Vec<Device>,
}

pub const LSBLK: [&str; 6] = ["lsblk", "--json", "--bytes", "--tree", "--output", "PATH,LABEL,FSTYPE,MOUNTPOINTS,HOTPLUG,SIZE,PARTTYPENAME"];

/// Drives for people out of lsblk's answer: not the system's own.
pub fn drives(json: &[u8]) -> Vec<Drive> {
    let Ok(a) = serde_json::from_slice::<Answer>(json) else { return Vec::new() };
    let mut out = Vec::new();
    let mut todo: Vec<Device> = a.blockdevices.into_iter().rev().collect();
    while let Some(d) = todo.pop() {
        let hotplug = d.hotplug;
        todo.extend(d.children.iter().rev().cloned().map(|mut c| {
            c.hotplug |= hotplug;
            c
        }));
        let fs = d.fstype.as_deref().unwrap_or("");
        // swap, RAID members and the like have no files
        if fs.is_empty() || fs == "swap" || fs.contains("_member") || fs.contains("LUKS") || (fs == "squashfs" && !hotplug) {
            continue;
        }
        let mounts: Vec<&str> = d.mountpoints.iter().flatten().map(String::as_str).collect();
        let ours = |m: &&str| ["/run/media/", "/media/", "/mnt/"].iter().any(|p| m.starts_with(p));
        let mount = mounts.iter().find(|m| ours(m)).map(PathBuf::from);
        if mount.is_none() && !mounts.is_empty() {
            // the system's
            continue;
        }
        let kind = d.parttypename.as_deref().unwrap_or("");
        // what is not mounted and cannot be unplugged: only another
        // system's data, not boot partitions or a second SplashOS
        let data = ["ntfs", "exfat", "vfat", "hfsplus", "apfs"].contains(&fs) && !kind.contains("EFI") && !kind.contains("recovery");
        if mount.is_none() && !hotplug && !data {
            continue;
        }
        let name = d.label.filter(|l| !l.trim().is_empty()).unwrap_or_else(|| format!("{} Drive", glib::format_size(d.size.unwrap_or(0))));
        out.push(Drive { device: d.path, name, mount, removable: hotplug });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::tests::temp;

    #[test]
    fn which_drives() {
        let json = r#"{"blockdevices":[
            {"path":"/dev/sda","label":null,"fstype":null,"mountpoints":[null],"hotplug":false,"size":500000000000,"parttypename":null,"children":[
                {"path":"/dev/sda1","label":"EFI","fstype":"vfat","mountpoints":[],"hotplug":false,"size":100000000,"parttypename":"EFI System"},
                {"path":"/dev/sda2","label":"root","fstype":"btrfs","mountpoints":["/home","/"],"hotplug":false,"size":100,"parttypename":"Linux filesystem"},
                {"path":"/dev/sda3","label":"other","fstype":"ext4","mountpoints":[],"hotplug":false,"size":100,"parttypename":"Linux filesystem"},
                {"path":"/dev/sda4","label":"Windows","fstype":"ntfs","mountpoints":[],"hotplug":false,"size":100,"parttypename":"Microsoft basic data"},
                {"path":"/dev/sda5","label":null,"fstype":"swap","mountpoints":["[SWAP]"],"hotplug":false,"size":100,"parttypename":"Linux swap"}]},
            {"path":"/dev/sdb","label":null,"fstype":null,"mountpoints":[],"hotplug":true,"size":16000000000,"parttypename":null,"children":[
                {"path":"/dev/sdb1","label":null,"fstype":"exfat","mountpoints":[],"hotplug":false,"size":16000000000,"parttypename":null},
                {"path":"/dev/sdb2","label":"Photos","fstype":"ext4","mountpoints":["/run/media/me/Photos"],"hotplug":true,"size":1,"parttypename":null}]}]}"#;
        let d = drives(json.as_bytes());
        assert_eq!(d.iter().map(|d| (d.device.as_str(), d.removable)).collect::<Vec<_>>(), [("/dev/sda4", false), ("/dev/sdb1", true), ("/dev/sdb2", true)]);
        assert!(d[1].name.contains("16") && d[2].mount == Some("/run/media/me/Photos".into()));
        assert!(drives(b"oops").is_empty());
    }

    #[test]
    fn the_desktop() {
        let d = temp("desktop");
        let put = |to: &str, text: &str| {
            let p = d.join(to).join("splashos/settings/com.splashos.Shell.json");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        let shown = || desktop(&d.join("config"), &d.join("share"));
        assert_eq!(shown(), None);
        put("share", r#"{"groups":[{"settings":[{"key":"desktop-icons","default":false},{"key":"desktop-files","default":true}]}]}"#);
        assert_eq!(shown(), Some(false));
        put("config", r#"{"desktop-icons":true}"#);
        assert_eq!(shown(), Some(true));
        put("config", r#"{"desktop-icons":true,"desktop-files":false}"#);
        assert_eq!(shown(), Some(false));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn bookmarks() {
        let d = temp("bookmarks");
        let b = Bookmarks::open(&d);
        assert!(b.list().is_empty());
        b.set(Path::new("/tmp/my dir"), true).unwrap();
        std::fs::write(&b.0, std::fs::read_to_string(&b.0).unwrap() + "sftp://host/x Server\nfile:///var/log Logs\n").unwrap();
        assert_eq!(b.list(), [("my dir".to_string(), PathBuf::from("/tmp/my dir")), ("Logs".into(), "/var/log".into())]);
        b.set(Path::new("/tmp/my dir"), false).unwrap();
        assert_eq!(b.lines(), ["sftp://host/x Server", "file:///var/log Logs"]);
        std::fs::remove_dir_all(d).unwrap();
    }
}
