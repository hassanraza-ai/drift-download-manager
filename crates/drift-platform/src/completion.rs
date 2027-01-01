//! Session-approved completion actions. No downloaded data is interpreted as a command.
use sha2::{Digest, Sha256};
#[cfg(windows)]
mod appcontainer;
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
    #[cfg(not(windows))]
    let mut file = File::open(path)?;
    #[cfg(windows)]
    let mut file = {
        use std::os::windows::fs::OpenOptionsExt;
        // Hold a read-only share through process startup.
        File::options().read(true).share_mode(1).open(path)?
    };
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
#[cfg(target_os = "linux")]
fn sandbox_failure(diagnostic: &[u8]) -> io::Error {
    if String::from_utf8_lossy(diagnostic)
        .lines()
        .any(|line| line.trim() == "bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted")
    {
        return io::Error::new(
            io::ErrorKind::Unsupported,
            "The host denied Bubblewrap network isolation. The program was not approved.",
        );
    }
    io::Error::other(
        "Bubblewrap could not start the isolated test program. Check the installed version and user namespace policy.",
    )
}

impl Program {
    /// The UI authorizes this exact executable and argument list for the selected scope.
    pub fn allow(path: &Path, args: &str) -> io::Result<Self> {
        let program = Self::prepare(path, args)?;
        #[cfg(target_os = "linux")]
        {
            // Test the full policy with a fixed system executable. Never
            // start the selected program as a way of checking availability.
            let probe = Self::prepare(Path::new("/usr/bin/true"), "")?
                .command()?
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| io::Error::other(format!("Could not start Bubblewrap: {e}")))?;
            if !probe.status.success() {
                return Err(sandbox_failure(&probe.stderr));
            }
        }
        Ok(program)
    }

    fn prepare(path: &Path, args: &str) -> io::Result<Self> {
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
    #[cfg(not(windows))]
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
        #[cfg(target_os = "macos")]
        let mut command = {
            drop(executable);
            // Pass the executable path as data, never interpolate it into policy.
            const POLICY: &str = r#"
                (version 1)
                (deny default)
                (allow process-exec* (literal (param "PROGRAM")))
                (allow sysctl-read)
                (allow signal (target self))
                (allow file-read* (literal "/") (literal "/dev/urandom") (literal "/dev/random"))
                (allow file-read-metadata (literal "/bin") (literal "/usr") (literal "/usr/bin"))
                (allow file-read* file-map-executable
                    (literal (param "PROGRAM"))
                    (subpath "/System/Library")
                    (subpath "/usr/lib")
                    (subpath "/private/var/db/dyld")
                    (subpath "/System/Volumes/Preboot/Cryptexes/OS/usr/lib")
                    (subpath "/System/Volumes/Preboot/Cryptexes/OS/System/Library"))
                (allow file-read* file-write-data (literal "/dev/null"))
            "#;
            let mut parameter = std::ffi::OsString::from("PROGRAM=");
            parameter.push(&self.path);
            let mut sandbox = Command::new("/usr/bin/sandbox-exec");
            sandbox
                .current_dir("/")
                .stdin(Stdio::null())
                .arg("-D")
                .arg(parameter)
                .args(["-p", POLICY])
                .arg(&self.path);
            sandbox
        };
        command
            .env_clear()
            .args(&self.args)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Ok(command)
    }
    #[cfg(windows)]
    pub fn run(self) -> io::Result<()> {
        let (hash, _file) = checked_executable(&self.path)?;
        if hash != self.hash {
            return Err(io::Error::other("Program changed since confirmation."));
        }
        appcontainer::run(&self.path, &self.args)
    }
    #[cfg(not(windows))]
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
                "The program or macOS sandbox failed. Check that sandbox-exec is available."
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
    fn distinguish_network_policy_denial_from_other_setup_errors() {
        let denied =
            sandbox_failure(b"bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted\n");
        assert_eq!(denied.kind(), io::ErrorKind::Unsupported);
        for other in ["", "bwrap: unknown option", "arbitrary diagnostic"] {
            let error = sandbox_failure(other.as_bytes());
            assert_eq!(error.kind(), io::ErrorKind::Other);
            if !other.is_empty() {
                assert!(!error.to_string().contains(other));
            }
        }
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
        );
        let program = match program {
            Ok(program) => program,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                assert!(
                    error
                        .to_string()
                        .contains("denied Bubblewrap network isolation")
                );
                assert!(Program::allow(Path::new("/usr/bin/true"), "").is_err());
                println!(
                    "::warning::Host denied isolated networking. Verified refusal at approval. A live sandbox trial is still needed on a supported host."
                );
                return;
            }
            Err(e) => panic!("Unexpected sandbox failure: {e}"),
        };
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

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires macOS sandbox-exec"]
    fn macos_completion_sandbox() {
        let program = Path::new("/bin/test");
        let marker = std::env::temp_dir().join(format!("drift-test-{}", std::process::id()));
        File::create_new(&marker).unwrap();
        let probe = |path: &Path| {
            let output = Program::allow(program, &format!("-e\n{}", path.display()))
                .unwrap()
                .command()
                .unwrap()
                .stderr(Stdio::piped())
                .output()
                .unwrap();
            eprintln!(
                "macOS sandbox test {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            output.status.code()
        };
        let visible = probe(program);
        let hidden = probe(&marker);
        fs::remove_file(marker).unwrap();
        assert_eq!(visible, Some(0));
        assert_eq!(hidden, Some(1));
    }

    #[test]
    fn only_absolute_native_paths_and_literal_arguments() {
        assert!(Program::allow(Path::new("drift"), "").is_err());
        let mut program =
            Program::prepare(&std::env::current_exe().unwrap(), "two words\n$HOME *").unwrap();
        assert_eq!(program.args, ["two words", "$HOME *"]);
        #[cfg(not(windows))]
        {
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
            #[cfg(target_os = "macos")]
            {
                assert_eq!(command.get_program(), "/usr/bin/sandbox-exec");
                assert_eq!(&args[args.len() - 2..], ["two words", "$HOME *"]);
            }
            assert!(command.get_envs().all(|(name, _)| name == "SystemRoot"));
        }
        program.hash[0] ^= 1;
        assert!(program.run().is_err());
    }
}
