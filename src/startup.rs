use std::io;

pub(super) fn supported(portable: bool) -> bool {
    !portable && platform::supported()
}

pub(super) fn enabled() -> io::Result<bool> {
    platform::enabled()
}

pub(super) fn set(enabled: bool) -> io::Result<()> {
    platform::set(enabled)
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{
        env, fs, io,
        io::{Read, Write},
        path::{Path, PathBuf},
    };

    const MARKER: &str = "# Managed by Drift\n";
    const ENTRY: &str = "io.github.hassanraza_ai.Drift.desktop";

    pub(super) fn supported() -> bool {
        !Path::new("/.flatpak-info").is_file()
    }

    pub(super) fn enabled() -> io::Result<bool> {
        read(&path()).map(|entry| {
            entry.is_some_and(|text| {
                text.starts_with(MARKER) && !text.lines().any(|line| line.trim() == "Hidden=true")
            })
        })
    }

    pub(super) fn set(enable: bool) -> io::Result<()> {
        set_at(&path(), enable, || {
            crate::executable::installed_path().and_then(|path| desktop_entry(&path))
        })
    }

    fn path() -> PathBuf {
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| drift_store::home().join(".config"))
            .join("autostart")
            .join(ENTRY)
    }

    fn read(path: &Path) -> io::Result<Option<String>> {
        match fs::symlink_metadata(path) {
            Ok(info) if info.is_file() && info.len() <= 4096 => {
                let mut text = String::new();
                let file = fs::File::open(path)?;
                file.take(4097).read_to_string(&mut text)?;
                if text.len() <= 4096 {
                    Ok(Some(text))
                } else {
                    Err(io::Error::other("The existing login entry is too large."))
                }
            }
            Ok(_) => Err(io::Error::other(
                "The existing login entry is not a regular file.",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn set_at(
        path: &Path,
        enable: bool,
        entry: impl FnOnce() -> io::Result<String>,
    ) -> io::Result<()> {
        let previous = read(path)?;
        if previous
            .as_ref()
            .is_some_and(|text| !text.starts_with(MARKER))
        {
            return Err(io::Error::other(
                "The desktop already has a separately managed Drift login entry.",
            ));
        }
        if !enable {
            return if previous.is_some() {
                fs::remove_file(path)
            } else {
                Ok(())
            };
        }
        let entry = entry()?;
        let directory = path.parent().expect("autostart directory");
        fs::create_dir_all(directory)?;
        let temporary = directory.join(format!(".drift-{}", uuid::Uuid::new_v4().simple()));
        let mut file = fs::File::create_new(&temporary)?;
        let saved = file
            .write_all(entry.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let saved = saved.and_then(|()| fs::rename(&temporary, path));
        if saved.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        saved
    }

    fn desktop_entry(executable: &Path) -> io::Result<String> {
        let executable = executable
            .to_str()
            .filter(|value| executable.is_absolute() && !value.chars().any(char::is_control))
            .ok_or_else(|| {
                io::Error::other("Drift's executable path cannot be used for desktop login.")
            })?;
        // Escape arguments first, then apply the desktop-entry string escaping.
        let mut quoted = String::from("\"");
        for character in executable.chars() {
            match character {
                '%' => quoted.push_str("%%"),
                '\\' | '"' | '$' | '\x60' => {
                    quoted.push('\\');
                    quoted.push(character);
                }
                _ => quoted.push(character),
            }
        }
        quoted.push('"');
        let quoted = quoted.replace('\\', "\\\\");
        Ok(format!(
            "{MARKER}[Desktop Entry]\nType=Application\nName=Drift\nExec={quoted}\nTerminal=false\n"
        ))
    }

    #[cfg(test)]
    #[test]
    fn isolated_login_entry_preserves_paths_and_can_be_removed() {
        let folder = std::env::temp_dir().join(format!("drift-login-{}", uuid::Uuid::new_v4()));
        let path = folder.join(ENTRY);
        let executable = Path::new("/opt/Drift 100%$/drift");
        set_at(&path, true, || desktop_entry(executable)).unwrap();
        let text = read(&path).unwrap().unwrap();
        assert!(text.contains("Exec=\"/opt/Drift 100%%\\\\$/drift\""));
        set_at(&path, false, || unreachable!()).unwrap();
        assert!(read(&path).unwrap().is_none());
        fs::remove_dir(folder).unwrap();
    }
}

#[cfg(windows)]
mod platform {
    use std::{env, io, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    };

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const ENTRY: &str = "io.github.hassanraza_ai.Drift";

    pub(super) fn supported() -> bool {
        true
    }

    pub(super) fn enabled() -> io::Result<bool> {
        let (key, entry) = names();
        let mut bytes = 0;
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                entry.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut bytes,
            )
        };
        match result {
            ERROR_SUCCESS => Ok(bytes > 2),
            ERROR_FILE_NOT_FOUND => Ok(false),
            code => Err(io::Error::from_raw_os_error(code as i32)),
        }
    }

    pub(super) fn set(enable: bool) -> io::Result<()> {
        let (key, entry) = names();
        let result = if enable {
            let executable = env::current_exe()?;
            let command: Vec<u16> = ['"' as u16]
                .into_iter()
                .chain(executable.as_os_str().encode_wide())
                .chain(['"' as u16, 0])
                .collect();
            if command.len() > 260 {
                return Err(io::Error::other(
                    "The installed path is too long for Windows login.",
                ));
            }
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    entry.as_ptr(),
                    REG_SZ,
                    command.as_ptr().cast(),
                    std::mem::size_of_val(command.as_slice()) as u32,
                )
            }
        } else {
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), entry.as_ptr()) }
        };
        if result == ERROR_SUCCESS || !enable && result == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(result as i32))
        }
    }

    fn names() -> (Vec<u16>, Vec<u16>) {
        (
            RUN.encode_utf16().chain([0]).collect(),
            ENTRY.encode_utf16().chain([0]).collect(),
        )
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2::{rc::autoreleasepool, runtime::AnyClass};
    use objc2_foundation::NSBundle;
    use objc2_service_management::{SMAppService, SMAppServiceStatus};
    use std::io;

    pub(super) fn supported() -> bool {
        AnyClass::get(c"SMAppService").is_some()
            && autoreleasepool(|_| {
                NSBundle::mainBundle()
                    .bundleIdentifier()
                    .is_some_and(|id| id.to_string() == "io.github.hassanraza-ai.Drift")
            })
    }

    pub(super) fn enabled() -> io::Result<bool> {
        autoreleasepool(|_| {
            if !supported() {
                return Err(io::Error::other(
                    "Login startup requires an installed Drift app bundle.",
                ));
            }
            let service = unsafe { SMAppService::mainAppService() };
            Ok(registered(unsafe { service.status() }))
        })
    }

    pub(super) fn set(enable: bool) -> io::Result<()> {
        autoreleasepool(|_| {
            if !supported() {
                return Err(io::Error::other(
                    "Login startup requires an installed Drift app bundle.",
                ));
            }
            let service = unsafe { SMAppService::mainAppService() };
            if enable == registered(unsafe { service.status() }) {
                return Ok(());
            }
            let result = if enable {
                unsafe { service.registerAndReturnError() }
            } else {
                unsafe { service.unregisterAndReturnError() }
            };
            result.map_err(|error| io::Error::other(error.localizedDescription().to_string()))
        })
    }

    fn registered(status: SMAppServiceStatus) -> bool {
        matches!(
            status,
            SMAppServiceStatus::Enabled | SMAppServiceStatus::RequiresApproval
        )
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use std::io;

    pub(super) fn supported() -> bool {
        false
    }

    pub(super) fn enabled() -> io::Result<bool> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub(super) fn set(_: bool) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}
