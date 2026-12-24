//! Real servers on this computer, by rclone itself. Skipped without rclone
//! or FUSE.

use gtk::{gio, glib};
use serde_json::Map;
use splash_files::remote::{self, Setup};
use splash_files::{items, suggest};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn serve(what: &str, dir: &PathBuf, extra: &[&str]) -> (Server, u16) {
    let port = free_port();
    let c = Command::new("rclone")
        .args(["serve", what, "--config", "/dev/null", "--addr", &format!("127.0.0.1:{port}"), "--vfs-cache-mode", "writes", "--dir-cache-time", "0s"])
        .args(extra)
        .arg(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "{what} does not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    (Server(c), port)
}

/// A web service that signs everybody in.
fn fake_oauth() -> (u16, std::sync::mpsc::Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (port, (tx, rx)) = (l.local_addr().unwrap().port(), std::sync::mpsc::channel());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let mut b = [0; 8192];
            let n = s.read(&mut b).unwrap_or(0);
            let head = String::from_utf8_lossy(&b[..n]).into_owned();
            let url = head.split(' ').nth(1).unwrap_or("").to_string();
            tx.send(url.clone()).ok();
            let get = |k: &str| url.split(['?', '&']).find_map(|p| p.strip_prefix(&format!("{k}="))).and_then(|v| glib::Uri::unescape_string(v, None)).unwrap_or_default();
            let answer = if url.starts_with("/auth") {
                format!("HTTP/1.1 302 Found\r\nLocation: {}?code=abc&state={}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", get("redirect_uri"), get("state"))
            } else {
                let t = r#"{"access_token":"tok","token_type":"bearer","refresh_token":"r","expires_in":3600}"#;
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{t}", t.len())
            };
            let _ = s.write_all(answer.as_bytes());
        }
    });
    (port, rx)
}

async fn add(kind: &str, values: &[(&'static str, String)]) -> Result<remote::Remote, String> {
    let k = remote::kind(kind);
    let (name, options) = remote::options(k, &values.iter().cloned().collect::<HashMap<_, _>>(), &PathBuf::from("/none"))?;
    let s = Setup::start(|_| {}).await?;
    s.sign_in(k, options, |q| async move { panic!("asked {q:?}") }).await?;
    s.keep(&name)
}

#[test]
fn everything() {
    if !remote::is_installed() || !PathBuf::from("/dev/fuse").exists() {
        return println!("skipped: no rclone or no FUSE");
    }
    let base = std::env::temp_dir().join(format!("splash-remote-{}", std::process::id()));
    let run = base.join("run");
    let files = base.join("files");
    for d in [&run, &files.join("Films/Old ones"), &base.join("home")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(files.join("Films/a film.txt"), "film").unwrap();
    std::fs::write(files.join("photo.png"), "not really").unwrap();
    for (k, v) in [("HOME", base.join("home")), ("XDG_RUNTIME_DIR", run.clone()), ("XDG_CONFIG_HOME", base.join("home/.config")), ("XDG_CACHE_HOME", base.join("home/.cache"))] {
        std::env::set_var(k, v);
    }
    // nothing outside this computer
    std::env::set_var("HTTPS_PROXY", "http://127.0.0.1:9");
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/none");
    let ctx = glib::MainContext::default();
    let _own = ctx.acquire().unwrap();
    let login = ["--user", "me", "--pass", "pä ss\"1"];
    let (sftp, p1) = serve("sftp", &files, &login);
    let (_dav, p2) = serve("webdav", &files, &login);
    let (_ftp, p3) = serve("ftp", &files, &login);
    let me = || [("user", "me".to_string()), ("pass", "pä ss\"1".to_string())];
    ctx.block_on(async {
        // a wrong password leaves nothing behind
        let bad = add("ssh", &[("host", format!("127.0.0.1:{p1}")), ("user", "me".into()), ("pass", "no".into())]).await;
        assert_eq!(bad.unwrap_err(), "The user name, the password or the key was not accepted.");
        assert_eq!(add("ssh", &[("host", format!("127.0.0.1:{}", free_port())), ("pass", "x".into())]).await.unwrap_err(), "The computer is there, but it does not offer this kind of connection.");
        assert!(remote::list().is_empty());

        let ssh = add("ssh", &[&me()[..], &[("host", format!("127.0.0.1:{p1}"))]].concat()).await.unwrap();
        let dav = add("webdav", &[&me()[..], &[("url", format!("http://127.0.0.1:{p2}")), ("folder", "Films".into())]].concat()).await.unwrap();
        let ftp = add("ftp", &[&me()[..], &[("host", format!("127.0.0.1:{p3}"))]].concat()).await.unwrap();
        assert_eq!([&ssh.name, &dav.name, &ftp.name].map(|n| n.replace(&p2.to_string(), "N")), ["me@127.0.0.1", "me@127.0.0.1-N", "me@127.0.0.1 2"]);
        let conf = base.join("home/.config/splash-files/rclone.conf");
        let text = std::fs::read_to_string(&conf).unwrap();
        assert!(!text.contains("pä ss") && text.contains("host_keys") && !text.contains("config_"), "{text}");
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&conf.metadata().unwrap().permissions()) & 0o777, 0o600);

        for r in [&ssh, &dav, &ftp] {
            assert!(!r.is_mounted());
            let at = remote::open(r).await.unwrap();
            assert!(r.is_mounted() && remote::is_remote(&at) && remote::of(&at.join("x")).as_ref() == Some(r));
            assert_eq!(remote::open(r).await.unwrap(), at, "twice is fine");
            let films = if r == &dav { at.clone() } else { at.join("Films") };
            assert_eq!(std::fs::read_to_string(films.join("a film.txt")).unwrap(), "film", "{}", r.name);
            assert_eq!(suggest::complete(&format!("{}/a", films.display()), None, false, 5).len(), 1);
        }
        // the kind by the name, without reading it
        let i = items::info(&ssh.path().join("photo.png")).unwrap();
        assert_eq!(items::content_type(&i).as_deref(), Some("image/png"));
        assert!(!i.has_attribute("standard::content-type"));

        // writing arrives, and is counted until it did
        std::fs::write(ssh.path().join("new.txt"), "new").unwrap();
        assert_eq!(remote::unsent(&ssh).await, 1);
        let end = Instant::now() + Duration::from_secs(15);
        while !files.join("new.txt").exists() || remote::unsent(&ssh).await > 0 {
            assert!(Instant::now() < end, "not sent");
            glib::timeout_future(Duration::from_millis(200)).await;
        }
        assert_eq!(std::fs::read_to_string(files.join("new.txt")).unwrap(), "new");
        // what others put there
        assert_eq!(std::fs::read_dir(ssh.path()).unwrap().count(), 3);
        std::fs::write(files.join("theirs"), "").unwrap();
        remote::refresh(&ssh, &ssh.path()).await;
        assert_eq!(std::fs::read_dir(ssh.path()).unwrap().count(), 4);

        // in use
        let f = std::fs::File::open(dav.path().join("a film.txt")).unwrap();
        let e = remote::close(&dav).await.unwrap_err();
        assert!(dav.is_mounted(), "{e}");
        assert_eq!(e, "An app still uses it.");
        drop(f);
        remote::close(&dav).await.unwrap();
        assert!(!dav.is_mounted() && !dav.path().exists());
        remote::remove(&dav).unwrap();
        assert_eq!(remote::list(), [ssh.clone(), ftp.clone()]);

        // rclone is gone: it comes back
        let pid = || String::from_utf8(Command::new("pgrep").args(["-f", &format!("rcd.*{}/splash-files-rclone/socket", run.display())]).output().unwrap().stdout).unwrap().trim().to_string();
        assert!(Command::new("kill").args(["-9", &pid()]).status().unwrap().success());
        glib::timeout_future(Duration::from_millis(500)).await;
        assert!(std::fs::read_dir(ftp.path()).is_err());
        remote::open(&ftp).await.unwrap();
        assert_eq!(std::fs::read_dir(ftp.path()).unwrap().count(), 4);
        remote::open(&ssh).await.unwrap();

        // another computer at the same address
        remote::close(&ssh).await.unwrap();
        drop(sftp);
        let _ = std::fs::remove_dir_all(base.join("home/.cache/rclone"));
        let _other = Server(Command::new("rclone").args(["serve", "sftp", "--config", "/dev/null", "--addr", &format!("127.0.0.1:{p1}"), "--cache-dir", &base.join("cache2").to_string_lossy()]).args(login).arg(&files).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        glib::timeout_future(Duration::from_millis(1500)).await;
        Command::new("kill").args(["-9", &pid()]).status().unwrap();
        glib::timeout_future(Duration::from_millis(300)).await;
        let e = remote::open(&ssh).await.unwrap_err();
        assert!(e.starts_with("This is not the computer it was before"), "{e}");
        remote::close(&ftp).await.ok();

        // signing in on a web page
        let (port, asked) = fake_oauth();
        let mut options = Map::new();
        options.insert("auth_url".into(), format!("http://127.0.0.1:{port}/auth").into());
        options.insert("token_url".into(), format!("http://127.0.0.1:{port}/token").into());
        let pages: Rc<RefCell<Vec<String>>> = Rc::default();
        let p = pages.clone();
        let s = Setup::start(move |l| {
            p.borrow_mut().push(l.into());
            // the browser
            Command::new("curl").args(["-sSL", l]).stdout(Stdio::null()).spawn().unwrap();
        })
        .await
        .unwrap();
        let e = s.sign_in(remote::kind("dropbox"), options.clone(), |q| async move { panic!("asked {q:?}") }).await.unwrap_err();
        let asked: Vec<String> = asked.try_iter().collect();
        assert!(asked.len() == 2 && asked[0].starts_with("/auth") && asked[1] == "/token", "{asked:?}");
        assert_eq!(pages.borrow().len(), 1);
        // the real Dropbox is out of reach here
        println!("after the web page: {e}");
        assert_eq!(remote::list().len(), 2);
        drop(s);

        // giving up on the web page ends the wait, and frees its port
        for _ in 0..2 {
            let s = Setup::start(|_| {}).await.unwrap();
            let t = s.clone();
            glib::timeout_add_local_once(Duration::from_millis(1200), move || t.stop());
            let e = s.sign_in(remote::kind("dropbox"), options.clone(), |q| async move { panic!("asked {q:?}") }).await.unwrap_err();
            assert_eq!(e, "rclone stopped");
            assert!(s.link.borrow().is_some());
        }
        assert_eq!(std::fs::read_dir(run.join("splash-files-rclone")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("setup")).count(), 0);
        Command::new("kill").arg(pid()).status().unwrap();
        glib::timeout_future(Duration::from_millis(500)).await;
    });
    drop(gio::File::for_path(&base));
    std::fs::remove_dir_all(base).unwrap();
}
