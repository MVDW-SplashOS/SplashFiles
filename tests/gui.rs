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
            if !["portal", "Vulkan", "EGL", "a11y", "accessib", "dconf", "org.freedesktop.Notifications", "gdk_frame_timings"].iter().any(|s| msg.contains(s)) {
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
    // (a busy computer tells later what came back)
    for _ in 0..50 {
        if wanted.iter().all(|n| names(w).iter().any(|m| m == n)) {
            break;
        }
        settle(100);
    }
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

/// The other computers of the account in the menu of a file.
fn send_to(w: &Rc<Window>) {
    use splash_link_client::{Computer, How};
    assert!(w.send_menu().is_none());
    let one = |id, name: &str, how| Computer { id, name: name.into(), how };
    w.computers.replace(vec![one(4, "my_pc", How::Near), one(9, "Laptop", How::Away)]);
    let m = w.send_menu().unwrap();
    let label = |i| m.item_attribute_value(i, "label", None).unwrap().get::<String>().unwrap();
    assert_eq!((m.n_items(), label(0).as_str(), label(1).as_str()), (2, "my__pc", "Laptop (Not Connected)"));
    assert_eq!(m.item_attribute_value(1, "target", None).unwrap().get::<i64>(), Some(9));
    assert!(w.window.lookup_action("send").is_some_and(|a| a.is_enabled()));
    w.computers.replace(Vec::new());
}

/// The widget with this tooltip.
fn tip(w: &gtk::Widget, text: &str) -> Option<gtk::Widget> {
    if w.tooltip_text().as_deref() == Some(text) {
        return Some(w.clone());
    }
    let mut next = w.first_child();
    while let Some(c) = next {
        if let Some(found) = tip(&c, text) {
            return Some(found);
        }
        next = c.next_sibling();
    }
    None
}

/// Folders with a color and an icon.
fn looks(w: &Rc<Window>, home: &Path) {
    use splash_folder::{Look, Mark};
    let dialog = |w: &Rc<Window>| w.window.visible_dialog().expect("a dialog");
    let press = |w: &Rc<Window>, text: &str| {
        let b = tip(dialog(w).upcast_ref(), text).unwrap_or_else(|| panic!("no {text}"));
        b.downcast::<gtk::ToggleButton>().unwrap().emit_clicked();
        settle(60);
    };
    let look = |name: &str| Look::read(&home.join(name));
    // the pictures of folders in the window that are not those of the theme
    fn drawn(w: &gtk::Widget) -> usize {
        let mut n = w.downcast_ref::<gtk::Image>().filter(|i| i.is_mapped()).and_then(|i| i.paintable()).is_some_and(|p| p.is::<splash_folder::Folder>()) as usize;
        let mut next = w.first_child();
        while let Some(c) = next {
            n += drawn(&c);
            next = c.next_sibling();
        }
        n
    }
    pick(w, &["Documents", "notes 2.txt"]);
    let _ = gtk::prelude::WidgetExt::activate_action(&w.window, "win.folder-look", None);
    settle(300);
    assert!(w.window.visible_dialog().is_none(), "a file has no color");

    // two at once; the one that is changed only partly keeps the rest
    Look { color: None, mark: Some(Mark::Icon("moon")) }.write(&home.join("Music")).unwrap();
    settle(400);
    assert_eq!(drawn(w.pages.upcast_ref()), 1);
    pick(w, &["Documents", "Music"]);
    act(&w.window, "win.folder-look", None);
    settle(500);
    shot(&w.window, "look-plain");
    press(w, "Red");
    assert_eq!((look("Documents"), look("Music")), (Look { color: Some("red"), mark: None }, Look { color: Some("red"), mark: Some(Mark::Icon("moon")) }));
    // pressed again: still red
    press(w, "Red");
    assert_eq!(look("Documents").color, Some("red"));
    dialog(w).force_close();
    settle(700);
    let mut s = w.selected();
    s.sort();
    assert_eq!(s, [home.join("Documents"), home.join("Music")], "they are still selected");
    assert_eq!(drawn(w.pages.upcast_ref()), 2);

    pick(w, &["Pictures"]);
    act(&w.window, "win.folder-look", None);
    settle(500);
    press(w, "Purple");
    press(w, "Star");
    assert_eq!(look("Pictures"), Look { color: Some("purple"), mark: Some(Mark::Icon("star")) });
    shot(&w.window, "look");
    let emoji = |w: &gtk::Widget| {
        let mut all = vec![w.clone()];
        while let Some(x) = all.pop() {
            if let Some(p) = x.downcast_ref::<gtk::MenuButton>().and_then(|m| m.popover()).filter(|p| p.is::<gtk::EmojiChooser>()) {
                return p;
            }
            let mut next = x.first_child();
            while let Some(c) = next {
                next = c.next_sibling();
                all.push(c);
            }
        }
        panic!("no emoji")
    };
    emoji(dialog(w).upcast_ref()).emit_by_name::<()>("emoji-picked", &[&"🎸"]);
    settle(100);
    assert_eq!(look("Pictures").mark, Some(Mark::Emoji("🎸".into())));
    shot(&w.window, "look-emoji");
    dialog(w).force_close();
    settle(600);
    shot(&w.window, "looks");
    find_toggle(w.window.upcast_ref(), "view-list-symbolic").unwrap().set_active(true);
    settle(400);
    shot(&w.window, "looks-list");
    find_toggle(w.window.upcast_ref(), "view-list-symbolic").unwrap().set_active(false);

    // a new name and a copy keep it
    std::fs::rename(home.join("Pictures"), home.join("Photos")).unwrap();
    settle(500);
    pick(w, &["Photos"]);
    act(&w.window, "win.copy", None);
    w.go(Place::Folder(home.join("Downloads")));
    settle(300);
    act(&w.window, "win.paste", None);
    settle(700);
    assert_eq!(look("Downloads/Photos"), Look { color: Some("purple"), mark: Some(Mark::Emoji("🎸".into())) });
    assert_eq!(drawn(w.pages.upcast_ref()), 1);

    // found ones follow too
    w.go(Place::Folder(home.to_path_buf()));
    settle(300);
    std::env::set_var("SPLASH_SEARCH", "/nowhere/splash-search");
    act(&w.window, "win.search", None);
    w.search.set_text("deep");
    settle(700);
    pick(w, &["deep"]);
    act(&w.window, "win.folder-look", None);
    settle(400);
    press(w, "Green");
    dialog(w).force_close();
    settle(700);
    assert_eq!((names(w), drawn(w.pages.upcast_ref()), w.selected().len()), (vec!["deep".to_string()], 1, 1));
    act(&w.window, "win.search", None);
    settle(300);

    // one that may not be changed says so (root may do everything)
    use std::os::unix::fs::PermissionsExt;
    let mode = |m| std::fs::set_permissions(home.join("Photos"), std::fs::Permissions::from_mode(m)).unwrap();
    w.go(Place::Folder(home.to_path_buf()));
    settle(300);
    if std::fs::metadata("/proc/self").map(|m| std::os::unix::fs::MetadataExt::uid(&m)).unwrap() != 0 {
        mode(0o555);
        pick(w, &["Photos"]);
        act(&w.window, "win.folder-look", None);
        settle(400);
        press(w, "Red");
        shot(&w.window, "look-refused");
        assert_eq!(look("Photos").color, Some("purple"));
        dialog(w).force_close();
        settle(500);
        mode(0o755);
    }

    // back to how it was
    std::fs::remove_dir_all(home.join("Downloads/Photos")).unwrap();
    std::fs::rename(home.join("Photos"), home.join("Pictures")).unwrap();
    settle(500);
    pick(w, &["Documents", "Music", "Pictures"]);
    act(&w.window, "win.folder-look", None);
    settle(400);
    tip(dialog(w).upcast_ref(), "Back to the standard folder").and_downcast::<gtk::Button>().unwrap().emit_clicked();
    settle(100);
    assert!(["Documents", "Music", "Pictures"].iter().all(|n| look(n).is_plain()));
    dialog(w).force_close();
    settle(700);
    assert_eq!(drawn(w.pages.upcast_ref()), 0);
    Look::default().write(&home.join("Documents/deep")).unwrap();
    w.selection.unselect_all();
}

/// The Share button gives the files, and only files, to Messages.
fn share(w: &Rc<Window>, home: &Path) {
    let button = tip(w.window.upcast_ref(), "Share With a Person or Group").expect("the button");
    let on = || button.is_visible() && button.is_sensitive();
    pick(w, &["Documents", "notes 2.txt"]);
    assert!(!on(), "a folder cannot be shared");
    act(&w.window, "win.share", None);
    settle(300);
    assert!(!home.join(".shared").exists());
    w.selection.unselect_all();
    assert!(!on());
    pick(w, &["notes 2.txt", "sunset.png"]);
    assert!(on());
    shot(&w.window, "share");
    act(&w.window, "win.share", None);
    settle(500);
    assert_eq!(read(&home.join(".shared")), format!("--share\n{0}/notes 2.txt\n{0}/sunset.png\n", home.display()));
    w.selection.unselect_all();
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
    // Messages only notes what it is asked
    put(".bin/splash-messages", &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}/.shared'\n", home.display()));
    std::fs::set_permissions(home.join(".bin/splash-messages"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::env::set_var("PATH", format!("{}:{}", home.join(".bin").display(), std::env::var("PATH").unwrap_or_default()));
    adw::init().expect("a display");
    std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));
    pictures(&home);
    // a picture to make small
    let pixels: Vec<u8> = (0..400 * 300).flat_map(|i| [(i % 400 * 255 / 400) as u8, (i / 400 * 255 / 300) as u8, 140]).collect();
    gdk::MemoryTexture::new(400, 300, gdk::MemoryFormat::R8g8b8, &glib::Bytes::from_owned(pixels), 1200).save_to_png(home.join("sunset.png")).unwrap();

    let app = adw::Application::builder().application_id("com.splashos.Files.Test").flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_startup(gui::startup);
    app.register(gio::Cancellable::NONE).unwrap();
    let w = Window::new(&app, Place::Folder(glib::home_dir()));
    w.window.present();
    settle(900);
    send_to(&w);
    // "servers", "looks", "tabs" or "files": one part, to run them at the same time
    let only = std::env::args().nth(1).unwrap_or_default();
    if only == "servers" {
        servers(&w, &home);
        w.window.destroy();
        let _ = std::fs::remove_dir_all(home);
        return println!("gui: servers passed");
    }
    if only != "files" && only != "tabs" {
        looks(&w, &home);
    }
    if only == "looks" {
        w.window.destroy();
        let _ = std::fs::remove_dir_all(home);
        return println!("gui: looks passed");
    }
    if only != "files" {
        tabs(&app, &home);
    }
    if only == "tabs" {
        w.window.destroy();
        let _ = std::fs::remove_dir_all(home);
        return println!("gui: tabs passed");
    }
    // folders first, numbers as numbers, no hidden files
    assert_eq!(names(&w), ["Documents", "Downloads", "Music", "Pictures", "Archive plan.md", "notes 2.txt", "notes 10.txt", "sunset.png"]);
    shot(&w.window, "grid");
    share(&w, &home);
    w.selection.select_all();
    shot(&w.window, "grid-selected");
    let list = find_toggle(w.window.upcast_ref(), "view-list-symbolic").unwrap();
    list.set_active(true);
    settle(400);
    shot(&w.window, "list-selected");
    list.set_active(false);
    w.selection.unselect_all();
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
    // (splash-search, which knows a file that says it: after the names)
    let knows = std::env::temp_dir().join(format!("splash-files-knows-{}", std::process::id()));
    let said = home.join("Archive plan.md");
    std::fs::write(&knows, format!("#!/bin/sh\nread q\ncase \"$q\" in *walrus*) echo '{{\"n\":1,\"found\":[{{\"path\":\"{}\",\"kind\":\"other\",\"why\":\"text\"}}],\"last\":true}}' ;; *) echo '{{\"n\":1,\"found\":[],\"last\":true}}' ;; esac\nread end\n", said.display())).unwrap();
    std::fs::set_permissions(&knows, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::env::set_var("SPLASH_SEARCH", &knows);
    act(&w.window, "win.search", None);
    w.search.set_text("walrus");
    settle(1200);
    assert_eq!(names(&w), ["Archive plan.md"]);
    std::fs::remove_file(&knows).unwrap();
    std::env::set_var("SPLASH_SEARCH", "/nowhere/splash-search");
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
    // a search that sees two things in every picture
    let search = home.join(".config/search");
    std::fs::write(&search, "#!/bin/sh\n[ \"$1\" = --tags ] && printf 'sunset\\npark bench\\n'\n").unwrap();
    std::fs::set_permissions(&search, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::env::set_var("SPLASH_SEARCH", &search);
    pick(&w, &["sunset.png"]);
    act(&w.window, "win.properties", None);
    settle(500);
    shot(&w.window, "properties");
    // its tags: what is seen in it, and one's own
    let tags = |class: &str| all::<gtk::Widget>(w.window.visible_dialog().unwrap().upcast_ref()).into_iter().filter(|b| b.has_css_class(class)).count();
    assert_eq!((tags("tag"), tags("own")), (2, 0));
    let give = |text: &str| {
        let e = all::<adw::EntryRow>(w.window.visible_dialog().unwrap().upcast_ref()).remove(0);
        e.set_text(text);
        e.emit_by_name::<()>("entry-activated", &[]);
        settle(100);
    };
    give("Oma's garden, holiday");
    assert_eq!((tags("tag"), tags("own")), (4, 2));
    let scroll = all::<gtk::ScrolledWindow>(w.window.visible_dialog().unwrap().upcast_ref()).remove(0).vadjustment();
    scroll.set_value(280.0);
    shot(&w.window, "properties-tags");
    assert_eq!(splash_tags::search::own_tags(&home.join("sunset.png")), ["Oma's garden", "holiday"]);
    all::<gtk::Button>(w.window.visible_dialog().unwrap().upcast_ref()).into_iter().find(|b| b.tooltip_text().as_deref() == Some("Remove")).unwrap().emit_clicked();
    assert_eq!((tags("own"), splash_tags::search::own_tags(&home.join("sunset.png"))), (1, vec!["holiday".to_string()]));
    w.window.visible_dialog().unwrap().force_close();
    settle(500);
    // another file has only those somebody gives it, a folder none
    pick(&w, &["notes 2.txt"]);
    act(&w.window, "win.properties", None);
    settle(400);
    assert_eq!(tags("tag"), 0);
    give("work");
    assert_eq!((tags("own"), splash_tags::search::own_tags(&home.join("notes 2.txt"))), (1, vec!["work".to_string()]));
    w.window.visible_dialog().unwrap().force_close();
    settle(400);
    pick(&w, &["Documents"]);
    act(&w.window, "win.properties", None);
    settle(400);
    assert!(all::<adw::EntryRow>(w.window.visible_dialog().unwrap().upcast_ref()).is_empty());
    w.window.visible_dialog().unwrap().force_close();
    settle(400);
    pick(&w, &["sunset.png"]);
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
    w.window.set_default_size(960, 620);
    typing(&w, &home);
    if only != "files" {
        servers(&w, &home);
    }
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

/// The line of the sidebar with this name.
fn side(w: &Rc<Window>, name: &str) -> Option<gtk::ListBoxRow> {
    let mut i = 0;
    while let Some(r) = w.sidebar.row_at_index(i) {
        if find::<gtk::Label>(r.upcast_ref(), &|l| l.label() == name).is_some() {
            return Some(r);
        }
        i += 1;
    }
    None
}

/// The path bar, with what it offers.
/// Each tab keeps where it was, and takes it along to another window.
fn tabs(app: &adw::Application, home: &Path) {
    let many = home.join("Music/many");
    std::fs::create_dir_all(&many).unwrap();
    (0..300).for_each(|i| std::fs::write(many.join(format!("song {i}.txt")), "la").unwrap());
    let at = |p: &str| Place::Folder(home.join(p));
    let w = Window::new(app, Place::Folder(home.into()));
    w.window.present();
    settle(600);
    let titles = |w: &Rc<Window>| (0..w.tabs.n_pages()).map(|i| w.tabs.nth_page(i).title().to_string()).collect::<Vec<_>>();
    let scroll = |w: &Rc<Window>| find::<gtk::GridView>(w.pages.upcast_ref(), &|_| true).unwrap().vadjustment().unwrap();
    assert_eq!(titles(&w), ["Home"]);
    w.go(at("Documents"));
    settle(300);
    pick(&w, &["letter.txt"]);
    act(&w.window, "win.new-tab", None);
    settle(300);
    // the new one is on display, and starts where the other is
    assert_eq!((titles(&w), w.place()), (vec!["Documents".into(), "Documents".into()], at("Documents")));
    assert!(w.selected().is_empty());
    w.go(Place::Folder(many.clone()));
    settle(600);
    pick(&w, &["song 7.txt", "song 250.txt"]);
    settle(300);
    scroll(&w).set_value(900.0);
    settle(200);
    shot(&w.window, "tabs");
    act(&w.window, "win.next-tab", None);
    settle(300);
    assert_eq!((w.place(), names(&w), w.selected()), (at("Documents"), vec!["deep".into(), "letter.txt".into()], vec![home.join("Documents/letter.txt")]));
    assert_eq!(w.window.title().as_deref(), Some("Documents"));
    act(&w.window, "win.back", None);
    settle(300);
    assert_eq!(w.place(), Place::Folder(home.into()));
    // what changes behind it is there at once
    std::fs::write(many.join("song 300.txt"), "la").unwrap();
    settle(400);
    act(&w.window, "win.previous-tab", None);
    assert_eq!((names(&w).len(), w.selected().len()), (301, 2));
    settle(600);
    assert_eq!(scroll(&w).value(), 900.0);
    act(&w.window, "win.back", None);
    settle(300);
    assert_eq!(w.place(), at("Documents"));

    // a search is still there
    act(&w.window, "win.search", None);
    w.search.set_text("sam letter");
    settle(900);
    assert_eq!(names(&w), ["letter from Sam.txt"]);
    act(&w.window, "win.next-tab", None);
    settle(500);
    assert!(!w.is_searching() && names(&w).contains(&"Documents".to_string()));
    act(&w.window, "win.previous-tab", None);
    settle(900);
    assert_eq!((w.is_searching(), names(&w)), (true, vec!["letter from Sam.txt".into()]));
    act(&w.window, "win.search", None);
    act(&w.window, "win.next-tab", None);
    settle(400);

    // folders in tabs behind this one, in their order
    pick(&w, &["Downloads", "Pictures"]);
    act(&w.window, "win.open-tab", None);
    assert_eq!(w.place(), Place::Folder(home.into()));
    assert_eq!(w.tabs.n_pages(), 4);
    pick(&w, &["notes 2.txt"]);
    let _ = gtk::prelude::WidgetExt::activate_action(&w.window, "win.open-tab", None);
    assert_eq!(w.tabs.n_pages(), 4, "a file is no tab");
    let page = |w: &Rc<Window>, name: &str| (0..w.tabs.n_pages()).map(|i| w.tabs.nth_page(i)).find(|p| p.title() == name).unwrap();
    assert_eq!(w.place_of(&page(&w, "Pictures")), at("Pictures"));

    // to another window, with where it has been and the changes there
    w.tabs.set_selected_page(&page(&w, "Documents"));
    settle(400);
    let other = Window::new(app, at("Music"));
    other.window.present();
    settle(300);
    w.tabs.transfer_page(&page(&w, "Documents"), &other.tabs, 1);
    other.tabs.set_selected_page(&page(&other, "Documents"));
    settle(500);
    assert_eq!((w.tabs.n_pages(), other.place()), (3, at("Documents")));
    assert_ne!(w.place(), at("Documents"));
    std::fs::write(home.join("Documents/late.txt"), "").unwrap();
    settle(500);
    assert!(names(&other).contains(&"late.txt".to_string()));
    std::fs::remove_file(home.join("Documents/late.txt")).unwrap();
    act(&other.window, "win.forward", None);
    settle(300);
    assert_eq!(other.place(), Place::Folder(many.clone()));

    // closing: the tab, and with the last one the window
    let windows = app.windows().len();
    act(&other.window, "win.close-tab", None);
    settle(400);
    assert_eq!((other.tabs.n_pages(), other.place()), (1, at("Music")));
    act(&other.window, "win.close-tab", None);
    settle(400);
    assert_eq!(app.windows().len(), windows - 1);
    // a window that gives its last tab away goes
    let third = Window::new(app, at("Music"));
    third.window.present();
    settle(300);
    third.tabs.transfer_page(&third.tabs.nth_page(0), &w.tabs, 0);
    settle(500);
    assert_eq!((app.windows().len(), w.tabs.n_pages()), (windows - 1, 4));
    // the window goes, and nothing keeps it
    let weak = Rc::downgrade(&w);
    w.window.close();
    drop(w);
    settle(500);
    assert!(weak.upgrade().is_none(), "the window is still there");
    std::fs::remove_dir_all(many).unwrap();
}

fn typing(w: &Rc<Window>, home: &Path) {
    // the usual folders are always there; one that is missing is made
    w.refresh_sidebar();
    settle(400);
    for n in ["Home", "Documents", "Downloads", "Music", "Pictures", "Videos", "Trash"] {
        assert!(side(w, n).is_some(), "no {n}");
    }
    assert!(!home.join("Videos").exists());
    side(w, "Videos").unwrap().emit_activate();
    settle(400);
    assert!(home.join("Videos").is_dir() && w.place() == Place::Folder(home.join("Videos")));
    w.go(Place::Folder(home.into()));
    settle(300);

    // an app that says it takes folders
    let apps = home.join(".local/share/applications");
    std::fs::create_dir_all(&apps).unwrap();
    let out = home.join("opened");
    let desktop = |id: &str, name: &str, more: &str| std::fs::write(apps.join(id), format!("[Desktop Entry]\nType=Application\nName={name}\n{more}\n")).unwrap();
    std::fs::write(home.join(".local/note.sh"), format!("#!/bin/sh\necho \"$PWD $*\" >> {}\n", out.display())).unwrap();
    std::fs::set_permissions(home.join(".local/note.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let run = home.join(".local/note.sh").display().to_string();
    desktop("org.example.Code.desktop", "Zcode", &format!("Exec={run} code %U\nMimeType=inode/directory;"));
    desktop("org.example.Term.desktop", "Zterm", &format!("Exec={run}\nCategories=System;TerminalEmulator;"));
    let _ = std::process::Command::new("update-desktop-database").arg(&apps).status();
    settle(1500);

    let bar = &w.path_bar;
    let shows = |s: &str| w.path_stack.visible_child_name().as_deref() == Some(s);
    act(&w.window, "win.location", None);
    settle(400);
    assert!(shows("entry") && bar.entry.text() == "~" && bar.popover.is_visible());
    // below the path, also when it opens before the entry was ever drawn
    let below = || {
        let at = w.path_stack.compute_bounds(&w.window).unwrap();
        let list = bar.popover.compute_bounds(&bar.popover).unwrap();
        let popup = bar.popover.surface().and_downcast::<gdk::Popup>().unwrap();
        let (dx, dy) = w.window.surface_transform();
        let (x, y) = (popup.position_x() as f64 + bar.popover.surface_transform().0, popup.position_y() as f64 + bar.popover.surface_transform().1);
        let (ax, ay) = (at.x() as f64 + dx, (at.y() + at.height()) as f64 + dy);
        assert!((x - ax).abs() < 8.0 && (y - ay).abs() < 12.0 && (list.width() - at.width()).abs() < 8.0, "list at {x},{y} {list:?}, path at {ax},{ay} {at:?}");
    };
    below();
    // this folder in an app
    assert!(bar.titles().iter().any(|t| t == "Open in Zcode") && bar.titles().iter().any(|t| t == "Open in Zterm"), "{:?}", bar.titles());
    let type_in = |t: &str| {
        bar.entry.set_text(t);
        settle(300);
        bar.titles()
    };
    assert_eq!(type_in("~/Doc")[0], "Documents");
    assert_eq!(type_in("notes")[..2], ["notes 2.txt", "notes 10.txt"]);
    // a place and a folder are the same thing here: once
    let t = type_in("do");
    assert_eq!(t.iter().filter(|t| *t == "Documents").count(), 1, "{t:?}");
    shot(&w.window, "typing");
    shot(&bar.popover, "typing-list");
    // the best one with Enter
    bar.entry.emit_activate();
    settle(400);
    assert!(shows("buttons") && w.place() == Place::Folder(home.join("Documents")) && !bar.popover.is_visible());
    // an app by its name, for the folder you are in, and for another
    for (text, app) in [("zco", "Open in Zcode"), ("~/Music zt", "Open in Zterm")] {
        act(&w.window, "win.location", None);
        assert_eq!(type_in(text), [app]);
        bar.list.row_at_index(0).unwrap().emit_activate();
        settle(500);
    }
    let got = read(&out);
    let lines: Vec<&str> = got.lines().collect();
    assert!(lines.len() == 2 && lines[0].ends_with(&format!("code {}", home.join("Documents").display())) && lines[1].trim() == home.join("Music").display().to_string(), "{lines:?}");
    // nothing like it
    act(&w.window, "win.location", None);
    assert!(type_in("/no/such/place").is_empty() && !bar.popover.is_visible());
    bar.entry.emit_activate();
    settle(300);
    assert!(bar.entry.has_css_class("error") && shows("entry"));
    // a file is shown in its folder
    type_in("~/sunset.png");
    bar.entry.emit_activate();
    settle(500);
    assert_eq!(w.selected(), [home.join("sunset.png")]);
    std::fs::remove_file(out).unwrap();
    std::fs::remove_dir(home.join("Videos")).unwrap();
    std::fs::remove_dir_all(apps).unwrap();
}

/// A server, from the dialog to the files on it. With rclone only.
fn servers(w: &Rc<Window>, home: &Path) {
    if !splash_files::remote::is_installed() {
        return println!("no rclone: servers are not tested");
    }
    let far = home.join(".far");
    std::fs::create_dir_all(far.join("Films")).unwrap();
    std::fs::write(far.join("far.txt"), "far").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut server = std::process::Command::new("rclone").args(["serve", "sftp", "--config", "/dev/null", "--user", "me", "--pass", "secret", "--dir-cache-time", "0s", "--vfs-cache-mode", "writes", "--addr", &format!("127.0.0.1:{port}")]).arg(&far).stderr(std::process::Stdio::null()).spawn().unwrap();
    w.refresh_sidebar();
    settle(400);
    let dialog = || w.window.visible_dialog().expect("a dialog");
    // accounts are Settings' work: they come and go by themselves
    assert!(side(w, "Add an Account…").is_none());
    let conf = splash_files::remote::file();
    std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
    let account = |on: &str| std::fs::write(&conf, format!("[Dropbox]\ntype = dropbox\n{on}")).unwrap();
    account("");
    settle(1200);
    assert!(side(w, "Dropbox").is_some());
    shot(&w.window, "cloud");
    account("splash_files = false\n");
    settle(1200);
    assert!(side(w, "Dropbox").is_none() && splash_files::remote::list().len() == 1);
    std::fs::remove_file(&conf).unwrap();
    settle(1200);
    side(w, "Add a Server…").unwrap().emit_activate();
    settle(500);
    shot(&w.window, "servers");
    dialog().force_close();
    settle(500);

    // from the path bar
    act(&w.window, "win.location", None);
    w.path_bar.entry.set_text(&format!("ssh://me@127.0.0.1:{port}"));
    settle(300);
    assert_eq!(w.path_bar.titles(), ["Connect to 127.0.0.1"]);
    w.path_bar.entry.emit_activate();
    settle(600);
    let field = |title: &str| find::<adw::PreferencesRow>(dialog().upcast_ref(), &|r| r.title() == title).unwrap().downcast::<adw::EntryRow>().unwrap();
    assert_eq!((field("Address").text().as_str(), field("User Name").text().as_str(), field("Port").text()), ("127.0.0.1", "me", port.to_string().into()));
    let connect = || find::<gtk::Button>(dialog().upcast_ref(), &|b| b.label().as_deref() == Some("_Connect")).unwrap().emit_clicked();
    let wait = |name: &str, what: &dyn Fn() -> bool| {
        let there = (0..150).any(|_| {
            settle(100);
            what()
        });
        assert!(there, "not {name}; {:?}, dialog {:?}, there: {:?}", w.window.title(), w.window.visible_dialog(), std::process::Command::new("find").arg(&far).output());
    };
    field("Password").set_text("wrong");
    connect();
    let problem = || find::<gtk::Label>(dialog().upcast_ref(), &|l| l.has_css_class("error") && l.is_visible() && !l.label().is_empty()).map(|l| l.label().to_string());
    wait("refused", &|| problem().is_some());
    settle(400);
    assert_eq!(problem().unwrap(), "The user name, the password or the key was not accepted.");
    shot(&w.window, "server");
    field("Password").set_text("secret");
    connect();
    wait("opened", &|| w.window.title().as_deref() == Some("me@127.0.0.1"));
    settle(700);
    assert_eq!(names(w), ["Films", "far.txt"]);
    assert!(w.window.visible_dialog().is_none());
    let row = side(w, "me@127.0.0.1").unwrap();
    assert!(row.is_selected());
    shot(&w.window, "remote");
    // no trash there: it asks
    pick(w, &["far.txt"]);
    act(&w.window, "win.trash", None);
    settle(600);
    answer(w, None, "yes");
    wait("deleted", &|| !far.join("far.txt").exists());
    // copying to it
    let (x, from, to) = (w.clone(), home.join("notes 2.txt"), splash_files::remote::list()[0].path().join("Films"));
    start(async move { x.transfer(vec![from], to, false).await });
    wait("sent", &|| read(&far.join("Films/notes 2.txt")) == "two");
    // away with it
    let r = splash_files::remote::list().remove(0);
    let (x, q) = (w.clone(), r.clone());
    start(async move { x.remove_remote(q).await });
    shot(&w.window, "remove");
    answer(w, None, "yes");
    wait("removed", &|| splash_files::remote::list().is_empty());
    settle(400);
    assert!(!r.is_mounted() && side(w, "me@127.0.0.1").is_none() && w.place() == Place::Folder(home.into()));
    server.kill().unwrap();
    server.wait().unwrap();
    std::fs::remove_dir_all(far).unwrap();
    // the rclone in the background would stay
    let socket = glib::user_runtime_dir().join("splash-files-rclone/socket");
    let _ = std::process::Command::new("pkill").args(["-f", &format!("rcd.*{}", socket.display())]).status();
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

fn all<T: IsA<gtk::Widget>>(w: &gtk::Widget) -> Vec<T> {
    let mut found: Vec<T> = w.downcast_ref::<T>().cloned().into_iter().collect();
    let mut c = w.first_child();
    while let Some(x) = c {
        found.extend(all::<T>(&x));
        c = x.next_sibling();
    }
    found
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

/// Each kind gets a small picture; what took long is kept.
fn pictures(home: &Path) {
    let dir = home.join(".pictures");
    std::fs::create_dir_all(&dir).unwrap();
    let make = |name: &str, args: &str| {
        let p = dir.join(name);
        assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i"]).args(args.split(' ')).arg(&p).status().unwrap().success());
        p
    };
    let thumbs: Rc<splash_files::items::Thumbnails> = Rc::default();
    let shows = |p: &Path| {
        let i = gio::File::for_path(p).query_info(splash_files::items::ATTRIBUTES, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).unwrap();
        i.set_attribute_object("standard::file", &gio::File::for_path(p));
        let image = gtk::Image::new();
        thumbs.show(&i, &image);
        (0..200).any(|_| {
            settle(50);
            image.has_css_class("thumbnail")
        }).then(|| image.paintable().unwrap()).map(|t| (t.intrinsic_width(), t.intrinsic_height()))
    };
    let kept = || std::fs::read_dir(home.join(".cache/thumbnails/large")).map_or(0, |d| d.count());
    assert_eq!(shows(&make("photo.jpg", "testsrc2=s=640x360 -frames:v 1")), Some((256, 144)));
    assert_eq!(kept(), 0);
    // shorter and longer than where the still is from
    let film = make("short: 1%d.mkv", "testsrc2=s=640x360:d=2 -c:v mpeg4");
    assert_eq!(shows(&film), Some((256, 144)));
    assert_eq!(shows(&make("tall.mp4", "testsrc2=s=180x320:r=5:d=30 -c:v mpeg4")), Some((144, 256)));
    assert_eq!(kept(), 2);
    // WebP, still and moving: ffmpeg cannot write it, so one pixel by hand
    let chunk = |name: &[u8], data: &[u8]| [name, &(data.len() as u32).to_le_bytes(), data, &[0][..data.len() % 2]].concat();
    let webp = |name: &str, chunks: &[Vec<u8>]| {
        let p = dir.join(name);
        std::fs::write(&p, chunk(b"RIFF", &[b"WEBP".to_vec(), chunks.concat()].concat())).unwrap();
        p
    };
    let pixel = chunk(b"VP8L", b"\x2f\0\0\0\x10\x07\x10\x11\x11\x88\x88\xfe\x07");
    // place 0,0 and size 1x1 (both less one), 100 ms
    let frame = chunk(b"ANMF", &[&[0; 12][..], &[100, 0, 0, 0], &pixel].concat());
    let moving = [chunk(b"VP8X", &[0x12, 0, 0, 0, 0, 0, 0, 0, 0, 0]), chunk(b"ANIM", &[0; 6]), frame.clone(), frame];
    assert_eq!(shows(&webp("still.webp", &[pixel])), Some((256, 256)));
    assert_eq!(shows(&webp("moving.webp", &moving)), Some((256, 256)));
    assert_eq!(kept(), 4);
    // from what was kept, by a window that comes later
    let time = std::os::unix::fs::MetadataExt::mtime(&film.metadata().unwrap());
    assert!(splash_files::thumbs::load(&film, false, time).unwrap().option("tEXt::Thumb::URI").is_some());
    // the edges of a film: dark, with light holes, at both sides the same, and not in what is kept
    let row = |film_edges: bool, y: usize| {
        let b = splash_files::thumbs::load(&film, film_edges, time).unwrap();
        let (n, stride, w) = (b.n_channels() as usize, b.rowstride() as usize, b.width() as usize);
        let line = b.read_pixel_bytes()[y * stride..][..w * n].to_vec();
        line.chunks(n).map(|p| p[..3].to_vec()).collect::<Vec<_>>()
    };
    let (between, hole) = (row(true, 0), row(true, 12));
    assert_eq!((&between[12], &between[243], &hole[12], &hole[243]), (&vec![26; 3], &vec![26; 3], &vec![232; 3], &vec![232; 3]));
    assert_eq!(between[40..200], row(false, 0)[40..200]);
    assert_ne!(between[12], row(false, 0)[12]);
    let broken = dir.join("broken.mp4");
    std::fs::write(&broken, "no film").unwrap();
    assert!(splash_files::thumbs::load(&broken, true, 1).is_none());
    assert_eq!(kept(), 4);
}
