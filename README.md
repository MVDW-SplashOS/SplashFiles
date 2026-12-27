# Files

The SplashOS file manager, written in Rust with GTK 4 and libadwaita, after
GNOME Files (Nautilus). The code is new.

- **Grid and list**, small pictures of pictures and videos (with the edges
  of a film), sorting, hidden files,
  folders that keep themselves up to date.
- **Copy and move** by clipboard (also with other file managers) and by
  dragging. Names that are taken are asked about before anything starts:
  skip, keep both or replace; folders are merged. Progress, and Stop.
- **New files**: a folder, an empty text file, document or file, or a copy of
  a template: whatever is in `~/Templates` (`XDG_TEMPLATES_DIR`), with a menu
  for each folder in there. The desktop has the same menu.
- **Tabs**: Ctrl+T, or a middle click on a folder, here or in the sidebar.
  Each keeps its own way back, search and selection. They can be dragged to
  another window, or out of it; files can be dropped on them.
- **Undo** for moving, renaming and the trash.
- **Trash**: of the home folder and of other drives, restoring to where
  things were.
- **Search** by name below the folder: just start typing.
- **Drives** open and eject through UDisks; bookmarks are shared with the
  file dialogs of other apps.
- **The usual folders** are always in the sidebar; one that is missing is
  made when you go to it. Desktop is there when SplashShell shows the files
  of that folder.
- **Servers** (SSH, Windows shares, WebDAV, FTP) and **cloud storage**
  (Google Drive, Dropbox, OneDrive, iCloud Drive, MEGA, pCloud, Box,
  Nextcloud) are folders too, for every app. See below.
- **The path bar** (Ctrl+L, or click the name of the folder) offers what fits
  while you type: folders and files, places, servers, and apps to open the
  folder in: `term` for a terminal here, `~/Projects code` for an app there,
  `ssh://me@host` to connect. Tab fills in, the arrows choose.
- **Archives** through `bsdtar`: Extract and Compress.
- **Share**, a button and in the menu of files: with a person or a group in
  [Messages](https://github.com/MVDW-SplashOS/SplashMessages), when that is
  installed.
- **Send To** another computer of the SplashOS account, through
  [SplashLink](https://github.com/MVDW-SplashOS/SplashLink).
- Tags in the properties of a file: one's own, which stay with the file and which the search finds, and what a picture shows (SplashSearch).
- **Colors and icons for folders**: right click › Color and Icon. A color, and an
  icon or an emoji on the front. The folder itself keeps it (the extended
  attribute `user.splashos.folder`), so it stays when the folder is renamed,
  moved or copied, and the desktop shows it too. Not on servers, cloud storage
  and drives that cannot keep it (FAT).
- Open With, properties with permissions, Open in Terminal.

- **The file chooser of SplashOS**: apps that ask the desktop portal for
  a file (every Flatpak app, and GTK and Qt apps on SplashOS) get a Files
  window with a bar below: the name to save as, the file types, the app's
  own questions (a list, or a check box) and its Open or Save button.
  Opening a file picks it; a name that is taken is asked about first.

Programs and `.desktop` files are never started from here, only opened as
the files they are.

Not there yet: thumbnails of anything but pictures and videos.

### Servers and cloud storage

[rclone](https://rclone.org) reaches them; without it in the `PATH` the
sidebar does not show them. Accounts are linked in Settings → Accounts, where
each has a switch for Files; servers are added here. The code both use is
`splash-remote` in [SplashKit](https://github.com/MVDW-SplashOS/SplashKit). One `rclone rcd` runs in the background (the
systemd user unit `splash-files-rclone`), listens on a socket in the runtime
folder that only the user can reach, and mounts with FUSE under
`$XDG_RUNTIME_DIR/splash-files/`. Adding an account happens in an rclone of
its own with a file of its own: giving up halfway leaves nothing behind.

- What is linked is in `~/.config/splash-files/rclone.conf`, mode 0600.
  rclone disguises the passwords in there; it does **not** encrypt them.
- The key of an SSH server is remembered the first time; another key later
  is refused.
- What is written goes to `~/.cache/splash-files/rclone` first and is sent a
  few seconds later. Disconnecting warns when something is not sent yet.
- No small pictures, and the kind of a file by its name only: looking into
  files would fetch them. Nothing there goes to our trash.
- Google is closing the sign-in that all users of rclone share; the form has
  room for a client ID of your own. iCloud Drive is experimental in rclone
  and asks for a new code about every month.

| File | What |
|------|------|
| `src/ops.rs` | copying, moving, renaming, deleting |
| `src/trash.rs` | reading, restoring and emptying the trash |
| `src/places.rs` | the sidebar: folders, bookmarks, drives |
| `src/suggest.rs` | what the path bar offers |
| `src/newfile.rs` | new files and templates; SplashShell has the same file |
| `src/find.rs` | search: names, then what is in the files and pictures (SplashSearch) |
| `src/folder.rs` | a folder that follows its changes |
| `src/items.rs` | icons, thumbnails, order |
| `src/dialogs.rs` | questions, properties, archives |
| `src/chooser.rs` | the portal backend: requests and answers over D-Bus |
| `src/gui/chooser_ui.rs` | the window as a file chooser |
| `src/gui/path_ui.rs` | typing in the path bar |
| `src/gui/tabs_ui.rs` | tabs: what each keeps, and switching |
| `src/gui/remotes_ui.rs` | servers and accounts: opening, closing, adding servers |
| `src/gui.rs` | the window |

| Key | |
|-----|-|
| Ctrl+L | type a path, an app or a server |
| Alt+Up, Alt+Left, Alt+Right | up, back, forward |
| F2, Delete, Shift+Delete | rename, trash, delete for good |
| Ctrl+H, Ctrl+D | hidden files, bookmark |
| Ctrl+Shift+N | new folder |
| Ctrl+T, Ctrl+W | new tab, close it (the last one: the window) |
| Ctrl+Tab, Ctrl+Shift+Tab, Alt+1 to Alt+9 | go to another tab |
| Ctrl+Shift+Page Up, Ctrl+Shift+Page Down | move the tab |
| Ctrl+Enter, Shift+Enter | open the folder in a tab, in a window |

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

The part with servers starts one of rclone on this computer; it is skipped
without rclone. `gui` takes `files`, `looks`, `tabs` or `servers` to run only that part.

The GUI test opens the real window; without unsetting `WAYLAND_DISPLAY` it
would open on your own desktop. `SPLASH_SHOTS=<dir>` saves pictures of it.

## License

GPL-3.0-or-later.
