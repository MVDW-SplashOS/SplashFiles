//! The window under Xvfb, in a home folder of its own.

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use splash_files::gui::{self, Place, Window};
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
    let _ = std::fs::remove_dir_all(home);
    println!("gui: all passed");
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
