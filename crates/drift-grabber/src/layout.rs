//! Only generated ASCII names reach disk or a ZIP member. Directory components
//! exclude dots entirely so no file (which always has an extension) can be a parent.
use super::rewrite;
use anyhow::{Result, ensure};
use std::{collections::HashMap, path::Path};
use tempfile::NamedTempFile;
use url::Url;

fn safe_component(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 40
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return false;
    }
    let upper = name.to_ascii_uppercase();
    !matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !matches!(
            upper.as_bytes(),
            [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
        )
}

#[derive(Default)]
pub(super) struct Layout {
    folders: HashMap<String, String>,
}

impl Layout {
    pub fn filename(&mut self, url: &str, mime: &str, first: bool, preserve: bool) -> String {
        let flat = rewrite::filename(url, mime, first);
        if !preserve || flat == "index.html" {
            return flat;
        }
        let Ok(parsed) = Url::parse(url) else {
            return flat;
        };
        // Never decode separators, dots, device names or non-ASCII lookalikes.
        let Some(mut parts) = parsed.path_segments() else {
            return flat;
        };
        let leaf = parts.next_back().unwrap_or_default();
        let stem = match leaf {
            "" => "index",
            name => name.rsplit_once('.').map_or(name, |(stem, _)| stem),
        };
        if !safe_component(stem) {
            return flat;
        }
        let mut prefix = String::new();
        for (i, part) in parts.enumerate() {
            if i >= 8 || !safe_component(part) {
                return flat;
            }
            prefix.push_str(part);
            prefix.push('/');
            if prefix.len() > 96 {
                return flat;
            }
            let saved = self
                .folders
                .entry(prefix.to_ascii_lowercase())
                .or_insert_with(|| prefix.clone());
            if saved != &prefix {
                return flat;
            }
        }
        // Keep the full existing URL hash, including origin and query, to make
        // names independent of traversal order and prevent same-stem collisions.
        let separator = if parsed.query().is_some() { "_q_" } else { "_" };
        let path = format!("{prefix}{stem}{separator}{flat}");
        if path.len() > 144 { flat } else { path }
    }
}

// The source is the exported document, even when redirected or using <base>.
pub(super) fn relative(source: &str, target: &str) -> String {
    let mut dest = target;
    let mut parent_count = 0;
    for component in source
        .split_inclusive('/')
        .filter_map(|s| s.strip_suffix('/'))
    {
        if parent_count == 0
            && let Some((dir, rest)) = dest.split_once('/')
            && dir == component
        {
            dest = rest;
        } else {
            parent_count += 1;
        }
    }
    "../".repeat(parent_count) + dest
}

#[cfg(unix)]
pub(super) fn publish(site: &Path, name: &str, mut file: NamedTempFile) -> Result<()> {
    use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY;
    let root = fs::open(site, flags, Mode::empty())?;
    let mut dir = rustix::io::dup(&root)?;
    let mut parts = name.split('/');
    let leaf = parts.next_back().unwrap();
    for part in parts {
        ensure!(safe_component(part), "Invalid site directory");
        match fs::mkdirat(&dir, part, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => (),
            Err(e) => return Err(e.into()),
        }
        dir = fs::openat(&dir, part, flags, Mode::empty())?;
    }
    match fs::statat(&dir, leaf, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(meta) => ensure!(
            FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile,
            "Expected regular site file"
        ),
        Err(Errno::NOENT) => (),
        Err(e) => return Err(e.into()),
    }
    file.as_file().sync_all()?;
    let source = file.path().file_name().unwrap();
    fs::renameat(&root, source, &dir, leaf)?;
    file.disable_cleanup(true);
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn publish(site: &Path, name: &str, file: NamedTempFile) -> Result<()> {
    let mut dir = site.to_owned();
    let mut parts = name.split('/');
    let leaf = parts.next_back().unwrap();
    for part in parts {
        ensure!(safe_component(part), "Invalid site directory");
        dir.push(part);
        if let Err(e) = std::fs::create_dir(&dir)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        check_directory(&dir)?;
    }
    super::export::save(file, &dir.join(leaf))
}

pub(super) fn redirected(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub(super) fn check_directory(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir() && !redirected(&meta), "Invalid output folder");
    Ok(())
}
