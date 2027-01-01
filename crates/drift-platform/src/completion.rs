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

// Describe each request separately from dispatch. Tests exercise the exact
// native arguments without ever starting a system utility or suspending a host.
#[cfg(any(target_os = "linux", test))]
fn linux_command(action: Power) -> Command {
    let verb = match action {
        Power::Sleep => "suspend",
        Power::Hibernate => "hibernate",
        Power::Shutdown => "poweroff",
    };
    let mut command = Command::new("/usr/bin/systemctl");
    command.args(["--no-ask-password", verb]);
    command
}

#[cfg(target_os = "linux")]
pub fn request_power(action: Power) -> io::Result<()> {
    success(&mut linux_command(action))
}

#[cfg(any(target_os = "macos", test))]
fn mac_command(action: Power) -> io::Result<Command> {
    match action {
        Power::Sleep => {
            let mut command = Command::new("/usr/bin/pmset");
            command.arg("sleepnow");
            Ok(command)
        }
        Power::Hibernate => Err(io::Error::other("Hibernation is unavailable on macOS.")),
        Power::Shutdown => {
            let mut command = Command::new("/usr/bin/osascript");
            command.args(["-e", r#"tell application "System Events" to shut down"#]);
            Ok(command)
        }
    }
}
#[cfg(target_os = "macos")]
pub fn request_power(action: Power) -> io::Result<()> {
    success(&mut mac_command(action)?)
}

#[cfg(any(windows, test))]
fn windows_shutdown(system: &Path) -> Command {
    let mut command = Command::new(system.join("shutdown.exe"));
    command.args(["/s", "/t", "0"]);
    command
}

#[cfg(any(windows, test))]
fn suspend_args(action: Power) -> Option<(bool, bool, bool)> {
    match action {
        Power::Sleep => Some((false, false, false)),
        Power::Hibernate => Some((true, false, false)),
        Power::Shutdown => None,
    }
}

#[cfg(windows)]
pub fn request_power(action: Power) -> io::Result<()> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::{
        Power::SetSuspendState, SystemInformation::GetSystemDirectoryW,
    };
    if let Some((hibernate, force, disable_wake)) = suspend_args(action) {
        // The API accepts three booleans. Never force suspension or disable wake events.
        return if unsafe { SetSuspendState(hibernate, force, disable_wake) } {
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
    let system = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len]));
    success(&mut windows_shutdown(&system))
}

#[derive(Clone)]
pub struct Program {
    path: PathBuf,
    hash: [u8; 32],
    args: Vec<String>,
}
fn checked_executable(path: &Path) -> io::Result<([u8; 32], File)> {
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
    Ok((hash.finalize().into(), file))
}
impl Program {
    /// The UI authorizes this exact executable and argument list for the selected scope.
    pub fn allow(path: &Path, args: &str) -> io::Result<Self> {
        if args.len() > 8192 || args.contains('\0') {
            return Err(io::Error::other("Invalid program arguments."));
        }
        let (hash, _) = checked_executable(path)?;
        Ok(Self {
            path: path.canonicalize()?,
            hash,
            args: args.lines().map(str::to_owned).collect(),
        })
    }
    fn command(&self) -> io::Result<Command> {
        let (hash, executable) = checked_executable(&self.path)?;
        if hash != self.hash {
            return Err(io::Error::other("Program changed since confirmation."));
        }
        #[cfg(target_os = "linux")]
        let mut command = {
            // Give Bubblewrap the checked file descriptor, never a second
            // path lookup. There is no direct launch on sandbox failure.
            let mut sandbox = Command::new("/usr/bin/bwrap");
            sandbox.current_dir("/").stdin(executable).args([
                "--unshare-all",
                "--unshare-user",
                "--disable-userns",
                "--new-session",
                "--die-with-parent",
                "--clearenv",
                "--cap-drop",
                "ALL",
                "--ro-bind",
                "/usr/lib",
                "/usr/lib",
                "--ro-bind-try",
                "/usr/lib64",
                "/usr/lib64",
                "--ro-bind-try",
                "/lib",
                "/lib",
                "--ro-bind-try",
                "/lib64",
                "/lib64",
                // Some runtimes reopen closed stdin via /dev/null.
                "--dev-bind",
                "/dev/null",
                "/dev/null",
                "--ro-bind-fd",
                "0",
                "/program",
                "--size",
                "16777216",
                "--tmpfs",
                "/tmp",
                "--remount-ro",
                "/",
                "--chdir",
                "/tmp",
                "--",
                "/program",
            ]);
            sandbox
        };
        #[cfg(not(target_os = "linux"))]
        let mut command = {
            drop(executable);
            let mut native = Command::new(&self.path);
            native
                .current_dir(self.path.parent().unwrap())
                .stdin(Stdio::null());
            native
        };
        command
            .env_clear()
            .args(&self.args)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        Ok(command)
    }
    pub fn run(self) -> io::Result<()> {
        let mut command = self.command()?;
        let status = command.status();
        #[cfg(target_os = "linux")]
        let status =
            status.map_err(|e| io::Error::other(format!("Could not start Bubblewrap: {e}")));
        if status?.success() {
            Ok(())
        } else {
            Err(io::Error::other(if cfg!(target_os = "linux") {
                "The program or Bubblewrap sandbox failed. Check user namespace support and Bubblewrap options."
            } else {
                "The approved program exited unsuccessfully."
            }))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_power_requests_do_not_force_or_run_a_shell() {
        for (action, verb) in [
            (Power::Sleep, "suspend"),
            (Power::Hibernate, "hibernate"),
            (Power::Shutdown, "poweroff"),
        ] {
            let command = linux_command(action);
            assert_eq!(command.get_program(), "/usr/bin/systemctl");
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["--no-ask-password", verb]
            );
        }
        let sleep = mac_command(Power::Sleep).unwrap();
        assert_eq!(sleep.get_program(), "/usr/bin/pmset");
        assert_eq!(sleep.get_args().collect::<Vec<_>>(), ["sleepnow"]);
        assert!(mac_command(Power::Hibernate).is_err());
        let shutdown = mac_command(Power::Shutdown).unwrap();
        assert_eq!(shutdown.get_program(), "/usr/bin/osascript");
        assert_eq!(
            shutdown.get_args().collect::<Vec<_>>(),
            ["-e", r#"tell application "System Events" to shut down"#]
        );
        let folder = Path::new("fixture");
        let shutdown = windows_shutdown(folder);
        assert_eq!(
            Path::new(shutdown.get_program()),
            folder.join("shutdown.exe")
        );
        assert_eq!(shutdown.get_args().collect::<Vec<_>>(), ["/s", "/t", "0"]);
        assert_eq!(suspend_args(Power::Sleep), Some((false, false, false)));
        assert_eq!(suspend_args(Power::Hibernate), Some((true, false, false)));
        assert_eq!(suspend_args(Power::Shutdown), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires Bubblewrap with unprivileged user namespaces"]
    fn linux_completion_sandbox() {
        let name = "completion::tests::linux_completion_sandbox";
        if std::env::args().next().as_deref() == Some("/program") {
            assert_eq!(std::env::current_dir().unwrap(), Path::new("/tmp"));
            for hidden in [
                "/etc/passwd",
                "/home",
                "/proc",
                "/run",
                "/usr/bin",
                "/dev/tty",
            ] {
                assert!(!Path::new(hidden).exists(), "{hidden}");
            }
            assert!(std::env::var_os("HOME").is_none());
            assert!(fs::write("/outside", b"test").is_err());
            fs::write("/tmp/test", b"ok").unwrap();
            let port = std::env::args()
                .next_back()
                .unwrap()
                .parse::<u16>()
                .unwrap();
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            assert!(
                std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(1))
                    .is_err()
            );
            println!("Isolated completion child finished");
            return;
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let program = Program::allow(
            &std::env::current_exe().unwrap(),
            &format!("--exact\n{name}\n--ignored\n--nocapture\n--skip\n{port}"),
        )
        .unwrap();
        let output = program
            .command()
            .unwrap()
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {} {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Isolated completion child finished")
        );
        Program::allow(Path::new("/usr/bin/true"), "")
            .unwrap()
            .run()
            .unwrap();
        assert!(
            Program::allow(Path::new("/usr/bin/false"), "")
                .unwrap()
                .run()
                .is_err()
        );
    }

    #[test]
    fn only_absolute_native_paths_and_literal_arguments() {
        assert!(Program::allow(Path::new("drift"), "").is_err());
        let mut program =
            Program::allow(&std::env::current_exe().unwrap(), "two words\n$HOME *").unwrap();
        let command = program.command().unwrap();
        let args = command.get_args().collect::<Vec<_>>();
        #[cfg(target_os = "linux")]
        {
            assert_eq!(command.get_program(), "/usr/bin/bwrap");
            assert_eq!(
                &args[args.len() - 4..],
                ["--", "/program", "two words", "$HOME *"]
            );
        }
        #[cfg(not(target_os = "linux"))]
        assert_eq!(args, ["two words", "$HOME *"]);
        assert!(command.get_envs().all(|(name, _)| name == "SystemRoot"));
        program.hash[0] ^= 1;
        assert!(program.command().is_err());
    }
}
