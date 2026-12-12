# splash-files - SplashOS Files. Needs gtk4, splash_adwaita.
# Crates are vendored in the release tarball: offline build.
# Runtime tools: udisks2 and lsblk (drives), bsdtar (archives).
export CARGO_HOME="$PWD/.cargo-home"
cargo build --release --offline

install -v -D -m755 target/release/splash-files /usr/bin/splash-files
install -v -D -m644 data/com.splashos.Files.desktop /usr/share/applications/com.splashos.Files.desktop
install -v -D -m644 data/com.splashos.Files.svg /usr/share/icons/hicolor/scalable/apps/com.splashos.Files.svg

# an older cache would hide the icon
gtk4-update-icon-cache -qtf /usr/share/icons/hicolor

# the file types it opens
update-desktop-database -q /usr/share/applications
