//! A Files window as the file chooser: the folder view as usual, and a
//! bar below it with the name (to save), the file types, the app's own
//! choices and the buttons. Opening a file (double click, Enter) picks it.

use super::{Place, Window};
use crate::chooser::{Answer, Choice, Filter, Mode, Request};
use crate::items;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// Which files the view shows in chooser mode.
#[derive(Default)]
pub struct Shown {
    pub filter: Option<Filter>,
    pub folders_only: bool,
}

impl Shown {
    pub fn lets_through(&self, i: &gio::FileInfo) -> bool {
        if items::is_dir(i) {
            return true;
        }
        if self.folders_only {
            return false;
        }
        let name = i.name();
        let kind = crate::items::content_type(i);
        self.filter.as_ref().is_none_or(|f| f.matches(&name.to_string_lossy(), kind.as_deref()))
    }
}

enum ChoiceWidget {
    List(gtk::DropDown, Vec<String>),
    Check(gtk::CheckButton),
}

/// Hears the answer, once.
pub type Done = Box<dyn FnOnce(Answer)>;

pub struct State {
    request: Request,
    done: RefCell<Option<Done>>,
    name: Option<gtk::Entry>,
    filters: Vec<Filter>,
    filter_list: Option<gtk::DropDown>,
    choices: Vec<(String, ChoiceWidget)>,
    pub accept: gtk::Button,
}

impl State {
    fn answer(&self, paths: Vec<PathBuf>) {
        let choices = self
            .choices
            .iter()
            .map(|(id, w)| {
                let value = match w {
                    ChoiceWidget::List(d, ids) => ids.get(d.selected() as usize).cloned().unwrap_or_default(),
                    ChoiceWidget::Check(c) => c.is_active().to_string(),
                };
                (id.clone(), value)
            })
            .collect();
        let filter = self.filter_list.as_ref().and_then(|d| self.filters.get(d.selected() as usize).cloned());
        if let Some(done) = self.done.borrow_mut().take() {
            done(Answer::Chosen { paths, choices, filter });
        }
    }
}

fn default_title(mode: &Mode) -> &'static str {
    match mode {
        Mode::Open => "Open File",
        Mode::OpenMultiple => "Open Files",
        Mode::Folder => "Select a Folder",
        Mode::Folders => "Select Folders",
        Mode::Save => "Save File",
        Mode::SaveFiles(_) => "Save Files Into",
    }
}

fn choice_widget(c: &Choice) -> (gtk::Widget, ChoiceWidget) {
    if c.options.is_empty() {
        let check = gtk::CheckButton::builder().label(c.label.replace('_', "")).active(c.selected == "true").build();
        return (check.clone().upcast(), ChoiceWidget::Check(check));
    }
    let labels: Vec<&str> = c.options.iter().map(|(_, l)| l.as_str()).collect();
    let list = gtk::DropDown::from_strings(&labels);
    if let Some(i) = c.options.iter().position(|(id, _)| *id == c.selected) {
        list.set_selected(i as u32);
    }
    let row = gtk::Box::builder().spacing(6).build();
    row.append(&gtk::Label::new(Some(&c.label.replace('_', ""))));
    row.append(&list);
    (row.upcast(), ChoiceWidget::List(list, c.options.iter().map(|(id, _)| id.clone()).collect()))
}

impl Window {
    /// A window that chooses files for another app; `done` hears the answer
    /// once (Cancelled when the window closes without one).
    pub fn chooser(app: &adw::Application, request: Request, done: Done) -> Rc<Window> {
        let w = Window::new(app, Place::Folder(request.start_folder()));
        let title = if request.title.is_empty() { default_title(&request.mode) } else { request.title.as_str() };
        w.window.set_title(Some(title));
        w.side_title.set_title(title);

        // the bar below the files
        let bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["chooser"])
            .build();
        let name = request.mode.eq(&Mode::Save).then(|| {
            let entry = gtk::Entry::builder().hexpand(true).activates_default(true).build();
            let label = gtk::Label::builder().label("Name").mnemonic_widget(&entry).build();
            let row = gtk::Box::builder().spacing(12).build();
            row.append(&label);
            row.append(&entry);
            bar.append(&row);
            entry
        });
        let row = gtk::Box::builder().spacing(12).build();
        let mut filters = request.filters.clone();
        if filters.is_empty() {
            filters.extend(request.current_filter.clone());
        }
        let filter_list = (!filters.is_empty()).then(|| {
            let names: Vec<&str> = filters.iter().map(|f| f.name.as_str()).collect();
            let list = gtk::DropDown::from_strings(&names);
            list.set_tooltip_text(Some("File Types"));
            let current = request.current_filter.as_ref().and_then(|c| filters.iter().position(|f| f == c || f.name == c.name));
            list.set_selected(current.unwrap_or(0) as u32);
            row.append(&list);
            list
        });
        let mut choices = Vec::new();
        for c in &request.choices {
            let (widget, choice) = choice_widget(c);
            row.append(&widget);
            choices.push((c.id.clone(), choice));
        }
        row.append(&gtk::Box::builder().hexpand(true).build());
        let cancel = gtk::Button::with_label("Cancel");
        let accept = gtk::Button::builder().label(request.accept()).css_classes(["suggested-action"]).build();
        row.append(&cancel);
        row.append(&accept);
        bar.append(&row);
        if let Some(content) = w.split.content().and_downcast::<adw::ToolbarView>() {
            content.add_bottom_bar(&bar);
        }
        w.window.set_default_widget(Some(&accept));

        // what the view shows
        {
            let mut shown = w.shown.borrow_mut();
            shown.folders_only = request.mode.folders();
            shown.filter = filter_list.as_ref().and_then(|l| filters.get(l.selected() as usize).cloned());
        }
        w.filter.changed(gtk::FilterChange::Different);
        if let Some(list) = &filter_list {
            let (weak, filters) = (Rc::downgrade(&w), filters.clone());
            list.connect_selected_notify(move |l| {
                let Some(w) = weak.upgrade() else { return };
                w.shown.borrow_mut().filter = filters.get(l.selected() as usize).cloned();
                w.filter.changed(gtk::FilterChange::Different);
            });
        }

        if let Some(entry) = &name {
            let suggested = request.current_name.clone().or_else(|| {
                request.current_file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned())
            });
            entry.set_text(suggested.as_deref().unwrap_or(""));
        }
        let state = Rc::new(State { request, done: RefCell::new(Some(done)), name: name.clone(), filters, filter_list, choices, accept: accept.clone() });
        w.chooser.replace(Some(state.clone()));
        w.window.action_set_enabled("win.new-tab", false);

        let weak = Rc::downgrade(&w);
        accept.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.chooser_accept();
            }
        });
        let window = w.window.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(w) = window.upgrade() {
                w.close();
            }
        });
        // closing without an answer is Cancel
        let s = Rc::downgrade(&state);
        w.window.connect_close_request(move |_| {
            if let Some(done) = s.upgrade().and_then(|s| s.done.borrow_mut().take()) {
                done(Answer::Cancelled);
            }
            glib::Propagation::Proceed
        });
        // Escape cancels, unless something inside (the search) takes it
        let keys = gtk::EventControllerKey::new();
        let window = w.window.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(w) = window.upgrade() {
                    w.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        w.window.add_controller(keys);
        if let Some(entry) = &name {
            // the name without its extension, ready to type over
            let text = entry.text();
            let stem = text.rfind('.').filter(|i| *i > 0).unwrap_or(text.len());
            let e = entry.clone();
            glib::idle_add_local_once(move || {
                e.grab_focus();
                e.select_region(0, text[..stem].chars().count() as i32);
            });
        }
        w
    }

    /// The chooser's state, in chooser mode.
    pub fn chooser_state(&self) -> Option<Rc<State>> {
        self.chooser.borrow().clone()
    }

    /// Opening (double click, Enter) in chooser mode: into a folder, or pick.
    pub(super) fn chooser_activated(self: &Rc<Self>) {
        if let [i] = self.selected_infos().as_slice() {
            if items::is_dir(i) && !self.chooser_state().is_some_and(|s| s.request.mode.folders() && s.request.mode.many()) {
                if let Some(p) = items::path(i) {
                    self.go(Place::Folder(p));
                }
                return;
            }
        }
        self.chooser_accept();
    }

    /// A file picked in Save mode gives its name.
    pub(super) fn chooser_selection_changed(&self) {
        let Some(state) = self.chooser_state() else { return };
        let selected = self.selected_infos();
        let (Some(entry), [i]) = (&state.name, selected.as_slice()) else { return };
        if !items::is_dir(i) && !entry.has_focus() {
            entry.set_text(&i.display_name());
        }
    }

    /// The accept button.
    pub fn chooser_accept(self: &Rc<Self>) {
        let Some(state) = self.chooser_state() else { return };
        let Some(folder) = self.folder() else {
            return self.say("Choose a folder first");
        };
        let selected = self.selected_infos();
        let dirs: Vec<PathBuf> = selected.iter().filter(|i| items::is_dir(i)).filter_map(items::path).collect();
        let files: Vec<PathBuf> = selected.iter().filter(|i| !items::is_dir(i)).filter_map(items::path).collect();
        let paths = match &state.request.mode {
            Mode::Open | Mode::OpenMultiple if files.is_empty() => {
                if let [dir] = dirs.as_slice() {
                    return self.go(Place::Folder(dir.clone()));
                }
                return self.say("Choose a file");
            }
            Mode::Open => files[..1].to_vec(),
            Mode::OpenMultiple => files,
            Mode::Folder => vec![dirs.first().cloned().unwrap_or(folder)],
            Mode::Folders => if dirs.is_empty() { vec![folder] } else { dirs },
            Mode::Save => {
                let name = state.name.as_ref().map(|e| e.text().trim().to_string()).unwrap_or_default();
                if name.is_empty() {
                    return self.say("Give it a name");
                }
                let path = if name.starts_with('/') { PathBuf::from(&name) } else { folder.join(&name) };
                if path.is_dir() {
                    if let Some(e) = &state.name {
                        e.set_text("");
                    }
                    return self.go(Place::Folder(path));
                }
                vec![path]
            }
            Mode::SaveFiles(names) => {
                let into = if let [dir] = dirs.as_slice() { dir.clone() } else { folder };
                names.iter().map(|n| into.join(n)).collect()
            }
        };
        let taken: Vec<&PathBuf> = if state.request.mode.saves() { paths.iter().filter(|p| p.exists()).collect() } else { Vec::new() };
        if taken.is_empty() {
            state.answer(paths);
            self.window.close();
            return;
        }
        let heading = match taken.as_slice() {
            [one] => format!("Replace “{}”?", one.file_name().unwrap_or_default().to_string_lossy()),
            many => format!("Replace {} Files?", many.len()),
        };
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body("A file with that name is already in this folder. Replacing it overwrites what it holds.")
            .build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("replace", "Replace");
        dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let replaced = Rc::new(std::cell::Cell::new(false));
        let r = replaced.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "replace" {
                r.set(true);
                state.answer(paths.clone());
            }
        });
        // the window closes once the question is gone (closing the window
        // with a dialog on it closes only the dialog)
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |_| {
            if let (true, Some(w)) = (replaced.get(), weak.upgrade()) {
                w.window.close();
            }
        });
        dialog.present(Some(&self.window));
    }
}
