//! Session-approved completion actions. No downloaded data is interpreted as a command.
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Sleep,
    Hibernate,
    Shutdown,
}

fn success(command: &mut Command) -> io::Result<()> {
    if command.stdin(Stdio::null()).status()?.success() {
        Ok(())
    } else {
        Err(io::Error::other("The system declined the power request."))
    }
}

#[cfg(target_os = "linux")]
pub fn request_power(action: Power) -> io::Result<()> {
    let verb = match action {
        Power::Sleep => "suspend",
        Power::Hibernate => "hibernate",
        Power::Shutdown => "poweroff",
    };
    success(Command::new("/usr/bin/systemctl").args(["--no-ask-password", verb]))
}
#[cfg(target_os = "macos")]
pub fn request_power(action: Power) -> io::Result<()> {
    match action {
        Power::Sleep => success(Command::new("/usr/bin/pmset").arg("sleepnow")),
        Power::Hibernate => Err(io::Error::other("Hibernation is unavailable on macOS.")),
        Power::Shutdown => success(
            Command::new("/usr/bin/osascript")
                .args(["-e", r#"tell application "System Events" to shut down"#]),
        ),
    }
}
#[cfg(windows)]
pub fn request_power(action: Power) -> io::Result<()> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::{
        Power::SetSuspendState, SystemInformation::GetSystemDirectoryW,
    };
    if action != Power::Shutdown {
        // The API accepts three booleans. Never force suspension or disable wake events.
        return if unsafe { SetSuspendState(action == Power::Hibernate, false, false) } {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
    }
    let mut buffer = [0u16; 32768];
    // The OS writes at most the supplied length, in wide characters.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len])).join("shutdown.exe");
    success(Command::new(path).args(["/s", "/t", "0"]))
}

#[derive(Clone)]
pub struct Program {
    path: PathBuf,
    hash: [u8; 32],
    args: Vec<String>,
}
fn hash(path: &Path) -> io::Result<[u8; 32]> {
    if !path.is_absolute() || !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other(
            "Select an absolute path to a regular executable.",
        ));
    }
    let mut file = File::open(path)?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)?;
    let allowed = if cfg!(windows) {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && magic.starts_with(b"MZ")
    } else if cfg!(target_os = "macos") {
        matches!(
            u32::from_be_bytes(magic),
            0xcffaedfe | 0xcafebabe | 0xcafebabf | 0xfeedfacf
        )
    } else {
        magic == *b"\x7fELF"
    };
    if !allowed {
        return Err(io::Error::other(
            "Choose a native executable. Scripts and shortcuts are unsupported.",
        ));
    }
    let mut hash = Sha256::new();
    hash.update(magic);
    io::copy(&mut file, &mut hash)?;
    Ok(hash.finalize().into())
}
impl Program {
    /// The UI authorizes this exact executable and argument list for the selected scope.
    pub fn allow(path: &Path, args: &str) -> io::Result<Self> {
        if args.len() > 8192 || args.contains('\0') {
            return Err(io::Error::other("Invalid program arguments."));
        }
        let hash = hash(path)?;
        Ok(Self {
            path: path.canonicalize()?,
            hash,
            args: args.lines().map(str::to_owned).collect(),
        })
    }
    fn command(&self) -> io::Result<Command> {
        if hash(&self.path)? != self.hash {
            return Err(io::Error::other("Program changed since confirmation."));
        }
        let mut command = Command::new(&self.path);
        command
            .env_clear()
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.current_dir(self.path.parent().unwrap());
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        Ok(command)
    }
    pub fn run(self) -> io::Result<()> {
        if self.command()?.status()?.success() {
            Ok(())
        } else {
            Err(io::Error::other(
                "The approved program exited unsuccessfully.",
            ))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_absolute_native_paths_and_literal_arguments() {
        assert!(Program::allow(Path::new("drift"), "").is_err());
        let mut program =
            Program::allow(&std::env::current_exe().unwrap(), "two words\n$HOME *").unwrap();
        let command = program.command().unwrap();
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["two words", "$HOME *"]
        );
        assert!(command.get_envs().all(|(name, _)| name == "SystemRoot"));
        program.hash[0] ^= 1;
        assert!(program.command().is_err());
    }
}
