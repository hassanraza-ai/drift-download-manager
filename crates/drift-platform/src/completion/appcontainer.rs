//! Launch a trusted native completion program with no AppContainer capabilities.
//! https://learn.microsoft.com/windows/win32/secauthz/implementing-an-appcontainer
use std::{
    ffi::OsStr,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    Security::{
        FreeSid,
        Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile},
        PSID, SECURITY_CAPABILITIES,
    },
    System::{Threading::*, WindowsProgramming::PROCESS_CREATION_CHILD_PROCESS_RESTRICTED},
};

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

// Quote every argument according to the Windows C runtime rules. No shell.
fn command_line(path: &Path, args: &[String]) -> Vec<u16> {
    let mut line = vec![34];
    line.extend(path.as_os_str().encode_wide());
    line.push(34);
    for arg in args {
        line.extend([32, 34]);
        let mut slashes = 0;
        for c in arg.encode_utf16() {
            if c == 92 {
                slashes += 1;
                continue;
            }
            let count = if c == 34 { slashes * 2 + 1 } else { slashes };
            line.extend(std::iter::repeat_n(92, count));
            slashes = 0;
            line.push(c);
        }
        line.extend(std::iter::repeat_n(92, slashes * 2));
        line.push(34);
    }
    line.push(0);
    line
}

struct Profile {
    name: Vec<u16>,
    sid: PSID,
}
impl Profile {
    fn new() -> io::Result<Self> {
        let name = wide(OsStr::new(&format!(
            "Drift.Task.{}",
            uuid::Uuid::new_v4().simple()
        )));
        let mut sid = null_mut();
        // All three strings outlive the call. Null capabilities means none.
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if result < 0 {
            return Err(io::Error::other(format!(
                "Cannot create Windows AppContainer ({result:#x})."
            )));
        }
        Ok(Self { name, sid })
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        // Only delete the unique profile created by this launch.
        unsafe {
            FreeSid(self.sid);
            DeleteAppContainerProfile(self.name.as_ptr());
        }
    }
}

struct Attributes(Vec<usize>);
impl Drop for Attributes {
    fn drop(&mut self) {
        // The buffer is initialized before constructing this guard.
        unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) }
    }
}

fn launch(path: &Path, args: &[String], profile: &Profile) -> io::Result<OwnedHandle> {
    let path_w = wide(path.as_os_str());
    let mut line = command_line(path, args);
    let root =
        std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("Missing SystemRoot."))?;
    // CreateProcessW needs LOCALAPPDATA to resolve the new container's
    // package directory. Keep the explicit environment sorted and minimal.
    let local = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::other("Missing LOCALAPPDATA."))?;
    let mut env = "LOCALAPPDATA=".encode_utf16().collect::<Vec<_>>();
    env.extend(local.encode_wide());
    env.push(0);
    env.extend("SystemRoot=".encode_utf16());
    env.extend(root.encode_wide());
    env.extend([0, 0]);
    let cwd = wide(&root);
    let caps = SECURITY_CAPABILITIES {
        AppContainerSid: profile.sid,
        ..Default::default()
    };
    let child_policy = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    let mut size = 0;
    // The initial null-buffer query reports the required size in bytes.
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size);
    }
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
    let list = buffer.as_mut_ptr().cast();
    // Buffer is pointer-aligned and cannot move during initialization or use.
    if unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _attrs = Attributes(buffer);
    for (attribute, data, len) in [
        (
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            (&raw const caps).cast(),
            size_of_val(&caps),
        ),
        (
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
            (&raw const child_policy).cast(),
            size_of_val(&child_policy),
        ),
    ] {
        // These values, including the profile SID, outlive the attribute list.
        if unsafe {
            UpdateProcThreadAttribute(list, 0, attribute as usize, data, len, null_mut(), null())
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    let mut start = STARTUPINFOEXW::default();
    start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    start.lpAttributeList = list;
    let mut process = PROCESS_INFORMATION::default();
    // The executable is explicit, the command line is writable, and the
    // environment ends in a double NUL. No parent handles are inherited.
    let ok = unsafe {
        CreateProcessW(
            path_w.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            env.as_ptr().cast(),
            cwd.as_ptr(),
            &start.StartupInfo,
            &mut process,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // CreateProcessW returns two independent owned handles on success.
    unsafe {
        drop(OwnedHandle::from_raw_handle(process.hThread));
        Ok(OwnedHandle::from_raw_handle(process.hProcess))
    }
}

fn wait(process: &OwnedHandle) -> io::Result<u32> {
    let mut code = 0;
    // Borrow the live process handle while waiting and reading its exit code.
    unsafe {
        if WaitForSingleObject(process.as_raw_handle(), INFINITE) != WAIT_OBJECT_0
            || GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(code)
}

pub(super) fn run(path: &Path, args: &[String]) -> io::Result<()> {
    let profile = Profile::new()?;
    let process = launch(path, args, &profile)?;
    if wait(&process)? == 0 {
        Ok(())
    } else {
        Err(io::Error::other(
            "The approved program exited unsuccessfully inside Windows AppContainer.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_literal_arguments() {
        let wide = command_line(
            Path::new("two words.exe"),
            &["".into(), "😀".into(), r#"a"b"#.into(), r"x\".into()],
        );
        assert_eq!(
            String::from_utf16(&wide[..wide.len() - 1]).unwrap(),
            r#""two words.exe" "" "😀" "a\"b" "x\\""#
        );
    }

    #[test]
    #[ignore = "creates and removes a disposable Windows AppContainer profile"]
    fn windows_completion_sandbox() {
        use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer};
        let profile = Profile::new().unwrap();
        let program = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32/timeout.exe");
        let process = launch(&program, &["/T".into(), "0".into()], &profile).unwrap();
        let mut token = null_mut();
        let mut value = 0u32;
        let mut len = 0;
        // Query only the test child's token and close it after inspecting the flag.
        unsafe {
            assert_ne!(
                OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut token),
                0,
                "{}",
                io::Error::last_os_error()
            );
            let token = OwnedHandle::from_raw_handle(token);
            assert_ne!(
                GetTokenInformation(
                    token.as_raw_handle(),
                    TokenIsAppContainer,
                    (&raw mut value).cast(),
                    4,
                    &mut len
                ),
                0
            );
        }
        wait(&process).unwrap();
        assert_eq!((value, len), (1, 4));
    }
}
