//! One opt-in idle-sleep request per active period. Never force the display
//! on, change the power plan, or request an explicit shutdown inhibitor.
use std::io;

#[derive(Default)]
pub struct IdleGuard {
    request: Option<io::Result<Request>>,
}

impl IdleGuard {
    /// Called from the same UI thread for the life of the application.
    pub fn update(&mut self, active: bool) {
        self.update_with(active, Request::acquire)
    }

    fn update_with(&mut self, active: bool, acquire: impl FnOnce() -> io::Result<Request>) {
        if !active {
            self.request = None;
            return;
        }
        let state = self.request.get_or_insert_with(acquire);
        if let Ok(request) = state
            && !request.alive()
        {
            *state = Err(io::Error::other("Idle inhibitor stopped"));
        }
    }

    pub fn unavailable(&self) -> bool {
        matches!(self.request, Some(Err(_)))
    }
}

#[cfg(windows)]
// SetThreadExecutionState is scoped to the calling thread. Make the guard
// non-Send so it cannot be inadvertently released on another thread.
struct Request(std::marker::PhantomData<std::rc::Rc<()>>);

#[cfg(windows)]
impl Request {
    fn acquire() -> io::Result<Self> {
        use windows_sys::Win32::System::Power::{
            ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        };
        // SAFETY: only documented flags, with no pointers passed to the OS.
        if unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(std::marker::PhantomData))
    }
    fn alive(&mut self) -> bool {
        true
    }
}

#[cfg(windows)]
impl Drop for Request {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Power::{ES_CONTINUOUS, SetThreadExecutionState};
        // SAFETY: clear the request on the thread that set it.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct Request(Option<std::process::Child>);

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Request {
    fn acquire() -> io::Result<Self> {
        use std::process::Command;
        #[cfg(target_os = "linux")]
        let mut command = Command::new("/usr/bin/systemd-inhibit");
        #[cfg(target_os = "linux")]
        command.args([
            "--what=idle",
            "--mode=block",
            "--who=Drift",
            "--why=Downloading files",
            "/usr/bin/cat",
        ]);
        #[cfg(target_os = "macos")]
        let mut command = Command::new("/usr/bin/caffeinate");
        #[cfg(target_os = "macos")]
        command.args(["-i", "/bin/cat"]);
        Self::start(command)
    }
    // cat waits for EOF. Dropping the write end releases the inhibitor
    // even if Drift crashes and no destructor can run.
    fn start(mut command: std::process::Command) -> io::Result<Self> {
        use std::process::Stdio;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|child| Self(Some(child)))
    }
    fn alive(&mut self) -> bool {
        self.0
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for Request {
    fn drop(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        drop(child.stdin.take());
        if matches!(child.try_wait(), Ok(None)) {
            let _ = std::thread::Builder::new()
                .name("power-release".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
struct Request;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
impl Request {
    fn acquire() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn alive(&mut self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_request_once_per_active_period_and_clear_errors_on_pause() {
        let mut guard = IdleGuard::default();
        guard.update_with(false, || panic!());
        assert!(!guard.unavailable());
        guard.update_with(true, || Err(io::ErrorKind::PermissionDenied.into()));
        guard.update_with(true, || panic!());
        assert!(guard.unavailable());
        guard.update(false);
        assert!(!guard.unavailable());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn helper_lives_only_while_downloading() {
        let mut guard = IdleGuard::default();
        for _ in 0..2 {
            guard.update_with(true, || {
                Request::start(std::process::Command::new("/bin/cat"))
            });
            guard.update_with(true, || panic!());
            assert!(matches!(guard.request, Some(Ok(_))));
            guard.update(false);
            assert!(guard.request.is_none());
        }
    }
}
