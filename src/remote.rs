//! Servers and cloud storage as ordinary folders. rclone does the work: one
//! `rclone rcd` in the background, which listens on a socket only this user
//! can reach, mounts them (FUSE) under the runtime folder, so that every app
//! can open what is in there. Not in the home folder: searches and backups
//! would fetch the whole cloud.
//!
//! What is linked is in rclone's own file, `~/.config/splash-files/rclone.conf`
//! (mode 0600). rclone only disguises the passwords in there.

use gtk::{gio, glib, prelude::*};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

// ---- what there is to connect to ----

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Text,
    Secret,
    File,
    Switch,
}

#[derive(Debug, PartialEq)]
pub struct Field {
    /// rclone's option; "folder" is ours
    pub key: &'static str,
    pub label: &'static str,
    pub input: Input,
    pub needed: bool,
    /// below "More"
    pub more: bool,
}

const fn field(key: &'static str, label: &'static str, input: Input) -> Field {
    Field { key, label, input, needed: false, more: false }
}

impl Field {
    const fn needed(mut self) -> Field {
        self.needed = true;
        self
    }

    const fn more(mut self) -> Field {
        self.more = true;
        self
    }
}

#[derive(Debug, PartialEq)]
pub struct Kind {
    pub id: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    pub icon: &'static str,
    /// an account, not a server
    pub cloud: bool,
    /// signs in on a web page
    pub browser: bool,
    /// rclone's name for it, and what always goes with it
    backend: &'static str,
    fixed: &'static [(&'static str, &'static str)],
    pub fields: &'static [Field],
    pub note: &'static str,
}

const CLOUD: &str = "weather-overcast-symbolic";
const USER: Field = field("user", "User Name", Input::Text);
const PASS: Field = field("pass", "Password", Input::Secret);
const PORT: Field = field("port", "Port", Input::Text).more();
const FOLDER: Field = field("folder", "Folder on the Server", Input::Text).more();
const HOST: Field = field("host", "Address", Input::Text).needed();

pub static KINDS: &[Kind] = &[
    Kind {
        id: "drive", label: "Google Drive", about: "", icon: CLOUD, cloud: true, browser: true, backend: "drive", fixed: &[("scope", "drive")],
        fields: &[field("client_id", "Own Client ID", Input::Text).more(), field("client_secret", "Client Secret", Input::Secret).more()],
        note: "You sign in through rclone, the program that reaches your files. Google is closing the sign-in all users of rclone share. If Google refuses it, make a client ID of your own and fill it in below.",
    },
    Kind { id: "dropbox", label: "Dropbox", about: "", icon: CLOUD, cloud: true, browser: true, backend: "dropbox", fixed: &[], fields: &[], note: "" },
    Kind { id: "onedrive", label: "OneDrive", about: "", icon: CLOUD, cloud: true, browser: true, backend: "onedrive", fixed: &[], fields: &[], note: "" },
    Kind {
        id: "iclouddrive", label: "iCloud Drive", about: "Experimental", icon: CLOUD, cloud: true, browser: false, backend: "iclouddrive", fixed: &[("service", "drive")],
        fields: &[field("apple_id", "Apple Account", Input::Text).needed(), field("password", "Password", Input::Secret).needed()],
        note: "Apple sends a code to one of your devices, and asks for a new one about every month. Apple has no official way in for other systems, so this can stop working.",
    },
    Kind {
        id: "mega", label: "MEGA", about: "", icon: CLOUD, cloud: true, browser: false, backend: "mega", fixed: &[],
        fields: &[field("user", "Email", Input::Text).needed(), field("pass", "Password", Input::Secret).needed(), field("2fa", "Code from Your Authenticator App", Input::Text).more()],
        note: "",
    },
    Kind { id: "pcloud", label: "pCloud", about: "", icon: CLOUD, cloud: true, browser: true, backend: "pcloud", fixed: &[], fields: &[], note: "" },
    Kind { id: "box", label: "Box", about: "", icon: CLOUD, cloud: true, browser: true, backend: "box", fixed: &[], fields: &[], note: "" },
    Kind {
        id: "nextcloud", label: "Nextcloud", about: "Your own or somebody's server", icon: CLOUD, cloud: true, browser: false, backend: "webdav", fixed: &[("vendor", "nextcloud")],
        fields: &[field("url", "Address", Input::Text).needed(), field("user", "User Name", Input::Text).needed(), field("pass", "Password", Input::Secret).needed()],
        note: "Better than your password: make an app password in Nextcloud's security settings. With two-step sign-in it is the only way.",
    },
    Kind {
        id: "ssh", label: "SSH", about: "Files on another computer, encrypted (SFTP)", icon: "network-server-symbolic", cloud: false, browser: false, backend: "sftp", fixed: &[("pin_host_key", "true")],
        fields: &[HOST, USER, PASS, field("key_file", "Key File", Input::File).more(), field("key_file_pass", "Password of the Key", Input::Secret).more(), PORT, FOLDER],
        note: "Without a password it signs in with your SSH key.",
    },
    Kind {
        id: "smb", label: "Windows Share", about: "Windows, Samba and most network drives (SMB)", icon: "network-workgroup-symbolic", cloud: false, browser: false, backend: "smb", fixed: &[],
        fields: &[HOST, USER, PASS, field("domain", "Domain", Input::Text).more(), PORT, FOLDER],
        note: "Without a user name you are a guest.",
    },
    Kind {
        id: "webdav", label: "WebDAV", about: "", icon: "folder-remote-symbolic", cloud: false, browser: false, backend: "webdav", fixed: &[("vendor", "other")],
        fields: &[field("url", "Address", Input::Text).needed(), USER, PASS, FOLDER],
        note: "",
    },
    Kind {
        id: "ftp", label: "FTP", about: "Not encrypted, unless the server can", icon: "folder-remote-symbolic", cloud: false, browser: false, backend: "ftp", fixed: &[],
        fields: &[HOST, USER, PASS, field("explicit_tls", "Encrypt", Input::Switch), PORT, FOLDER],
        note: "Without encryption others on the network can read your password and files.",
    },
];

pub fn kind(id: &str) -> &'static Kind {
    KINDS.iter().find(|k| k.id == id).unwrap_or(&KINDS[0])
}

/// An address as people type it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Address {
    /// id of a kind
    pub kind: &'static str,
    pub user: String,
    pub host: String,
    pub port: String,
    /// "" is where the server starts you
    pub folder: String,
}

impl Address {
    /// `ssh://me@host:22/srv`, `ssh me@host`, `smb://host/share`, `\\host\share`.
    pub fn parse(text: &str) -> Option<Address> {
        let text = text.trim();
        let slashes = text.strip_prefix(r"\\").map(|r| format!("smb://{}", r.replace('\\', "/")));
        let text = slashes.as_deref().unwrap_or(text);
        let (scheme, rest) = text.split_once("://").or_else(|| text.split_once(' ').filter(|(s, _)| ["ssh", "sftp"].contains(s)))?;
        let kind = match scheme.to_lowercase().as_str() {
            "ssh" | "sftp" => "ssh",
            "smb" | "cifs" => "smb",
            "ftp" | "ftps" => "ftp",
            "dav" | "davs" | "webdav" | "webdavs" => "webdav",
            _ => return None,
        };
        let (at, folder) = rest.trim().split_once('/').map_or((rest.trim(), ""), |(a, f)| (a, f));
        let (user, host) = at.rsplit_once('@').unwrap_or(("", at));
        // a password in an address is not taken over: it would be on the screen
        let user = user.split(':').next().unwrap_or("");
        let (host, port) = split_port(host);
        if host.is_empty() || host.contains(char::is_whitespace) {
            return None;
        }
        // on a server the folder starts at the top; shares have none above them
        let folder = match folder.trim_end_matches('/') {
            "" => String::new(),
            f if kind == "ssh" || kind == "ftp" => format!("/{f}"),
            f => f.into(),
        };
        if kind == "webdav" {
            let secure = scheme.to_lowercase().ends_with('s');
            let port = if port.is_empty() { String::new() } else { format!(":{port}") };
            let url = format!("http{}://{host}{port}/{folder}", if secure { "s" } else { "" });
            return Some(Address { kind, user: user.into(), host: url, ..Default::default() });
        }
        Some(Address { kind, user: user.into(), host: host.into(), port: port.into(), folder })
    }

    /// The fields it fills in.
    pub fn values(&self) -> HashMap<&'static str, String> {
        let host = if self.kind == "webdav" { "url" } else { "host" };
        HashMap::from([(host, self.host.clone()), ("user", self.user.clone()), ("port", self.port.clone()), ("folder", self.folder.clone())])
    }
}

/// "host:22", "[::1]:22", "::1".
fn split_port(host: &str) -> (&str, &str) {
    if let Some((h, p)) = host.strip_prefix('[').and_then(|r| r.split_once(']')) {
        return (h, p.trim_start_matches(':'));
    }
    match host.split_once(':') {
        Some((h, p)) if !p.contains(':') && p.chars().all(|c| c.is_ascii_digit()) => (h, p),
        _ => (host, ""),
    }
}

/// The name and rclone's options for what was filled in, or what is wrong.
pub fn options(k: &Kind, values: &HashMap<&'static str, String>, keys: &Path) -> Result<(String, Map<String, Value>), String> {
    let get = |key: &str| values.get(key).map(|v| if key.contains("pass") { v.as_str() } else { v.trim() }).unwrap_or("").to_string();
    if let Some(f) = k.fields.iter().find(|f| f.needed && get(f.key).is_empty()) {
        return Err(format!("{} is missing", f.label));
    }
    let mut out: HashMap<&str, String> = k.fields.iter().map(|f| (f.key, get(f.key))).filter(|(_, v)| !v.is_empty()).collect();
    let mut place = String::new();
    if let Some(host) = out.get("host").cloned() {
        // a whole address in the field
        let a = Address::parse(&host).filter(|a| a.kind == k.id);
        let (host, port) = match &a {
            Some(a) => (a.host.clone(), a.port.clone()),
            None => (split_port(&host).0.to_string(), split_port(&host).1.to_string()),
        };
        if host.is_empty() || host.contains(|c: char| c.is_whitespace() || "/@\\".contains(c)) {
            return Err("The address is not right".into());
        }
        for (key, v) in [("port", port), ("user", a.as_ref().map(|a| a.user.clone()).unwrap_or_default()), ("folder", a.map(|a| a.folder).unwrap_or_default())] {
            if !v.is_empty() {
                out.entry(key).or_insert(v);
            }
        }
        place = host.clone();
        out.insert("host", host);
    }
    if out.get("port").is_some_and(|p| p.parse::<u16>().is_err()) {
        return Err("The port is a number".into());
    }
    if let Some(url) = out.get("url").cloned() {
        let url = Address::parse(&url).filter(|a| a.kind == "webdav").map_or(url, |a| a.host);
        let url = if url.contains("://") { url } else { format!("https://{url}") };
        let host = url.split_once("://").map_or("", |x| x.1).split('/').next().unwrap_or("");
        if host.is_empty() || host.contains(char::is_whitespace) || !url.starts_with("http") {
            return Err("The address is not right".into());
        }
        place = host.into();
        let mut url = url.trim_end_matches('/').to_string();
        if k.id == "nextcloud" && !url.contains("/remote.php") {
            let user = glib::Uri::escape_string(&out["user"], None, false);
            url = format!("{url}/remote.php/dav/files/{user}");
        }
        out.insert("url", url);
    }
    match k.id {
        "ssh" if !out.contains_key("pass") && !out.contains_key("key_file") => {
            // like ssh does; without one rclone asks the agent
            if let Some(key) = ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|n| keys.join(n)).find(|p| p.is_file()) {
                out.insert("key_file", key.to_string_lossy().into_owned());
            }
        }
        "smb" if !out.contains_key("user") => drop(out.insert("user", "guest".into())),
        "ftp" if !out.contains_key("user") => {
            out.insert("user", "anonymous".into());
            out.entry("pass").or_insert("anonymous".into());
        }
        _ => {}
    }
    let user = out.get("user").filter(|u| k.id != "nextcloud" && !["guest", "anonymous"].contains(&u.as_str()));
    let name = match (k.cloud, user) {
        (true, _) => k.label.to_string(),
        (_, Some(u)) => format!("{u}@{place}"),
        _ => place,
    };
    out.extend(k.fixed.iter().map(|(a, b)| (*a, b.to_string())));
    Ok((name, out.into_iter().map(|(a, b)| (a.to_string(), Value::String(b))).collect()))
}

// ---- rclone's file ----

/// Something that is linked.
#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub name: String,
    pub kind: &'static Kind,
    /// what rclone calls the folder it starts in
    fs: String,
    pub host: String,
    pub user: String,
}

impl Remote {
    pub fn path(&self) -> PathBuf {
        mounts().join(&self.name)
    }

    pub fn is_mounted(&self) -> bool {
        mounted(&std::fs::read_to_string("/proc/self/mounts").unwrap_or_default()).contains(&self.path())
    }
}

fn file() -> PathBuf {
    glib::user_config_dir().join("splash-files").join("rclone.conf")
}

/// Where they show up.
pub fn mounts() -> PathBuf {
    glib::user_runtime_dir().join("splash-files")
}

fn private() -> PathBuf {
    glib::user_runtime_dir().join("splash-files-rclone")
}

/// On a server or in the cloud: slow, and every byte read is fetched.
pub fn is_remote(p: &Path) -> bool {
    let m = mounts();
    p.starts_with(&m) && p != m
}

/// Whose folder this is.
pub fn of(p: &Path) -> Option<Remote> {
    let name = p.strip_prefix(mounts()).ok()?.components().next()?.as_os_str().to_str()?.to_string();
    list().into_iter().find(|r| r.name == name)
}

pub fn list() -> Vec<Remote> {
    std::fs::read_to_string(file()).map(|t| parse(&t)).unwrap_or_default()
}

pub fn is_installed() -> bool {
    glib::find_program_in_path("rclone").is_some()
}

/// The lines of each remote, with its name.
fn sections(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for l in text.lines() {
        if let Some(name) = l.trim().strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push((name.into(), format!("{l}\n")));
        } else if let Some((_, lines)) = out.last_mut().filter(|_| !l.trim().is_empty()) {
            lines.push_str(l);
            lines.push('\n');
        }
    }
    out
}

fn parse(text: &str) -> Vec<Remote> {
    let of = |(name, lines): (String, String)| {
        let get = |k: &str| {
            let v = lines.lines().filter_map(|l| l.split_once('=')).find(|(a, _)| a.trim() == k)?.1.trim();
            // how it writes values with odd characters
            Some(["`", "\"\"\""].iter().find_map(|q| v.strip_prefix(q)?.strip_suffix(q)).unwrap_or(v).to_string())
        };
        let (backend, vendor) = (get("type")?, get("vendor").unwrap_or_default());
        let kind = KINDS.iter().find(|k| k.backend == backend && k.fixed.iter().all(|(a, b)| *a != "vendor" || *b == vendor))?;
        let fs = format!("{name}:{}", get("folder").unwrap_or_default());
        Some(Remote { name, kind, fs, host: get("host").or(get("url")).unwrap_or_default(), user: get("user").unwrap_or_default() })
    };
    sections(text).into_iter().filter_map(of).collect()
}

fn save(text: &str) -> std::io::Result<()> {
    let f = file();
    let dir = f.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".rclone.conf.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?.write_all(text.as_bytes())?;
    std::fs::rename(tmp, f)
}

fn without(text: &str, name: &str) -> String {
    sections(text).into_iter().filter(|(n, _)| n != name).map(|(_, l)| l + "\n").collect()
}

/// A name rclone takes and that is still free.
fn free_name(wanted: &str, taken: &[String]) -> String {
    let s: String = wanted.chars().map(|c| if c.is_alphanumeric() || "_-.+@ ".contains(c) { c } else { '-' }).collect();
    let s = s.trim_matches([' ', '-', '.']);
    let s = if s.is_empty() { "Server" } else { s };
    std::iter::once(s.to_string()).chain((2..).map(|i| format!("{s} {i}"))).find(|n| !taken.contains(n)).unwrap()
}

/// `/proc/self/mounts`: the folders rclone shows.
fn mounted(text: &str) -> Vec<PathBuf> {
    let plain = |s: &str| s.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
    text.lines().map(|l| l.split(' ').collect::<Vec<_>>()).filter(|f| f.len() > 2 && f[2] == "fuse.rclone").map(|f| plain(f[1]).into()).collect()
}

// ---- talking to rclone ----

/// One question to the rclone behind `socket`. Waits.
fn call(socket: &Path, what: &str, body: &Value) -> Result<Value, String> {
    let gone = |_| "rclone stopped".to_string();
    let mut s = UnixStream::connect(socket).map_err(gone)?;
    let body = body.to_string();
    // 1.0: it closes when the answer is complete
    write!(s, "POST /{what} HTTP/1.0\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).map_err(gone)?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).map_err(gone)?;
    let out = String::from_utf8_lossy(&out);
    let (head, body) = out.split_once("\r\n\r\n").ok_or("rclone stopped")?;
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    match head.split(' ').nth(1) {
        Some("200") => Ok(v),
        _ => Err(explain(v["error"].as_str().unwrap_or("rclone gave no reason"))),
    }
}

/// rclone's errors in plain words, as far as we know them.
fn explain(e: &str) -> String {
    let has = |words: &[&str]| words.iter().any(|w| e.to_lowercase().contains(w));
    if has(&["unable to authenticate", "logon is invalid", "bad username", "530 ", "401 unauthorized", "object (typically, node or user) not found", "incorrect username or password", "invalid email or password"]) {
        "The user name, the password or the key was not accepted.".into()
    } else if has(&["key mismatch", "host key"]) {
        "This is not the computer it was before: its key has changed. If you expected that, remove the server and add it again. If not, somebody may be listening in.".into()
    } else if has(&["no such host", "server misbehaving"]) {
        "There is no computer with this address.".into()
    } else if has(&["connection refused"]) {
        "The computer is there, but it does not offer this kind of connection.".into()
    } else if has(&["no route to host", "network is unreachable", "i/o timeout", "deadline exceeded"]) {
        "The computer does not answer.".into()
    } else {
        // "couldn't do this: because of that: because of this"
        let e = e.trim().trim_start_matches("NewFs: ");
        let mut c = e.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    }
}

fn arguments(socket: &Path, config: &Path) -> Vec<OsString> {
    let mut address = OsString::from("unix://");
    address.push(socket);
    let cache = glib::user_cache_dir().join("splash-files").join("rclone");
    let mut out: Vec<OsString> = ["rclone", "rcd", "--rc-no-auth", "--contimeout=15s", "--low-level-retries=3", "--rc-addr"].map(Into::into).into();
    out.extend([address, "--config".into(), config.into(), "--cache-dir".into(), cache.into()]);
    out
}

fn private_dir(p: &Path) -> Result<(), String> {
    let e = |e: std::io::Error| format!("“{}”: {e}", p.display());
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p).map_err(e)?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).map_err(e)
}

/// The rclone in the background; it starts when it is needed, and stays: what
/// is open goes on when Files closes. Waits.
fn daemon() -> Result<PathBuf, String> {
    let dir = private();
    let socket = dir.join("socket");
    let runs = || call(&socket, "rc/noop", &json!({})).is_ok();
    if runs() {
        return Ok(socket);
    }
    private_dir(&dir)?;
    // one at a time, also with a file chooser
    let lock = std::fs::File::create(dir.join("lock")).map_err(|e| e.to_string())?;
    unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) };
    if runs() {
        return Ok(socket);
    }
    let _ = std::fs::remove_file(&socket);
    let args = arguments(&socket, &file());
    let quiet = |c: &mut std::process::Command| {
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    };
    // a unit of its own, so that it is not stopped with this app
    let mut c = std::process::Command::new("systemd-run");
    c.args(["--user", "--quiet", "--collect", "--unit=splash-files-rclone", "--description=Servers and cloud storage in Files", "--"]).args(&args);
    quiet(&mut c);
    if !c.status().is_ok_and(|s| s.success()) {
        let mut c = std::process::Command::new(&args[0]);
        c.args(&args[1..]);
        quiet(&mut c);
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        c.spawn().map_err(|_| "rclone is not installed")?;
    }
    let end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(30));
        if runs() {
            return Ok(socket);
        }
    }
    Err("rclone does not start".into())
}

async fn thread<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    gio::spawn_blocking(f).await.unwrap_or_else(|_| Err("Something went wrong".into()))
}

/// Make it a folder; where it is.
pub async fn open(r: &Remote) -> Result<PathBuf, String> {
    let r = r.clone();
    thread(move || {
        let at = r.path();
        if r.is_mounted() {
            if std::fs::metadata(&at).is_ok() {
                return Ok(at);
            }
            // left by an rclone that is gone
            let _ = std::process::Command::new("fusermount3").arg("-uz").arg(&at).status();
        }
        let socket = daemon()?;
        private_dir(&mounts())?;
        private_dir(&at)?;
        let fresh = if r.kind.cloud { "5m" } else { "10s" };
        let mount = json!({"fs": r.fs, "mountPoint": at, "vfsOpt": {"CacheMode": "writes", "DirCacheTime": fresh}, "mountOpt": {"DeviceName": r.name}});
        if let Err(e) = call(&socket, "mount/mount", &mount) {
            let _ = std::fs::remove_dir(&at);
            return Err(e);
        }
        Ok(at)
    })
    .await
}

/// How many files are still on their way to it.
pub async fn unsent(r: &Remote) -> u64 {
    let r = r.clone();
    let n = move || {
        let v = call(&private().join("socket"), "vfs/stats", &json!({"fs": r.fs}))?;
        let n = |k: &str| v["diskCache"][k].as_u64().unwrap_or(0);
        Ok(n("uploadsInProgress") + n("uploadsQueued"))
    };
    thread(n).await.unwrap_or(0)
}

pub async fn close(r: &Remote) -> Result<(), String> {
    let r = r.clone();
    thread(move || {
        if !r.is_mounted() {
            return Ok(());
        }
        let at = r.path();
        let done = call(&private().join("socket"), "mount/unmount", &json!({"mountPoint": at}));
        if r.is_mounted() {
            // in use, or rclone is gone
            let done = if std::fs::metadata(&at).is_ok() { done } else { std::process::Command::new("fusermount3").arg("-uz").arg(&at).status().map(|_| Value::Null).map_err(|e| e.to_string()) };
            done.map_err(|e| if e.contains("busy") || e.contains("exit status") { "An app still uses it.".into() } else { e })?;
        }
        let _ = std::fs::remove_dir(at);
        Ok(())
    })
    .await
}

/// Look again at what is there.
pub async fn refresh(r: &Remote, folder: &Path) {
    let (r, dir) = (r.clone(), folder.strip_prefix(r.path()).unwrap_or(Path::new("")).to_string_lossy().into_owned());
    let _ = thread(move || call(&private().join("socket"), "vfs/forget", &json!({"fs": r.fs, "dir": dir}))).await;
}

/// Forget the account or server. It must be closed.
pub fn remove(r: &Remote) -> Result<(), String> {
    let text = std::fs::read_to_string(file()).unwrap_or_default();
    save(&without(&text, &r.name)).map_err(|e| crate::ops::explain(&e))
}

// ---- a new one ----

/// What rclone wants to know while signing in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Question {
    state: String,
    pub name: String,
    pub text: String,
    pub preset: String,
    /// value, and what it means
    pub choices: Vec<(String, String)>,
    pub secret: bool,
    /// about the last answer
    pub error: String,
}

impl Question {
    fn read(v: &Value) -> Option<Question> {
        let (state, o) = (v["State"].as_str().filter(|s| !s.is_empty())?, &v["Option"]);
        let text = |v: &Value| match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            v => v.to_string(),
        };
        let choices = o["Examples"].as_array().into_iter().flatten().map(|e| (text(&e["Value"]), text(&e["Help"]))).collect();
        Some(Question { state: state.into(), name: text(&o["Name"]), text: text(&o["Help"]), preset: text(&o["Default"]), choices, secret: o["IsPassword"].as_bool().unwrap_or(false), error: text(&v["Error"]) })
    }

    /// The answer when there is nothing to choose for people.
    fn known(&self) -> Option<&str> {
        match self.name.as_str() {
            // the sign-in that all users of rclone share; the page told so
            "config_shared_client_id" => Some("true"),
            // the browser is on this computer
            "config_is_local" => Some("true"),
            "config_change_team_drive" => Some("false"),
            "config_type" => Some("onedrive"),
            "config_drive_ok" | "config_refresh_token" => Some("true"),
            "config_driveid" if self.choices.len() == 1 => Some(&self.choices[0].0),
            _ => None,
        }
    }
}

/// Signing in, in an rclone of its own with a file of its own: giving up at
/// any point leaves nothing behind.
pub struct Setup {
    process: gio::Subprocess,
    dir: PathBuf,
    /// the page to sign in on
    pub link: Rc<RefCell<Option<String>>>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const NAME: &str = "new";

impl Setup {
    /// `page` gets the address to sign in on.
    pub async fn start(page: impl Fn(&str) + 'static) -> Result<Rc<Setup>, String> {
        thread_local! { static COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        let dir = private().join(format!("setup-{}-{}", std::process::id(), COUNT.replace(COUNT.get() + 1)));
        private_dir(&dir)?;
        let args = arguments(&dir.join("socket"), &dir.join("conf"));
        let argv: Vec<&std::ffi::OsStr> = args.iter().map(OsString::as_os_str).collect();
        let process = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDERR_PIPE | gio::SubprocessFlags::STDOUT_SILENCE).map_err(|_| "rclone is not installed")?;
        let setup = Rc::new(Setup { process, dir, link: Rc::default() });
        // "… go to the following link: http://127.0.0.1:53682/auth?state=…"
        if let Some(e) = setup.process.stderr_pipe() {
            let link = setup.link.clone();
            glib::spawn_future_local(async move {
                let mut text = String::new();
                while let Ok(b) = e.read_bytes_future(4096, glib::Priority::DEFAULT).await {
                    if b.is_empty() {
                        break;
                    }
                    text.push_str(&String::from_utf8_lossy(&b));
                    // whole lines
                    while let Some((line, rest)) = text.split_once('\n').map(|(l, r)| (l.to_string(), r.to_string())) {
                        text = rest;
                        let at = line.split_whitespace().find(|w| w.starts_with("http://127.0.0.1:") && w.contains("/auth"));
                        if let Some(at) = at.filter(|a| link.borrow().as_deref() != Some(a)) {
                            link.replace(Some(at.into()));
                            page(at);
                        }
                    }
                }
            });
        }
        let socket = setup.dir.join("socket");
        thread(move || {
            let end = Instant::now() + Duration::from_secs(8);
            while call(&socket, "rc/noop", &json!({})).is_err() {
                if Instant::now() > end {
                    return Err("rclone does not start".into());
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            Ok(())
        })
        .await?;
        Ok(setup)
    }

    pub fn stop(&self) {
        self.process.force_exit();
    }

    async fn call(&self, what: &'static str, body: Value) -> Result<Value, String> {
        let socket = self.dir.join("socket");
        thread(move || call(&socket, what, &body)).await
    }

    /// Sign in. `ask` answers what only people know; None gives up.
    pub async fn sign_in<F: std::future::Future<Output = Option<String>>>(&self, k: &Kind, mut options: Map<String, Value>, ask: impl Fn(Question) -> F) -> Result<(), String> {
        if k.browser {
            // we open the page ourselves
            options.insert("config_auth_no_browser".into(), "true".into());
        }
        let folder = options.get("folder").and_then(|f| f.as_str()).unwrap_or("").to_string();
        let mut step = self.call("config/create", json!({"name": NAME, "type": k.backend, "parameters": options, "opt": {"nonInteractive": true, "obscure": true}})).await?;
        while let Some(q) = Question::read(&step) {
            let answer = match q.known() {
                Some(_) if !q.error.is_empty() => return Err(explain(&q.error)),
                Some(a) => a.to_string(),
                None => ask(q.clone()).await.ok_or("")?,
            };
            step = self.call("config/update", json!({"name": NAME, "parameters": {}, "opt": {"nonInteractive": true, "obscure": true, "continue": true, "state": q.state, "result": answer}})).await?;
        }
        if let Some(e) = step["Error"].as_str().filter(|e| !e.is_empty()) {
            return Err(explain(e));
        }
        // does it work?
        self.call("operations/list", json!({"fs": format!("{NAME}:{folder}"), "remote": ""})).await.map(|_| ())
    }

    /// Keep it, under this name or one like it.
    pub fn keep(&self, name: &str) -> Result<Remote, String> {
        let fail = |e: std::io::Error| crate::ops::explain(&e);
        let new = std::fs::read_to_string(self.dir.join("conf")).map_err(fail)?;
        let lines = sections(&new).into_iter().find(|(n, _)| n == NAME).ok_or("rclone gave nothing back")?.1;
        let lines: String = lines.lines().skip(1).filter(|l| !l.starts_with("config_")).map(|l| format!("{l}\n")).collect();
        let old = std::fs::read_to_string(file()).unwrap_or_default();
        let taken: Vec<String> = sections(&old).into_iter().map(|s| s.0).collect();
        let name = free_name(name, &taken);
        let sep = if old.is_empty() || old.ends_with("\n\n") { "" } else { "\n" };
        save(&format!("{old}{sep}[{name}]\n{lines}")).map_err(fail)?;
        list().into_iter().find(|r| r.name == name).ok_or_else(|| "It was not saved".into())
    }
}

// ---- nearby ----

#[derive(Clone, Debug, PartialEq)]
pub struct Nearby {
    pub name: String,
    pub at: Address,
}

pub const NEARBY: [&str; 5] = ["avahi-browse", "--all", "--parsable", "--resolve", "--terminate"];

/// Out of avahi-browse's answer. The number of the computer and not its name:
/// rclone does not know .local.
pub fn nearby(text: &str) -> Vec<Nearby> {
    let mut out: Vec<Nearby> = Vec::new();
    for l in text.lines().filter(|l| l.starts_with("=;")) {
        let f: Vec<&str> = l.split(';').collect();
        if f.len() < 9 || f[2] != "IPv4" {
            continue;
        }
        let (kind, port) = match f[4] {
            "_sftp-ssh._tcp" | "_ssh._tcp" => ("ssh", "22"),
            "_smb._tcp" => ("smb", "445"),
            "_ftp._tcp" => ("ftp", "21"),
            _ => continue,
        };
        let at = Address { kind, host: f[7].into(), port: if f[8] == port { "".into() } else { f[8].into() }, ..Default::default() };
        // one computer has several names for it, and several cards
        if !out.iter().any(|n| n.at == at) {
            out.push(Nearby { name: unescape(f[3]), at });
        }
    }
    out.sort_by_key(|n| n.name.to_lowercase());
    out
}

/// avahi's "\032" is a space, by its decimal number.
fn unescape(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            let n = b.get(i + 1..i + 4).and_then(|d| std::str::from_utf8(d).ok()?.parse::<u8>().ok());
            out.push(n.unwrap_or(b[i + 1]));
            i += if n.is_some() { 4 } else { 2 };
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let a = |t: &str| Address::parse(t).map(|a| [a.kind, &a.user, &a.host, &a.port, &a.folder].join("|"));
        assert_eq!(a("ssh://me@nas.local:2222/srv/films/").as_deref(), Some("ssh|me|nas.local|2222|/srv/films"));
        assert_eq!(a("ssh me@10.0.0.2").as_deref(), Some("ssh|me|10.0.0.2||"));
        assert_eq!(a("sftp://me:secret@h").as_deref(), Some("ssh|me|h||"));
        assert_eq!(a("SMB://nas/Media").as_deref(), Some("smb||nas||Media"));
        assert_eq!(a(r"\\nas\Media\Films").as_deref(), Some("smb||nas||Media/Films"));
        assert_eq!(a("davs://me@h:8443/dav").as_deref(), Some("webdav|me|https://h:8443/dav||"));
        assert_eq!(a("ssh://[fe80::1]:22").as_deref(), Some("ssh||fe80::1|22|"));
        for bad in ["ssh", "ssh ", "https://a.b", "/home/me", "ssh://", "ssh a b", "readme ssh"] {
            assert_eq!(a(bad), None, "{bad}");
        }
    }

    #[test]
    fn filled_in() {
        let keys = crate::ops::tests::temp("keys");
        std::fs::write(keys.join("id_rsa"), "").unwrap();
        let o = |k: &str, v: &[(&'static str, &str)]| options(kind(k), &v.iter().map(|(a, b)| (*a, b.to_string())).collect(), &keys).map(|(n, o)| (n, Value::Object(o)));
        let (name, v) = o("ssh", &[("host", " nas:2222 "), ("user", "me"), ("pass", " a b ")]).unwrap();
        assert_eq!((name.as_str(), v), ("me@nas", json!({"host": "nas", "port": "2222", "user": "me", "pass": " a b ", "pin_host_key": "true"})));
        let (name, v) = o("ssh", &[("host", "ssh://you@nas/srv")]).unwrap();
        assert_eq!((name.as_str(), &v["user"], &v["folder"], &v["key_file"]), ("you@nas", &json!("you"), &json!("/srv"), &json!(keys.join("id_rsa"))));
        let (name, v) = o("smb", &[("host", "nas")]).unwrap();
        assert_eq!((name.as_str(), &v["user"]), ("nas", &json!("guest")));
        let (name, v) = o("nextcloud", &[("url", "cloud.example.org/"), ("user", "a b"), ("pass", "x")]).unwrap();
        assert_eq!((name.as_str(), &v["url"], &v["vendor"]), ("Nextcloud", &json!("https://cloud.example.org/remote.php/dav/files/a%20b"), &json!("nextcloud")));
        assert_eq!(o("webdav", &[("url", "http://h/dav")]).unwrap().1["url"], "http://h/dav");
        assert_eq!(o("drive", &[]).unwrap().0, "Google Drive");
        assert_eq!(o("ssh", &[("host", "")]).unwrap_err(), "Address is missing");
        assert!(o("ssh", &[("host", "a b")]).is_err() && o("ssh", &[("host", "a"), ("port", "ssh")]).is_err());
        std::fs::remove_dir_all(keys).unwrap();
    }

    #[test]
    fn the_file() {
        let text = "# mine\n[me@nas]\ntype = sftp\nhost = nas\nuser = me\nfolder = /srv\n\n[Cloud]\ntype = webdav\nvendor = nextcloud\nurl = https://h\n\n[Odd]\ntype = alias\n[DAV]\ntype = webdav\nvendor = other\nfolder = `a#b`\n";
        let r = parse(text);
        assert_eq!(r.iter().map(|r| (r.name.as_str(), r.kind.id, r.fs.as_str())).collect::<Vec<_>>(), [("me@nas", "ssh", "me@nas:/srv"), ("Cloud", "nextcloud", "Cloud:"), ("DAV", "webdav", "DAV:a#b")]);
        let left = without(text, "Cloud");
        assert!(!left.contains("nextcloud") && left.contains("[Odd]") && parse(&left).len() == 2);
        assert_eq!(free_name("me@[::1]", &[]), "me@---1");
        assert_eq!(free_name("Dropbox", &["Dropbox".into(), "Dropbox 2".into()]), "Dropbox 3");
        assert_eq!(free_name("../..", &[]), "Server");
        assert_eq!(mounted("Google\\040Drive /run/user/1/splash-files/Google\\040Drive fuse.rclone rw 0 0\n/dev/sda1 / ext4 rw 0 0\n"), [PathBuf::from("/run/user/1/splash-files/Google Drive")]);
    }

    #[test]
    fn computers_nearby() {
        let text = "+;eth0;IPv4;NAS;_smb._tcp;local\n=;eth0;IPv4;My\\032NAS;_smb._tcp;local;nas.local;10.0.0.2;445;\n=;wlan0;IPv4;My\\032NAS;_smb._tcp;local;nas.local;10.0.0.2;445;\n=;eth0;IPv6;My\\032NAS;_smb._tcp;local;nas.local;fe80::1;445;\n=;eth0;IPv4;b\\195\\188ro;_sftp-ssh._tcp;local;b.local;10.0.0.3;2222;\n=;eth0;IPv4;p;_ipp._tcp;local;p.local;10.0.0.4;631;\n";
        let n = nearby(text);
        assert_eq!(n.iter().map(|n| (n.name.as_str(), n.at.kind, n.at.port.as_str())).collect::<Vec<_>>(), [("büro", "ssh", "2222"), ("My NAS", "smb", "")]);
    }

    #[test]
    fn questions() {
        let q = Question::read(&json!({"State": "s", "Option": {"Name": "config_2fa", "Help": "Code", "Default": 3, "Examples": [{"Value": "a", "Help": "A"}], "IsPassword": false}, "Error": "no"})).unwrap();
        assert_eq!((q.preset.as_str(), q.choices.len(), q.known(), q.error.as_str()), ("3", 1, None, "no"));
        assert_eq!(Question::read(&json!({"State": "", "Option": null})), None);
        assert_eq!(explain("ssh: handshake failed: ssh: unable to authenticate"), "The user name, the password or the key was not accepted.");
        assert_eq!(explain("odd thing"), "Odd thing");
    }
}
