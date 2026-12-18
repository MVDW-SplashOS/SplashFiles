use gtk::prelude::*;
use splash_files::{chooser, gui, ui, APP_ID};

fn main() -> gtk::glib::ExitCode {
    // the file chooser of SplashOS: started by D-Bus for xdg-desktop-portal
    if std::env::args().any(|a| a == "--portal") {
        let app = ui::application(&format!("{APP_ID}.Chooser"), gtk::gio::ApplicationFlags::IS_SERVICE);
        // gone a while after the last chooser closed; the portal starts it again
        app.set_inactivity_timeout(60_000);
        app.connect_startup(|app| {
            gui::startup(app);
            chooser::serve(app);
        });
        return app.run_with_args(&["splash-files"]);
    }
    let app = ui::application(APP_ID, gtk::gio::ApplicationFlags::HANDLES_OPEN);
    app.connect_startup(gui::startup);
    app.connect_activate(|app| gui::activate(app, &[]));
    app.connect_open(|app, files, _| gui::activate(app, files));
    app.run()
}
