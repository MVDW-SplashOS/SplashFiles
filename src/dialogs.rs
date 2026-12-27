//! Questions, and the properties of a file.

use crate::items;
use crate::ops::{self, Taken};
use adw::prelude::*;
use gtk::{gio, glib};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

/// Two answers; true for `yes`.
pub async fn ask(parent: &impl IsA<gtk::Widget>, title: &str, text: &str, yes: &str) -> bool {
    let d = adw::AlertDialog::new(Some(title), Some(text));
    d.add_responses(&[("cancel", "_Cancel"), ("yes", yes)]);
    d.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
    d.set_close_response("cancel");
    d.choose_future(parent).await == "yes"
}

pub async fn ask_taken(parent: &impl IsA<gtk::Widget>, names: &[String], folder: &str) -> Option<Taken> {
    let (title, text) = match names {
        [one] => (format!("Replace “{one}”?"), format!("“{folder}” already has something with this name. Replacing a folder adds to it and replaces the files that are in both.")),
        many => (format!("{} Names Are Taken", many.len()), format!("“{folder}” already has {}. Replacing a folder adds to it and replaces the files that are in both.", names.iter().take(3).map(|n| format!("“{n}”")).collect::<Vec<_>>().join(", ") + if many.len() > 3 { " and more" } else { "" })),
    };
    let d = adw::AlertDialog::new(Some(&title), Some(&text));
    d.add_responses(&[("cancel", "_Cancel"), ("skip", "_Skip"), ("both", "Keep _Both"), ("replace", "_Replace")]);
    d.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("both"));
    d.set_close_response("cancel");
    match d.choose_future(parent).await.as_str() {
        "skip" => Some(Taken::Skip),
        "both" => Some(Taken::KeepBoth),
        "replace" => Some(Taken::Replace),
        _ => None,
    }
}

/// A name in `dir`, starting from `name`. `old`: what it is called now.
pub async fn ask_name(parent: &impl IsA<gtk::Widget>, title: &str, yes: &str, dir: &Path, name: &str, old: Option<&str>, folder: bool) -> Option<String> {
    let entry = gtk::Entry::builder().text(name).activates_default(true).build();
    let problem = gtk::Label::builder().wrap(true).css_classes(["error", "caption"]).build();
    let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    b.append(&entry);
    b.append(&problem);
    let d = adw::AlertDialog::new(Some(title), None);
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", "_Cancel"), ("yes", yes)]);
    d.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("yes"));
    d.set_close_response("cancel");
    let check = {
        let (d, dir, old) = (d.downgrade(), dir.to_path_buf(), old.map(String::from));
        move |e: &gtk::Entry| {
            let bad = ops::bad_name(&e.text(), &dir, old.as_deref());
            problem.set_label(bad.unwrap_or(""));
            problem.set_visible(bad.is_some_and(|b| !b.is_empty()));
            if let Some(d) = d.upgrade() {
                d.set_response_enabled("yes", bad.is_none());
            }
        }
    };
    check(&entry);
    entry.connect_changed(check);
    // the name, without the extension
    let stem = ops::split_name(name, folder).0.chars().count() as i32;
    let e = entry.clone();
    d.connect_map(move |_| {
        let e = e.clone();
        glib::idle_add_local_once(move || {
            e.grab_focus();
            e.select_region(0, stem);
        });
    });
    (d.choose_future(parent).await == "yes").then(|| entry.text().to_string())
}

pub fn failed(parent: &impl IsA<gtk::Widget>, title: &str, errors: &[String]) {
    let more = if errors.len() > 8 { format!("\nand {} more", errors.len() - 8) } else { String::new() };
    let d = adw::AlertDialog::new(Some(title), Some(&(errors.iter().take(8).cloned().collect::<Vec<_>>().join("\n") + &more)));
    d.add_response("ok", "_OK");
    d.present(Some(parent));
}

/// Open `files` with an app of choice.
pub fn open_with(parent: &impl IsA<gtk::Widget>, files: Vec<gio::File>, content_type: &str) {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).valign(gtk::Align::Start).build();
    list.add_css_class("boxed-list");
    let mut apps = gio::AppInfo::recommended_for_type(content_type);
    let good = apps.len();
    let mut others: Vec<gio::AppInfo> = gio::AppInfo::all().into_iter().filter(|a| a.should_show() && (a.supports_files() || a.supports_uris()) && !apps.iter().any(|b| b.equal(a))).collect();
    others.sort_by_key(|a| a.display_name().to_lowercase());
    apps.extend(others);
    for (i, a) in apps.iter().enumerate() {
        let row = adw::ActionRow::builder().title(glib::markup_escape_text(&a.display_name())).activatable(true).build();
        if i < good {
            row.set_subtitle("Recommended");
        }
        let image = gtk::Image::builder().pixel_size(32).build();
        match a.icon() {
            Some(icon) => image.set_from_gicon(&icon),
            None => image.set_icon_name(Some("application-x-executable")),
        }
        row.add_prefix(&image);
        list.append(&row);
    }
    let always = adw::SwitchRow::builder().title("Always Use for This File Type").subtitle(gio::content_type_get_description(content_type)).build();
    let group = adw::PreferencesGroup::new();
    group.add(&always);
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).margin_bottom(12).margin_start(12).margin_end(12).build();
    if apps.is_empty() {
        column.append(&adw::StatusPage::builder().icon_name("application-x-executable-symbolic").title("No Apps").description("No installed app can open files.").build());
    } else {
        column.append(&list);
        column.append(&group);
    }
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&column).build()));
    let d = adw::Dialog::builder().title("Open With").content_width(400).content_height(480).child(&view).build();
    let (dialog, kind) = (d.clone(), content_type.to_string());
    list.connect_row_activated(move |_, row| {
        let a = &apps[row.index() as usize];
        if always.is_active() {
            if let Err(e) = a.set_as_default_for_type(&kind) {
                glib::g_warning!("splash-files", "{e}");
            }
        }
        launch(a, &files, &dialog);
        dialog.close();
    });
    d.present(Some(parent));
}

pub fn launch(a: &gio::AppInfo, files: &[gio::File], w: &impl IsA<gtk::Widget>) {
    let context = WidgetExt::display(w).app_launch_context();
    let uris: Vec<glib::GString> = files.iter().map(|f| f.uri()).collect();
    let uris: Vec<&str> = uris.iter().map(|u| u.as_str()).collect();
    if let Err(e) = a.launch_uris(&uris, Some(&context)) {
        failed(w, "The App Did Not Start", &[e.message().to_string()]);
    }
}

/// What is known about a file or folder; permissions can be changed.
pub fn properties(parent: &impl IsA<gtk::Widget>, path: &Path, thumbs: &Rc<items::Thumbnails>) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Some(i) = items::info(path) else { return failed(parent, "No Properties", &["The file is not there any more".into()]) };
    let folder = items::is_dir(&i);
    let image = gtk::Image::builder().pixel_size(96).build();
    thumbs.show(&i, &image);
    let name = gtk::Label::builder().label(i.display_name()).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).css_classes(["title-2"]).build();
    let row = |title: &str, value: &str| {
        let r = adw::ActionRow::builder().title(title).subtitle(glib::markup_escape_text(value)).subtitle_selectable(true).build();
        r.add_css_class("property");
        r
    };
    let facts = adw::PreferencesGroup::new();
    facts.add(&row("Kind", &items::kind(&i)));
    let size = row("Size", &glib::format_size(i.size().max(0) as u64));
    facts.add(&size);
    if let Some(p) = path.parent() {
        facts.add(&row("In", &p.display().to_string()));
    }
    if let Ok(to) = std::fs::read_link(path) {
        facts.add(&row("Link To", &to.display().to_string()));
    }
    let time = glib::DateTime::from_unix_local(items::modified(&i)).and_then(|t| t.format("%-d %B %Y, %H:%M")).unwrap_or_default();
    facts.add(&row("Modified", &time));
    let stop = Arc::new(AtomicBool::new(false));
    if folder {
        size.set_subtitle("Counting…");
        let (p, s) = (path.to_path_buf(), stop.clone());
        glib::spawn_future_local(async move {
            if let Ok((bytes, n)) = gio::spawn_blocking(move || ops::measure(&p, &s)).await {
                size.set_subtitle(&format!("{} in {n} file{}", glib::format_size(bytes), if n == 1 { "" } else { "s" }));
            }
        });
        if let Ok(f) = gio::File::for_path(path).query_filesystem_info("filesystem::free,filesystem::size", gio::Cancellable::NONE) {
            facts.add(&row("Free Space", &format!("{} of {}", glib::format_size(f.attribute_uint64("filesystem::free")), glib::format_size(f.attribute_uint64("filesystem::size")))));
        }
    }

    // (servers and cloud storage cannot keep them, the search does not read those of folders)
    let tags = (!folder && path.exists() && !crate::remote::is_remote(path)).then(|| splash_tags::group(path, items::content_type(&i).is_some_and(|t| t.starts_with("image/") || t.starts_with("video/"))));

    let access = adw::PreferencesGroup::builder().title("Permissions").build();
    if let Ok(m) = path.metadata() {
        let mine = std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == m.uid());
        // read, write and (folders) enter go together for people
        const LEVELS: [&str; 3] = ["No Access", "Read Only", "Read and Write"];
        for (title, shift) in [("Owner", 6), ("Group", 3), ("Others", 0)] {
            let bits = m.mode() >> shift & 7;
            let now = if bits & 2 != 0 { 2 } else { (bits & 4 != 0) as u32 };
            let r = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(&LEVELS)).selected(now).sensitive(mine).build();
            let p = path.to_path_buf();
            r.connect_selected_notify(move |r| {
                let Ok(m) = p.metadata() else { return };
                let level = [0, 4, 6][r.selected().min(2) as usize] | if folder && r.selected() > 0 { 1 } else { m.mode() >> shift & 1 & (r.selected() > 0) as u32 };
                let mode = m.mode() & 0o7777 & !(7 << shift) | level << shift;
                if let Err(e) = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)) {
                    failed(r, "The Permissions Did Not Change", &[ops::explain(&e)]);
                }
            });
            access.add(&r);
        }
        if !folder {
            let r = adw::SwitchRow::builder().title("Can Be Run as a Program").active(m.mode() & 0o100 != 0).sensitive(mine).build();
            let p = path.to_path_buf();
            r.connect_active_notify(move |r| {
                let Ok(m) = p.metadata() else { return };
                // for those who can read it
                let run = (m.mode() & 0o444) >> 2;
                let mode = if r.is_active() { m.mode() & 0o7777 | run } else { m.mode() & 0o7777 & !0o111 };
                if let Err(e) = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)) {
                    failed(r, "The Permissions Did Not Change", &[ops::explain(&e)]);
                }
            });
            access.add(&r);
        }
    }
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_bottom(18).margin_start(12).margin_end(12).build();
    column.append(&image);
    column.append(&name);
    column.append(&facts);
    if let Some(t) = &tags {
        column.append(t);
    }
    column.append(&access);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).child(&column).build()));
    let d = adw::Dialog::builder().title("Properties").content_width(380).child(&view).build();
    d.connect_closed(move |_| stop.store(true, Relaxed));
    d.present(Some(parent));
}

pub fn archive_type(content_type: &str) -> bool {
    ["zip", "x-tar", "compressed-tar", "x-7z-compressed", "vnd.rar", "x-rar", "x-cpio", "x-cd-image", "x-xar", "x-lha", "vnd.ms-cab-compressed"].iter().any(|t| content_type.ends_with(t))
}

/// Unpack next to the archive; returns what came out. bsdtar keeps to the
/// folder: no absolute paths, no "..", no writing through links.
pub async fn extract(archive: PathBuf) -> Result<PathBuf, String> {
    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let dir = ops::free_name(&archive.with_file_name(ops::split_name(&name, false).0));
    std::fs::create_dir(&dir).map_err(|e| ops::explain(&e))?;
    if let Err(e) = bsdtar(&["-x".as_ref(), "-f".as_ref(), archive.as_os_str(), "-C".as_ref(), dir.as_os_str()]).await {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    // a single thing in it does not need the folder around it
    let inside: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    if let [one] = inside.as_slice() {
        let tmp = ops::free_name(&dir.with_file_name(format!(".{}.unpacked", std::process::id())));
        if std::fs::rename(one, &tmp).is_ok() && std::fs::remove_dir(&dir).is_ok() {
            let to = ops::free_name(&dir.with_file_name(one.file_name().unwrap_or_default()));
            return std::fs::rename(&tmp, &to).map(|_| to).map_err(|e| ops::explain(&e));
        }
    }
    Ok(dir)
}

/// Pack `names` of `dir` into `to`; its extension says how.
pub async fn compress(dir: PathBuf, names: Vec<std::ffi::OsString>, to: PathBuf) -> Result<PathBuf, String> {
    let file = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let part = to.with_file_name(format!(".{}.{file}", std::process::id()));
    // ./: a name can start with - or @, which mean something to bsdtar
    let names: Vec<std::ffi::OsString> = names.into_iter().map(|n| [std::ffi::OsStr::new("./"), &n].iter().copied().collect()).collect();
    let mut args: Vec<&std::ffi::OsStr> = vec!["-a".as_ref(), "-c".as_ref(), "-f".as_ref(), part.as_os_str(), "-C".as_ref(), dir.as_os_str()];
    args.extend(names.iter().map(|n| n.as_os_str()));
    let r = bsdtar(&args).await.and_then(|_| ops::rename(&part, &to).map_err(|e| ops::explain(&e)));
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    Ok(to)
}

async fn bsdtar(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    run(&[&["bsdtar".as_ref()], args].concat()).await.map(|_| ())
}

/// Run a program; its output, or the last line of its complaint.
pub async fn run(argv: &[&std::ffi::OsStr]) -> Result<Vec<u8>, String> {
    let missing = || format!("{} is not installed", argv[0].to_string_lossy());
    let p = gio::Subprocess::newv(argv, gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE).map_err(|_| missing())?;
    let (out, err) = p.communicate_future(None).await.map_err(|e| e.message().to_string())?;
    if p.is_successful() {
        return Ok(out.map(|b| b.to_vec()).unwrap_or_default());
    }
    let err = err.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    Err(err.trim().lines().last().unwrap_or("it failed").trim().to_string())
}
