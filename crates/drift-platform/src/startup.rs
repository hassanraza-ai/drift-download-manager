//! Per-user startup registration. Only explicit settings and CLI actions write it.
//! The OS entry is authoritative. An import or profile copy cannot opt anyone in.
use std::{env, io};
const NAME: &str = "io.github.hassanraza_ai.Drift";
fn conflict() -> io::Error {
    io::Error::other(
        "The login entry belongs to a different installation or has been edited. Manage it in system startup settings.",
    )
}
pub fn startup(change: Option<bool>) -> io::Result<bool> {
    let exe = env::current_exe()?;
    if drift_core::portable::root().is_some() {
        return Err(io::Error::other(
            "Portable installations do not manage login settings.",
        ));
    }
    #[cfg(target_os = "linux")]
    if env::var_os("APPIMAGE").is_some() || std::path::Path::new("/.flatpak-info").exists() {
        return Err(io::Error::other(
            "Manage this package through system startup settings.",
        ));
    }
    let path = exe
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| io::Error::other("Unsupported installation path."))?;
    apply(path, change)
}

#[cfg(windows)]
fn apply(path: &str, change: Option<bool>) -> io::Result<bool> {
    use windows_registry::CURRENT_USER;
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    let command = format!(r#""{path}" --open"#);
    let present = match CURRENT_USER.open(RUN).and_then(|key| key.get_string(NAME)) {
        Ok(value) if value == command => true,
        Ok(_) => return Err(conflict()),
        Err(error) if error.code().0 as u32 == 0x80070002 => false,
        Err(e) => return Err(io::Error::other(e)),
    };
    match change {
        Some(true) if !present => CURRENT_USER
            .create(RUN)
            .and_then(|key| key.set_string(NAME, command))
            .map_err(io::Error::other)?,
        Some(false) if present => CURRENT_USER
            .options()
            .write()
            .open(RUN)
            .and_then(|key| key.remove_value(NAME))
            .map_err(io::Error::other)?,
        _ => (),
    }
    Ok(change.unwrap_or(present))
}

#[cfg(unix)]
fn apply(path: &str, change: Option<bool>) -> io::Result<bool> {
    let home = drift_core::home();
    if !home.is_absolute() {
        return Err(io::Error::other("No absolute home directory."));
    }
    #[cfg(target_os = "linux")]
    let (file, body) = {
        let base = env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        let mut quoted = String::new();
        for c in path.chars() {
            if matches!(c, '"' | '\\' | '$' | '`') {
                quoted.push('\\');
            }
            if c == '%' {
                quoted.push('%');
            }
            quoted.push(c);
        }
        let quoted = quoted.replace('\\', r"\\");
        let file = base.join("autostart").join(format!("{NAME}.desktop"));
        let desktop = |prefix: &str| {
            format!(
                "[Desktop Entry]\nType=Application\nName=Drift\nExec={prefix}\"{quoted}\" --open\nTerminal=false\n"
            )
        };
        // GIO checks argv[0] before converting %% back to %. Pass an
        // absolute executable as a literal argument instead. No shell.
        let body = if path.contains('%') {
            let old = desktop("");
            if entry(&file, old.as_bytes(), None).is_ok_and(|present| present) {
                return match change {
                    None | Some(false) => entry(&file, old.as_bytes(), change),
                    Some(true) => Err(io::Error::other(
                        "Disable start at login and re-enable it to refresh the old entry for this path.",
                    )),
                };
            }
            if change == Some(true) && !std::path::Path::new("/usr/bin/env").is_file() {
                return Err(io::Error::other(
                    "Starting this installation at login requires /usr/bin/env.",
                ));
            }
            desktop("/usr/bin/env -- ")
        } else {
            desktop("")
        };
        (file, body)
    };
    #[cfg(target_os = "macos")]
    let (file, body) = {
        let escaped = path
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        (
            home.join("Library/LaunchAgents")
                .join(format!("{NAME}.plist")),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Label</key><string>{NAME}</string><key>ProgramArguments</key><array><string>{escaped}</string><string>--open</string></array><key>RunAtLoad</key><true/></dict></plist>"#
            ),
        )
    };
    entry(&file, body.as_bytes(), change)
}

#[cfg(unix)]
fn entry(file: &std::path::Path, body: &[u8], change: Option<bool>) -> io::Result<bool> {
    use std::{fs, io::Write, os::unix::fs::OpenOptionsExt};
    let present = match fs::symlink_metadata(file) {
        Ok(meta) if !meta.is_file() || meta.len() != body.len() as u64 => return Err(conflict()),
        Ok(_) if fs::read(file)? == body => true,
        Ok(_) => return Err(conflict()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    match change {
        Some(true) if !present => {
            fs::create_dir_all(file.parent().ok_or_else(conflict)?)?;
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(file)?;
            if let Err(e) = f.write_all(body).and_then(|()| f.sync_all()) {
                let _ = fs::remove_file(file);
                return Err(e);
            }
        }
        Some(false) if present => fs::remove_file(file)?,
        _ => (),
    }
    Ok(change.unwrap_or(present))
}

#[cfg(all(test, unix))]
#[test]
fn only_modifies_the_matching_entry_in_a_temporary_directory() {
    use std::fs;
    let dir = env::temp_dir().join(format!("drift-entry-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("fixture");
    assert!(!entry(&file, b"one", None).unwrap());
    assert!(entry(&file, b"one", Some(true)).unwrap());
    assert!(entry(&file, b"one", None).unwrap());
    assert!(entry(&file, b"two", Some(false)).is_err());
    assert!(entry(&file, b"two", Some(true)).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"one");
    assert!(!entry(&file, b"one", Some(false)).unwrap());
    std::os::unix::fs::symlink("other", &file).unwrap();
    assert!(entry(&file, b"one", Some(true)).is_err());
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}
