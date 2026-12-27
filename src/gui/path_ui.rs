//! Typing in the path bar, with what fits below it.

use super::{Place, Window};
use crate::remote;
use crate::suggest::{self, Act, Suggestion};
use crate::{dialogs, places};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub struct PathBar {
    pub entry: gtk::Entry,
    pub popover: gtk::Popover,
    pub list: gtk::ListBox,
    scroll: gtk::ScrolledWindow,
    shown: RefCell<Vec<Suggestion>>,
    /// which text the answer is for
    asked: Cell<u32>,
    /// we fill it in ourselves
    quiet: Cell<bool>,
}

impl PathBar {
    /// `around` is what the entry is in: the list hangs below that, as the entry
    /// has no place yet at the moment it is shown. Not a stack: that never gets
    /// done with being closed when it has a child that is no page.
    pub fn new(around: &adw::Bin) -> PathBar {
        let entry = gtk::Entry::builder().hexpand(true).max_width_chars(56).placeholder_text("A folder, an app or a server").build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).can_focus(false).css_classes(["suggestions"]).build();
        // it never takes the keyboard: you go on typing
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(420).can_focus(false).child(&list).build();
        let popover = gtk::Popover::builder().autohide(false).has_arrow(false).can_focus(false).position(gtk::PositionType::Bottom).child(&scroll).css_classes(["suggestions"]).build();
        popover.set_parent(around);
        let p = popover.clone();
        around.connect_destroy(move |_| p.unparent());
        PathBar { entry, popover, list, scroll, shown: RefCell::default(), asked: Cell::default(), quiet: Cell::default() }
    }

    fn set_text(&self, text: &str) {
        self.quiet.set(true);
        self.entry.set_text(text);
        self.entry.set_position(-1);
        self.quiet.set(false);
    }

    fn selected(&self) -> Option<Suggestion> {
        self.shown.borrow().get(self.list.selected_row()?.index() as usize).cloned()
    }

    /// The titles, for the tests.
    pub fn titles(&self) -> Vec<String> {
        self.shown.borrow().iter().map(|s| s.title.clone()).collect()
    }

    fn step(&self, down: bool) {
        let n = self.shown.borrow().len() as i32;
        let at = self.list.selected_row().map_or(-1, |r| r.index());
        // past the end is the text itself
        let to = (at + 1 + if down { 1 } else { n }) % (n + 1) - 1;
        let row = self.list.row_at_index(to);
        self.list.select_row(row.as_ref());
        // the list has no focus that would scroll it along
        if let (Some(b), Some(a)) = (row.and_then(|r| r.compute_bounds(&self.list)), self.list.adjustment()) {
            a.clamp_page(b.y() as f64, (b.y() + b.height()) as f64);
        }
    }
}

impl Window {
    pub(super) fn wire_path(self: &Rc<Self>, background: &gtk::ScrolledWindow) {
        let bar = &self.path_bar;
        let weak = Rc::downgrade(self);
        bar.entry.connect_changed(move |e| {
            e.remove_css_class("error");
            if let Some(w) = weak.upgrade().filter(|w| !w.path_bar.quiet.get()) {
                w.suggest();
            }
        });
        let weak = Rc::downgrade(self);
        bar.entry.connect_activate(move |_| {
            if let Some(w) = weak.upgrade() {
                w.path_entered();
            }
        });
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            if let Some(w) = weak.upgrade() {
                w.close_path();
            }
        });
        bar.entry.add_controller(focus);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| weak.upgrade().map_or(glib::Propagation::Proceed, |w| w.path_key(key, state)));
        bar.entry.add_controller(keys);
        let weak: Weak<Window> = Rc::downgrade(self);
        bar.list.connect_row_activated(move |_, row| {
            let Some(w) = weak.upgrade() else { return };
            let s = w.path_bar.shown.borrow().get(row.index() as usize).cloned();
            if let Some(s) = s {
                w.act(s.act);
            }
        });
        // the list goes along with a window that changes size
        let weak = Rc::downgrade(self);
        self.window.connect_realize(move |w| {
            let weak = weak.clone();
            w.surface().into_iter().for_each(|s| {
                let weak = weak.clone();
                s.connect_layout(move |_, _, _| {
                    let weak = weak.clone();
                    // this comes before the widgets have their new places
                    glib::idle_add_local_once(move || {
                        if let Some(w) = weak.upgrade().filter(|w| w.path_bar.popover.is_visible()) {
                            w.place_suggestions();
                        }
                    });
                });
            });
        });
        // the room beside the path
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, n, _, _| {
            if let Some(w) = weak.upgrade().filter(|_| n == 1) {
                w.type_path();
            }
        });
        background.add_controller(click);
    }

    pub fn type_path(self: &Rc<Self>) {
        let text = self.folder().map(|f| suggest::short(&f)).unwrap_or_default();
        self.path_bar.set_text(&text);
        self.path_stack.set_visible_child_name("entry");
        self.path_bar.entry.grab_focus();
        self.path_bar.entry.select_region(0, -1);
        self.suggest();
    }

    pub fn close_path(&self) {
        // an answer that is still coming is late
        self.path_bar.asked.set(self.path_bar.asked.get().wrapping_add(1));
        self.path_bar.popover.popdown();
        self.path_stack.set_visible_child_name("buttons");
    }

    fn path_key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let bar = &self.path_bar;
        let plain = !state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
        match key {
            gdk::Key::Down | gdk::Key::Up if plain && bar.popover.is_visible() => bar.step(key == gdk::Key::Down),
            gdk::Key::Tab if plain => {
                // the chosen one, or the first that has a text
                let text = bar.selected().and_then(|s| s.text).or_else(|| bar.shown.borrow().iter().find_map(|s| s.text.clone()));
                if let Some(t) = text.filter(|_| bar.popover.is_visible()) {
                    bar.set_text(&t);
                    self.suggest();
                }
            }
            gdk::Key::Escape => {
                self.close_path();
                self.focus_files();
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn focus_files(&self) {
        let view: &gtk::Widget = if self.views.visible_child_name().as_deref() == Some("list") { self.columns.upcast_ref() } else { self.grid.upcast_ref() };
        view.grab_focus();
    }

    /// Look for what fits the text, and show it.
    fn suggest(self: &Rc<Self>) {
        let bar = &self.path_bar;
        let n = bar.asked.get().wrapping_add(1);
        bar.asked.set(n);
        let (text, here, hidden) = (bar.entry.text().to_string(), self.folder(), self.hidden.get());
        self.spawn(|w| async move {
            let t = text.clone();
            // a folder on a server can take its time
            let Ok((found, at, remotes)) = gio::spawn_blocking(move || {
                let remotes = super::remotes_ui::shown();
                (suggest::complete(&t, here.as_deref(), hidden, 6), suggest::split(&t, here.as_deref()), remotes)
            })
            .await
            else {
                return;
            };
            if w.path_bar.asked.get() != n {
                return;
            }
            let mut known: Vec<(String, String, std::path::PathBuf)> = places::folders().into_iter().map(|(i, n, p)| (i.into(), n, p)).collect();
            known.extend(w.bookmarks.list().into_iter().map(|(n, p)| ("folder-symbolic".into(), n, p)));
            // an app is no answer to "which file?"
            let apps = w.chooser.borrow().is_none();
            let all = suggest::all(&text, &found, &at, &known, &remotes, apps);
            w.show_suggestions(all);
        });
    }

    /// As wide as the path bar, and right below it.
    fn place_suggestions(&self) {
        self.path_bar.popover.set_width_request(self.path_stack.width().max(300));
        self.path_bar.popover.present();
    }

    fn show_suggestions(self: &Rc<Self>, all: Vec<Suggestion>) {
        let bar = &self.path_bar;
        // away before the rows it is about go
        bar.list.unselect_all();
        bar.list.remove_all();
        for s in &all {
            let b = gtk::Box::builder().spacing(10).build();
            b.append(&gtk::Image::builder().gicon(&s.icon).pixel_size(20).build());
            b.append(&gtk::Label::builder().label(&s.title).ellipsize(gtk::pango::EllipsizeMode::Middle).xalign(0.0).build());
            b.append(&gtk::Label::builder().label(&s.about).ellipsize(gtk::pango::EllipsizeMode::Start).xalign(1.0).hexpand(true).css_classes(["dim-label", "caption"]).build());
            bar.list.append(&gtk::ListBoxRow::builder().child(&b).can_focus(false).build());
        }
        // room for a scrollbar makes a short list too high
        bar.scroll.set_vscrollbar_policy(if all.len() > 10 { gtk::PolicyType::Automatic } else { gtk::PolicyType::Never });
        let any = !all.is_empty();
        bar.shown.replace(all);
        if any && self.path_stack.visible_child_name().as_deref() == Some("entry") {
            bar.popover.popup();
            self.place_suggestions();
        } else {
            bar.popover.popdown();
        }
    }

    /// Enter: the chosen line, the path, or the best that fits.
    fn path_entered(self: &Rc<Self>) {
        if let Some(s) = self.path_bar.selected() {
            return self.act(s.act);
        }
        let text = self.path_bar.entry.text().trim().to_string();
        if text.is_empty() {
            return self.close_path();
        }
        let here = self.folder();
        self.spawn(|w| async move {
            let hidden = w.hidden.get();
            let t = text.clone();
            let Ok((p, there, folder, found)) = gio::spawn_blocking(move || {
                let p = suggest::path(&t, here.as_deref());
                (p.clone(), p.exists(), p.is_dir(), suggest::complete(&t, here.as_deref(), hidden, 1))
            })
            .await
            else {
                return;
            };
            if folder {
                w.act(Act::Go(p));
            } else if there {
                w.act(Act::Reveal(p));
            } else {
                // what the list says now can still be about an older text
                let best = w.path_bar.shown.borrow().first().cloned().map(|s| s.act);
                let fresh = found.first().map(|f| if f.folder { Act::Go(f.path.clone()) } else { Act::Reveal(f.path.clone()) });
                let address = remote::Address::parse(&text).is_some();
                match if address { best } else { fresh.or(best) } {
                    Some(a) => w.act(a),
                    None => w.path_bar.entry.add_css_class("error"),
                }
            }
        });
    }

    fn act(self: &Rc<Self>, a: Act) {
        self.close_path();
        match a {
            Act::Go(p) => self.visit(p),
            Act::Reveal(p) => self.reveal(&p),
            Act::OpenIn(app, p) => suggest::open_in(&app, &p, &self.window),
            Act::Remote(r) => self.open_remote(r, None),
            Act::Connect(a) => {
                if remote::is_installed() {
                    self.add_server(Some(a));
                } else {
                    dialogs::failed(&self.window, "No Servers", &["rclone, which reaches them, is not installed.".into()]);
                }
            }
        }
        if self.window.visible_dialog().is_none() {
            self.focus_files();
        }
    }

    /// A folder that may still have to be made or connected.
    pub fn visit(self: &Rc<Self>, p: std::path::PathBuf) {
        if let Some(r) = remote::is_remote(&p).then(|| remote::of(&p)).flatten() {
            return self.open_remote(r, Some(p));
        }
        if !p.exists() && places::folders().iter().any(|f| f.2 == p) {
            if let Err(e) = std::fs::create_dir_all(&p) {
                return dialogs::failed(&self.window, "The Folder Was Not Made", &[crate::ops::explain(&e)]);
            }
        }
        self.go(Place::Folder(p));
    }
}
