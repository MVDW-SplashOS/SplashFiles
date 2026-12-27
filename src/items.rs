//! The files as the views show them: icons, thumbnails, order.

use crate::{newfile, remote};
use gtk::{gdk, gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const ATTRIBUTES: &str = "standard::name,standard::display-name,standard::type,standard::is-hidden,standard::is-symlink,standard::size,standard::icon,standard::content-type,time::modified,xattr::splashos.folder";

/// Of files far away: their kind by the name, without reading each of them.
const REMOTE: &str = "standard::name,standard::display-name,standard::type,standard::is-hidden,standard::is-symlink,standard::size,standard::fast-content-type,time::modified";

pub fn attributes(p: &Path) -> &'static str {
    if remote::is_remote(p) { REMOTE } else { ATTRIBUTES }
}

/// Larger pictures keep their plain icon.
const MAX_PICTURE: i64 = 60 << 20;

pub fn path(i: &gio::FileInfo) -> Option<PathBuf> {
    i.attribute_object("standard::file").and_downcast::<gio::File>()?.path()
}

pub fn is_dir(i: &gio::FileInfo) -> bool {
    i.file_type() == gio::FileType::Directory
}

/// A file outside a folder listing: out of the trash, or found.
pub fn info(p: &Path) -> Option<gio::FileInfo> {
    let f = gio::File::for_path(p);
    // what a broken link is, when there is nothing behind it
    let i = f
        .query_info(attributes(p), gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
        .or_else(|_| f.query_info(attributes(p), gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE))
        .ok()?;
    i.set_attribute_object("standard::file", &f);
    Some(i)
}

/// What kind of file it is, also of one without a byte in it.
pub fn content_type(i: &gio::FileInfo) -> Option<String> {
    newfile::content_type(i).or_else(|| i.attribute_string("standard::fast-content-type").map(Into::into))
}

pub fn modified(i: &gio::FileInfo) -> i64 {
    i.attribute_uint64("time::modified") as i64
}

pub fn kind(i: &gio::FileInfo) -> String {
    if is_dir(i) { "Folder".into() } else { content_type(i).map(|t| gio::content_type_get_description(&t).into()).unwrap_or_default() }
}

/// "Today 14:05", "12 Dec", "12 Dec 2024".
pub fn when(unix: i64) -> String {
    glib::DateTime::now_local().map(|now| when_at(unix, &now)).unwrap_or_default()
}

fn when_at(unix: i64, now: &glib::DateTime) -> String {
    let Ok(t) = glib::DateTime::from_unix_local(unix) else { return String::new() };
    let day = |t: &glib::DateTime| t.ymd();
    let f = match () {
        _ if day(&t) == day(now) => "Today %H:%M",
        // also on the first of January
        _ if now.add_days(-1).is_ok_and(|y| day(&y) == day(&t)) => "Yesterday %H:%M",
        _ if t.year() == now.year() => "%-d %b",
        _ => "%-d %b %Y",
    };
    t.format(f).map(Into::into).unwrap_or_default()
}

/// file2 before file10, upper and lower case together.
pub fn by_name(a: &gio::FileInfo, b: &gio::FileInfo) -> gtk::Ordering {
    thread_local! { static KEYS: RefCell<HashMap<glib::GString, glib::FilenameCollationKey>> = RefCell::default(); }
    KEYS.with_borrow_mut(|keys| {
        if keys.len() > 50_000 {
            keys.clear();
        }
        let (a, b) = (a.display_name(), b.display_name());
        for n in [&a, &b] {
            if !keys.contains_key(n) {
                keys.insert(n.clone(), glib::FilenameCollationKey::from(n.as_str()));
            }
        }
        keys[&a].cmp(&keys[&b]).then(a.cmp(&b)).into()
    })
}

/// Small pictures of pictures and videos, made two at a time.
#[derive(Default)]
pub struct Thumbnails {
    /// by path: the time of the file, and None when it has no picture
    done: RefCell<HashMap<PathBuf, (i64, Option<gdk::Texture>)>>,
    queue: RefCell<VecDeque<(PathBuf, bool, i64, glib::WeakRef<gtk::Image>)>>,
    running: Cell<u32>,
}

struct Pixels {
    data: Vec<u8>,
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
}

fn load(p: &Path, video: bool, time: i64) -> Option<Pixels> {
    let b = crate::thumbs::load(p, video, time)?;
    Some(Pixels { data: b.read_pixel_bytes().to_vec(), width: b.width(), height: b.height(), stride: b.rowstride() as usize, alpha: b.has_alpha() })
}

impl Thumbnails {
    /// The icon now, the picture when it is there. The image's name says
    /// which file it is for: views use their images again.
    pub fn show(self: &Rc<Self>, i: &gio::FileInfo, image: &gtk::Image) {
        // the icon GLib gives an empty file says nothing
        let known = i.has_attribute("standard::icon");
        let icon = if !known || (i.size() == 0 && !is_dir(i)) { content_type(i).map(|t| gio::content_type_get_icon(&t)) } else { i.icon() };
        let look = splash_folder::Look::of(i);
        match icon {
            // a color and an icon somebody gave it
            icon if !look.is_plain() => image.set_paintable(Some(&splash_folder::Folder::new(&look, icon, image))),
            Some(icon) => image.set_from_gicon(&icon),
            None => image.set_icon_name(Some("text-x-generic")),
        }
        image.remove_css_class("thumbnail");
        let Some(p) = path(i) else { return };
        image.set_widget_name(&p.to_string_lossy());
        let is = |kind: &str| content_type(i).is_some_and(|t| t.starts_with(kind));
        let video = is("video/");
        if is_dir(i) || i.size() == 0 || remote::is_remote(&p) || !(video || is("image/") && i.size() <= MAX_PICTURE) {
            return;
        }
        let time = modified(i);
        if let Some((_, t)) = self.done.borrow().get(&p).filter(|(at, _)| *at == time) {
            if let Some(t) = t {
                image.set_paintable(Some(t));
                image.add_css_class("thumbnail");
            }
            return;
        }
        self.queue.borrow_mut().push_back((p, video, time, image.downgrade()));
        self.next();
    }

    fn next(self: &Rc<Self>) {
        while self.running.get() < 2 {
            let Some((p, video, time, image)) = self.queue.borrow_mut().pop_front() else { return };
            // scrolled away before its turn
            if image.upgrade().is_none_or(|i| i.widget_name().as_str() != p.to_string_lossy()) {
                continue;
            }
            self.running.set(self.running.get() + 1);
            let this = self.clone();
            glib::spawn_future_local(async move {
                let q = p.clone();
                let pixels = gio::spawn_blocking(move || load(&q, video, time)).await.ok().flatten();
                let texture = pixels.map(|x| {
                    let f = if x.alpha { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
                    gdk::MemoryTexture::new(x.width, x.height, f, &glib::Bytes::from_owned(x.data), x.stride).upcast::<gdk::Texture>()
                });
                if let (Some(i), Some(t)) = (image.upgrade().filter(|i| i.widget_name().as_str() == p.to_string_lossy()), &texture) {
                    i.set_paintable(Some(t));
                    i.add_css_class("thumbnail");
                }
                let mut done = this.done.borrow_mut();
                if done.len() > 2000 {
                    done.clear();
                }
                done.insert(p, (time, texture));
                drop(done);
                this.running.set(this.running.get() - 1);
                this.next();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_in_words() {
        let at = |y, m, d| glib::DateTime::from_local(y, m, d, 12, 0, 0.0).unwrap();
        let say = |t: &glib::DateTime, now: &glib::DateTime| when_at(t.to_unix(), now);
        assert_eq!(say(&at(2026, 12, 25), &at(2026, 12, 25)), "Today 12:00");
        assert_eq!(say(&at(2026, 12, 24), &at(2026, 12, 25)), "Yesterday 12:00");
        // the first day of a year, after a common one and a leap year
        assert_eq!(say(&at(2026, 12, 31), &at(2027, 1, 1)), "Yesterday 12:00");
        assert_eq!(say(&at(2028, 12, 31), &at(2029, 1, 1)), "Yesterday 12:00");
        assert_ne!(say(&at(2026, 12, 30), &at(2027, 1, 1)), "Yesterday 12:00");
        assert!(say(&at(2026, 12, 23), &at(2026, 12, 25)).starts_with("23 "));
        assert!(say(&at(2025, 12, 25), &at(2026, 12, 25)).ends_with(" 2025"));
    }
}
