//! Console input mechanics. Echo is restored even when reading fails.
use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicU64, Ordering};

static INTERRUPTS: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
unsafe extern "system" fn interrupt_handler(event: u32) -> i32 {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
    if event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT {
        INTERRUPTS.fetch_add(1, Ordering::SeqCst);
        1
    } else {
        0
    }
}

/// Installs a console handler only while a foreground operation is active.
pub struct InterruptGuard {
    generation: u64,
}

impl InterruptGuard {
    pub fn install() -> io::Result<Self> {
        #[cfg(windows)]
        if unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(interrupt_handler), 1)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            generation: INTERRUPTS.load(Ordering::SeqCst),
        })
    }

    pub fn interrupted(&self) -> bool {
        INTERRUPTS.load(Ordering::SeqCst) != self.generation
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(interrupt_handler), 0);
        }
    }
}

pub fn read_secret(prompt: &str) -> io::Result<String> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        let mut value = String::new();
        stdin.lock().read_line(&mut value)?;
        return Ok(value.trim_end_matches(['\r', '\n']).to_string());
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
        };
        struct EchoGuard(windows_sys::Win32::Foundation::HANDLE, u32);
        impl Drop for EchoGuard {
            fn drop(&mut self) {
                unsafe {
                    SetConsoleMode(self.0, self.1);
                }
            }
        }
        // The standard input handle belongs to the process, not this guard.
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let mut mode = 0;
        if unsafe { GetConsoleMode(handle, &mut mode) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _guard = EchoGuard(handle, mode);
        eprint!("{prompt}");
        io::stderr().flush()?;
        let mut value = String::new();
        let result = stdin.lock().read_line(&mut value);
        eprintln!();
        result?;
        Ok(value.trim_end_matches(['\r', '\n']).to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = prompt;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pipe the credential on this platform",
        ))
    }
}
