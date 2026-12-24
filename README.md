# Files

The SplashOS file manager, written in Rust with GTK 4 and libadwaita, after
GNOME Files (Nautilus). The code is new.

- **Grid and list**, small pictures of pictures, sorting, hidden files,
  folders that keep themselves up to date.
- **Copy and move** by clipboard (also with other file managers) and by
  dragging. Names that are taken are asked about before anything starts:
  skip, keep both or replace; folders are merged. Progress, and Stop.
- **New files**: a folder, an empty text file, document or file, or a copy of
  a template: whatever is in `~/Templates` (`XDG_TEMPLATES_DIR`), with a menu
  for each folder in there. The desktop has the same menu.
- **Undo** for moving, renaming and the trash.
- **Trash**: of the home folder and of other drives, restoring to where
  things were.
- **Search** by name below the folder: just start typing.
- **Drives** open and eject through UDisks; bookmarks are shared with the
  file dialogs of other apps.
- **Archives** through `bsdtar`: Extract and Compress.
- Open With, properties with permissions, Open in Terminal (Ghostty).

- **The file chooser of SplashOS**: apps that ask the desktop portal for
  a file (every Flatpak app, and GTK and Qt apps on SplashOS) get a Files
  window with a bar below: the name to save as, the file types, the app's
  own questions (a list, or a check box) and its Open or Save button.
  Opening a file picks it; a name that is taken is asked about first.

Programs and `.desktop` files are never started from here, only opened as
the files they are.

Not there yet: network folders (they need GVfs, which SplashOS does not
have), tabs, searching inside files, and thumbnails of anything but pictures.

| File | What |
|------|------|
| `src/ops.rs` | copying, moving, renaming, deleting |
| `src/trash.rs` | reading, restoring and emptying the trash |
| `src/places.rs` | the sidebar: folders, bookmarks, drives |
| `src/newfile.rs` | new files and templates; SplashShell has the same file |
| `src/find.rs` | search |
| `src/folder.rs` | a folder that follows its changes |
| `src/items.rs` | icons, thumbnails, order |
| `src/dialogs.rs` | questions, properties, archives |
| `src/chooser.rs` | the portal backend: requests and answers over D-Bus |
| `src/gui/chooser_ui.rs` | the window as a file chooser |
| `src/gui.rs` | the window |

| Key | |
|-----|-|
| Ctrl+L | type a path |
| Alt+Up, Alt+Left, Alt+Right | up, back, forward |
| F2, Delete, Shift+Delete | rename, trash, delete for good |
| Ctrl+H, Ctrl+D | hidden files, bookmark |
| Ctrl+Shift+N | new folder |

## Building

```sh
cargo build --release
```

Needs GTK 4.12+ and libadwaita 1.5+. On SplashOS that libadwaita is
[SplashAdwaita](https://github.com/MVDW-SplashOS/SplashAdwaita), a drop-in
replacement: the app gets the SplashOS look from it without any code of its
own. To see that look on another distribution, build against SplashShell's
`.devdeps` (see its README).

### The file chooser

`splash-files --portal` serves `org.freedesktop.impl.portal.FileChooser`
(OpenFile, SaveFile, SaveFiles, and Close on each request) as
`org.freedesktop.impl.portal.desktop.splashfiles`. D-Bus starts it
(`data/org.freedesktop.impl.portal.desktop.splashfiles.service`), and it
quits a minute after its last chooser closed. xdg-desktop-portal finds it
through `data/splashfiles.portal`; SplashOS's `splashos-portals.conf` says
`org.freedesktop.impl.portal.FileChooser=splashfiles`. The parent window
is not used yet: the chooser is a window of its own, not attached to the
app's.

`packaging/` is the SplashBuilder recipe. `.github/workflows/package.yml`
publishes the source tarball with the vendored crates as
`v<version>`. For `configuration/upstream-sources.yml`:

```yaml
splash_files:
  url: "https://github.com/MVDW-SplashOS/SplashFiles/releases/download/v{VERSION}/splash_files-{VERSION}.tar.xz"
  subdir: true
```

## Tests

```sh
cargo test --lib
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --test gui
```

The GUI test opens the real window; without unsetting `WAYLAND_DISPLAY` it
would open on your own desktop. `SPLASH_SHOTS=<dir>` saves pictures of it.

## License

GPL-3.0-or-later.
