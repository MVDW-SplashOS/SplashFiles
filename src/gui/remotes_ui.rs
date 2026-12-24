//! Servers and cloud accounts in the window: adding, opening, taking away.

use super::{Place, Window};
use crate::dialogs;
use crate::remote::{self, Address, Input, Kind, Nearby, Question, Remote, Setup, KINDS};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::rc::Rc;

fn page(title: &str, child: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    let clamp = adw::Clamp::builder().maximum_size(460).margin_top(6).margin_bottom(24).margin_start(12).margin_end(12).child(child).build();
    view.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).child(&clamp).build()));
    adw::NavigationPage::builder().title(title).child(&view).build()
}

fn to_top(w: &gtk::Label) {
    if let Some(s) = w.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() {
        s.vadjustment().set_value(0.0);
    }
}

fn column() -> gtk::Box {
    gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build()
}

/// One of the fields of a form.
enum Entry {
    Text(gtk::Editable),
    Switch(adw::SwitchRow),
}

impl Entry {
    fn value(&self) -> String {
        match self {
            Entry::Text(e) => e.text().into(),
            Entry::Switch(s) => if s.is_active() { "true".into() } else { String::new() },
        }
    }
}

impl Window {
    /// Show what is on it. `inside`: a folder there.
    pub fn open_remote(self: &Rc<Self>, r: Remote, inside: Option<PathBuf>) {
        if self.opening.replace(true) {
            return;
        }
        self.spawn(|w| async move {
            // one that is open already needs no message
            let toast = adw::Toast::builder().title(glib::markup_escape_text(&format!("Connecting to {}…", r.name))).timeout(0).build();
            if !r.is_mounted() {
                w.toasts.add_toast(toast.clone());
            }
            let opened = remote::open(&r).await;
            toast.dismiss();
            w.opening.set(false);
            match opened {
                Ok(at) => w.go(Place::Folder(inside.unwrap_or(at))),
                Err(e) => dialogs::failed(&w.window, &format!("“{}” Cannot Be Opened", r.name), &[e]),
            }
            w.refresh_sidebar();
        });
    }

    fn leave(self: &Rc<Self>, r: &Remote) {
        if self.folder().is_some_and(|f| f.starts_with(r.path())) {
            self.go(Place::Folder(glib::home_dir()));
        }
    }

    /// true when it is closed now.
    pub async fn close_remote(self: &Rc<Self>, r: Remote) -> bool {
        self.leave(&r);
        let n = remote::unsent(&r).await;
        if n > 0 && !dialogs::ask(&self.window, "Files Are Still Being Sent", &format!("{} {} not on “{}” yet. {} sent when you open it again on this computer.", super::count(n as usize), if n == 1 { "is" } else { "are" }, r.name, if n == 1 { "It is" } else { "They are" }), "Disconnect _Anyway").await {
            return false;
        }
        let done = remote::close(&r).await;
        if let Err(e) = &done {
            dialogs::failed(&self.window, &format!("“{}” Is Still Open", r.name), &[e.clone()]);
        }
        self.refresh_sidebar();
        done.is_ok()
    }

    pub async fn remove_remote(self: &Rc<Self>, r: Remote) {
        let text = if r.kind.cloud {
            format!("Your files stay in {}. Files forgets how to sign in. To take away its access as well, use the security settings of your account.", r.kind.label)
        } else {
            "The files stay on the server. Files forgets the address and how to sign in.".into()
        };
        if !dialogs::ask(&self.window, &format!("Remove “{}”?", r.name), &text, "_Remove").await || !self.close_remote(r.clone()).await {
            return;
        }
        if let Err(e) = remote::remove(&r) {
            dialogs::failed(&self.window, "It Was Not Removed", &[e]);
        }
        self.refresh_sidebar();
    }

    /// Choose what to add. For an address: straight to its form.
    pub fn add_remote(self: &Rc<Self>, cloud: bool, address: Option<Address>) -> adw::Dialog {
        let nav = adw::NavigationView::new();
        let title = if cloud { "Add an Account" } else { "Add a Server" };
        let d = adw::Dialog::builder().title(title).content_width(440).content_height(560).child(&nav).build();
        if let Some(a) = address {
            nav.add(&self.form(&d, &nav, remote::kind(a.kind), a.values()));
            d.present(Some(&self.window));
            return d;
        }
        let c = column();
        let group = adw::PreferencesGroup::new();
        for k in KINDS.iter().filter(|k| k.cloud == cloud) {
            let row = adw::ActionRow::builder().title(k.label).subtitle(k.about).activatable(true).build();
            row.add_prefix(&gtk::Image::from_icon_name(k.icon));
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let (weak, dialog, n) = (Rc::downgrade(self), d.downgrade(), nav.downgrade());
            row.connect_activated(move |_| {
                if let (Some(w), Some(d), Some(n)) = (weak.upgrade(), dialog.upgrade(), n.upgrade()) {
                    n.push(&w.form(&d, &n, k, HashMap::new()));
                }
            });
            group.add(&row);
        }
        c.append(&group);
        if !cloud && glib::find_program_in_path(remote::NEARBY[0]).is_some() {
            let near = adw::PreferencesGroup::builder().title("Nearby").description("Looking…").build();
            c.append(&near);
            let (weak, dialog, n) = (Rc::downgrade(self), d.downgrade(), nav.downgrade());
            glib::spawn_future_local(async move {
                let argv = remote::NEARBY.map(OsStr::new);
                let found = dialogs::run(&argv).await.map(|o| remote::nearby(&String::from_utf8_lossy(&o))).unwrap_or_default();
                near.set_description(found.is_empty().then_some("No computer here says that it shares files. Others can still be added by their address."));
                for Nearby { name, at } in found {
                    let k = remote::kind(at.kind);
                    let row = adw::ActionRow::builder().title(glib::markup_escape_text(&name)).subtitle(format!("{} · {}", k.label, at.host)).activatable(true).build();
                    row.add_prefix(&gtk::Image::from_icon_name(k.icon));
                    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                    let (weak, dialog, n) = (weak.clone(), dialog.clone(), n.clone());
                    row.connect_activated(move |_| {
                        if let (Some(w), Some(d), Some(n)) = (weak.upgrade(), dialog.upgrade(), n.upgrade()) {
                            n.push(&w.form(&d, &n, k, at.values()));
                        }
                    });
                    near.add(&row);
                }
            });
        }
        nav.add(&page(title, &c));
        d.present(Some(&self.window));
        d
    }

    fn form(self: &Rc<Self>, dialog: &adw::Dialog, nav: &adw::NavigationView, k: &'static Kind, values: HashMap<&'static str, String>) -> adw::NavigationPage {
        let c = column();
        let main = adw::PreferencesGroup::new();
        let extra = adw::ExpanderRow::builder().title("More").build();
        let mut entries: Vec<(&'static str, Entry)> = Vec::new();
        let connect = gtk::Button::builder().label(if k.browser { "_Sign In" } else { "_Connect" }).use_underline(true).halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build();
        let mut rows = 0;
        for f in k.fields {
            let preset = values.get(f.key).filter(|v| !v.is_empty());
            let row: gtk::Widget = match f.input {
                Input::Switch => {
                    let s = adw::SwitchRow::builder().title(f.label).build();
                    entries.push((f.key, Entry::Switch(s.clone())));
                    s.upcast()
                }
                Input::Secret => {
                    let e = adw::PasswordEntryRow::builder().title(f.label).build();
                    entries.push((f.key, Entry::Text(e.clone().upcast())));
                    e.upcast()
                }
                Input::Text | Input::File => {
                    let e = adw::EntryRow::builder().title(f.label).text(preset.map(String::as_str).unwrap_or("")).build();
                    if f.input == Input::File {
                        let b = gtk::Button::builder().icon_name("document-open-symbolic").tooltip_text("Choose a File").valign(gtk::Align::Center).css_classes(["flat"]).build();
                        let (row, w) = (e.downgrade(), self.window.downgrade());
                        b.connect_clicked(move |_| {
                            let (Some(row), Some(w)) = (row.upgrade(), w.upgrade()) else { return };
                            let start = gio::File::for_path(glib::home_dir().join(".ssh"));
                            glib::spawn_future_local(async move {
                                let d = gtk::FileDialog::builder().title("Key File").initial_folder(&start).build();
                                if let Some(p) = d.open_future(Some(&w)).await.ok().and_then(|f| f.path()) {
                                    row.set_text(&p.to_string_lossy());
                                }
                            });
                        });
                        e.add_suffix(&b);
                    }
                    entries.push((f.key, Entry::Text(e.clone().upcast())));
                    e.upcast()
                }
            };
            if let Some(e) = row.downcast_ref::<adw::EntryRow>() {
                let b = connect.downgrade();
                e.connect_entry_activated(move |_| {
                    if let Some(b) = b.upgrade() {
                        b.emit_clicked();
                    }
                });
            }
            if f.more {
                extra.add_row(&row);
                rows += 1;
                if preset.is_some() {
                    extra.set_expanded(true);
                }
            } else {
                main.add(&row);
            }
        }
        if rows > 0 {
            main.add(&extra);
        }
        let problem = gtk::Label::builder().wrap(true).css_classes(["error"]).visible(false).build();
        // on top: the button can be below the fold
        c.append(&problem);
        if k.browser {
            let text = format!("Your browser opens the page of {}. Come back here when you have signed in.", k.label);
            c.append(&gtk::Label::builder().label(text).wrap(true).justify(gtk::Justification::Center).build());
        }
        if !k.fields.is_empty() {
            c.append(&main);
        }
        if k.id == "drive" {
            c.append(&gtk::LinkButton::with_label("https://rclone.org/drive/#making-your-own-client-id", "How to Make a Client ID"));
        }
        c.append(&connect);
        let note = [k.note, "The sign-in is kept on this computer in a file that only you can read, but not encrypted."].iter().filter(|n| !n.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
        c.append(&gtk::Label::builder().label(note).wrap(true).justify(gtk::Justification::Center).css_classes(["caption", "dim-label"]).build());
        let (weak, dialog, nav) = (Rc::downgrade(self), dialog.downgrade(), nav.downgrade());
        connect.connect_clicked(move |_| {
            let (Some(w), Some(dialog), Some(nav)) = (weak.upgrade(), dialog.upgrade(), nav.upgrade()) else { return };
            let values = entries.iter().map(|(key, e)| (*key, e.value())).collect();
            match remote::options(k, &values, &glib::home_dir().join(".ssh")) {
                Ok((name, options)) => {
                    problem.set_visible(false);
                    let problem = problem.clone();
                    glib::spawn_future_local(async move {
                        if let Err(e) = w.sign_in(&dialog, &nav, k, name, options).await {
                            problem.set_label(&e);
                            problem.set_visible(!e.is_empty());
                            to_top(&problem);
                        }
                    });
                }
                Err(e) => {
                    problem.set_label(&e);
                    problem.set_visible(true);
                    to_top(&problem);
                }
            }
        });
        page(k.label, &c)
    }

    /// The page that waits, until it is linked or it failed.
    async fn sign_in(self: &Rc<Self>, dialog: &adw::Dialog, nav: &adw::NavigationView, k: &'static Kind, name: String, options: serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
        let status = adw::StatusPage::builder().title("Connecting…").build();
        let spinner = gtk::Spinner::builder().spinning(true).width_request(48).height_request(48).halign(gtk::Align::Center).build();
        let again = gtk::Button::builder().label("_Open the Page Again").use_underline(true).halign(gtk::Align::Center).css_classes(["pill"]).visible(false).build();
        let c = column();
        c.append(&spinner);
        c.append(&again);
        status.set_child(Some(&c));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&status));
        let waiting = adw::NavigationPage::builder().title(k.label).child(&view).build();
        let setup: Rc<RefCell<Option<Rc<Setup>>>> = Rc::default();
        let given_up = Rc::new(Cell::new(false));
        // back, or away with the dialog: rclone stops, and with it the wait
        let stop = {
            let (setup, given_up) = (setup.clone(), given_up.clone());
            move || {
                given_up.set(true);
                if let Some(s) = &*setup.borrow() {
                    s.stop();
                }
            }
        };
        let f = stop.clone();
        waiting.connect_hidden(move |_| f());
        let closed = dialog.connect_closed(move |_| stop());
        nav.push(&waiting);

        let done = async {
            let (parent, st, ag, label) = (self.window.downgrade(), status.downgrade(), again.downgrade(), k.label);
            let show = move |link: &str| {
                if let (Some(s), Some(b)) = (st.upgrade(), ag.upgrade()) {
                    s.set_title("Continue in Your Browser");
                    s.set_description(Some(&format!("Sign in to {label} there.")));
                    b.set_visible(true);
                }
                gtk::UriLauncher::new(link).launch(parent.upgrade().as_ref(), gio::Cancellable::NONE, |r| {
                    if let Err(e) = r {
                        glib::g_message!("splash-files", "the browser: {e}");
                    }
                });
            };
            let s = Setup::start(show.clone()).await?;
            setup.replace(Some(s.clone()));
            if given_up.get() {
                return Err(String::new());
            }
            let link = s.link.clone();
            again.connect_clicked(move |_| {
                if let Some(l) = &*link.borrow() {
                    show(l);
                }
            });
            let d = dialog.clone();
            s.sign_in(k, options, move |q| question(d.clone(), k.label, q)).await?;
            if given_up.get() {
                return Err(String::new());
            }
            s.keep(&name)
        }
        .await;
        setup.take();
        dialog.disconnect(closed);
        match done {
            Ok(r) => {
                dialog.close();
                self.refresh_sidebar();
                self.open_remote(r, None);
                Ok(())
            }
            Err(e) => {
                let quiet = given_up.replace(true);
                if nav.visible_page().as_ref() == Some(&waiting) {
                    nav.pop();
                }
                Err(if quiet { String::new() } else { e })
            }
        }
    }
}

/// What the service asks in between: a code, or which of several drives.
async fn question(parent: adw::Dialog, title: &str, q: Question) -> Option<String> {
    let text = match q.name.as_str() {
        "config_2fa" => "Type the code Apple sent to your devices.".to_string(),
        _ => q.text.trim().to_string(),
    };
    let d = adw::AlertDialog::new(Some(title), Some(&if q.error.is_empty() { text } else { format!("{}\n\n{text}", q.error) }));
    d.add_responses(&[("cancel", "_Cancel"), ("yes", "C_ontinue")]);
    d.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("yes"));
    d.set_close_response("cancel");
    if q.choices.is_empty() {
        let e = if q.secret { gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).build().upcast::<gtk::Widget>() } else { gtk::Entry::builder().text(&q.preset).activates_default(true).build().upcast() };
        d.set_extra_child(Some(&e));
        let ok = d.choose_future(&parent).await == "yes";
        return ok.then(|| e.downcast_ref::<gtk::Editable>().map(|e| e.text().trim().to_string()).unwrap_or_default());
    }
    let labels: Vec<&str> = q.choices.iter().map(|(v, l)| if l.is_empty() { v.as_str() } else { l.lines().next().unwrap_or(l) }).collect();
    let list = gtk::DropDown::from_strings(&labels);
    list.set_selected(q.choices.iter().position(|(v, _)| *v == q.preset).unwrap_or(0) as u32);
    d.set_extra_child(Some(&list));
    let ok = d.choose_future(&parent).await == "yes";
    ok.then(|| q.choices[list.selected() as usize].0.clone())
}
