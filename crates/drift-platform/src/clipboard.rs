//! Native clipboard change events on the monitoring thread. The caller falls
//! back to polling when the platform or current desktop cannot deliver events.
#[cfg(not(windows))]
pub enum Events {}
#[cfg(not(windows))]
impl Events {
    pub fn listen() -> Option<Self> {
        None
    }
    pub fn wait(&self) -> bool {
        match *self {}
    }
}

#[cfg(windows)]
pub use windows::Events;
#[cfg(windows)]
mod windows {
    use std::ptr::{null, null_mut};
    use windows_sys::{
        Win32::{
            Foundation::HWND,
            System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener},
            UI::WindowsAndMessaging::*,
        },
        core::w,
    };

    pub struct Events(HWND);
    impl Events {
        pub fn listen() -> Option<Self> {
            // SAFETY: the built-in STATIC class needs no custom callback. The
            // message-only window is owned and destroyed on this thread.
            unsafe {
                let window = CreateWindowExW(
                    0,
                    w!("STATIC"),
                    null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                if window.is_null() {
                    return None;
                }
                if AddClipboardFormatListener(window) == 0 {
                    DestroyWindow(window);
                    return None;
                }
                Some(Self(window))
            }
        }
        pub fn wait(&self) -> bool {
            // SAFETY: there are no wait handles. Wake periodically to check
            // whether the user disabled monitoring or the app exited.
            unsafe {
                MsgWaitForMultipleObjectsEx(0, null(), 750, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                let mut message = MSG::default();
                let mut changed = false;
                while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if message.hwnd == self.0 && message.message == WM_CLIPBOARDUPDATE {
                        changed = true;
                    } else {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                changed
            }
        }
    }
    impl Drop for Events {
        fn drop(&mut self) {
            // SAFETY: this non-Send guard owns a successfully registered HWND.
            unsafe {
                RemoveClipboardFormatListener(self.0);
                DestroyWindow(self.0);
            }
        }
    }
}
