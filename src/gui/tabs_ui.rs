//! Tabs. The window has one view; a tab is what that view goes back to: a
//! place, the way there, the search, the selection. The pages of the tab view
//! are empty and lie behind the files. A page keeps its own state, so it
//! takes it along when it is dragged to another window.

use super::{Place, Window};
use crate::folder::Folder;
use crate::{places, ui};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

pub struct State {
    place: Place,
    back: Vec<Place>,
    forward: Vec<Place>,
    search: Option<String>,
    selected: Vec<PathBuf>,
    scroll: f64,
    /// still followed, for the window that opened it
    open: Option<(Weak<Window>, Rc<Folder>)>,
}

impl State {
    fn new(place: Place) -> State {
        State { place, back: Vec::new(), forward: Vec::new(), search: None, selected: Vec::new(), scroll: 0.0, open: None }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Tab {
        /// None while it is on display: the window has it
        pub state: RefCell<Option<State>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tab {
        const NAME: &'static str = "SplashFilesTab";
        type Type = super::Tab;
        type ParentType = adw::Bin;
    }
    impl ObjectImpl for Tab {}
    impl WidgetImpl for Tab {}
    impl BinImpl for Tab {}
}

glib::wrapper! {
    pub struct Tab(ObjectSubclass<imp::Tab>) @extends adw::Bin, gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

fn state(page: &adw::TabPage) -> Option<Tab> {
    page.child().downcast().ok()
}

pub(super) fn title(place: &Place) -> String {
    match place {
        Place::Folder(p) if *p == glib::home_dir() => "Home".into(),
        Place::Folder(p) => places::name(p),
        Place::Trash => "Trash".into(),
    }
}

/// Titles are markup in the tooltip, and only there.
fn name(page: &adw::TabPage, place: &Place) {
    page.set_title(&title(place));
    let full = match place {
        Place::Folder(p) => p.display().to_string(),
        Place::Trash => "Trash".into(),
    };
    page.set_tooltip(&glib::markup_escape_text(&full));
}

/// The tab view and its bar.
pub(super) fn build() -> (adw::TabView, adw::TabBar) {
    let menu = gio::Menu::new();
    for section in [&[("Move to New _Window", "win.tab-window")][..], &[("Close _Other Tabs", "win.tab-close-others"), ("_Close Tab", "win.tab-close")]] {
        let m = gio::Menu::new();
        section.iter().for_each(|(l, a)| m.append(Some(l), Some(a)));
        menu.append_section(None, &m);
    }
    // our own keys, see tab_actions(): Ctrl+Home and the like are for the files
    let tabs = adw::TabView::builder().menu_model(&menu).shortcuts(adw::TabViewShortcuts::NONE).build();
    let bar = adw::TabBar::builder().view(&tabs).build();
    bar.setup_extra_drop_target(gdk::DragAction::COPY | gdk::DragAction::MOVE, &[gdk::FileList::static_type()]);
    (tabs, bar)
}

impl Window {
    pub(super) fn wire_tabs(self: &Rc<Self>, bar: &adw::TabBar) {
        let weak = Rc::downgrade(self);
        self.tabs.connect_selected_page_notify(move |_| {
            if let Some(w) = weak.upgrade() {
                w.tab_selected();
            }
        });
        let weak = Rc::downgrade(self);
        self.tabs.connect_create_window(move |_| {
            let new = Window::bare(&weak.upgrade()?.app);
            new.window.present();
            Some(new.tabs.clone())
        });
        let weak = Rc::downgrade(self);
        self.tabs.connect_setup_menu(move |_, page| {
            if let Some(w) = weak.upgrade() {
                // the menu's action comes after it is closed
                if page.is_some() {
                    w.tab_menu.replace(page.cloned());
                }
            }
        });
        // the last one was dragged away
        let weak = Rc::downgrade(self);
        self.tabs.connect_is_transferring_page_notify(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(w) = weak.upgrade().filter(|w| w.tabs.n_pages() == 0 && !w.tabs.is_transferring_page()) {
                    w.window.close();
                }
            });
        });
        // files dropped on a tab
        let weak = Rc::downgrade(self);
        bar.connect_extra_drag_drop(move |_, page, v| {
            let (Some(w), Ok(list)) = (weak.upgrade(), v.get::<gdk::FileList>()) else { return false };
            let files: Vec<PathBuf> = list.files().iter().filter_map(|f| f.path()).collect();
            match w.place_of(page) {
                Place::Folder(to) => w.dropped(files, to, true),
                Place::Trash => w.spawn(|w| async move { w.trash(files).await }),
            }
            true
        });
    }

    pub(super) fn tab_actions(self: &Rc<Self>) {
        let on = |name: &str, keys: &[&str], f: fn(&Rc<Window>)| {
            let weak = Rc::downgrade(self);
            ui::action(&self.app, &self.window, "win", name, keys, move || {
                if let Some(w) = weak.upgrade() {
                    f(&w);
                }
            });
        };
        on("new-tab", &["<Control>t"], |w| {
            w.open_tab(w.place(), true);
        });
        on("close-tab", &["<Control>w"], |w| match w.tabs.selected_page() {
            Some(p) if w.tabs.n_pages() > 1 => w.tabs.close_page(&p),
            _ => w.window.close(),
        });
        on("next-tab", &["<Control>Tab", "<Control>Page_Down"], |w| w.turn(1));
        on("previous-tab", &["<Control><Shift>Tab", "<Control><Shift>ISO_Left_Tab", "<Control>Page_Up"], |w| w.turn(-1));
        on("tab-right", &["<Control><Shift>Page_Down"], |w| {
            w.tabs.selected_page().iter().for_each(|p| {
                w.tabs.reorder_forward(p);
            })
        });
        on("tab-left", &["<Control><Shift>Page_Up"], |w| {
            w.tabs.selected_page().iter().for_each(|p| {
                w.tabs.reorder_backward(p);
            })
        });
        on("tab-close", &[], |w| {
            if let Some(p) = w.menu_tab() {
                w.tabs.close_page(&p);
            }
        });
        on("tab-close-others", &[], |w| {
            if let Some(p) = w.menu_tab() {
                w.tabs.close_other_pages(&p);
            }
        });
        on("tab-window", &[], |w| {
            if let Some(p) = w.menu_tab().filter(|_| w.tabs.n_pages() > 1) {
                let new = Window::bare(&w.app);
                w.tabs.transfer_page(&p, &new.tabs, 0);
                new.window.present();
            }
        });
        let nr = gio::SimpleAction::new("tab", Some(glib::VariantTy::INT32));
        let weak = Rc::downgrade(self);
        nr.connect_activate(move |_, n| {
            let (Some(w), Some(n)) = (weak.upgrade(), n.and_then(|n| n.get::<i32>())) else { return };
            // 9 is the last, as in a browser
            let at = if n == 9 { w.tabs.n_pages() - 1 } else { n - 1 };
            if (0..w.tabs.n_pages()).contains(&at) {
                w.tabs.set_selected_page(&w.tabs.nth_page(at));
            }
        });
        self.window.add_action(&nr);
        for n in 1..10 {
            self.app.set_accels_for_action(&format!("win.tab({n})"), &[&format!("<Alt>{n}")]);
        }
    }

    fn turn(&self, by: i32) {
        if let Some(p) = self.tabs.selected_page() {
            let n = self.tabs.n_pages();
            self.tabs.set_selected_page(&self.tabs.nth_page((self.tabs.page_position(&p) + by).rem_euclid(n)));
        }
    }

    /// The tab whose menu was opened; it may have gone.
    fn menu_tab(&self) -> Option<adw::TabPage> {
        let p = self.tab_menu.take()?;
        (0..self.tabs.n_pages()).any(|i| self.tabs.nth_page(i) == p).then_some(p)
    }

    /// A tab beside this one. A file chooser has no tabs.
    pub fn open_tab(self: &Rc<Self>, place: Place, front: bool) {
        if self.chooser.borrow().is_some() {
            return;
        }
        let child: Tab = glib::Object::new();
        child.imp().state.replace(Some(State::new(place.clone())));
        let page = self.tabs.add_page(&child, self.tabs.selected_page().as_ref());
        name(&page, &place);
        if front {
            self.tabs.set_selected_page(&page);
        }
    }

    /// The folders that are selected, in tabs behind this one.
    pub(super) fn open_tabs(self: &Rc<Self>) {
        for p in self.selected_folders() {
            self.open_tab(Place::Folder(p), false);
        }
    }

    pub fn place_of(&self, page: &adw::TabPage) -> Place {
        state(page).and_then(|t| t.imp().state.borrow().as_ref().map(|s| s.place.clone())).unwrap_or_else(|| self.place())
    }

    pub(super) fn name_tab(&self) {
        if let Some(p) = &*self.tab.borrow() {
            name(p, &self.place());
        }
    }

    /// Put away what is on display, and show the tab that was chosen.
    fn tab_selected(self: &Rc<Self>) {
        let new = self.tabs.selected_page();
        if *self.tab.borrow() == new {
            return;
        }
        if let Some(old) = self.tab.replace(new.clone()) {
            if let Some(t) = state(&old) {
                t.imp().state.replace(Some(State {
                    place: self.place(),
                    back: self.back.take(),
                    forward: self.forward.take(),
                    search: self.is_searching().then(|| self.search.text().into()),
                    selected: self.selected(),
                    scroll: self.scroll().map_or(0.0, |a| a.value()),
                    open: self.open.take().map(|f| (Rc::downgrade(self), f)),
                }));
            }
        }
        let Some(s) = new.as_ref().and_then(state).and_then(|t| t.imp().state.take()) else { return };
        self.back.replace(s.back);
        self.forward.replace(s.forward);
        // a folder tells the window that opened it what changes
        let open = s.open.filter(|(w, _)| std::ptr::eq(w.as_ptr(), Rc::as_ptr(self))).map(|(_, f)| f);
        let ready = open.as_ref().is_some_and(|f| !f.is_loading());
        self.show(s.place, open);
        if let Some(text) = s.search {
            self.search_bar.set_search_mode(true);
            self.search.set_text(&text);
            self.search.set_position(-1);
        } else if ready {
            for i in 0..self.selection.n_items() {
                let p = self.selection.item(i).and_downcast::<gio::FileInfo>().and_then(|i| crate::items::path(&i));
                if p.is_some_and(|p| s.selected.contains(&p)) {
                    self.selection.select_item(i, false);
                }
            }
            self.scroll_back(s.scroll);
        } else if !s.selected.is_empty() {
            self.want(s.selected);
        }
    }

    /// Of the view on display.
    fn scroll(&self) -> Option<gtk::Adjustment> {
        self.views.visible_child().and_downcast::<gtk::ScrolledWindow>().map(|s| s.vadjustment())
    }

    /// When the view has made room for it.
    fn scroll_back(self: &Rc<Self>, to: f64) {
        let (weak, tab, tries) = (Rc::downgrade(self), self.tab.borrow().clone(), std::cell::Cell::new(0));
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(w) = weak.upgrade().filter(|w| *w.tab.borrow() == tab) else { return glib::ControlFlow::Break };
            let Some(a) = w.scroll() else { return glib::ControlFlow::Break };
            a.set_value(to);
            tries.set(tries.get() + 1);
            if tries.get() < 3 || (a.value() < to && tries.get() < 20) { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
        });
    }

    /// A drive or server goes: no tab stays in it.
    pub(super) fn leave_below(self: &Rc<Self>, dir: &Path) {
        let home = Place::Folder(glib::home_dir());
        let below = |p: &Place| matches!(p, Place::Folder(p) if p.starts_with(dir));
        for page in (0..self.tabs.n_pages()).map(|i| self.tabs.nth_page(i)) {
            let Some(t) = state(&page) else { continue };
            let mut s = t.imp().state.borrow_mut();
            if s.as_ref().is_some_and(|s| below(&s.place)) {
                *s = Some(State::new(home.clone()));
                name(&page, &home);
            }
        }
        if below(&self.place()) {
            self.go(home);
        }
    }
}
