//! The window under Xvfb, in a home folder of its own.

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use splash_files::chooser::{self, Answer, Choice, Filter, Mode, Request};
use splash_files::gui::{self, Place, Window};
use std::cell::RefCell;
use std::collections::HashMap;
use splash_files::ui;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn settle(ms: u64) {
    let ctx = glib::MainContext::default();
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        while ctx.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// `SPLASH_SHOTS=<dir>`: keep pictures of the windows.
fn shot(w: &impl IsA<gtk::Widget>, name: &str) {
    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        let path = std::path::Path::new(&dir).join(format!("{name}.png"));
        w.queue_draw();
        assert!((0..40).any(|_| {
            settle(50);
            ui::screenshot(w, &path)
        }));
    }
}

/// Warnings and criticals from GTK fail the test.
fn strict() {
    glib::log_set_writer_func(|level, fields| {
        if matches!(level, glib::LogLevel::Critical | glib::LogLevel::Warning) {
            let msg = fields.iter().find(|f| f.key() == "MESSAGE").and_then(|f| f.value_str()).unwrap_or("").to_string();
            // the test display has no portals and no notification daemon
            if !["portal", "Vulkan", "EGL", "a11y", "accessib", "dconf", "org.freedesktop.Notifications"].iter().any(|s| msg.contains(s)) {
                eprintln!("GTK complained: {msg}");
                std::process::abort();
            }
        }
        glib::LogWriterOutput::Handled
    });
}

/// Run a window action: `win.name`.
fn act(w: &adw::ApplicationWindow, name: &str, arg: Option<&str>) {
    gtk::prelude::WidgetExt::activate_action(w, name, arg.map(|a| a.to_variant()).as_ref()).unwrap_or_else(|_| panic!("no action {name}"));
}

/// What the window does with the next dialog: give a name, or an answer.
fn answer(w: &Rc<Window>, name: Option<&str>, response: &'static str) {
    let d = w.window.visible_dialog().expect("a dialog").downcast::<adw::AlertDialog>().expect("a question");
    if let Some(n) = name {
        let e = d.extra_child().unwrap().first_child().and_downcast::<gtk::Entry>().unwrap();
        e.set_text(n);
        assert!(d.is_response_enabled(response), "{n} is refused");
    }
    d.emit_by_name::<()>("response", &[&response]);
    d.force_close();
    settle(400);
}

/// Start something that asks, and let it get to the question.
fn start(f: impl Future<Output = ()> + 'static) {
    glib::spawn_future_local(f);
    settle(400);
}

fn names(w: &Rc<Window>) -> Vec<String> {
    (0..w.selection.n_items()).map(|i| w.selection.item(i).and_downcast::<gio::FileInfo>().unwrap().display_name().to_string()).collect()
}

fn pick(w: &Rc<Window>, wanted: &[&str]) {
    w.selection.unselect_all();
    for (i, n) in names(w).iter().enumerate() {
        if wanted.contains(&n.as_str()) {
            w.selection.select_item(i as u32, false);
        }
    }
    assert_eq!(w.selected().len(), wanted.len(), "{wanted:?} in {:?}", names(w));
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| format!("<{e}>"))
}

fn main() {
    strict();
    let home = std::env::temp_dir().join(format!("splash-files-home-{}", std::process::id()));
    let put = |p: &str, text: &str| {
        let p: PathBuf = home.join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    for d in ["Documents", "Downloads", "Pictures", "Music", ".config", ".local/share"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    put(".config/user-dirs.dirs", "XDG_DOCUMENTS_DIR=\"$HOME/Documents\"\nXDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\nXDG_PICTURES_DIR=\"$HOME/Pictures\"\nXDG_MUSIC_DIR=\"$HOME/Music\"\n");
    put(".hidden", "");
    put("notes 10.txt", &"x".repeat(3000));
    put("notes 2.txt", "two");
    put("Archive plan.md", "# plan");
    put("Documents/letter.txt", "dear");
    put("Documents/deep/er/letter from Sam.txt", "hi");
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
    adw::init().expect("a display");
    // a picture to make small
    let pixels: Vec<u8> = (0..400 * 300).flat_map(|i| [(i % 400 * 255 / 400) as u8, (i / 400 * 255 / 300) as u8, 140]).collect();
    gdk::MemoryTexture::new(400, 300, gdk::MemoryFormat::R8g8b8, &glib::Bytes::from_owned(pixels), 1200).save_to_png(home.join("sunset.png")).unwrap();

    let app = adw::Application::builder().application_id("com.splashos.Files.Test").flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_startup(gui::startup);
    app.register(gio::Cancellable::NONE).unwrap();
    let w = Window::new(&app, Place::Folder(glib::home_dir()));
    w.window.present();
    settle(900);
    // folders first, numbers as numbers, no hidden files
    assert_eq!(names(&w), ["Documents", "Downloads", "Music", "Pictures", "Archive plan.md", "notes 2.txt", "notes 10.txt", "sunset.png"]);
    shot(&w.window, "grid");
    act(&w.window, "win.hidden", None);
    assert!(names(&w).len() > 8 && names(&w).contains(&".hidden".to_string()));
    act(&w.window, "win.hidden", None);
    act(&w.window, "win.sort", Some("size"));
    assert_eq!(names(&w)[4..].last().unwrap(), "notes 2.txt");
    act(&w.window, "win.sort", Some("name"));

    // new files: ours, and a template that comes later
    put("Templates/Letters/Dear all.md", "Dear all,");
    for (what, name, text) in [("text", "empty.txt", ""), ("empty", "nothing", ""), ("folder", "Box", ""), ("template", "to sam.md", "Dear all,")] {
        let target = if what == "template" { format!("template:{}/Templates/Letters/Dear all.md", home.display()) } else { what.into() };
        act(&w.window, "win.new", Some(&target));
        settle(400);
        if what == "text" {
            shot(&w.window, "new");
        }
        answer(&w, Some(name), "yes");
        settle(300);
        assert!(home.join(name).is_dir() == (what == "folder") && names(&w).contains(&name.to_string()), "{name}");
        if what != "folder" {
            assert_eq!(read(&home.join(name)), text);
        }
    }
    // an empty one is a text, for apps too
    pick(&w, &["empty.txt"]);
    let empty = splash_files::items::info(&home.join("empty.txt")).unwrap();
    assert_eq!(splash_files::items::content_type(&empty).as_deref(), Some("text/plain"));
    act(&w.window, "win.new", Some("templates"));
    settle(400);
    assert_eq!(names(&w), ["Letters"]);
    act(&w.window, "win.back", None);
    settle(400);
    for f in ["empty.txt", "nothing", "to sam.md"] {
        std::fs::remove_file(home.join(f)).unwrap();
    }
    std::fs::remove_dir(home.join("Box")).unwrap();
    std::fs::remove_dir_all(home.join("Templates")).unwrap();
    settle(900);

    // rename, and take it back
    pick(&w, &["notes 2.txt"]);
    let x = w.clone();
    start(async move { x.rename().await });
    shot(&w.window, "rename");
    answer(&w, Some("memo.txt"), "yes");
    assert!(home.join("memo.txt").exists() && names(&w).contains(&"memo.txt".to_string()));
    assert_eq!(w.selected(), [home.join("memo.txt")]);
    act(&w.window, "win.undo", None);
    settle(400);
    assert_eq!(read(&home.join("notes 2.txt")), "two");

    // copy and paste, twice: the second time it asks
    pick(&w, &["notes 2.txt", "sunset.png"]);
    assert!(w.status.label().starts_with("2 selected"));
    act(&w.window, "win.copy", None);
    w.go(Place::Folder(home.join("Documents")));
    settle(300);
    act(&w.window, "win.paste", None);
    settle(600);
    assert_eq!(names(&w), ["deep", "letter.txt", "notes 2.txt", "sunset.png"]);
    act(&w.window, "win.paste", None);
    settle(500);
    shot(&w.window, "taken");
    answer(&w, None, "both");
    assert_eq!(names(&w).len(), 6);
    for n in ["notes 2.txt", "notes 2 (2).txt"] {
        assert_eq!(read(&home.join("Documents").join(n)), "two");
    }

    // cut and paste moves; undo moves back
    pick(&w, &["letter.txt"]);
    act(&w.window, "win.cut", None);
    w.go(Place::Folder(home.join("Downloads")));
    settle(300);
    act(&w.window, "win.paste", None);
    settle(600);
    assert!(home.join("Downloads/letter.txt").exists() && !home.join("Documents/letter.txt").exists());
    act(&w.window, "win.undo", None);
    settle(500);
    assert!(!home.join("Downloads/letter.txt").exists() && home.join("Documents/letter.txt").exists());
    assert_eq!(w.pages.visible_child_name().unwrap(), "empty");

    // back lands on the folder you came from
    w.go(Place::Folder(home.clone()));
    w.go(Place::Folder(home.join("Music")));
    settle(200);
    act(&w.window, "win.back", None);
    settle(500);
    assert_eq!((w.place(), w.selected()), (Place::Folder(home.clone()), vec![home.join("Music")]));

    // search below the folder
    act(&w.window, "win.search", None);
    w.search.set_text("sam letter");
    settle(700);
    assert_eq!(names(&w), ["letter from Sam.txt"]);
    shot(&w.window, "search");
    w.reveal(&home.join("Documents/deep/er/letter from Sam.txt"));
    settle(500);
    assert_eq!(w.place(), Place::Folder(home.join("Documents/deep/er")));
    assert_eq!(w.selected().len(), 1);

    // trash, undo, trash again, restore from the trash, delete for good
    w.go(Place::Folder(home.clone()));
    settle(400);
    pick(&w, &["Archive plan.md", "notes 10.txt"]);
    act(&w.window, "win.trash", None);
    settle(600);
    assert!(!home.join("notes 10.txt").exists());
    act(&w.window, "win.undo", None);
    settle(600);
    assert!(home.join("notes 10.txt").exists());
    pick(&w, &["Archive plan.md", "notes 10.txt"]);
    act(&w.window, "win.trash", None);
    settle(600);
    // the icon on the desktop opens the trash itself
    let windows = || app.windows().len();
    let before = windows();
    gui::activate(&app, &[gio::File::for_uri("trash:///")]);
    settle(300);
    assert_eq!(windows(), before + 1, "one window, not the home folder too");
    let new = app.windows().into_iter().find(|x| x != w.window.upcast_ref::<gtk::Window>() && x.is_active()).or_else(|| app.windows().into_iter().next()).unwrap();
    assert_eq!(new.title().as_deref(), Some("Trash"));
    new.close();
    settle(300);
    w.go(Place::Trash);
    settle(500);
    shot(&w.window, "trash");
    let mut t = names(&w);
    t.sort();
    assert_eq!(t, ["Archive plan.md", "notes 10.txt"]);
    pick(&w, &["notes 10.txt"]);
    act(&w.window, "win.restore", None);
    settle(600);
    assert_eq!(read(&home.join("notes 10.txt")).len(), 3000);
    act(&w.window, "win.empty-trash", None);
    settle(400);
    answer(&w, None, "yes");
    assert_eq!(home.join(".local/share/Trash/info").read_dir().unwrap().count(), 0);
    assert_eq!(w.pages.visible_child_name().unwrap(), "empty");

    // archives there and back
    if glib::find_program_in_path("bsdtar").is_some() {
        w.go(Place::Folder(home.clone()));
        settle(300);
        let (x, h) = (w.clone(), home.clone());
        start(async move { x.pack(h.clone(), vec!["Documents".into(), "notes 2.txt".into()], h.join("all.zip")).await });
        settle(500);
        assert_eq!(w.selected(), [home.join("all.zip")]);
        act(&w.window, "win.extract", None);
        settle(900);
        assert_eq!(read(&home.join("all/Documents/letter.txt")), "dear");
    }

    // the list, small, and properties
    w.go(Place::Folder(home.clone()));
    let button = w.window.clone();
    let list = find_toggle(button.upcast_ref(), "view-list-symbolic").unwrap();
    list.set_active(true);
    settle(500);
    shot(&w.window, "list");
    pick(&w, &["sunset.png"]);
    act(&w.window, "win.properties", None);
    settle(500);
    shot(&w.window, "properties");
    w.window.visible_dialog().unwrap().force_close();
    settle(500);
    act(&w.window, "win.bookmark", None);
    list.set_active(false);
    w.window.set_default_size(400, 560);
    settle(500);
    shot(&w.window, "narrow");
    // a folder that goes away, one that may not be seen
    std::fs::create_dir(home.join("gone")).unwrap();
    w.go(Place::Folder(home.join("gone")));
    settle(200);
    // files that come and go at once, and one that stays
    for i in 0..20 {
        let p = home.join(format!("gone/{i}.part"));
        std::fs::write(&p, "x").unwrap();
        std::fs::rename(&p, home.join("gone/download.iso")).unwrap();
    }
    settle(400);
    assert_eq!(names(&w), ["download.iso"]);
    std::fs::remove_dir_all(home.join("gone")).unwrap();
    settle(400);
    assert_eq!(w.pages.visible_child_name().unwrap(), "empty");
    w.window.destroy();
    settle(200);
    assert!(app.windows().is_empty());

    // the file chooser (SplashOS's, for xdg-desktop-portal)
    let _ = std::fs::remove_dir_all(home.join("all"));
    let _ = std::fs::remove_file(home.join("all.zip"));
    let got: Rc<RefCell<Option<Answer>>> = Rc::default();
    let chooser = |request: Request| {
        let g = got.clone();
        let w = Window::chooser(&app, request, Box::new(move |a| *g.borrow_mut() = Some(a)));
        w.window.present();
        settle(700);
        w
    };
    let pictures = Filter { name: "Pictures".into(), rules: vec![(0, "*.png".into())] };
    let mut open = Request::new(Mode::Open, "Upload a Picture");
    open.filters = vec![pictures.clone(), Filter { name: "All Files".into(), rules: vec![(0, "*".into())] }];
    let w = chooser(open);
    assert_eq!(names(&w), ["Documents", "Downloads", "Music", "Pictures", "sunset.png"]);
    shot(&w.window, "chooser-open");
    pick(&w, &["sunset.png"]);
    w.chooser_state().unwrap().accept.emit_clicked();
    settle(300);
    assert_eq!(got.borrow_mut().take(), Some(Answer::Chosen { paths: vec![home.join("sunset.png")], choices: vec![], filter: Some(pictures) }));
    assert!(app.windows().is_empty());

    // Save: the name, a question of the app, and Replace for a name that is taken
    let mut save = Request::new(Mode::Save, "");
    save.current_name = Some("notes 2.txt".into());
    save.choices = vec![Choice { id: "bom".into(), label: "Add a _BOM".into(), options: vec![], selected: "true".into() }];
    let w = chooser(save);
    shot(&w.window, "chooser-save");
    w.chooser_accept();
    settle(300);
    assert!(got.borrow().is_none(), "it asks first");
    answer(&w, None, "replace");
    assert_eq!(got.borrow_mut().take(), Some(Answer::Chosen { paths: vec![home.join("notes 2.txt")], choices: vec![("bom".into(), "true".into())], filter: None }));

    // a folder: only folders show; nothing picked is the folder on display
    let w = chooser(Request::new(Mode::Folder, ""));
    assert_eq!(names(&w), ["Documents", "Downloads", "Music", "Pictures"]);
    w.go(Place::Folder(home.join("Music")));
    settle(300);
    w.chooser_accept();
    settle(200);
    assert!(matches!(got.borrow_mut().take(), Some(Answer::Chosen { paths, .. }) if paths == [home.join("Music")]));

    // closing is Cancel
    let w = chooser(Request::new(Mode::OpenMultiple, ""));
    w.window.close();
    settle(200);
    assert_eq!(got.borrow_mut().take(), Some(Answer::Cancelled));
    let left: Vec<String> = app.windows().iter().map(|w| w.title().unwrap_or_default().to_string()).collect();
    assert!(left.is_empty(), "windows left: {left:?}");

    // over D-Bus, as xdg-desktop-portal asks
    chooser::serve(&app);
    settle(300);
    let conn = app.dbus_connection().expect("a session bus");
    let call = |method: &str, options: HashMap<String, glib::Variant>| {
        let reply: Rc<RefCell<Option<glib::Variant>>> = Rc::default();
        let r = reply.clone();
        let handle = format!("/org/freedesktop/portal/desktop/request/1_1/{}", method.to_lowercase());
        conn.call(
            Some(chooser::BUS_NAME),
            chooser::OBJECT_PATH,
            "org.freedesktop.impl.portal.FileChooser",
            method,
            Some(&(glib::variant::ObjectPath::try_from(handle.as_str()).unwrap(), "org.example.App", "", "Pick One", options).to_variant()),
            Some(glib::VariantTy::new("(ua{sv})").unwrap()),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            move |v| *r.borrow_mut() = Some(v.expect("a reply")),
        );
        settle(800);
        (reply, handle)
    };
    let folder = {
        let mut b = home.join("Documents").into_os_string().into_encoded_bytes();
        b.push(0);
        glib::Variant::array_from_fixed_array(&b)
    };
    let (reply, _) = call("OpenFile", HashMap::from([("current_folder".to_string(), folder)]));
    let win = app.windows().into_iter().next().expect("a chooser window");
    assert_eq!(win.title().unwrap(), "Pick One");
    let grid = find::<gtk::GridView>(win.upcast_ref(), &|_| true).unwrap();
    let model = grid.model().and_downcast::<gtk::MultiSelection>().unwrap();
    let at = (0..model.n_items()).find(|i| model.item(*i).and_downcast::<gio::FileInfo>().unwrap().display_name() == "letter.txt").unwrap();
    model.select_item(at, true);
    find::<gtk::Button>(win.upcast_ref(), &|b| b.label().as_deref() == Some("Open")).unwrap().emit_clicked();
    settle(300);
    let (response, results) = reply.borrow().as_ref().unwrap().get::<(u32, HashMap<String, glib::Variant>)>().unwrap();
    assert_eq!(response, 0);
    assert_eq!(results["uris"].get::<Vec<String>>().unwrap(), [gio::File::for_path(home.join("Documents/letter.txt")).uri().to_string()]);
    // the app gives up: the portal closes the request
    let (reply, handle) = call("SaveFile", HashMap::new());
    assert_eq!(app.windows().len(), 1);
    conn.call(Some(chooser::BUS_NAME), &handle, "org.freedesktop.impl.portal.Request", "Close", None, None, gio::DBusCallFlags::NONE, -1, gio::Cancellable::NONE, |r| r.map(|_| ()).expect("closed"));
    settle(400);
    assert_eq!(reply.borrow().as_ref().unwrap().get::<(u32, HashMap<String, glib::Variant>)>().unwrap().0, 1);
    assert!(app.windows().is_empty());
    let _ = std::fs::remove_dir_all(home);
    println!("gui: all passed");
}

fn find<T: IsA<gtk::Widget>>(w: &gtk::Widget, want: &dyn Fn(&T) -> bool) -> Option<T> {
    if let Some(t) = w.downcast_ref::<T>().filter(|t| want(t)) {
        return Some(t.clone());
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        if let Some(t) = find(&x, want) {
            return Some(t);
        }
        c = x.next_sibling();
    }
    None
}

fn find_toggle(w: &gtk::Widget, icon: &str) -> Option<gtk::ToggleButton> {
    if let Some(b) = w.downcast_ref::<gtk::ToggleButton>().filter(|b| b.icon_name().as_deref() == Some(icon)) {
        return Some(b.clone());
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        if let Some(b) = find_toggle(&x, icon) {
            return Some(b);
        }
        c = x.next_sibling();
    }
    None
}
