# splash-files - SplashOS Files. Needs gtk4, splash_adwaita.
# Crates are vendored in the release tarball: offline build.
# Runtime tools: udisks2 and lsblk (drives), bsdtar (archives),
# rclone and fuse3 (servers and cloud storage; hidden without rclone).
export CARGO_HOME="$PWD/.cargo-home"
cargo build --release --offline

install -v -D -m755 target/release/splash-files /usr/bin/splash-files
install -v -D -m644 data/com.splashos.Files.desktop /usr/share/applications/com.splashos.Files.desktop
install -v -D -m644 data/com.splashos.Files.svg /usr/share/icons/hicolor/scalable/apps/com.splashos.Files.svg

# the file chooser of SplashOS: xdg-desktop-portal's FileChooser backend
# (SplashOS's portals.conf picks it), started by D-Bus as splash-files --portal
install -v -D -m644 data/splashfiles.portal /usr/share/xdg-desktop-portal/portals/splashfiles.portal
install -v -D -m644 data/org.freedesktop.impl.portal.desktop.splashfiles.service /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.splashfiles.service

# an older cache would hide the icon
gtk4-update-icon-cache -qtf /usr/share/icons/hicolor

# the file types it opens
update-desktop-database -q /usr/share/applications
