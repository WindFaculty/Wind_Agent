//! Handle for the low-level input monitor thread.

use std::thread::JoinHandle;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};

pub(crate) struct MonitorHandle {
    pub(crate) thread_id: u32,
    pub(crate) thread: Option<JoinHandle<()>>,
    pub(crate) stopped: bool,
}

impl MonitorHandle {
    fn request_stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        // SAFETY: posting WM_QUIT to our monitor thread ends its GetMessageW loop.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }

    pub(crate) fn stop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.request_stop();
    }
}
