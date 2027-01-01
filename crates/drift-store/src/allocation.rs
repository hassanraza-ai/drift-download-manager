//! Probe the actual destination volume. Existing bytes may be part of a
//! paused transfer and are never overwritten to reserve more space.
use drift_core::{Error, check};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const STEP: u64 = 1024 * 1024;
static VOLUMES: LazyLock<Mutex<HashMap<u64, bool>>> = LazyLock::new(Default::default);
static NOTICE: AtomicBool = AtomicBool::new(false);
pub const ALLOCATION_MESSAGE: &str = "This volume does not support sparse files. Drift reserves space in steps before downloading. You can pause during setup.";

pub fn take_allocation_notice() -> bool {
    NOTICE.swap(false, Ordering::AcqRel)
}

fn cached(volume: u64) -> Option<bool> {
    VOLUMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&volume)
        .copied()
}

fn remember(volume: u64, sparse: bool) -> bool {
    let prior = VOLUMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(volume, sparse);
    if !sparse && prior != Some(false) {
        NOTICE.store(true, Ordering::Release);
        let _ = writeln!(io::stderr(), "{ALLOCATION_MESSAGE}");
    }
    sparse
}

#[cfg(unix)]
fn sparse(file: &File, old: u64, size: u64) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let before = file.metadata()?;
    if let Some(sparse) = cached(before.dev()) {
        return Ok(sparse);
    }
    if size - old <= STEP {
        // No more than one step either way. Wait for a larger file to probe.
        return Ok(true);
    }
    // Extending by a bounded amount distinguishes holes from allocated
    // blocks without trying to reserve the full file on a non-sparse mount.
    file.set_len(old + STEP)?;
    let used = file.metadata()?.blocks().saturating_sub(before.blocks());
    Ok(remember(before.dev(), used < STEP / 512))
}

#[cfg(windows)]
fn sparse(file: &File, _old: u64, _size: u64) -> io::Result<bool> {
    use std::{os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED},
        Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
        System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE},
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let handle = file.as_raw_handle();
    // SAFETY: the file stays open and info is writable for this call.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let volume = u64::from(info.dwVolumeSerialNumber);
    if cached(volume) == Some(false) {
        return Ok(false);
    }
    // The sparse attribute is per file, even on a known capable volume.
    let mut returned = 0;
    // SAFETY: synchronous live handle, no input/output buffers, valid count.
    if unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_SPARSE,
            ptr::null(),
            0,
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        )
    } != 0
    {
        return Ok(remember(volume, true));
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error().map(|n| n as u32) {
        Some(ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION | ERROR_INVALID_PARAMETER) => {
            Ok(remember(volume, false))
        }
        _ => Err(error),
    }
}

fn reserve(
    file: &mut File,
    size: u64,
    available: Option<u64>,
    mut checkpoint: impl FnMut() -> Result<(), Error>,
) -> Result<(), Error> {
    let mut cursor = file.seek(SeekFrom::End(0))?;
    if available.is_some_and(|n| n < size.saturating_sub(cursor)) {
        return Err(Error::NoSpace);
    }
    let zeros = vec![0; STEP as usize];
    while cursor < size {
        checkpoint()?;
        let count = (size - cursor).min(STEP);
        file.write_all(&zeros[..count as usize])?;
        cursor += count;
    }
    Ok(())
}

pub(super) fn prepare(
    directory: &Path,
    file: &mut File,
    size: u64,
    stop: &AtomicBool,
) -> Result<(), Error> {
    check(stop)?;
    let old = file.metadata()?.len();
    if old == size {
        return Ok(());
    }
    if old > size || sparse(file, old, size)? {
        file.set_len(size)?;
    } else {
        reserve(file, size, fs2::available_space(directory).ok(), || {
            check(stop)
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn stop_and_resume_sequential_preallocation_preserves_prefix() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"saved").unwrap();
        let size = 3 * STEP + 13;
        let mut rounds = 0;
        let result = reserve(&mut file, size, Some(size), || {
            rounds += 1;
            if rounds == 2 {
                Err(Error::Paused)
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(Error::Paused)));
        assert_eq!(file.metadata().unwrap().len(), STEP + 5);
        assert!(matches!(
            reserve(&mut file, size, Some(2 * STEP), || Ok(())),
            Err(Error::NoSpace)
        ));
        assert_eq!(file.metadata().unwrap().len(), STEP + 5);
        reserve(&mut file, size, Some(size - STEP - 5), || Ok(())).unwrap();
        file.rewind().unwrap();
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        assert_eq!(data.len() as u64, size);
        assert_eq!(&data[..5], b"saved");
        assert!(data[5..].iter().all(|&b| b == 0));
    }

    #[test]
    fn cancelled_before_growth_never_extends_payload() {
        let mut file = tempfile::tempfile().unwrap();
        assert!(matches!(
            prepare(
                &std::env::temp_dir(),
                &mut file,
                8 * STEP,
                &AtomicBool::new(true)
            ),
            Err(Error::Paused)
        ));
        assert_eq!(file.metadata().unwrap().len(), 0);
    }

    #[test]
    fn large_payload_uses_holes_when_available() {
        let mut file = tempfile::tempfile().unwrap();
        let size = 32 * STEP;
        prepare(
            &std::env::temp_dir(),
            &mut file,
            size,
            &AtomicBool::new(false),
        )
        .unwrap();
        let meta = file.metadata().unwrap();
        assert_eq!(meta.len(), size);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let allocated = meta.blocks() * 512;
            println!("logical={size} allocated={allocated}");
            if cached(meta.dev()) == Some(true) {
                assert!(allocated < size);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_SPARSE_FILE;
            if meta.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE == 0 {
                // An unsupported destination must explicitly take the fallback.
                assert!(!sparse(&file, 0, size).unwrap());
            }
        }
    }
}
