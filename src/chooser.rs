//! Files as the file chooser of SplashOS: the backend of the
//! xdg-desktop-portal FileChooser (`org.freedesktop.impl.portal.FileChooser`).
//! Apps ask the portal (GTK and Qt do on their own in Flatpak, and on
//! SplashOS); the portal asks us, by D-Bus activation of
//! `splash-files --portal`, and a Files window in chooser mode answers
//! (`gui::Window::chooser`).
//!
//! Here: reading the portal's requests, and writing the answers.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.splashfiles";
pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";

pub const INTERFACES: &str = r#"
<node>
  <interface name="org.freedesktop.impl.portal.FileChooser">
    <method name="OpenFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFiles">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.impl.portal.Request">
    <method name="Close"/>
  </interface>
</node>
"#;

/// What is asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Open,
    OpenMultiple,
    Folder,
    /// Several folders.
    Folders,
    Save,
    /// Files of these names, into a folder to choose.
    SaveFiles(Vec<String>),
}

impl Mode {
    pub fn saves(&self) -> bool {
        matches!(self, Mode::Save | Mode::SaveFiles(_))
    }

    pub fn folders(&self) -> bool {
        matches!(self, Mode::Folder | Mode::Folders | Mode::SaveFiles(_))
    }

    pub fn many(&self) -> bool {
        matches!(self, Mode::OpenMultiple | Mode::Folders)
    }
}

/// A file type to show: patterns (`*.png`, kind 0) and MIME types
/// (`image/*`, kind 1).
#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    pub name: String,
    pub rules: Vec<(u32, String)>,
}

impl Filter {
    /// Does it let this name of this content type through?
    pub fn matches(&self, name: &str, content_type: Option<&str>) -> bool {
        self.rules.iter().any(|(kind, rule)| match kind {
            0 => glob(rule, name),
            1 => content_type.is_some_and(|ct| {
                // a MIME type, or a content type that is one
                let mime = gio::content_type_get_mime_type(ct).map(|m| m.to_string()).unwrap_or_else(|| ct.to_string());
                mime_matches(rule, &mime) || gio::content_type_is_a(ct, rule)
            }),
            _ => false,
        })
    }

    fn to_variant(&self) -> glib::Variant {
        (self.name.as_str(), self.rules.clone()).to_variant()
    }

    fn from_variant(v: &glib::Variant) -> Option<Filter> {
        let (name, rules) = v.get::<(String, Vec<(u32, String)>)>()?;
        Some(Filter { name, rules })
    }
}

/// `image/*` and `image/png` against a MIME type.
fn mime_matches(rule: &str, mime: &str) -> bool {
    let rule = rule.to_ascii_lowercase();
    let mime = mime.to_ascii_lowercase();
    if rule == "*/*" || rule == "*" {
        return true;
    }
    match rule.strip_suffix("/*") {
        Some(major) => mime.split('/').next() == Some(major),
        None => rule == mime,
    }
}

/// A shell pattern (`*`, `?`, `[ab]`) against a name, ignoring case as
/// GTK's file chooser does.
fn glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    glob_at(&p, &n)
}

fn glob_at(p: &[char], n: &[char]) -> bool {
    match p.first() {
        None => n.is_empty(),
        Some('*') => (0..=n.len()).any(|i| glob_at(&p[1..], &n[i..])),
        Some('?') => !n.is_empty() && glob_at(&p[1..], &n[1..]),
        Some('[') => {
            let Some(end) = p.iter().skip(2).position(|c| *c == ']').map(|i| i + 2) else {
                return n.first() == Some(&'[') && glob_at(&p[1..], &n[1..]);
            };
            let Some(c) = n.first() else { return false };
            let (negate, set) = match p[1] {
                '!' | '^' => (true, &p[2..end]),
                _ => (false, &p[1..end]),
            };
            let mut hit = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == '-' {
                    hit |= (set[i]..=set[i + 2]).contains(c);
                    i += 3;
                } else {
                    hit |= set[i] == *c;
                    i += 1;
                }
            }
            hit != negate && glob_at(&p[end + 1..], &n[1..])
        }
        Some(c) => n.first() == Some(c) && glob_at(&p[1..], &n[1..]),
    }
}

/// An extra question of the app: a list of options, or a check box when
/// `options` is empty (selected "true" or "false").
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub options: Vec<(String, String)>,
    pub selected: String,
}

/// The portal's request.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub mode: Mode,
    pub title: String,
    /// The accept button's label ("_Open" when not given).
    pub accept_label: Option<String>,
    pub filters: Vec<Filter>,
    pub current_filter: Option<Filter>,
    pub choices: Vec<Choice>,
    /// Save: the suggested name.
    pub current_name: Option<String>,
    pub current_folder: Option<PathBuf>,
    /// Save: the file being saved again.
    pub current_file: Option<PathBuf>,
}

impl Request {
    pub fn new(mode: Mode, title: &str) -> Request {
        Request {
            mode,
            title: title.into(),
            accept_label: None,
            filters: Vec::new(),
            current_filter: None,
            choices: Vec::new(),
            current_name: None,
            current_folder: None,
            current_file: None,
        }
    }

    /// The folder to show first.
    pub fn start_folder(&self) -> PathBuf {
        let parent = self.current_file.as_deref().and_then(Path::parent);
        parent
            .or(self.current_folder.as_deref())
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(glib::home_dir)
    }

    /// The accept button's label, without its mnemonic.
    pub fn accept(&self) -> String {
        match &self.accept_label {
            Some(l) if !l.is_empty() => l.replace('_', ""),
            _ if self.mode.saves() => "Save".into(),
            _ if self.mode.folders() => "Select".into(),
            _ => "Open".into(),
        }
    }
}

/// The user's answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Chosen { paths: Vec<PathBuf>, choices: Vec<(String, String)>, filter: Option<Filter> },
    Cancelled,
}

/// A path from a portal byte string (NUL at the end).
fn path_from_bytes(v: &glib::Variant) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = v.fixed_array::<u8>().ok()?;
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    (!bytes.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

/// The request of a call: (handle, app id, parent window, request).
pub fn parse(method: &str, params: &glib::Variant) -> Option<(String, String, String, Request)> {
    let handle = params.try_child_value(0)?.str()?.to_string();
    let app_id = params.try_child_value(1)?.str()?.to_string();
    let parent = params.try_child_value(2)?.str()?.to_string();
    let title = params.try_child_value(3)?.str()?.to_string();
    let options: HashMap<String, glib::Variant> = params.try_child_value(4)?.get()?;
    let flag = |k: &str| options.get(k).and_then(|v| v.get::<bool>()).unwrap_or(false);
    let mode = match method {
        "OpenFile" => match (flag("directory"), flag("multiple")) {
            (true, true) => Mode::Folders,
            (true, false) => Mode::Folder,
            (false, true) => Mode::OpenMultiple,
            (false, false) => Mode::Open,
        },
        "SaveFile" => Mode::Save,
        "SaveFiles" => {
            let names = options
                .get("files")
                .map(|v| {
                    v.iter()
                        .filter_map(|f| path_from_bytes(&f))
                        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                        .collect()
                })
                .unwrap_or_default();
            Mode::SaveFiles(names)
        }
        _ => return None,
    };
    let mut request = Request::new(mode, &title);
    request.accept_label = options.get("accept_label").and_then(|v| v.get::<String>());
    request.filters = options
        .get("filters")
        .map(|v| v.iter().filter_map(|f| Filter::from_variant(&f)).collect())
        .unwrap_or_default();
    request.current_filter = options.get("current_filter").and_then(Filter::from_variant);
    request.choices = options
        .get("choices")
        .and_then(|v| v.get::<Vec<(String, String, Vec<(String, String)>, String)>>())
        .map(|cs| cs.into_iter().map(|(id, label, options, selected)| Choice { id, label, options, selected }).collect())
        .unwrap_or_default();
    request.current_name = options.get("current_name").and_then(|v| v.get::<String>());
    request.current_folder = options.get("current_folder").and_then(path_from_bytes);
    request.current_file = options.get("current_file").and_then(path_from_bytes);
    Some((handle, app_id, parent, request))
}

/// The reply: (response, results).
pub fn reply(answer: &Answer) -> glib::Variant {
    let mut results: HashMap<String, glib::Variant> = HashMap::new();
    let response: u32 = match answer {
        Answer::Cancelled => 1,
        Answer::Chosen { paths, choices, filter } => {
            let uris: Vec<String> = paths.iter().map(|p| gio::File::for_path(p).uri().to_string()).collect();
            results.insert("uris".into(), uris.to_variant());
            if !choices.is_empty() {
                results.insert("choices".into(), choices.to_variant());
            }
            if let Some(f) = filter {
                results.insert("current_filter".into(), f.to_variant());
            }
            results.insert("writable".into(), true.to_variant());
            0
        }
    };
    (response, results).to_variant()
}

/// Serve the FileChooser on the app's session bus connection: each call
/// opens a chooser window, and the reply waits for it.
pub fn serve(app: &adw::Application) {
    let Some(conn) = app.dbus_connection() else {
        eprintln!("splash-files: no session bus to serve the file chooser on");
        return app.quit();
    };
    let node = gio::DBusNodeInfo::for_xml(INTERFACES).expect("the interfaces are valid");
    let chooser = node.lookup_interface("org.freedesktop.impl.portal.FileChooser").expect("FileChooser");
    let request_iface = node.lookup_interface("org.freedesktop.impl.portal.Request").expect("Request");
    let a = app.clone();
    let registered = conn
        .register_object(OBJECT_PATH, &chooser)
        .method_call(move |conn, _sender, _path, _iface, method, params, invocation| {
            let Some((handle, app_id, _parent, request)) = parse(method, &params) else {
                return invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "not a file chooser request");
            };
            eprintln!("splash-files: {method} for {}", if app_id.is_empty() { "an app" } else { &app_id });
            // the portal closes the request when the app gives up
            let window: std::rc::Rc<std::cell::RefCell<Option<glib::WeakRef<adw::ApplicationWindow>>>> = Default::default();
            let w = window.clone();
            let close = conn
                .register_object(&handle, &request_iface)
                .method_call(move |_, _, _, _, _, _, invocation| {
                    if let Some(win) = w.borrow().as_ref().and_then(|w| w.upgrade()) {
                        win.close();
                    }
                    invocation.return_value(None);
                })
                .build()
                .ok();
            let c = conn.clone();
            let done = Box::new(move |answer: Answer| {
                if let Some(id) = close {
                    let _ = c.unregister_object(id);
                }
                invocation.return_value(Some(&reply(&answer)));
            });
            let w = crate::gui::Window::chooser(&a, request, done);
            window.replace(Some(w.window.downgrade()));
            w.window.present();
        })
        .build();
    if let Err(e) = registered {
        eprintln!("splash-files: cannot serve the file chooser: {e}");
        return app.quit();
    }
    let a = app.clone();
    gio::bus_own_name_on_connection(
        &conn,
        BUS_NAME,
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        move |_, name| {
            eprintln!("splash-files: {name} is someone else's");
            a.quit();
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(pairs: &[(&str, glib::Variant)]) -> HashMap<String, glib::Variant> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    fn bytes(s: &str) -> glib::Variant {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        glib::Variant::array_from_fixed_array(&b)
    }

    #[test]
    fn reads_requests() {
        let images = ("Images".to_string(), vec![(0u32, "*.png".to_string()), (1, "image/jpeg".to_string())]);
        let o = options(&[
            ("multiple", true.to_variant()),
            ("accept_label", "_Upload".to_variant()),
            ("filters", vec![images.clone()].to_variant()),
            ("current_filter", images.to_variant()),
            ("choices", vec![("enc", "Encoding", vec![("utf8", "UTF-8")], "utf8")].to_variant()),
            ("current_folder", bytes("/tmp")),
        ]);
        let params = ("/org/freedesktop/portal/desktop/request/1_1/t", "org.example.App", "wayland:abc", "Upload", o).to_variant();
        let (handle, app, parent, r) = parse("OpenFile", &params).unwrap();
        assert_eq!((handle.as_str(), app.as_str(), parent.as_str()), ("/org/freedesktop/portal/desktop/request/1_1/t", "org.example.App", "wayland:abc"));
        assert_eq!((r.mode.clone(), r.accept(), r.title.as_str()), (Mode::OpenMultiple, "Upload".to_string(), "Upload"));
        assert_eq!(r.filters.len(), 1);
        assert_eq!(r.current_filter.as_ref().unwrap().name, "Images");
        assert_eq!(r.choices[0].options, [("utf8".to_string(), "UTF-8".to_string())]);
        assert_eq!(r.current_folder.as_deref(), Some(Path::new("/tmp")));
        assert_eq!(r.start_folder(), PathBuf::from("/tmp"));

        let o = options(&[("current_name", "Untitled.txt".to_variant()), ("current_file", bytes("/tmp/a b.txt"))]);
        let (_, _, _, r) = parse("SaveFile", &("/h", "", "", "Save", o).to_variant()).unwrap();
        assert_eq!((r.mode.clone(), r.accept(), r.current_name.as_deref()), (Mode::Save, "Save".to_string(), Some("Untitled.txt")));
        assert_eq!(r.current_file.as_deref(), Some(Path::new("/tmp/a b.txt")));

        let files = glib::Variant::array_from_iter_with_type(glib::VariantTy::BYTE_STRING, [bytes("/x/one.txt"), bytes("two.png")]);
        let (_, _, _, r) = parse("SaveFiles", &("/h", "", "", "Save All", options(&[("files", files)])).to_variant()).unwrap();
        assert_eq!(r.mode, Mode::SaveFiles(vec!["one.txt".into(), "two.png".into()]));
        let (_, _, _, r) = parse("OpenFile", &("/h", "", "", "", options(&[("directory", true.to_variant())])).to_variant()).unwrap();
        assert_eq!((r.mode.clone(), r.accept()), (Mode::Folder, "Select".to_string()));
        assert!(parse("Nonsense", &("/h", "", "", "", options(&[])).to_variant()).is_none());
    }

    #[test]
    fn filters() {
        let f = Filter { name: "Pictures".into(), rules: vec![(0, "*.PNG".into()), (1, "image/*".into())] };
        assert!(f.matches("Sunset.png", None));
        assert!(f.matches("photo.jpg", Some("image/jpeg")));
        assert!(!f.matches("notes.txt", Some("text/plain")));
        let pdf = Filter { name: "PDF".into(), rules: vec![(1, "application/pdf".into())] };
        assert!(pdf.matches("x", Some("application/pdf")) && !pdf.matches("x.pdf", Some("text/plain")));
        assert!(mime_matches("*/*", "text/plain"));
        assert!(glob("*.[jJ][pP]g", "a.JPG") && glob("file?.txt", "file1.txt") && !glob("*.png", "a.png.txt"));
        assert!(glob("[!a]*", "b") && !glob("[!a]*", "abc") && glob("[a-c]x", "bx") && glob("*", ""));
    }

    #[test]
    fn replies() {
        let answer = Answer::Chosen {
            paths: vec![PathBuf::from("/tmp/a b.txt")],
            choices: vec![("enc".into(), "utf8".into())],
            filter: None,
        };
        let v = reply(&answer);
        let (response, results) = v.get::<(u32, HashMap<String, glib::Variant>)>().unwrap();
        assert_eq!(response, 0);
        assert_eq!(results["uris"].get::<Vec<String>>().unwrap(), ["file:///tmp/a%20b.txt"]);
        assert_eq!(reply(&Answer::Cancelled).get::<(u32, HashMap<String, glib::Variant>)>().unwrap().0, 1);
    }
}
