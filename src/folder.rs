//! The contents of a folder, kept up to date. GtkDirectoryList would do, but
//! it stops following when a file is gone again before it could look at it -
//! and every download starts with such a file.

use crate::items;
use gtk::{gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

pub struct Folder {
    pub store: gio::ListStore,
    path: PathBuf,
    loading: Cell<bool>,
    error: RefCell<Option<glib::Error>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    /// changed, to look at together
    changed: RefCell<HashSet<PathBuf>>,
    update: Box<dyn Fn()>,
}

impl Folder {
    /// `update` is called when loading is done and after changes.
    pub fn open(path: &Path, update: impl Fn() + 'static) -> Rc<Folder> {
        let f = Rc::new(Folder { store: gio::ListStore::new::<gio::FileInfo>(), path: path.into(), loading: Cell::new(true), error: RefCell::default(), monitor: RefCell::default(), changed: RefCell::default(), update: Box::new(update) });
        // first watch, then read: nothing falls in between
        if let Ok(m) = gio::File::for_path(path).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            let weak = Rc::downgrade(&f);
            m.connect_changed(move |_, a, b, _| {
                if let Some(f) = weak.upgrade() {
                    f.touch([Some(a), b].into_iter().flatten().filter_map(|x| x.path()));
                }
            });
            f.monitor.replace(Some(m));
        }
        let weak = Rc::downgrade(&f);
        let (dir, attributes) = (gio::File::for_path(path), items::attributes(path));
        glib::spawn_future_local(async move {
            let r = async {
                let e = dir.enumerate_children_future(attributes, gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await?;
                loop {
                    let some = e.next_files_future(400, glib::Priority::DEFAULT).await?;
                    let Some(f) = weak.upgrade().filter(|_| !some.is_empty()) else { return Ok(()) };
                    for i in &some {
                        i.set_attribute_object("standard::file", &dir.child(i.name()));
                    }
                    f.store.extend_from_slice(&some);
                }
            }
            .await;
            if let Some(f) = weak.upgrade() {
                f.loading.set(false);
                f.error.replace(r.err());
                (f.update)();
                f.look();
            }
        });
        f
    }

    pub fn is_loading(&self) -> bool {
        self.loading.get()
    }

    pub fn error(&self) -> Option<glib::Error> {
        self.error.borrow().clone()
    }

    fn touch(self: &Rc<Self>, paths: impl Iterator<Item = PathBuf>) {
        let mut c = self.changed.borrow_mut();
        let waiting = !c.is_empty();
        c.extend(paths);
        if !waiting && !c.is_empty() {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(80), move || {
                if let Some(f) = weak.upgrade() {
                    f.look();
                }
            });
        }
    }

    /// See what became of the changed files.
    fn look(&self) {
        // loading calls this again at its end
        if self.loading.get() {
            return;
        }
        let changed = self.changed.take();
        if changed.is_empty() {
            return;
        }
        if changed.contains(&self.path) && !self.path.is_dir() {
            self.store.remove_all();
            self.error.replace(Some(glib::Error::new(gio::IOErrorEnum::NotFound, "gone")));
        }
        for p in changed.iter().filter(|p| p.parent() == Some(&self.path)) {
            let at = (0..self.store.n_items()).find(|i| self.store.item(*i).and_downcast::<gio::FileInfo>().and_then(|i| items::path(&i)).as_ref() == Some(p));
            match (items::info(p), at) {
                (Some(i), Some(at)) => self.store.splice(at, 1, &[i]),
                (Some(i), None) => self.store.append(&i),
                (None, Some(at)) => self.store.remove(at),
                (None, None) => {}
            }
        }
        (self.update)();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if let Some(m) = self.monitor.take() {
            m.cancel();
        }
    }
}
