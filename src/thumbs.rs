//! Small pictures of pictures and videos. What gdk-pixbuf does not read,
//! ffmpeg does; that takes longer, so it is kept where all desktops keep it
//! (freedesktop.org thumbnail specification).

use gtk::{gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
use std::ffi::OsStr;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SIZE: i32 = 256;
const TIME: &str = "tEXt::Thumb::MTime";

/// Slow: for a thread. `time` is that of the file.
pub fn load(p: &Path, video: bool, time: i64) -> Option<Pixbuf> {
    if !video {
        if let Ok(b) = Pixbuf::from_file_at_scale(p, SIZE, SIZE, true) {
            // photos say which side is up
            return Some(b.apply_embedded_orientation().unwrap_or(b));
        }
    }
    let uri = gio::File::for_path(p).uri();
    let kept = place(&uri)?;
    if let Some(b) = Pixbuf::from_file(&kept).ok().filter(|b| b.option(TIME).is_some_and(|t| t == time.to_string())) {
        return Some(b);
    }
    let part = kept.with_extension(format!("{}.part", std::process::id()));
    let made = still(p, &part, video).then(|| Pixbuf::from_file(&part).ok()).flatten();
    if let Some(b) = &made {
        let saved = b.savev(&part, "png", &[(TIME, &time.to_string()), ("tEXt::Thumb::URI", &uri)]).is_ok()
            && std::fs::set_permissions(&part, PermissionsExt::from_mode(0o600)).is_ok()
            && std::fs::rename(&part, &kept).is_ok();
        if saved {
            return made;
        }
    }
    let _ = std::fs::remove_file(&part);
    made
}

fn place(uri: &str) -> Option<PathBuf> {
    let dir = glib::user_cache_dir().join("thumbnails/large");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
    Some(dir.join(format!("{}.png", glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri)?)))
}

/// Videos often begin black: from a little later, and not the darkest.
fn still(p: &Path, to: &Path, video: bool) -> bool {
    let scale = format!("{}scale={SIZE}:{SIZE}:force_original_aspect_ratio=decrease", if video { "thumbnail=24," } else { "" });
    let from = |start: &[&str]| {
        // files are not trusted to end, nor to stay on this computer
        let done = Command::new("timeout").args(["20", "ffmpeg", "-v", "error", "-nostdin", "-protocol_whitelist", "file"]).args(start).arg("-i").arg(p)
            .args(["-map", "0:v:0", "-frames:v", "1", "-vf", &scale, "-c:v", "png", "-f", "image2", "-update", "1", "-y"].map(OsStr::new)).arg(to)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        // past the end of a short one: no error, and no picture
        done.is_ok_and(|s| s.success()) && to.metadata().is_ok_and(|m| m.len() > 0)
    };
    // not "-ss 0": that skips all of an animated WebP
    video && from(&["-ss", "20"]) || from(&[])
}
