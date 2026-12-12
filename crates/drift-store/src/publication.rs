use aws_lc_rs::digest::{Context, SHA256};
use drift_core::{CancellationToken, Result, check};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

pub(crate) fn hash(file: &Path, stop: &CancellationToken) -> Result<[u8; 32]> {
    let mut file = File::open(file)?;
    let mut hash = Context::new(&SHA256);
    let mut buffer = vec![0_u8; 128 * 1024];
    loop {
        check(stop)?;
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash.finish().as_ref().try_into().expect("SHA-256 length"))
}

pub(crate) fn no_hard_links(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(unix)]
    {
        // FAT and exFAT can return EPERM when linking files.
        error.raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::ERROR_INVALID_FUNCTION;
        error.raw_os_error() == Some(ERROR_INVALID_FUNCTION as i32)
    }
    #[cfg(not(any(unix, windows)))]
    false
}

#[cfg(target_os = "linux")]
pub(crate) fn rename(source: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    if replace {
        return fs::rename(source, destination);
    }
    renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE).map_err(io::Error::from)
}

#[cfg(target_os = "macos")]
pub(crate) fn rename(source: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    if replace {
        return fs::rename(source, destination);
    }
    let source = CString::new(source.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    if unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub(crate) fn rename(source: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let wide = |path: &Path| -> io::Result<Vec<u16>> {
        let path = path
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
            .canonicalize()?
            .join(
                path.file_name()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?,
            );
        Ok(path.as_os_str().encode_wide().chain([0]).collect())
    };
    let source = wide(source)?;
    let destination = wide(destination)?;
    let flags = MOVEFILE_WRITE_THROUGH
        | if replace {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn rename(source: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    if replace {
        fs::rename(source, destination)
    } else {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}
