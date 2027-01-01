//! Mutable partials must be regular files with just one name. Verify the
//! opened handle before truncation, including on a resume after a crash.
use std::{
    fs::{self, File, Metadata},
    io,
    path::Path,
};

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Unsafe download path or linked partial file",
    )
}

fn linked(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

pub(super) fn regular(meta: &Metadata) -> bool {
    meta.is_file() && !linked(meta)
}

pub(super) fn directory(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || linked(&meta) {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn parent(path: &Path) -> io::Result<&Path> {
    let dir = path.parent().ok_or_else(invalid)?;
    Ok(if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    })
}

#[cfg(unix)]
fn open(path: &Path, write: bool) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let dir = open(
        parent(path)?,
        flags | OFlags::DIRECTORY | OFlags::RDONLY,
        Mode::empty(),
    )?;
    let access = if write {
        OFlags::WRONLY | OFlags::CREATE
    } else {
        OFlags::RDONLY
    };
    Ok(openat(
        &dir,
        path.file_name().ok_or_else(invalid)?,
        flags | access,
        Mode::RUSR | Mode::WUSR,
    )?
    .into())
}

#[cfg(not(unix))]
fn open(path: &Path, write: bool) -> io::Result<File> {
    directory(parent(path)?)?;
    let mut options = File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.read(!write).write(write).create(write).open(path)
}

fn check_handle(file: &File) -> io::Result<()> {
    require_links(file, 1)
}

fn require_links(file: &File, expected: u32) -> io::Result<()> {
    let meta = file.metadata()?;
    if !regular(&meta) {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != u64::from(expected) {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the File owns this live handle for the call and info is writable.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.nNumberOfLinks != expected {
            return Err(invalid());
        }
    }
    Ok(())
}

/// A stopped replacement can leave exactly two names for its private payload.
/// Check both handles without granting write access to a linked file.
pub(super) fn remove_replacement(staged: &Path) -> io::Result<()> {
    let dir = parent(staged)?;
    let link = dir.join("replacement.tmp");
    if !link.try_exists()? {
        return Ok(());
    }
    if staged
        .file_name()
        .and_then(|s| s.to_str())
        .is_none_or(|s| s.eq_ignore_ascii_case("replacement.tmp"))
    {
        return Err(invalid());
    }
    let payload = open(staged, false)?;
    let candidate = open(&link, false)?;
    require_links(&payload, 2)?;
    require_links(&candidate, 2)?;
    if !same_identity(&payload, &candidate)? {
        return Err(invalid());
    }
    drop(candidate);
    fs::remove_file(link)?;
    super::sync_directory(dir)
}

pub fn read(path: &Path) -> io::Result<File> {
    let file = open(path, false)?;
    check_handle(&file)?;
    Ok(file)
}

/// Compare two open handles so replacing a pathname during a recheck
/// cannot make a fingerprint appear to belong to a different file.
pub fn same_identity(first: &File, second: &File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let a = first.metadata()?;
        let b = second.metadata()?;
        Ok(a.dev() == b.dev() && a.ino() == b.ino())
    }
    #[cfg(windows)]
    {
        use same_file::Handle;
        Ok(Handle::from_file(first.try_clone()?)? == Handle::from_file(second.try_clone()?)?)
    }
}

/// Open a private file for writes, preserving existing data for resume.
pub fn open_payload(path: &Path) -> io::Result<File> {
    match path.symlink_metadata() {
        Ok(meta) if !regular(&meta) => return Err(invalid()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    let file = open(path, true)?;
    check_handle(&file)?;
    Ok(file)
}

/// Start a fresh payload only after the same checks as a resume.
pub fn create_payload(path: &Path) -> io::Result<File> {
    let file = open_payload(path)?;
    file.set_len(0)?;
    Ok(file)
}

pub fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let dir = parent(path)?;
    directory(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    write(tmp.as_file_mut())?;
    tmp.as_file().sync_all()?;
    if path.file_name().is_some_and(|name| name == "ranges.bin") {
        drift_core::fault("bitmap-before");
    }
    tmp.persist(path).map_err(|e| e.error)?;
    if path.file_name().is_some_and(|name| name == "ranges.bin") {
        drift_core::fault("bitmap-after");
    }
    super::sync_directory(dir)
}
