//! The window: places at the side, a folder, search results or the trash
//! beside them.

mod chooser_ui;
mod path_ui;
mod remotes_ui;
mod tabs_ui;

use crate::newfile::{self, New};
use crate::dialogs;
use crate::find;
use crate::folder::Folder;
use crate::items::{self, Thumbnails};
use crate::ops::{self, Progress, Report};
use crate::places::{self, Bookmarks};
use crate::remote::{self, Remote};
use crate::suggest;
use crate::trash;
use crate::{ui, APP_ID};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

pub fn startup(app: &adw::Application) {
    ui::style(&[splash_tags::STYLE, splash_folder::STYLE, include_str!("style.css")].concat());
    ui::about!(app, APP_ID, "Files");
    let a = app.clone();
    ui::action(app, app, "app", "quit", &["<Control>q"], move || a.windows().iter().for_each(|w| w.close()));
    app.set_accels_for_action("window.close", &["<Control><Shift>w"]);
}

pub fn activate(app: &adw::Application, files: &[gio::File]) {
    // trash:/// is the trash, for the icon on the desktop
    let trash = files.iter().any(|f| f.has_uri_scheme("trash"));
    let files: Vec<PathBuf> = files.iter().filter(|f| !f.has_uri_scheme("trash")).filter_map(|f| f.path()).collect();
    if trash {
        Window::new(app, Place::Trash).window.present();
    } else if files.is_empty() {
        Window::new(app, Place::Folder(glib::home_dir())).window.present();
    }
    for p in files {
        let w = if p.is_dir() {
            Window::new(app, Place::Folder(p))
        } else {
            // the file in its folder
            let w = Window::new(app, Place::Folder(p.parent().unwrap_or(Path::new("/")).into()));
            w.wanted.replace(vec![p]);
            w
        };
        w.window.present();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Folder(PathBuf),
    Trash,
}

/// What Undo does.
enum Undo {
    /// put back: (it was, it is)
    Moved(Vec<(PathBuf, PathBuf)>),
    Trashed(Vec<PathBuf>),
}

thread_local! {
    /// What was cut or copied here last: cut, paths.
    static CLIP: RefCell<Option<(bool, Vec<PathBuf>)>> = const { RefCell::new(None) };
}

const COPIED: &str = "x-special/gnome-copied-files";

pub struct Window {
    pub window: adw::ApplicationWindow,
    pub selection: gtk::MultiSelection,
    pub sidebar: gtk::ListBox,
    pub search: gtk::SearchEntry,
    pub pages: gtk::Stack,
    pub status: gtk::Label,
    app: adw::Application,
    views: gtk::Stack,
    grid: gtk::GridView,
    columns: gtk::ColumnView,
    filter: gtk::CustomFilter,
    filtered: gtk::FilterListModel,
    empty: adw::StatusPage,
    path: gtk::Box,
    pub path_stack: gtk::Stack,
    pub path_bar: path_ui::PathBar,
    pub tabs: adw::TabView,
    /// the one on display
    tab: RefCell<Option<adw::TabPage>>,
    /// the one whose menu was opened
    tab_menu: RefCell<Option<adw::TabPage>>,
    search_bar: gtk::SearchBar,
    trash_bar: gtk::ActionBar,
    split: adw::OverlaySplitView,
    jobs: gtk::Box,
    toasts: adw::ToastOverlay,
    thumbs: Rc<Thumbnails>,
    settings: RefCell<ui::Settings>,
    hidden: Rc<Cell<bool>>,
    place: RefCell<Place>,
    back: RefCell<Vec<Place>>,
    forward: RefCell<Vec<Place>>,
    /// to select when they show up
    wanted: RefCell<Vec<PathBuf>>,
    trashed: RefCell<Vec<trash::Item>>,
    /// the folder on display; not while searching or in the trash
    open: RefCell<Option<Rc<Folder>>>,
    undo: RefCell<Option<Undo>>,
    undo_toast: RefCell<Option<adw::Toast>>,
    targets: RefCell<Vec<Target>>,
    bookmarks: Bookmarks,
    searching: RefCell<Arc<AtomicBool>>,
    watches: RefCell<Vec<gio::FileMonitor>>,
    /// above the places: "Files", or what a chooser is for
    side_title: adw::WindowTitle,
    /// chooser mode: which files show
    shown: Rc<RefCell<chooser_ui::Shown>>,
    /// chooser mode: the request and its bar
    chooser: RefCell<Option<Rc<chooser_ui::State>>>,
    /// a server is being connected
    opening: Cell<bool>,
    /// the other computers of the SplashOS account, for "Send To"
    pub computers: Rc<RefCell<Vec<splash_link_client::Computer>>>,
    link: Rc<RefCell<Option<splash_link_client::Watch>>>,
}

const MESSAGES: &str = "splash-messages";

/// Is there an app that knows people and groups?
fn can_share() -> bool {
    glib::find_program_in_path(MESSAGES).is_some()
}

/// What a row of the sidebar leads to.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    Go(Place),
    Mount(String),
    Remote(Remote),
    AddServer,
}

/// New Folder and New File, with the templates there are now.
fn new_items(menu: &gio::Menu) {
    menu.remove_all();
    menu.append(Some("New _Folder…"), Some("win.new-folder"));
    menu.append_submenu(Some("New F_ile"), &newfile::menu("win.new", newfile::templates().as_deref()));
}

impl Window {
    pub fn new(app: &adw::Application, start: Place) -> Rc<Window> {
        let w = Window::bare(app);
        w.open_tab(start, true);
        w
    }

    /// Without a tab: one is on its way.
    fn bare(app: &adw::Application) -> Rc<Window> {
        let settings = ui::Settings::open("splash-files");
        let hidden = Rc::new(Cell::new(settings.bool("hidden", false)));

        // ---- the model: filter, order, selection ----
        let (h, shown) = (hidden.clone(), Rc::new(RefCell::new(chooser_ui::Shown::default())));
        let s = shown.clone();
        let filter = gtk::CustomFilter::new(move |o| {
            o.downcast_ref::<gio::FileInfo>().is_some_and(|i| (h.get() || !i.is_hidden()) && s.borrow().lets_through(i))
        });
        let filtered = gtk::FilterListModel::new(None::<gio::ListStore>, Some(filter.clone()));
        let folders = gtk::CustomSorter::new(|a, b| {
            let dir = |o: &glib::Object| o.downcast_ref::<gio::FileInfo>().is_some_and(items::is_dir);
            dir(b).cmp(&dir(a)).into()
        });
        let order = gtk::MultiSorter::new();
        order.append(folders);
        let sorted = gtk::SortListModel::new(Some(filtered.clone()), Some(order.clone()));
        let selection = gtk::MultiSelection::new(Some(sorted));

        let grid = gtk::GridView::builder().model(&selection).enable_rubberband(true).min_columns(1).max_columns(30).build();
        let columns = gtk::ColumnView::builder().model(&selection).enable_rubberband(true).show_column_separators(false).build();
        let views = gtk::Stack::new();
        for (v, n) in [(grid.upcast_ref::<gtk::Widget>(), "grid"), (columns.upcast_ref(), "list")] {
            views.add_named(&gtk::ScrolledWindow::builder().child(v).build(), Some(n));
        }

        // ---- around it ----
        let empty = adw::StatusPage::new();
        let pages = gtk::Stack::new();
        pages.add_named(&views, Some("files"));
        pages.add_named(&empty, Some("empty"));
        let status = gtk::Label::builder().halign(gtk::Align::End).valign(gtk::Align::End).css_classes(["status"]).visible(false).can_target(false).build();
        let overlay = gtk::Overlay::builder().child(&pages).build();
        overlay.add_overlay(&status);
        overlay.add_css_class("drop");
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&overlay));

        // the pages of the tabs are empty, and behind the files
        let (tabs, tab_bar) = tabs_ui::build();
        let stage = gtk::Overlay::builder().child(&tabs).build();
        stage.add_overlay(&toasts);
        stage.set_measure_overlay(&toasts, true);

        let header = adw::HeaderBar::new();
        let side_button = gtk::ToggleButton::builder().icon_name("sidebar-show-symbolic").tooltip_text("Places").visible(false).build();
        header.pack_start(&side_button);
        let mut steps = Vec::new();
        for (icon, tip, action) in [("go-previous-symbolic", "Back", "win.back"), ("go-next-symbolic", "Forward", "win.forward")] {
            let b = ui::icon_button(icon, tip);
            b.set_action_name(Some(action));
            header.pack_start(&b);
            steps.push(b);
        }
        let path = gtk::Box::builder().spacing(0).css_classes(["path"]).build();
        let path_scroll = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&path).hexpand(true).build();
        // the end is what matters
        path_scroll.hadjustment().connect_changed(|a| a.set_value(a.upper()));
        let path_stack = gtk::Stack::new();
        let path_around = adw::Bin::builder().child(&path_stack).build();
        let path_bar = path_ui::PathBar::new(&path_around);
        path_stack.add_named(&path_scroll, Some("buttons"));
        path_stack.add_named(&path_bar.entry, Some("entry"));
        header.set_title_widget(Some(&path_around));
        let menu = gio::Menu::new();
        let sort = gio::Menu::new();
        for (l, t) in [("_Name", "name"), ("_Size", "size"), ("_Modified", "modified")] {
            sort.append(Some(l), Some(&format!("win.sort::{t}")));
        }
        for section in [
            &[("_Paste", "win.paste"), ("_Undo", "win.undo")][..],
            &[("_Hidden Files", "win.hidden"), ("_Bookmark This Folder", "win.bookmark"), ("Open in _Terminal", "win.terminal")],
            &[("New _Tab", "win.new-tab"), ("New _Window", "win.window"), ("_About Files", "app.about")],
        ] {
            let m = gio::Menu::new();
            section.iter().for_each(|(l, a)| m.append(Some(l), Some(a)));
            menu.append_section(None, &m);
        }
        menu.insert_section(1, Some("Sort By"), &sort);
        let new = gio::Menu::new();
        menu.prepend_section(None, &new);
        new_items(&new);
        let menu_button = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Main Menu").primary(true).build();
        // the templates there are now
        menu_button.connect_active_notify(move |b| {
            if b.is_active() {
                new_items(&new);
            }
        });
        header.pack_end(&menu_button);
        let list_button = gtk::ToggleButton::builder().icon_name("view-list-symbolic").tooltip_text("Show as a List").active(settings.string("view").as_deref() == Some("list")).build();
        header.pack_end(&list_button);
        let search_button = gtk::ToggleButton::builder().icon_name("edit-find-symbolic").tooltip_text("Search").build();
        header.pack_end(&search_button);
        let share_button = ui::icon_button("emblem-shared-symbolic", "Share With a Person or Group");
        share_button.set_action_name(Some("win.share"));
        share_button.set_visible(can_share());
        header.pack_end(&share_button);
        let search = gtk::SearchEntry::builder().placeholder_text("Search in this folder").search_delay(200).hexpand(true).build();
        let search_bar = gtk::SearchBar::builder().child(&adw::Clamp::builder().maximum_size(460).child(&search).build()).build();
        search_bar.connect_entry(&search);
        search_bar.bind_property("search-mode-enabled", &search_button, "active").bidirectional().sync_create().build();
        let trash_bar = gtk::ActionBar::new();
        for (label, action, class) in [("Restore", "win.restore", ""), ("Empty Trash…", "win.empty-trash", "destructive-action")] {
            let b = gtk::Button::builder().label(label).action_name(action).build();
            if class.is_empty() {
                trash_bar.pack_start(&b);
            } else {
                b.add_css_class(class);
                trash_bar.pack_end(&b);
            }
        }
        let content = adw::ToolbarView::new();
        content.add_top_bar(&header);
        content.add_top_bar(&tab_bar);
        content.add_top_bar(&search_bar);
        content.add_bottom_bar(&trash_bar);
        content.set_content(Some(&stage));

        let sidebar = gtk::ListBox::builder().build();
        sidebar.add_css_class("navigation-sidebar");
        let jobs = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let side = adw::ToolbarView::new();
        let side_title = adw::WindowTitle::new("Files", "");
        side.add_top_bar(&adw::HeaderBar::builder().title_widget(&side_title).build());
        side.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&sidebar).build()));
        side.add_bottom_bar(&jobs);
        let split = adw::OverlaySplitView::builder().sidebar(&side).content(&content).min_sidebar_width(200.0).max_sidebar_width(230.0).build();
        split.bind_property("show-sidebar", &side_button, "active").bidirectional().sync_create().build();
        let window = adw::ApplicationWindow::builder().application(app).title("Files").default_width(960).default_height(620).width_request(380).height_request(320).content(&split).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 640.0, adw::LengthUnit::Sp));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        narrow.add_setter(&side_button, "visible", Some(&true.to_value()));
        // the path needs the room; Alt+Right and the menu's order remain
        narrow.add_setter(&steps[1], "visible", Some(&false.to_value()));
        narrow.add_setter(&list_button, "visible", Some(&false.to_value()));
        if can_share() {
            // (it is in the menu of a file too)
            narrow.add_setter(&share_button, "visible", Some(&false.to_value()));
        }
        window.add_breakpoint(narrow);
        // typing anywhere searches
        search_bar.set_key_capture_widget(Some(&window));

        let w = Rc::new(Window {
            window, selection, sidebar, search, pages, status, app: app.clone(), views, grid, columns, filter, filtered, empty, path, path_stack, path_bar, tabs, tab: RefCell::default(), tab_menu: RefCell::default(), search_bar, trash_bar, split, jobs, toasts,
            thumbs: Rc::default(), settings: RefCell::new(settings), hidden,
            place: RefCell::new(Place::Folder(glib::home_dir())), back: RefCell::default(), forward: RefCell::default(), wanted: RefCell::default(), trashed: RefCell::default(), open: RefCell::default(), undo: RefCell::default(), undo_toast: RefCell::default(), targets: RefCell::default(),
            bookmarks: Bookmarks::open(&glib::user_config_dir()), searching: RefCell::default(), watches: RefCell::default(),
            side_title, shown, chooser: RefCell::default(), opening: Cell::new(false), computers: Rc::default(), link: Rc::default(),
        });
        w.follow_computers();
        w.fill_views(&order);
        w.actions();
        w.tab_actions();
        w.wire(&list_button, &overlay);
        w.wire_path(&path_scroll);
        w.wire_tabs(&tab_bar);
        w.watch();
        w.refresh_sidebar();
        w
    }

    // ---- the views ----

    fn fill_views(self: &Rc<Self>, order: &gtk::MultiSorter) {
        let info = |o: &glib::Object| o.downcast_ref::<gtk::ListItem>().and_then(|i| i.item()).and_downcast::<gio::FileInfo>();
        // grid
        let f = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        f.connect_setup(move |_, o| {
            let item = o.downcast_ref::<gtk::ListItem>().unwrap();
            let image = gtk::Image::builder().pixel_size(80).build();
            let label = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(2).ellipsize(gtk::pango::EllipsizeMode::Middle).justify(gtk::Justification::Center).width_chars(13).max_width_chars(13).valign(gtk::Align::Start).build();
            let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["grid-item"]).build();
            b.append(&image);
            b.append(&label);
            item.set_child(Some(&b));
            if let Some(w) = weak.upgrade() {
                w.equip_cell(&b, item);
            }
        });
        let thumbs = self.thumbs.clone();
        f.connect_bind(move |_, o| {
            let (Some(i), Some(b)) = (info(o), o.downcast_ref::<gtk::ListItem>().and_then(|i| i.child())) else { return };
            let image = b.first_child().and_downcast::<gtk::Image>().unwrap();
            thumbs.show(&i, &image);
            let label = image.next_sibling().and_downcast::<gtk::Label>().unwrap();
            label.set_label(&i.display_name());
            b.set_tooltip_text(Some(&i.display_name()));
        });
        self.grid.set_factory(Some(&f));

        // list: name, size, modified
        let column = |title: &str, value: fn(&gio::FileInfo) -> String, sort: fn(&gio::FileInfo, &gio::FileInfo) -> gtk::Ordering| {
            let f = gtk::SignalListItemFactory::new();
            f.connect_setup(|_, o| {
                let l = gtk::Label::builder().xalign(0.0).css_classes(["dim-label", "numeric"]).build();
                o.downcast_ref::<gtk::ListItem>().unwrap().set_child(Some(&l));
            });
            f.connect_bind(move |_, o| {
                if let (Some(i), Some(l)) = (info(o), o.downcast_ref::<gtk::ListItem>().and_then(|i| i.child()).and_downcast::<gtk::Label>()) {
                    l.set_label(&value(&i));
                }
            });
            let c = gtk::ColumnViewColumn::new(Some(title), Some(f));
            c.set_sorter(Some(&gtk::CustomSorter::new(move |a, b| match (a.downcast_ref(), b.downcast_ref()) {
                (Some(a), Some(b)) => sort(a, b),
                _ => gtk::Ordering::Equal,
            })));
            c
        };
        let name = column("Name", |_| String::new(), items::by_name);
        let f = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        f.connect_setup(move |_, o| {
            let item = o.downcast_ref::<gtk::ListItem>().unwrap();
            let b = gtk::Box::builder().spacing(10).build();
            b.append(&gtk::Image::builder().pixel_size(24).build());
            b.append(&gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::Middle).xalign(0.0).build());
            item.set_child(Some(&b));
            if let Some(w) = weak.upgrade() {
                w.equip_cell(&b, item);
            }
        });
        let (thumbs, weak) = (self.thumbs.clone(), Rc::downgrade(self));
        f.connect_bind(move |_, o| {
            let (Some(i), Some(b)) = (info(o), o.downcast_ref::<gtk::ListItem>().and_then(|i| i.child())) else { return };
            let image = b.first_child().and_downcast::<gtk::Image>().unwrap();
            thumbs.show(&i, &image);
            image.next_sibling().and_downcast::<gtk::Label>().unwrap().set_label(&i.display_name());
            // found ones are from anywhere
            let dir = items::path(&i).and_then(|p| Some(p.parent()?.display().to_string())).filter(|_| weak.upgrade().is_some_and(|w| w.is_searching()));
            b.set_tooltip_text(Some(dir.as_deref().unwrap_or(&i.display_name())));
        });
        name.set_factory(Some(&f));
        name.set_expand(true);
        let size = column("Size", |i| if items::is_dir(i) { "—".into() } else { glib::format_size(i.size().max(0) as u64).into() }, |a, b| a.size().cmp(&b.size()).then(items::by_name(a, b).into()).into());
        let modified = column("Modified", |i| items::when(items::modified(i)), |a, b| items::modified(a).cmp(&items::modified(b)).then(items::by_name(a, b).into()).into());
        size.set_fixed_width(100);
        modified.set_fixed_width(150);
        for c in [&name, &size, &modified] {
            self.columns.append_column(c);
        }
        if let Some(s) = self.columns.sorter() {
            order.append(s);
        }
        // the headers and the menu set the same order
        let chosen = self.settings.borrow().string("sort").unwrap_or_default();
        let at = match chosen.as_str() { "size" => &size, "modified" => &modified, _ => &name };
        let down = self.settings.borrow().bool("sort-down", false);
        self.columns.sort_by_column(Some(at), if down { gtk::SortType::Descending } else { gtk::SortType::Ascending });
    }

    /// [`equip`](Self::equip) for all of the cell that `content` comes into,
    /// also what it leaves free around itself.
    fn equip_cell(self: &Rc<Self>, content: &gtk::Box, item: &gtk::ListItem) {
        let (weak, it, done) = (Rc::downgrade(self), item.downgrade(), Cell::new(false));
        content.connect_realize(move |c| {
            let (Some(w), Some(it), Some(cell)) = (weak.upgrade(), it.upgrade(), c.parent()) else { return };
            if !done.replace(true) {
                w.equip(&cell, &it);
            }
        });
    }

    /// Right click, dragging away and dropping on an item.
    fn equip(self: &Rc<Self>, child: &gtk::Widget, item: &gtk::ListItem) {
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let (weak, it) = (Rc::downgrade(self), item.downgrade());
        click.connect_pressed(move |g, _, x, y| {
            let (Some(w), Some(it), Some(c)) = (weak.upgrade(), it.upgrade(), g.widget()) else { return };
            g.set_state(gtk::EventSequenceState::Claimed);
            if !w.selection.is_selected(it.position()) {
                w.selection.select_item(it.position(), true);
            }
            w.menu(&c, x, y, true);
        });
        child.add_controller(click);
        let (weak, it) = (Rc::downgrade(self), item.downgrade());
        child.add_controller(self.middle_click(move || {
            let i = it.upgrade()?.item().and_downcast::<gio::FileInfo>()?;
            let p = items::path(&i).filter(|_| items::is_dir(&i) && weak.upgrade().is_some_and(|w| !w.is_trash()))?;
            Some(Place::Folder(p))
        }));

        let drag = gtk::DragSource::builder().actions(gdk::DragAction::COPY | gdk::DragAction::MOVE).build();
        let (weak, it) = (Rc::downgrade(self), item.downgrade());
        drag.connect_prepare(move |s, _, _| {
            let (w, it) = (weak.upgrade()?, it.upgrade()?);
            if w.is_trash() {
                return None;
            }
            if !w.selection.is_selected(it.position()) {
                w.selection.select_item(it.position(), true);
            }
            let icon = s.widget().and_then(|c| c.first_child()).map(|c| gtk::WidgetPaintable::new(Some(&c)));
            s.set_icon(icon.as_ref(), 20, 20);
            // GTK only sees Ctrl when it is pressed later
            let copy = s.device().and_then(|d| d.seat().keyboard()).is_some_and(|k| k.modifier_state().contains(gdk::ModifierType::CONTROL_MASK));
            s.set_actions(if copy { gdk::DragAction::COPY } else { gdk::DragAction::COPY | gdk::DragAction::MOVE });
            Some(provider(&w.selected(), false))
        });
        // GTK waits a tenth of a second before it drags: until then the
        // rectangle that selects would take the pointer
        let from = Rc::new(Cell::new((0.0, 0.0)));
        let f = from.clone();
        drag.connect_begin(move |g, _| f.set(g.point(None).unwrap_or_default()));
        let weak = Rc::downgrade(self);
        drag.connect_update(move |g, _| {
            let (Some(w), Some((x, y)), (fx, fy)) = (weak.upgrade(), g.point(None), from.get()) else { return };
            let far = g.widget().map_or(8, |w| w.settings().gtk_dnd_drag_threshold()) as f64;
            if !w.is_trash() && ((x - fx).abs() > far || (y - fy).abs() > far) {
                g.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        child.add_controller(drag);

        let (weak, it) = (Rc::downgrade(self), item.downgrade());
        child.add_controller(self.drop_target(move || {
            let i = it.upgrade()?.item().and_downcast::<gio::FileInfo>()?;
            weak.upgrade()?;
            items::path(&i).filter(|_| items::is_dir(&i))
        }));
    }

    /// Opens the place `to` gives in a tab behind this one.
    fn middle_click(self: &Rc<Self>, to: impl Fn() -> Option<Place> + 'static) -> gtk::GestureClick {
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_MIDDLE).build();
        let weak = Rc::downgrade(self);
        click.connect_released(move |g, _, _, _| {
            if let (Some(w), Some(p)) = (weak.upgrade(), to()) {
                g.set_state(gtk::EventSequenceState::Claimed);
                w.open_tab(p, false);
            }
        });
        click
    }

    /// Files dropped here go to the folder `to` gives.
    fn drop_target(self: &Rc<Self>, to: impl Fn() -> Option<PathBuf> + 'static) -> gtk::DropTarget {
        let t = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
        let to = Rc::new(to);
        let f = to.clone();
        // nothing here: what is behind it gets the drop
        // on Wayland only what was answered last is left of it later, and GTK
        // answers that it copies when it can choose
        let offered = Rc::new(Cell::new(gdk::DragAction::empty()));
        let o = offered.clone();
        t.connect_accept(move |_, d| {
            o.set(d.actions());
            f().is_some() && d.formats().contains_type(gdk::FileList::static_type())
        });
        t.set_preload(true);
        let f = to.clone();
        let answer = move |t: &gtk::DropTarget, _: f64, _: f64| {
            let files = t.value_as::<gdk::FileList>().map(|l| l.files().iter().filter_map(|f| f.path()).collect::<Vec<_>>());
            let moves = files.zip(f()).is_none_or(|(files, to)| same_disk(&files, &to));
            let (copy, all) = (gdk::DragAction::COPY, offered.get());
            if all.contains(gdk::DragAction::MOVE) && (moves || !all.contains(copy)) { gdk::DragAction::MOVE } else { copy }
        };
        t.connect_enter(answer.clone());
        t.connect_motion(answer);
        let weak = Rc::downgrade(self);
        t.connect_drop(move |t, v, _, _| {
            let (Some(w), Some(to), Ok(list)) = (weak.upgrade(), to(), v.get::<gdk::FileList>()) else { return false };
            let files: Vec<PathBuf> = list.files().iter().filter_map(|f| f.path()).collect();
            // with Ctrl only copying is offered
            w.dropped(files, to, t.current_drop().is_none_or(|d| d.actions().contains(gdk::DragAction::MOVE)));
            true
        });
        t
    }

    /// Within a disk things move.
    fn dropped(self: &Rc<Self>, files: Vec<PathBuf>, to: PathBuf, may_move: bool) {
        let same = same_disk(&files, &to);
        self.spawn(move |w| async move { w.transfer(files, to, same && may_move).await });
    }

    fn menu(self: &Rc<Self>, at: &impl IsA<gtk::Widget>, x: f64, y: f64, on_item: bool) {
        let m = gio::Menu::new();
        let add = |items: &[(&str, &str)]| {
            let s = gio::Menu::new();
            items.iter().for_each(|(l, a)| s.append(Some(l), Some(a)));
            m.append_section(None, &s);
        };
        let one = self.selected_infos();
        match (self.is_trash(), on_item) {
            (true, true) => add(&[("_Restore", "win.restore"), ("_Delete Permanently…", "win.delete")]),
            (true, false) => add(&[("_Empty Trash…", "win.empty-trash")]),
            (false, true) => {
                add(&[("_Open", "win.open"), ("Open _With…", "win.open-with")]);
                if !self.selected_folders().is_empty() && self.chooser.borrow().is_none() {
                    add(&[("Open in New Ta_b", "win.open-tab"), ("Open in New Wi_ndow", "win.open-window")]);
                }
                if self.is_searching() {
                    add(&[("Open _Folder", "win.reveal")]);
                }
                add(&[("Cu_t", "win.cut"), ("_Copy", "win.copy"), ("_Rename…", "win.rename")]);
                let archive = matches!(one.as_slice(), [i] if items::content_type(i).is_some_and(|t| dialogs::archive_type(&t)));
                if !self.own_folders().is_empty() && self.chooser.borrow().is_none() {
                    add(&[("Color and _Icon…", "win.folder-look")]);
                }
                add(&[if archive { ("E_xtract", "win.extract") } else { ("C_ompress…", "win.compress") }]);
                let s = gio::Menu::new();
                if self.shareable() {
                    s.append(Some("S_hare…"), Some("win.share"));
                }
                if let Some(to) = self.send_menu() {
                    s.append_submenu(Some("_Send To"), &to);
                }
                if s.n_items() > 0 {
                    m.append_section(None, &s);
                }
                add(&[("_Move to Trash", "win.trash"), ("_Properties", "win.properties")]);
            }
            (false, false) => {
                let new = gio::Menu::new();
                new_items(&new);
                m.append_section(None, &new);
                add(&[("_Paste", "win.paste")]);
                add(&[("Open in _Terminal", "win.terminal"), ("_Properties", "win.properties")]);
            }
        }
        let p = gtk::PopoverMenu::from_model(Some(&m));
        p.set_has_arrow(false);
        p.set_halign(gtk::Align::Start);
        // on the window: the item may go while the menu is open
        let (x, y) = at.compute_point(&self.window, &gtk::graphene::Point::new(x as f32, y as f32)).map_or((x, y), |p| (p.x() as f64, p.y() as f64));
        p.set_parent(&self.window);
        p.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        p.connect_closed(|p| {
            // after the action it starts
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        // GTK only adds the lines between the sections once it is idle: opened
        // before that, the menu is too low for them, and scrolls
        glib::idle_add_local_once(move || p.popup());
    }

    // ---- wiring ----

    fn wire(self: &Rc<Self>, list_button: &gtk::ToggleButton, background: &gtk::Overlay) {
        let activate = {
            let weak = Rc::downgrade(self);
            move |position: u32| {
                if let Some(w) = weak.upgrade() {
                    w.selection.select_item(position, true);
                    w.open_selected();
                }
            }
        };
        let f = activate.clone();
        self.grid.connect_activate(move |_, p| f(p));
        self.columns.connect_activate(move |_, p| activate(p));

        let weak = Rc::downgrade(self);
        let set_view = move |b: &gtk::ToggleButton| {
            if let Some(w) = weak.upgrade() {
                let name = if b.is_active() { "list" } else { "grid" };
                w.views.set_visible_child_name(name);
                w.settings.borrow_mut().set_string("view", name);
            }
        };
        set_view(list_button);
        list_button.connect_toggled(set_view);

        let weak = Rc::downgrade(self);
        self.selection.connect_selection_changed(move |_, _, _| {
            if let Some(w) = weak.upgrade() {
                w.selection_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.selection.connect_items_changed(move |_, _, _, _| {
            if let Some(w) = weak.upgrade() {
                w.items_changed();
            }
        });

        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(w) = weak.upgrade() {
                w.find();
            }
        });
        let weak = Rc::downgrade(self);
        self.search_bar.connect_search_mode_enabled_notify(move |b| {
            if let Some(w) = weak.upgrade().filter(|_| !b.is_search_mode()) {
                w.search.set_text("");
                w.reload();
            }
        });

        let weak = Rc::downgrade(self);
        self.sidebar.connect_row_activated(move |_, row| {
            let Some(w) = weak.upgrade() else { return };
            let target = w.targets.borrow().get(row.index() as usize).cloned();
            match target {
                Some(Target::Go(Place::Folder(p))) => w.visit(p),
                Some(Target::Go(p)) => w.go(p),
                Some(Target::Mount(device)) => w.mount(device),
                Some(Target::Remote(r)) => w.open_remote(r, None),
                Some(Target::AddServer) => w.add_server(None),
                None => {}
            }
            // what is still being opened or added is not where you are
            w.mark_sidebar();
            if w.split.is_collapsed() {
                w.split.set_show_sidebar(false);
            }
        });

        // the space around the files
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |g, _, x, y| {
            if let (Some(w), Some(b)) = (weak.upgrade(), g.widget()) {
                w.selection.unselect_all();
                w.menu(&b, x, y, false);
            }
        });
        background.add_controller(click);
        let weak = Rc::downgrade(self);
        background.add_controller(self.drop_target(move || weak.upgrade()?.folder()));
        // the side buttons of a mouse
        let sides = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        sides.connect_pressed(move |g, _, _, _| {
            if let Some(w) = weak.upgrade() {
                match g.current_button() {
                    8 => w.step(true),
                    9 => w.step(false),
                    _ => {}
                }
            }
        });
        self.window.add_controller(sides);

        let keep = RefCell::new(Some(self.clone()));
        // not "destroy": that waits for the last reference, and one is in here
        self.window.connect_unrealize(move |_| {
            if let Some(w) = keep.take() {
                w.searching.borrow().store(true, Relaxed);
                w.watches.borrow_mut().drain(..).for_each(|m| {
                    m.cancel();
                });
                // after what is closing it is done
                glib::idle_add_local_once(move || drop(w));
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |win| {
            if let Some(w) = weak.upgrade().filter(|_| win.is_active()) {
                w.refresh_sidebar();
            }
        });
    }

    /// Plugged drives, accounts, and what others do to the trash.
    fn watch(self: &Rc<Self>) {
        if let Ok(m) = gio::File::for_path(remote::file()).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            let weak = Rc::downgrade(self);
            m.connect_changed(move |_, _, _, _| {
                if let Some(w) = weak.upgrade() {
                    w.remotes_changed();
                }
            });
            self.watches.borrow_mut().push(m);
        }
        let trash = trash::dirs()[0].join("files");
        for (p, is_trash) in [(PathBuf::from("/dev/disk/by-uuid"), false), (trash, true)] {
            let Ok(m) = gio::File::for_path(p).monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) else { continue };
            m.set_rate_limit(500);
            let weak = Rc::downgrade(self);
            m.connect_changed(move |_, _, _, _| {
                let weak = weak.clone();
                // udev needs a moment to read the label
                glib::timeout_add_local_once(Duration::from_millis(if is_trash { 50 } else { 700 }), move || match weak.upgrade() {
                    Some(w) if is_trash && w.is_trash() => w.reload(),
                    Some(w) if !is_trash => w.refresh_sidebar(),
                    _ => {}
                });
            });
            self.watches.borrow_mut().push(m);
        }
    }

    fn spawn<F: std::future::Future<Output = ()> + 'static>(self: &Rc<Self>, f: impl FnOnce(Rc<Window>) -> F) {
        glib::spawn_future_local(f(self.clone()));
    }

    fn actions(self: &Rc<Self>) {
        let on = |name: &str, keys: &[&str], f: fn(&Rc<Window>)| {
            let weak = Rc::downgrade(self);
            ui::action(&self.app, &self.window, "win", name, keys, move || {
                if let Some(w) = weak.upgrade() {
                    f(&w);
                }
            });
        };
        on("back", &["<Alt>Left"], |w| w.step(true));
        on("forward", &["<Alt>Right"], |w| w.step(false));
        on("up", &["<Alt>Up", "BackSpace"], |w| {
            let Some(d) = w.folder() else { return };
            if let Some(p) = d.parent() {
                w.go(Place::Folder(p.into()));
                w.want(vec![d]);
            }
        });
        on("home", &["<Alt>Home"], |w| w.go(Place::Folder(glib::home_dir())));
        on("reload", &["F5", "<Control>r"], |w| {
            match w.folder().and_then(|f| Some((remote::of(&f)?, f))) {
                // what others changed there
                Some((r, f)) => w.spawn(|w| async move {
                    remote::refresh(&r, &f).await;
                    w.reload();
                }),
                None => w.reload(),
            }
            w.refresh_sidebar();
        });
        on("location", &["<Control>l"], |w| w.type_path());
        on("search", &["<Control>f"], |w| w.search_bar.set_search_mode(!w.search_bar.is_search_mode()));
        on("window", &["<Control>n"], |w| Window::new(&w.app, w.place.borrow().clone()).window.present());
        on("open", &[], |w| w.open_selected());
        on("open-tab", &["<Control>Return"], |w| w.open_tabs());
        on("open-window", &["<Shift>Return"], |w| {
            for p in w.selected_folders() {
                Window::new(&w.app, Place::Folder(p)).window.present();
            }
        });
        on("open-with", &[], |w| {
            let i = w.selected_infos();
            let Some(kind) = i.first().and_then(items::content_type) else { return };
            dialogs::open_with(&w.window, w.selected().iter().map(gio::File::for_path).collect(), &kind);
        });
        on("reveal", &[], |w| {
            if let [p] = w.selected().as_slice() {
                w.reveal(p);
            }
        });
        on("cut", &["<Control>x"], |w| w.copy(true));
        on("copy", &["<Control>c"], |w| w.copy(false));
        on("paste", &["<Control>v"], |w| w.spawn(|w| async move { w.paste().await }));
        on("rename", &["F2"], |w| w.spawn(|w| async move { w.rename().await }));
        on("folder-look", &[], |w| w.folder_look());
        on("new-folder", &["<Control><Shift>n"], |w| w.spawn(|w| async move { w.new_folder().await }));
        let new = gio::SimpleAction::new("new", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        new.connect_activate(move |_, what| {
            let (Some(w), Some(what)) = (weak.upgrade(), what.and_then(|w| w.str())) else { return };
            if what == newfile::TEMPLATES {
                w.show_templates();
            } else if let Some(new) = New::parse(what) {
                w.spawn(|w| async move { w.make(new).await });
            }
        });
        self.window.add_action(&new);
        on("trash", &["Delete"], |w| {
            let p = w.selected();
            // in the trash, Delete means for good
            w.spawn(|w| async move { if w.is_trash() { w.delete().await } else { w.trash(p).await } });
        });
        on("delete", &["<Shift>Delete"], |w| w.spawn(|w| async move { w.delete().await }));
        on("restore", &[], |w| w.spawn(|w| async move { w.restore().await }));
        on("empty-trash", &[], |w| w.spawn(|w| async move { w.empty_trash().await }));
        on("undo", &["<Control>z"], |w| w.spawn(|w| async move { w.undo().await }));
        on("properties", &["<Alt>Return"], |w| {
            if let Some(p) = w.selected().first().cloned().or_else(|| w.folder()) {
                dialogs::properties(&w.window, &p, &w.thumbs);
            }
        });
        on("share", &[], |w| w.share());
        on("extract", &[], |w| w.spawn(|w| async move { w.extract().await }));
        on("compress", &[], |w| w.spawn(|w| async move { w.compress().await }));
        let send = gio::SimpleAction::new("send", Some(glib::VariantTy::INT64));
        let weak = Rc::downgrade(self);
        send.connect_activate(move |_, to| {
            if let (Some(w), Some(to)) = (weak.upgrade(), to.and_then(|t| t.get::<i64>())) {
                w.spawn(move |w| async move { w.send(to).await });
            }
        });
        self.window.add_action(&send);
        on("terminal", &[], |w| {
            if let (Some(d), Some(t)) = (w.folder(), suggest::terminal_app()) {
                suggest::open_in(&t, &d, &w.window);
            }
        });
        on("bookmark", &["<Control>d"], |w| {
            if let Some(d) = w.folder() {
                let on = !w.bookmarks.list().iter().any(|(_, p)| *p == d);
                if let Err(e) = w.bookmarks.set(&d, on) {
                    w.say(&format!("The bookmark was not saved: {}", ops::explain(&e)));
                }
                w.refresh_sidebar();
            }
        });
        let hidden = gio::SimpleAction::new_stateful("hidden", None, &self.hidden.get().to_variant());
        let weak = Rc::downgrade(self);
        hidden.connect_activate(move |a, _| {
            if let Some(w) = weak.upgrade() {
                let on = !w.hidden.get();
                w.hidden.set(on);
                a.set_state(&on.to_variant());
                w.settings.borrow_mut().set_bool("hidden", on);
                w.filter.changed(gtk::FilterChange::Different);
                if w.is_searching() {
                    w.find();
                }
                w.items_changed();
            }
        });
        self.window.add_action(&hidden);
        self.app.set_accels_for_action("win.hidden", &["<Control>h"]);

        let name = |i: u32| ["name", "size", "modified"][i.min(2) as usize];
        let index = {
            let c = self.columns.clone();
            move || {
                let s = c.sorter().and_downcast::<gtk::ColumnViewSorter>();
                let col = s.as_ref().and_then(|s| s.primary_sort_column());
                let at = (0..3).find(|i| c.columns().item(*i).and_downcast::<gtk::ColumnViewColumn>() == col && col.is_some());
                (at, s.is_some_and(|s| s.primary_sort_order() == gtk::SortType::Descending))
            }
        };
        let sort = gio::SimpleAction::new_stateful("sort", Some(glib::VariantTy::STRING), &name(index().0.unwrap_or(0)).to_variant());
        let (c, at) = (self.columns.clone(), index.clone());
        sort.connect_activate(move |_, v| {
            let i = match v.and_then(|v| v.str()) { Some("size") => 1, Some("modified") => 2, _ => 0 };
            let (old, down) = at();
            // again: the other way round; the newest and largest come first
            let down = if old == Some(i) { !down } else { i > 0 };
            c.sort_by_column(c.columns().item(i).and_downcast::<gtk::ColumnViewColumn>().as_ref(), if down { gtk::SortType::Descending } else { gtk::SortType::Ascending });
        });
        if let Some(s) = self.columns.sorter() {
            let (weak, a) = (Rc::downgrade(self), sort.clone());
            s.connect_changed(move |_, _| {
                let (Some(w), (Some(i), down)) = (weak.upgrade(), index()) else { return };
                a.set_state(&name(i).to_variant());
                w.settings.borrow_mut().set_string("sort", name(i));
                w.settings.borrow_mut().set_bool("sort-down", down);
            });
        }
        self.window.add_action(&sort);
    }

    pub fn say(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
    }

    // ---- where we are ----

    pub fn place(&self) -> Place {
        self.place.borrow().clone()
    }

    fn folder(&self) -> Option<PathBuf> {
        match &*self.place.borrow() {
            Place::Folder(p) => Some(p.clone()),
            Place::Trash => None,
        }
    }

    fn is_trash(&self) -> bool {
        *self.place.borrow() == Place::Trash
    }

    pub fn is_searching(&self) -> bool {
        self.search_bar.is_search_mode() && !self.search.text().trim().is_empty()
    }

    pub fn go(self: &Rc<Self>, to: Place) {
        let old = self.place();
        if old != to {
            self.back.borrow_mut().push(old);
            self.forward.borrow_mut().clear();
        }
        self.show(to, None);
    }

    fn step(self: &Rc<Self>, back: bool) {
        let (from, to) = if back { (&self.back, &self.forward) } else { (&self.forward, &self.back) };
        let Some(p) = from.borrow_mut().pop() else { return };
        let old = self.place();
        to.borrow_mut().push(old.clone());
        self.show(p, None);
        // where you came from
        if let Place::Folder(d) = old {
            self.want(vec![d]);
        }
    }

    /// The folder of a file, with the file selected.
    pub fn reveal(self: &Rc<Self>, p: &Path) {
        if let Some(d) = p.parent() {
            self.go(Place::Folder(d.into()));
            self.want(vec![p.into()]);
        }
    }

    /// `open` is that folder, when it was opened before.
    fn show(self: &Rc<Self>, to: Place, open: Option<Rc<Folder>>) {
        self.place.replace(to.clone());
        self.wanted.borrow_mut().clear();
        self.search.set_text("");
        self.search_bar.set_search_mode(false);
        self.window.set_title(Some(&tabs_ui::title(&to)));
        self.name_tab();
        self.trash_bar.set_visible(to == Place::Trash);
        self.window.action_set_enabled("win.back", !self.back.borrow().is_empty());
        self.window.action_set_enabled("win.forward", !self.forward.borrow().is_empty());
        for a in ["win.up", "win.paste", "win.new-folder", "win.new", "win.bookmark", "win.search"] {
            self.window.action_set_enabled(a, to != Place::Trash);
        }
        self.window.action_set_enabled("win.terminal", to != Place::Trash && suggest::terminal_app().is_some());
        self.window.action_set_enabled("win.undo", self.undo.borrow().is_some());
        self.fill_path();
        self.mark_sidebar();
        match open {
            Some(f) => {
                self.searching.borrow().store(true, Relaxed);
                self.filtered.set_model(Some(&f.store));
                self.open.replace(Some(f));
                self.items_changed();
            }
            None => self.reload(),
        }
    }

    fn reload(self: &Rc<Self>) {
        self.searching.borrow().store(true, Relaxed);
        match self.place() {
            Place::Folder(p) => {
                let weak = Rc::downgrade(self);
                let f = Folder::open(&p, move || {
                    if let Some(w) = weak.upgrade() {
                        w.items_changed();
                    }
                });
                self.filtered.set_model(Some(&f.store));
                self.open.replace(Some(f));
            }
            Place::Trash => {
                let all = trash::list(&trash::dirs());
                let store = gio::ListStore::new::<gio::FileInfo>();
                for t in &all {
                    if let Some(i) = items::info(&t.path) {
                        i.set_display_name(&t.origin.file_name().unwrap_or_default().to_string_lossy());
                        i.set_is_hidden(false);
                        store.append(&i);
                    }
                }
                self.trashed.replace(all);
                self.open.take();
                self.filtered.set_model(Some(&store));
            }
        }
        self.items_changed();
    }

    fn find(self: &Rc<Self>) {
        self.searching.borrow().store(true, Relaxed);
        let text = self.search.text().trim().to_string();
        let Some(dir) = self.folder().filter(|_| self.search_bar.is_search_mode()) else { return };
        if text.is_empty() {
            return self.reload();
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.searching.replace(stop.clone());
        let hidden = self.hidden.get();
        self.spawn(|w| async move {
            let s = stop.clone();
            let (d, t) = (dir.clone(), text.clone());
            let found = gio::spawn_blocking(move || find::find(&d, &t, hidden, &s)).await.unwrap_or_default();
            if stop.load(Relaxed) {
                return;
            }
            let store = gio::ListStore::new::<gio::FileInfo>();
            w.open.take();
            let infos: Vec<gio::FileInfo> = found.iter().filter_map(|p| items::info(p)).collect();
            store.extend_from_slice(&infos);
            w.filtered.set_model(Some(&store));
            // "Nothing Found" waits for what is in the files
            if !infos.is_empty() {
                w.items_changed();
            }
            // then those that say it, or show it
            let s = stop.clone();
            let inside = gio::spawn_blocking(move || find::inside(&dir, &text, &s)).await.unwrap_or_default();
            if stop.swap(true, Relaxed) {
                return;
            }
            let more: Vec<gio::FileInfo> = inside.iter().filter(|p| !found.contains(p)).filter_map(|p| items::info(p)).collect();
            store.extend_from_slice(&more);
            w.items_changed();
        });
    }

    fn items_changed(self: &Rc<Self>) {
        let n = self.selection.n_items();
        let wanted = self.wanted.borrow().clone();
        if !wanted.is_empty() {
            let at: Vec<u32> = (0..n).filter(|i| self.selection.item(*i).and_downcast::<gio::FileInfo>().and_then(|i| items::path(&i)).is_some_and(|p| wanted.contains(&p))).collect();
            if at.len() == wanted.len() {
                self.wanted.borrow_mut().clear();
                self.selection.unselect_all();
                at.iter().for_each(|i| {
                    self.selection.select_item(*i, false);
                });
                let (w, first) = (Rc::downgrade(self), at[0]);
                // when the view has made room for it
                glib::idle_add_local_once(move || {
                    if let Some(w) = w.upgrade().filter(|w| first < w.selection.n_items()) {
                        w.grid.scroll_to(first, gtk::ListScrollFlags::FOCUS, None);
                        w.columns.scroll_to(first, None, gtk::ListScrollFlags::FOCUS, None);
                    }
                });
            }
        }
        let open = self.open.borrow().clone();
        let error = open.as_ref().and_then(|f| f.error());
        let loading = open.is_some_and(|f| f.is_loading());
        let (icon, title, text) = match &error {
            Some(e) if e.matches(gio::IOErrorEnum::NotFound) => ("folder-symbolic", "This Folder Is Gone", String::new()),
            Some(e) if e.matches(gio::IOErrorEnum::PermissionDenied) => ("system-lock-screen-symbolic", "No Access", "You may not see what is in this folder.".into()),
            Some(e) => ("dialog-error-symbolic", "This Folder Cannot Be Shown", e.message().to_string()),
            None if self.is_searching() => ("edit-find-symbolic", "Nothing Found", String::new()),
            None if self.is_trash() => ("user-trash-symbolic", "The Trash Is Empty", String::new()),
            None => ("folder-symbolic", "This Folder Is Empty", String::new()),
        };
        if error.is_some() || (n == 0 && !loading) {
            self.empty.set_icon_name(Some(icon));
            self.empty.set_title(title);
            self.empty.set_description(Some(&glib::markup_escape_text(&text)));
            self.pages.set_visible_child_name("empty");
        } else if n > 0 {
            self.pages.set_visible_child_name("files");
        }
        self.window.action_set_enabled("win.empty-trash", self.is_trash() && n > 0);
        self.selection_changed();
    }

    /// Select these when they are there.
    fn want(self: &Rc<Self>, p: Vec<PathBuf>) {
        self.wanted.replace(p);
        self.items_changed();
    }

    // ---- the selection ----

    pub fn selected_infos(&self) -> Vec<gio::FileInfo> {
        let s = self.selection.selection();
        (0..s.size() as u32).filter_map(|i| self.selection.item(s.nth(i)).and_downcast()).collect()
    }

    pub fn selected(&self) -> Vec<PathBuf> {
        self.selected_infos().iter().filter_map(items::path).collect()
    }

    /// None when anything else is selected too.
    fn selected_folders(&self) -> Vec<PathBuf> {
        let s = self.selected_infos();
        if self.is_trash() || !s.iter().all(items::is_dir) { Vec::new() } else { s.iter().filter_map(items::path).collect() }
    }

    fn selection_changed(&self) {
        let s = self.selected_infos();
        let trash = self.is_trash();
        let any = !s.is_empty();
        for a in ["open", "open-with", "cut", "copy", "compress"] {
            self.window.action_set_enabled(&format!("win.{a}"), any && !trash);
        }
        let folders = !self.selected_folders().is_empty() && self.chooser.borrow().is_none();
        self.window.action_set_enabled("win.open-tab", folders);
        self.window.action_set_enabled("win.open-window", folders);
        self.window.action_set_enabled("win.folder-look", folders && !self.own_folders().is_empty());
        self.window.action_set_enabled("win.rename", s.len() == 1 && !trash);
        self.window.action_set_enabled("win.trash", any);
        self.window.action_set_enabled("win.share", self.shareable());
        self.window.action_set_enabled("win.delete", any);
        self.window.action_set_enabled("win.restore", any && trash);
        let text = match s.as_slice() {
            [] => String::new(),
            [i] if items::is_dir(i) => format!("“{}” selected", i.display_name()),
            [i] => format!("“{}” selected ({})", i.display_name(), glib::format_size(i.size().max(0) as u64)),
            many => {
                let files: Vec<_> = many.iter().filter(|i| !items::is_dir(i)).collect();
                let size = files.iter().map(|i| i.size().max(0) as u64).sum();
                format!("{} selected{}", many.len(), if files.is_empty() { String::new() } else { format!(" ({})", glib::format_size(size)) })
            }
        };
        self.status.set_label(&text);
        self.status.set_visible(any);
        self.chooser_selection_changed();
    }

    fn open_selected(self: &Rc<Self>) {
        if self.chooser.borrow().is_some() {
            return self.chooser_activated();
        }
        let s = self.selected_infos();
        if self.is_trash() {
            return self.say("Restore it to open it");
        }
        if let [i] = s.as_slice() {
            if items::is_dir(i) {
                if let Some(p) = items::path(i) {
                    self.go(Place::Folder(p));
                }
                return;
            }
        }
        for i in &s {
            let (Some(p), Some(kind)) = (items::path(i), items::content_type(i)) else { continue };
            if items::is_dir(i) {
                self.open_tab(Place::Folder(p), false);
                continue;
            }
            // programs are shown, never started: that is not what a click
            // on a downloaded file should do
            let files = [gio::File::for_path(&p)];
            match gio::AppInfo::default_for_type(&kind, false) {
                Some(a) => dialogs::launch(&a, &files, &self.window),
                None => return dialogs::open_with(&self.window, files.into(), &kind),
            }
        }
    }

    // ---- the other computers of the account (SplashLink) ----

    fn follow_computers(&self) {
        let (all, link) = (self.computers.clone(), self.link.clone());
        glib::spawn_future_local(async move {
            let look = {
                let all = Rc::downgrade(&all);
                move || {
                    let all = all.clone();
                    glib::spawn_future_local(async move {
                        let now = splash_link_client::state().await.computers;
                        if let Some(all) = all.upgrade() {
                            all.replace(now);
                        }
                    });
                }
            };
            look();
            link.replace(splash_link_client::watch(look).await);
        });
    }

    /// None: there are no other computers, or what is selected is on a server.
    pub fn send_menu(&self) -> Option<gio::Menu> {
        let all = self.computers.borrow();
        if all.is_empty() || self.chooser.borrow().is_some() {
            return None;
        }
        let m = gio::Menu::new();
        for c in all.iter() {
            let away = c.how == splash_link_client::How::Away;
            // (an underscore is no shortcut here)
            let name = c.name.replace('_', "__");
            let i = gio::MenuItem::new(Some(&if away { format!("{name} (Not Connected)") } else { name }), None);
            i.set_action_and_target_value(Some("win.send"), Some(&c.id.to_variant()));
            m.append_item(&i);
        }
        Some(m)
    }

    async fn send(self: &Rc<Self>, to: i64) {
        let files = self.selected();
        let Some(c) = self.computers.borrow().iter().find(|c| c.id == to).cloned() else { return };
        if files.is_empty() {
            return;
        }
        match splash_link_client::send(to, &files).await {
            Ok(_) if c.how == splash_link_client::How::Away => self.say(&format!("Sent when {} is connected", c.name)),
            Ok(_) => self.say(&format!("Sending to {}…", c.name)),
            Err(e) => self.say(&e),
        }
    }

    // ---- people and groups (SplashMessages) ----

    /// Files, and no folders: chats do not take those.
    fn shareable(&self) -> bool {
        let s = self.selected_infos();
        can_share() && !s.is_empty() && !s.iter().any(items::is_dir) && !self.is_trash() && self.chooser.borrow().is_none()
    }

    /// Messages asks to whom, and has the files ready in that chat.
    fn share(&self) {
        if !self.shareable() {
            return;
        }
        let context = WidgetExt::display(&self.window).app_launch_context();
        let mut c = std::process::Command::new(MESSAGES);
        c.arg("--share").args(self.selected());
        // its window may come to the front
        let app = gio::DesktopAppInfo::new("com.splashos.Messages.desktop");
        if let Some(t) = app.and_then(|a| context.startup_notify_id(Some(&a), &[])) {
            c.env("XDG_ACTIVATION_TOKEN", &t).env("DESKTOP_STARTUP_ID", &t);
        }
        match c.spawn() {
            // (a first one stays: it is the app)
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(e) => self.say(&format!("Messages did not start: {}", ops::explain(&e))),
        }
    }

    // ---- doing things ----

    /// Run `f` in a thread, with its progress in the sidebar.
    pub async fn job(self: &Rc<Self>, title: &str, f: impl FnOnce(&Progress) -> Report + Send + 'static) -> Report {
        // goes on when the window closes
        let _hold = self.app.hold();
        let p = Arc::new(Progress::default());
        let label = gtk::Label::builder().label(title).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption-heading"]).build();
        let what = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).css_classes(["caption", "dim-label"]).build();
        let bar = gtk::ProgressBar::builder().build();
        let stop = ui::icon_button("process-stop-symbolic", "Stop");
        stop.add_css_class("flat");
        stop.set_valign(gtk::Align::Center);
        let texts = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
        texts.append(&label);
        texts.append(&bar);
        texts.append(&what);
        let row = gtk::Box::builder().spacing(6).css_classes(["job"]).visible(false).build();
        row.append(&texts);
        row.append(&stop);
        self.jobs.append(&row);
        let q = p.clone();
        stop.connect_clicked(move |b| {
            q.stop.store(true, Relaxed);
            b.set_sensitive(false);
        });
        let (q, r) = (p.clone(), row.clone());
        let timer = glib::timeout_add_local(Duration::from_millis(150), move || {
            // a quick one never shows
            r.set_visible(true);
            let total = q.total.load(Relaxed);
            if total > 0 {
                bar.set_fraction((q.done.load(Relaxed) as f64 / total as f64).clamp(0.0, 1.0));
            }
            what.set_label(&q.current.lock().unwrap());
            glib::ControlFlow::Continue
        });
        let q = p.clone();
        let report = gio::spawn_blocking(move || f(&q)).await;
        timer.remove();
        self.jobs.remove(&row);
        // a monitor does not see everything: the space on a full disk
        report.unwrap_or_else(|_| Report { errors: vec!["Something went wrong".into()], ..Default::default() })
    }

    fn set_undo(self: &Rc<Self>, text: &str, u: Undo) {
        self.undo.replace(Some(u));
        self.window.action_set_enabled("win.undo", true);
        let t = adw::Toast::builder().title(glib::markup_escape_text(text)).button_label("Undo").action_name("win.undo").build();
        self.toasts.add_toast(t.clone());
        self.undo_toast(Some(t));
    }

    /// Only the last one can be undone: take the message about another away.
    fn undo_toast(&self, new: Option<adw::Toast>) {
        if let Some(t) = self.undo_toast.replace(new) {
            t.dismiss();
        }
    }

    pub async fn transfer(self: &Rc<Self>, files: Vec<PathBuf>, to: PathBuf, moving: bool) {
        let taken: Vec<String> = files.iter().filter(|f| f.parent() != Some(to.as_path())).filter_map(|f| f.file_name()).filter(|n| to.join(n).symlink_metadata().is_ok()).map(|n| n.to_string_lossy().into_owned()).collect();
        let answer = if taken.is_empty() {
            ops::Taken::KeepBoth
        } else {
            let Some(a) = dialogs::ask_taken(&self.window, &taken, &places::name(&to)).await else { return };
            a
        };
        let n = files.len();
        let title = format!("{} {}", if moving { "Moving" } else { "Copying" }, count(n));
        let target = to.clone();
        let r = self.job(&title, move |p| ops::transfer(&files, &target, moving, answer, p)).await;
        if self.folder() == Some(to) && !r.moved.is_empty() {
            self.want(r.moved.iter().map(|(_, t)| t.clone()).collect());
        }
        // what was replaced would not come back: no undo then
        if moving && !r.moved.is_empty() && answer != ops::Taken::Replace {
            self.set_undo(&format!("{} moved", count(r.moved.len())), Undo::Moved(r.moved));
        }
        if !r.errors.is_empty() {
            dialogs::failed(&self.window, if moving { "Not Everything Was Moved" } else { "Not Everything Was Copied" }, &r.errors);
        }
    }

    fn copy(&self, cut: bool) {
        let p = self.selected();
        WidgetExt::display(&self.window).clipboard().set_content(Some(&provider(&p, cut))).ok();
        CLIP.set(Some((cut, p)));
    }

    pub async fn paste(self: &Rc<Self>) {
        let Some(to) = self.folder() else { return };
        let clipboard = WidgetExt::display(&self.window).clipboard();
        let (cut, files) = if clipboard.is_local() {
            CLIP.with_borrow(|c| c.clone()).unwrap_or_default()
        } else if clipboard.formats().contain_mime_type(COPIED) {
            let Ok((stream, _)) = clipboard.read_future(&[COPIED], glib::Priority::DEFAULT).await else { return };
            let mut text = Vec::new();
            while let Ok(b) = stream.read_bytes_future(65536, glib::Priority::DEFAULT).await {
                if b.is_empty() || text.len() > 4 << 20 {
                    break;
                }
                text.extend_from_slice(&b);
            }
            let text = String::from_utf8_lossy(&text).into_owned();
            (text.starts_with("cut"), text.lines().skip(1).filter_map(|u| gio::File::for_uri(u.trim()).path()).collect())
        } else {
            let list = clipboard.read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await;
            (false, list.ok().and_then(|v| v.get::<gdk::FileList>().ok()).map(|l| l.files().iter().filter_map(|f| f.path()).collect()).unwrap_or_default())
        };
        if files.is_empty() {
            return self.say("There are no files to paste");
        }
        if cut {
            // once
            CLIP.set(None);
            clipboard.set_content(None::<&gdk::ContentProvider>).ok();
        }
        self.transfer(files, to, cut).await;
    }

    pub async fn rename(self: &Rc<Self>) {
        let (Some(i), Some(p)) = (self.selected_infos().pop(), self.selected().pop()) else { return };
        let (Some(dir), Some(old)) = (p.parent(), p.file_name().map(|n| n.to_string_lossy().into_owned())) else { return };
        let Some(name) = dialogs::ask_name(&self.window, "Rename", "_Rename", dir, &old, Some(&old), items::is_dir(&i)).await else { return };
        if name == old {
            return;
        }
        let to = dir.join(&name);
        match ops::rename(&p, &to) {
            Ok(()) => {
                self.want(vec![to.clone()]);
                self.set_undo(&format!("Renamed to “{name}”"), Undo::Moved(vec![(p, to)]));
            }
            Err(e) => dialogs::failed(&self.window, "The Name Did Not Change", &[ops::explain(&e)]),
        }
    }

    /// Selected folders that can keep how they look.
    fn own_folders(&self) -> Vec<PathBuf> {
        let mut f = self.selected_folders();
        if f.iter().any(|p| remote::is_remote(p)) {
            f.clear();
        }
        f
    }

    /// Choose a color and an icon for the selected folders.
    fn folder_look(self: &Rc<Self>) {
        let folders = self.own_folders();
        let (weak, f) = (Rc::downgrade(self), folders.clone());
        splash_folder::customize(&self.window, folders, move || {
            let (weak, f) = (weak.clone(), f.clone());
            // the folder that is shown follows by itself, a little later;
            // what a search found does not
            glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
                let Some(w) = weak.upgrade() else { return };
                if let Some(store) = w.filtered.model().and_downcast::<gio::ListStore>().filter(|_| w.is_searching()) {
                    for n in 0..store.n_items() {
                        let p = store.item(n).and_downcast::<gio::FileInfo>().and_then(|i| items::path(&i)).filter(|p| f.contains(p));
                        if let Some(i) = p.and_then(|p| items::info(&p)) {
                            store.splice(n, 1, &[i]);
                        }
                    }
                }
                // new items are not selected any more
                if w.selected().is_empty() && f.iter().all(|p| p.exists()) {
                    w.want(f);
                }
            });
        });
    }

    async fn new_folder(self: &Rc<Self>) {
        self.make(New::Folder).await;
    }

    /// Something new in this folder.
    pub async fn make(self: &Rc<Self>, new: New) {
        let Some(dir) = self.folder() else { return };
        let name = ops::free_name(&dir.join(new.name())).file_name().unwrap_or_default().to_string_lossy().into_owned();
        let folder = new == New::Folder;
        let Some(name) = dialogs::ask_name(&self.window, new.title(), "_Create", &dir, &name, None, folder).await else { return };
        let to = dir.join(name);
        let path = to.clone();
        // a template can be large
        match gio::spawn_blocking(move || new.make(&path)).await {
            Ok(Ok(())) => self.want(vec![to]),
            Ok(Err(e)) => dialogs::failed(&self.window, if folder { "The Folder Was Not Made" } else { "The File Was Not Made" }, &[ops::explain(&e)]),
            Err(_) => self.say("The file was not made"),
        }
    }

    fn show_templates(self: &Rc<Self>) {
        let Some(dir) = newfile::templates() else { return };
        match std::fs::create_dir_all(&dir) {
            Ok(()) => self.go(Place::Folder(dir)),
            Err(e) => dialogs::failed(&self.window, "The Folder Cannot Be Opened", &[ops::explain(&e)]),
        }
    }

    pub async fn trash(self: &Rc<Self>, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let r = self
            .job(&format!("Moving {} to the trash", count(files.len())), move |p| {
                let mut r = Report::default();
                for f in files {
                    if p.stop.load(Relaxed) {
                        break;
                    }
                    // a server or the cloud would get a folder of files that
                    // only this program knows
                    if remote::is_remote(&f) {
                        r.moved.push((PathBuf::new(), f));
                        continue;
                    }
                    match gio::File::for_path(&f).trash(gio::Cancellable::NONE) {
                        Ok(()) => r.moved.push((f, PathBuf::new())),
                        // no trash on this drive: ask
                        Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => r.moved.push((PathBuf::new(), f)),
                        Err(e) => r.errors.push(e.message().to_string()),
                    }
                }
                r
            })
            .await;
        let (done, not): (Vec<_>, Vec<_>) = r.moved.into_iter().partition(|(f, _)| !f.as_os_str().is_empty());
        if !done.is_empty() {
            self.set_undo(&format!("{} moved to the trash", count(done.len())), Undo::Trashed(done.into_iter().map(|d| d.0).collect()));
        }
        if !r.errors.is_empty() {
            dialogs::failed(&self.window, "Not Everything Went to the Trash", &r.errors);
        }
        let not: Vec<PathBuf> = not.into_iter().map(|d| d.1).collect();
        let text = |not: &[PathBuf]| match not.first().and_then(|p| remote::of(p)) {
            Some(r) if r.kind.cloud => format!("{} will be deleted from “{}”. Whether it can be brought back is up to {}: look for a trash on its website.", count(not.len()), r.name, r.kind.label),
            Some(r) => format!("“{}” has no trash. {} cannot be brought back after deleting.", r.name, count(not.len())),
            None => format!("This drive has no trash. {} cannot be brought back after deleting.", count(not.len())),
        };
        if !not.is_empty() && dialogs::ask(&self.window, if remote::is_remote(&not[0]) { "Delete?" } else { "Delete Permanently?" }, &text(&not), "_Delete").await {
            self.remove(not).await;
        }
    }

    async fn remove(self: &Rc<Self>, files: Vec<PathBuf>) {
        let r = self.job(&format!("Deleting {}", count(files.len())), move |p| ops::delete(&files, p)).await;
        if !r.errors.is_empty() {
            dialogs::failed(&self.window, "Not Everything Was Deleted", &r.errors);
        }
    }

    fn selected_trash(&self) -> Vec<trash::Item> {
        let s = self.selected();
        self.trashed.borrow().iter().filter(|t| s.contains(&t.path)).cloned().collect()
    }

    pub async fn delete(self: &Rc<Self>) {
        let files = self.selected();
        if files.is_empty() || !dialogs::ask(&self.window, "Delete Permanently?", &format!("{} cannot be brought back after deleting.", count(files.len())), "_Delete").await {
            return;
        }
        if !self.is_trash() {
            return self.remove(files).await;
        }
        let t: Vec<trash::Item> = self.trashed.borrow().iter().filter(|t| files.contains(&t.path)).cloned().collect();
        self.empty(t).await;
    }

    async fn empty_trash(self: &Rc<Self>) {
        let t = trash::list(&trash::dirs());
        if !t.is_empty() && dialogs::ask(&self.window, "Empty the Trash?", &format!("{} cannot be brought back after this.", count(t.len())), "_Empty Trash").await {
            self.empty(t).await;
        }
    }

    async fn empty(self: &Rc<Self>, t: Vec<trash::Item>) {
        let r = self.job(&format!("Deleting {}", count(t.len())), move |p| trash::delete(&t, p)).await;
        if !r.errors.is_empty() {
            dialogs::failed(&self.window, "Not Everything Was Deleted", &r.errors);
        }
        if self.is_trash() {
            self.reload();
        }
    }

    pub async fn restore(self: &Rc<Self>) {
        let t = self.selected_trash();
        self.put_back(t).await;
    }

    async fn put_back(self: &Rc<Self>, t: Vec<trash::Item>) {
        let r = self.job(&format!("Restoring {}", count(t.len())), move |p| trash::restore(&t, p)).await;
        if !r.moved.is_empty() {
            self.say(&format!("{} restored", count(r.moved.len())));
            if self.is_trash() {
                self.reload();
            } else {
                self.want(r.moved.into_iter().map(|m| m.1).collect());
            }
        }
        if !r.errors.is_empty() {
            dialogs::failed(&self.window, "Not Everything Was Restored", &r.errors);
        }
    }

    pub async fn undo(self: &Rc<Self>) {
        let Some(u) = self.undo.take() else { return };
        self.undo_toast(None);
        self.window.action_set_enabled("win.undo", false);
        match u {
            Undo::Trashed(paths) => {
                // newest first: the one this was about
                let all = trash::list(&trash::dirs());
                let t = paths.iter().filter_map(|p| all.iter().find(|t| t.origin == *p).cloned()).collect();
                self.put_back(t).await;
            }
            Undo::Moved(pairs) => {
                let r = self
                    .job("Undoing", move |p| {
                        let mut r = Report::default();
                        for (was, is) in pairs {
                            match ops::rename(&is, &was) {
                                Ok(()) => r.moved.push((is, was)),
                                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                                    let dir = was.parent().unwrap_or(Path::new("/"));
                                    let x = ops::transfer(&[is], dir, true, ops::Taken::KeepBoth, p);
                                    r.moved.extend(x.moved);
                                    r.errors.extend(x.errors);
                                }
                                Err(e) => r.errors.push(format!("“{}”: {}", places::name(&is), ops::explain(&e))),
                            }
                        }
                        r
                    })
                    .await;
                self.want(r.moved.into_iter().map(|m| m.1).filter(|p| p.parent().map(Into::into) == self.folder()).collect());
                if !r.errors.is_empty() {
                    dialogs::failed(&self.window, "Not Everything Went Back", &r.errors);
                }
            }
        }
    }

    pub async fn extract(self: &Rc<Self>) {
        let Some(p) = self.selected().pop() else { return };
        self.say("Extracting…");
        let _hold = self.app.hold();
        match dialogs::extract(p).await {
            Ok(to) => self.want(vec![to]),
            Err(e) => dialogs::failed(&self.window, "The Archive Was Not Extracted", &[e]),
        }
    }

    async fn compress(self: &Rc<Self>) {
        let files = self.selected();
        let Some(dir) = files.first().and_then(|f| f.parent()).map(PathBuf::from) else { return };
        // found ones come from several places
        let names: Vec<std::ffi::OsString> = files.iter().filter(|f| f.parent() == Some(&dir)).filter_map(|f| f.file_name().map(Into::into)).collect();
        let base = if names.len() == 1 { ops::split_name(&names[0].to_string_lossy(), files[0].is_dir()).0.to_string() } else { "Archive".into() };
        let name = ops::free_name(&dir.join(format!("{base}.zip"))).file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(name) = dialogs::ask_name(&self.window, "Compress", "_Compress", &dir, &name, None, false).await else { return };
        let known = [".zip", ".7z", ".tar", ".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2", ".tgz", ".txz"];
        let name = if known.iter().any(|k| name.ends_with(k)) { name } else { format!("{name}.zip") };
        self.pack(dir.clone(), names, ops::free_name(&dir.join(name))).await;
    }

    pub async fn pack(self: &Rc<Self>, dir: PathBuf, names: Vec<std::ffi::OsString>, to: PathBuf) {
        self.say("Compressing…");
        let _hold = self.app.hold();
        match dialogs::compress(dir, names, to).await {
            Ok(to) => self.want(vec![to]),
            Err(e) => dialogs::failed(&self.window, "The Archive Was Not Made", &[e]),
        }
    }

    // ---- the sidebar ----

    fn fill_path(self: &Rc<Self>) {
        while let Some(c) = self.path.first_child() {
            self.path.remove(&c);
        }
        let mut parts: Vec<(String, Place)> = Vec::new();
        match self.place() {
            Place::Trash => parts.push(("Trash".into(), Place::Trash)),
            Place::Folder(p) => {
                let home = glib::home_dir();
                let mut at = Some(p.as_path());
                while let Some(d) = at {
                    // a server starts with its name, not with where it is
                    let is_home = d == home || d.parent() == Some(&remote::mounts());
                    if is_home && d != home {
                        parts.push((places::name(d), Place::Folder(d.into())));
                        break;
                    }
                    parts.push((if is_home { "Home".into() } else { places::name(d) }, Place::Folder(d.into())));
                    at = if is_home { None } else { d.parent() };
                }
                parts.reverse();
            }
        }
        let last = parts.len() - 1;
        for (i, (name, place)) in parts.into_iter().enumerate() {
            if i > 0 {
                self.path.append(&gtk::Label::builder().label("›").css_classes(["dim-label"]).build());
            }
            let b = gtk::Button::builder().label(&name).css_classes(["flat"]).build();
            if let Some(l) = b.child().and_downcast::<gtk::Label>() {
                l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                l.set_max_width_chars(24);
                l.set_width_chars(name.chars().count().min(12) as i32);
            }
            if i == last {
                b.add_css_class("current");
            }
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                match weak.upgrade() {
                    // you are there: change it
                    Some(w) if i == last && place != Place::Trash => w.type_path(),
                    Some(w) => w.go(place.clone()),
                    None => {}
                }
            });
            self.path.append(&b);
        }
    }

    pub fn refresh_sidebar(self: &Rc<Self>) {
        self.spawn(|w| async move {
            let argv: Vec<&OsStr> = places::LSBLK.iter().map(OsStr::new).collect();
            let drives = dialogs::run(&argv).await.map(|j| places::drives(&j)).unwrap_or_default();
            w.fill_sidebar(drives);
            // a drive that was pulled out
            if w.folder().is_some_and(|f| !remote::is_remote(&f) && !f.exists()) && w.window.is_visible() {
                w.items_changed();
            }
        });
    }

    fn fill_sidebar(self: &Rc<Self>, drives: Vec<places::Drive>) {
        self.sidebar.remove_all();
        self.targets.borrow_mut().clear();
        let named = |name: &str| gio::ThemedIcon::new(name).upcast::<gio::Icon>();
        let add = |icon: gio::Icon, name: &str, target: Target, button: Option<gtk::Button>| {
            let b = gtk::Box::builder().spacing(10).build();
            b.append(&gtk::Image::from_gicon(&icon));
            b.append(&gtk::Label::builder().label(name).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build());
            if let Some(x) = button {
                b.append(&x);
            }
            let row = gtk::ListBoxRow::builder().child(&b).build();
            match &target {
                Target::Go(Place::Folder(p)) => {
                    row.set_tooltip_text(Some(&p.display().to_string()));
                    let p = p.clone();
                    row.add_controller(self.drop_target(move || Some(p.clone()).filter(|p| p.is_dir())));
                }
                Target::Go(Place::Trash) => {
                    let t = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::MOVE);
                    let weak = Rc::downgrade(self);
                    t.connect_drop(move |_, v, _, _| {
                        let (Some(w), Ok(l)) = (weak.upgrade(), v.get::<gdk::FileList>()) else { return false };
                        let files = l.files().iter().filter_map(|f| f.path()).collect();
                        w.spawn(|w| async move { w.trash(files).await });
                        true
                    });
                    row.add_controller(t);
                }
                Target::Remote(r) => {
                    row.set_tooltip_text(Some(r.kind.label));
                    let q = r.clone();
                    row.add_controller(self.drop_target(move || q.is_mounted().then(|| q.path())));
                    let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
                    let (weak, r) = (Rc::downgrade(self), r.clone());
                    click.connect_pressed(move |g, _, x, y| {
                        if let (Some(w), Some(b)) = (weak.upgrade(), g.widget()) {
                            g.set_state(gtk::EventSequenceState::Claimed);
                            w.remote_menu(&b, x, y, &r);
                        }
                    });
                    row.add_controller(click);
                }
                Target::Mount(_) | Target::AddServer => {}
            }
            if let Target::Go(p) = &target {
                let p = p.clone();
                row.add_controller(self.middle_click(move || Some(p.clone())));
            }
            self.sidebar.append(&row);
            self.targets.borrow_mut().push(target);
        };
        let folders = places::folders();
        for (icon, name, p) in &folders {
            add(named(icon), name, Target::Go(Place::Folder(p.clone())), None);
        }
        add(named("user-trash-symbolic"), "Trash", Target::Go(Place::Trash), None);
        let first_bookmark = self.targets.borrow().len();
        for (name, p) in self.bookmarks.list().into_iter().filter(|(_, p)| (remote::is_remote(p) || p.is_dir()) && !folders.iter().any(|f| f.2 == *p)) {
            let x = ui::icon_button("window-close-symbolic", "Remove Bookmark");
            x.add_css_class("flat");
            let (weak, q) = (Rc::downgrade(self), p.clone());
            x.connect_clicked(move |_| {
                if let Some(w) = weak.upgrade() {
                    let _ = w.bookmarks.set(&q, false);
                    w.refresh_sidebar();
                }
            });
            add(named("folder-symbolic"), &name, Target::Go(Place::Folder(p)), Some(x));
        }
        let first_drive = self.targets.borrow().len();
        add(named("drive-harddisk-symbolic"), "Computer", Target::Go(Place::Folder("/".into())), None);
        for d in drives {
            let icon = if d.removable { "drive-removable-media-symbolic" } else { "drive-harddisk-symbolic" };
            match d.mount.clone() {
                Some(m) => {
                    let x = ui::icon_button("media-eject-symbolic", "Eject");
                    x.add_css_class("flat");
                    let weak = Rc::downgrade(self);
                    let (name, d) = (d.name.clone(), d.clone());
                    x.connect_clicked(move |_| {
                        if let Some(w) = weak.upgrade() {
                            w.eject(d.clone());
                        }
                    });
                    add(named(icon), &name, Target::Go(Place::Folder(m)), Some(x));
                }
                None => add(named(icon), &d.name, Target::Mount(d.device.clone()), None),
            }
        }
        // servers and accounts, when there is something that reaches them
        let mut firsts = [usize::MAX; 2];
        if remote::is_installed() {
            let all = remotes_ui::shown();
            for cloud in [false, true] {
                // without an account there is no heading; Settings links them
                if !cloud || all.iter().any(|r| r.kind.cloud) {
                    firsts[cloud as usize] = self.targets.borrow().len();
                }
                for r in all.iter().filter(|r| r.kind.cloud == cloud) {
                    let x = r.is_mounted().then(|| {
                        let x = ui::icon_button("media-eject-symbolic", "Disconnect");
                        x.add_css_class("flat");
                        let (weak, r) = (Rc::downgrade(self), r.clone());
                        x.connect_clicked(move |_| {
                            if let Some(w) = weak.upgrade() {
                                let r = r.clone();
                                w.spawn(|w| async move { w.close_remote(r).await; });
                            }
                        });
                        x
                    });
                    add(r.kind.icon(), &r.name, Target::Remote(r.clone()), x);
                }
                if !cloud {
                    add(named("list-add-symbolic"), "Add a Server…", Target::AddServer, None);
                }
            }
        }
        self.sidebar.set_header_func(move |row, _| {
            let title = match row.index() as usize {
                i if i == firsts[0] => Some("Network"),
                i if i == firsts[1] => Some("Cloud"),
                i if i == first_drive => Some("Drives"),
                i if i == first_bookmark => Some("Bookmarks"),
                _ => None,
            };
            row.set_header(title.map(|t| gtk::Label::builder().label(t).xalign(0.0).css_classes(["section"]).build()).as_ref());
        });
        self.mark_sidebar();
    }

    fn mark_sidebar(&self) {
        let place = self.place();
        let at = self.targets.borrow().iter().position(|t| match (t, &place) {
            (Target::Go(p), _) => *p == place,
            (Target::Remote(r), Place::Folder(p)) => r.path() == *p,
            _ => false,
        });
        self.sidebar.select_row(at.and_then(|i| self.sidebar.row_at_index(i as i32)).as_ref());
    }

    fn remote_menu(self: &Rc<Self>, at: &gtk::Widget, x: f64, y: f64, r: &Remote) {
        let p = gtk::Popover::builder().has_arrow(false).css_classes(["menu"]).build();
        let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        let item = |label: &str, f: Box<dyn Fn(Rc<Window>, Remote)>| {
            let i = gtk::Button::builder().css_classes(["flat", "menu-item"]).child(&gtk::Label::builder().label(label).xalign(0.0).build()).build();
            let (weak, r, p) = (Rc::downgrade(self), r.clone(), p.downgrade());
            i.connect_clicked(move |_| {
                if let Some(p) = p.upgrade() {
                    p.popdown();
                }
                if let Some(w) = weak.upgrade() {
                    f(w, r.clone());
                }
            });
            b.append(&i);
        };
        item("Open", Box::new(|w, r| w.open_remote(r, None)));
        if r.is_mounted() {
            item("Disconnect", Box::new(|w, r| w.spawn(|w| async move { w.close_remote(r).await; })));
        }
        if !r.kind.cloud {
            item("Remove…", Box::new(|w, r| w.spawn(|w| async move { w.remove_remote(r).await })));
        } else if glib::find_program_in_path("splash-settings").is_some() {
            item("Account Settings", Box::new(|w, _| {
                if let Err(e) = gio::Subprocess::newv(&["splash-settings".as_ref(), "accounts".as_ref()], gio::SubprocessFlags::NONE) {
                    w.say(e.message());
                }
            }));
        }
        p.set_child(Some(&b));
        // on the window: the row goes when the list is filled again
        let (x, y) = at.compute_point(&self.window, &gtk::graphene::Point::new(x as f32, y as f32)).map_or((x, y), |p| (p.x() as f64, p.y() as f64));
        p.set_parent(&self.window);
        p.set_halign(gtk::Align::Start);
        p.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        p.connect_closed(|p| {
            let p = p.clone();
            glib::timeout_add_local_once(Duration::from_millis(500), move || p.unparent());
        });
        p.popup();
    }

    fn mount(self: &Rc<Self>, device: String) {
        self.spawn(|w| async move {
            match dialogs::run(&["udisksctl".as_ref(), "mount".as_ref(), "--block-device".as_ref(), device.as_ref()]).await {
                // "Mounted /dev/sdb1 at /run/media/me/Photos"
                Ok(out) => {
                    let out = String::from_utf8_lossy(&out).into_owned();
                    if let Some((_, at)) = out.trim().split_once(" at ") {
                        w.go(Place::Folder(at.trim_end_matches('.').into()));
                    }
                    w.refresh_sidebar();
                }
                Err(e) => dialogs::failed(&w.window, "The Drive Cannot Be Opened", &[e]),
            }
        });
    }

    fn eject(self: &Rc<Self>, d: places::Drive) {
        // not while we look at it
        if let Some(m) = &d.mount {
            self.leave_below(m);
        }
        self.spawn(|w| async move {
            let device = OsStr::new(&d.device);
            match dialogs::run(&["udisksctl".as_ref(), "unmount".as_ref(), "--block-device".as_ref(), device]).await {
                Ok(_) => {
                    // fails when another partition is in use: then it stays on
                    let off = d.removable && dialogs::run(&["udisksctl".as_ref(), "power-off".as_ref(), "--block-device".as_ref(), device]).await.is_ok();
                    w.say(&if off { format!("You can unplug “{}”", d.name) } else { format!("“{}” is closed", d.name) });
                }
                Err(e) => dialogs::failed(&w.window, "The Drive Is Still in Use", &[e]),
            }
            w.refresh_sidebar();
        });
    }
}

fn count(n: usize) -> String {
    if n == 1 { "1 item".into() } else { format!("{n} items") }
}

/// For the clipboard and dragging: GTK's list of files, and what other file
/// managers use to say that they were cut.
/// Are these on the disk of the folder `to`?
fn same_disk(files: &[PathBuf], to: &Path) -> bool {
    let dev = |p: &Path| p.symlink_metadata().ok().map(|m| std::os::unix::fs::MetadataExt::dev(&m));
    files.iter().all(|f| dev(f).is_some() && dev(f) == dev(to))
}

fn provider(p: &[PathBuf], cut: bool) -> gdk::ContentProvider {
    let files: Vec<gio::File> = p.iter().map(gio::File::for_path).collect();
    let uris: Vec<String> = files.iter().map(|f| f.uri().into()).collect();
    let text = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()),
        gdk::ContentProvider::for_bytes(COPIED, &glib::Bytes::from_owned(text.into_bytes())),
    ])
}
