//! What the path bar offers while you type: folders and files, places,
//! servers, and apps to open the folder in.

use crate::remote::{self, Address};
use crate::items;
use gtk::{gio, glib, prelude::*};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A folder or file that fits.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    pub folder: bool,
    /// the text with this filled in
    pub text: String,
}

/// The text as a path, from the folder on display.
pub fn path(text: &str, here: Option<&Path>) -> PathBuf {
    let text = text.trim_start();
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => glib::home_dir().join(rest.trim_start_matches('/')),
        _ => here.map_or_else(|| PathBuf::from(text), |d| d.join(text)),
    }
}

/// Folders, then files, whose name starts with what comes after the last
/// slash. Reads the folder: not for the main thread.
pub fn complete(text: &str, here: Option<&Path>, hidden: bool, most: usize) -> Vec<Found> {
    let text = text.trim_start();
    if text.is_empty() || text == "~" {
        return Vec::new();
    }
    let (before, start) = text.rfind('/').map_or(("", text), |i| text.split_at(i + 1));
    if before.is_empty() && here.is_none() {
        return Vec::new();
    }
    let wanted = start.to_lowercase();
    let mut out: Vec<(bool, String)> = Vec::new();
    for e in std::fs::read_dir(path(before, here)).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().starts_with(&wanted) || (name.starts_with('.') && !hidden && !start.starts_with('.')) {
            continue;
        }
        let kind = e.file_type();
        // a link to a folder counts as one
        let folder = kind.as_ref().is_ok_and(|t| t.is_dir()) || (kind.is_ok_and(|t| t.is_symlink()) && e.path().is_dir());
        out.push((!folder, name));
    }
    out.sort_by_cached_key(|(file, n)| (*file, glib::FilenameCollationKey::from(n.as_str())));
    let end = |file: bool| if file { "" } else { "/" };
    out.into_iter().take(most).map(|(file, n)| Found { path: path(&format!("{before}{n}"), here), folder: !file, text: format!("{before}{n}{}", end(file)) }).collect()
}

/// "~/Projects term": the longest start that is there, and the rest to look
/// for an app. Without a path in it all of it is.
pub fn split(text: &str, here: Option<&Path>) -> (Option<PathBuf>, String) {
    let text = text.trim();
    let is_path = text.starts_with(['/', '~', '.']) || text.contains('/');
    let whole = path(text, here);
    if text.is_empty() {
        return (here.map(Into::into), String::new());
    }
    if whole.exists() {
        return (Some(whole), String::new());
    }
    for (i, _) in text.rmatch_indices(' ') {
        let p = path(&text[..i], here);
        if p.exists() {
            return (Some(p), text[i + 1..].trim().into());
        }
    }
    if is_path { (None, String::new()) } else { (here.map(Into::into), text.into()) }
}

/// Every word starts a word of `name`.
pub fn fits(name: &str, query: &str) -> bool {
    let name = name.to_lowercase();
    query.to_lowercase().split_whitespace().all(|q| name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q)) || name.starts_with(q))
}

fn categories(a: &gio::AppInfo) -> String {
    let file = a.find_property("filename").map(|_| a.property::<Option<String>>("filename")).unwrap_or_default();
    let keys = glib::KeyFile::new();
    match file.map(|f| keys.load_from_file(f, glib::KeyFileFlags::NONE)) {
        Some(Ok(())) => keys.string("Desktop Entry", "Categories").map(Into::into).unwrap_or_default(),
        _ => String::new(),
    }
}

/// The apps this can be opened in, the best first. What takes files but does
/// not say that it takes folders too shows only when it is asked for.
pub fn apps(folder: bool, content_type: Option<&str>, query: &str) -> Vec<gio::AppInfo> {
    let kind = if folder { "inode/directory" } else { content_type.unwrap_or("application/octet-stream") };
    let good = gio::AppInfo::recommended_for_type(kind);
    let mut out: Vec<(u32, String, gio::AppInfo)> = Vec::new();
    for a in gio::AppInfo::all() {
        let id = a.id().unwrap_or_default();
        // that is what we are doing here
        if (folder && id.starts_with(crate::APP_ID)) || !a.should_show() {
            continue;
        }
        let name = a.display_name().to_string();
        if !query.is_empty() && !fits(&name, query) {
            continue;
        }
        let rank = if good.iter().any(|g| g.equal(&a)) {
            1
        } else if folder && categories(&a).split(';').any(|c| c == "TerminalEmulator") {
            2
        } else if !query.is_empty() && (a.supports_files() || a.supports_uris()) {
            3
        } else {
            continue;
        };
        out.push((rank, name.to_lowercase(), a));
    }
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.into_iter().map(|a| a.2).collect()
}

/// How a terminal is told where to start: they do not open folders like
/// other apps do.
fn terminal(id: &str, command: &Path, folder: &Path) -> Vec<OsString> {
    let mut place = OsString::new();
    match id.trim_end_matches(".desktop") {
        "com.splashos.Terminal" => return vec![command.into(), "-d".into(), folder.into()],
        "com.mitchellh.ghostty" | "org.gnome.Terminal" | "org.gnome.Ptyxis" => place.push("--working-directory="),
        "org.gnome.Console" | "kitty" => place.push("--directory="),
        // the others start where we start them
        _ => return vec![command.into()],
    }
    place.push(folder);
    vec![command.into(), place]
}

/// For Open in Terminal: the SplashOS Terminal, or another that is there.
pub fn terminal_app() -> Option<gio::AppInfo> {
    let mut all: Vec<gio::AppInfo> = gio::AppInfo::all().into_iter().filter(|a| a.should_show() && categories(a).split(';').any(|c| c == "TerminalEmulator")).collect();
    all.sort_by_key(|a| !a.id().is_some_and(|i| i.starts_with("com.splashos.Terminal")));
    all.into_iter().next()
}

/// Open a folder or file in an app.
pub fn open_in(a: &gio::AppInfo, p: &Path, w: &impl IsA<gtk::Widget>) {
    if p.is_dir() && categories(a).split(';').any(|c| c == "TerminalEmulator") {
        let argv = terminal(&a.id().unwrap_or_default(), &a.executable(), p);
        let argv: Vec<&std::ffi::OsStr> = argv.iter().map(OsString::as_os_str).collect();
        let l = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        l.set_cwd(p);
        if let Err(e) = l.spawn(&argv) {
            crate::dialogs::failed(w, "The App Did Not Start", &[e.message().to_string()]);
        }
        return;
    }
    crate::dialogs::launch(a, &[gio::File::for_path(p)], w);
}

/// What a line of the list does.
#[derive(Clone, Debug)]
pub enum Act {
    Go(PathBuf),
    /// a file, in its folder
    Reveal(PathBuf),
    OpenIn(gio::AppInfo, PathBuf),
    Remote(remote::Remote),
    Connect(Address),
}

#[derive(Clone, Debug)]
pub struct Suggestion {
    pub icon: gio::Icon,
    pub title: String,
    pub about: String,
    /// for Tab
    pub text: Option<String>,
    pub act: Act,
}

fn icon(name: &str) -> gio::Icon {
    gio::ThemedIcon::new(name).upcast()
}

/// Home as ~.
pub fn short(p: &Path) -> String {
    match p.strip_prefix(glib::home_dir()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Everything for this text. `found` is what `complete` gave, `at` what
/// `split` did, `places` the names of the sidebar.
pub fn all(text: &str, found: &[Found], at: &(Option<PathBuf>, String), places: &[(String, String, PathBuf)], remotes: &[remote::Remote], with_apps: bool) -> Vec<Suggestion> {
    let query = text.trim();
    let mut out: Vec<Suggestion> = Vec::new();
    if let Some(a) = Address::parse(query) {
        let known = remotes.iter().find(|r| r.kind.id == a.kind && r.host == a.host && (a.user.is_empty() || a.user == r.user));
        let (title, about, act) = match known {
            Some(r) => (format!("Open {}", r.name), r.kind.label, Act::Remote(r.clone())),
            None => (format!("Connect to {}", a.host), remote::kind(a.kind).label, Act::Connect(a.clone())),
        };
        out.push(Suggestion { icon: remote::kind(a.kind).icon(), title, about: about.into(), text: None, act });
        return out;
    }
    let plain = !query.is_empty() && !query.contains('/') && !query.starts_with(['~', '.']);
    if plain {
        for (i, name, p) in places.iter().filter(|(_, n, _)| fits(n, query)).take(3) {
            out.push(Suggestion { icon: icon(i), title: name.clone(), about: short(p), text: Some(format!("{}/", short(p).trim_end_matches('/'))), act: Act::Go(p.clone()) });
        }
        for r in remotes.iter().filter(|r| fits(&r.name, query) || fits(r.kind.label, query)).take(3) {
            out.push(Suggestion { icon: r.kind.icon(), title: r.name.clone(), about: r.kind.label.into(), text: None, act: Act::Remote(r.clone()) });
        }
    }
    let known: Vec<PathBuf> = places.iter().filter(|_| !out.is_empty()).map(|p| p.2.clone()).collect();
    for f in found.iter().filter(|f| !(plain && known.contains(&f.path))) {
        let name = f.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let of_file = || gio::content_type_get_symbolic_icon(&gio::content_type_guess(Some(&name), &[]).0);
        let act = if f.folder { Act::Go(f.path.clone()) } else { Act::Reveal(f.path.clone()) };
        let about = f.path.parent().map(short).unwrap_or_default();
        // the drawings in color are dark lines at this size: these follow the text
        let of_folder = || icon(places.iter().find(|p| p.2 == f.path).map_or("folder-symbolic", |p| &p.0));
        out.push(Suggestion { icon: if f.folder { of_folder() } else { of_file() }, title: name.clone(), about, text: Some(f.text.clone()), act });
    }
    if let (Some(p), query) = (at.0.as_ref().filter(|_| with_apps), &at.1) {
        let folder = p.is_dir();
        let kind = if folder { None } else { items::info(p).and_then(|i| items::content_type(&i)) };
        let name = if *p == glib::home_dir() { "Home".into() } else { crate::places::name(p) };
        for a in apps(folder, kind.as_deref(), query).into_iter().take(if query.is_empty() { 4 } else { 6 }) {
            out.push(Suggestion { icon: a.icon().unwrap_or_else(|| icon("application-x-executable")), title: format!("Open in {}", a.display_name()), about: name.clone(), text: None, act: Act::OpenIn(a, p.clone()) });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::tests::temp;

    #[test]
    fn completing() {
        let d = temp("complete");
        for n in ["Projects/deep", "projectile", "Music", ".pro"] {
            std::fs::create_dir_all(d.join(n)).unwrap();
        }
        std::fs::write(d.join("project.txt"), "").unwrap();
        std::os::unix::fs::symlink(d.join("Music"), d.join("proud")).unwrap();
        let names = |t: &str, hidden| complete(t, Some(&d), hidden, 9).into_iter().map(|f| f.text).collect::<Vec<_>>();
        let mut got = names("pro", false);
        got[..3].sort();
        assert_eq!(got, ["Projects/", "projectile/", "proud/", "project.txt"]);
        assert_eq!(names("Projects/", false), ["Projects/deep/"]);
        assert_eq!(names(".p", false), [".pro/"]);
        assert_eq!(names(&format!("{}/mu", d.display()), false), [format!("{}/Music/", d.display())]);
        assert!(names("", false).is_empty() && names("none/x", false).is_empty());
        assert_eq!(complete("p", Some(&d), true, 2).len(), 2);
        assert!(complete("p", None, false, 9).is_empty());

        assert_eq!(split("Projects term", Some(&d)), (Some(d.join("Projects")), "term".into()));
        assert_eq!(split("Projects", Some(&d)), (Some(d.join("Projects")), "".into()));
        assert_eq!(split("text editor", Some(&d)), (Some(d.clone()), "text editor".into()));
        assert_eq!(split("/none/there", Some(&d)), (None, "".into()));
        assert_eq!(split("", Some(&d)).0, Some(d.clone()));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn words() {
        assert!(fits("Text Editor", "ed") && fits("Text Editor", "text ed") && fits("VS-Code", "code") && !fits("Text Editor", "dit"));
        assert_eq!(terminal("com.splashos.Terminal.desktop", Path::new("splash-terminal"), Path::new("/a b")), ["splash-terminal", "-d", "/a b"]);
        assert_eq!(terminal("com.mitchellh.ghostty.desktop", Path::new("ghostty"), Path::new("/a b")), ["ghostty", "--working-directory=/a b"]);
        assert_eq!(terminal("foot.desktop", Path::new("foot"), Path::new("/a")), ["foot"]);
    }

    #[test]
    fn servers() {
        let s = all("ssh me@nas", &[], &(None, String::new()), &[], &[], true);
        assert!(s.len() == 1 && s[0].title == "Connect to nas" && matches!(&s[0].act, Act::Connect(a) if a.user == "me"));
        let places = [("user-home-symbolic".to_string(), "Documents".to_string(), PathBuf::from("/x/Documents"))];
        let found = [Found { path: "/x/Documents".into(), folder: true, text: "Documents/".into() }];
        let s = all("doc", &found, &(None, String::new()), &places, &[], true);
        assert_eq!(s.len(), 1, "once, not twice");
    }
}
