//! Servers and cloud accounts in the window. Accounts are linked in Settings,
//! servers here.

use super::{Place, Window};
use crate::dialogs;
use crate::remote::{self, Address, Remote, KINDS};
use gtk::glib;
use std::path::PathBuf;
use std::rc::Rc;

/// What the sidebar and the path bar have: every server, and the accounts
/// that are switched on in Settings.
pub fn shown() -> Vec<Remote> {
    if remote::is_installed() { remote::list().into_iter().filter(|r| r.shown || !r.kind.cloud).collect() } else { Vec::new() }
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
        self.leave_below(&r.path());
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
        let text = "The files stay on the server. Files forgets the address and how to sign in.";
        if !dialogs::ask(&self.window, &format!("Remove “{}”?", r.name), text, "_Remove").await || !self.close_remote(r.clone()).await {
            return;
        }
        if let Err(e) = remote::remove(&r) {
            dialogs::failed(&self.window, "It Was Not Removed", &[e]);
        }
        self.refresh_sidebar();
    }

    /// For an address: straight to its form.
    pub fn add_server(self: &Rc<Self>, address: Option<Address>) {
        let weak = Rc::downgrade(self);
        let done: remote::ui::Done = Rc::new(move |r| {
            if let Some(w) = weak.upgrade() {
                w.refresh_sidebar();
                w.open_remote(r, None);
            }
        });
        match address {
            Some(a) => remote::ui::add(&self.window, remote::kind(a.kind), a.values(), done),
            None => remote::ui::choose(&self.window, "Add a Server", KINDS.iter().filter(|k| !k.cloud), true, done),
        };
    }

    /// Settings linked an account, removed one or switched it.
    pub(super) fn remotes_changed(self: &Rc<Self>) {
        let left = shown();
        for place in (0..self.tabs.n_pages()).map(|i| self.place_of(&self.tabs.nth_page(i))) {
            if let Place::Folder(f) = place {
                if remote::is_remote(&f) && !left.iter().any(|r| f.starts_with(r.path())) {
                    self.leave_below(&f);
                }
            }
        }
        self.refresh_sidebar();
    }
}
