//! Process-scoped display and idle-sleep requests. Dropping the guard releases
//! both requests without changing power preferences or simulating user input.
#[cfg(not(windows))]
use std::io;

#[cfg(target_os = "macos")]
pub struct Guard(std::process::Child);

#[cfg(target_os = "macos")]
impl Guard {
    pub fn acquire() -> io::Result<Self> {
        use std::process::{Command, Stdio};
        // -w also releases the assertions if the owner crashes.
        Command::new("/usr/bin/caffeinate")
            .env_clear()
            .args(["-di", "-w", &std::process::id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Self)
    }
}

#[cfg(target_os = "macos")]
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Power::{
                PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
                PowerRequestSystemRequired, PowerSetRequest,
            },
            SystemServices::POWER_REQUEST_CONTEXT_VERSION,
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
    };

    // Unlike SetThreadExecutionState, a request handle can be released on a
    // different thread from the one that acquired it.
    pub struct Guard(OwnedHandle);

    impl Guard {
        pub fn acquire() -> io::Result<Self> {
            let mut reason: Vec<_> = "Pi^n: Keep screen on\0".encode_utf16().collect();
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: reason.as_mut_ptr(),
                },
            };
            // SAFETY: the terminated reason lives through PowerCreateRequest;
            // the returned, uniquely owned handle is closed on every exit path.
            unsafe {
                let handle = PowerCreateRequest(&context);
                if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let owned = OwnedHandle::from_raw_handle(handle);
                if PowerSetRequest(handle, PowerRequestSystemRequired) == 0 {
                    return Err(io::Error::last_os_error());
                }
                if PowerSetRequest(handle, PowerRequestDisplayRequired) == 0 {
                    let error = io::Error::last_os_error();
                    PowerClearRequest(handle, PowerRequestSystemRequired);
                    return Err(error);
                }
                Ok(Self(owned))
            }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: both requests were set once on this still-owned handle.
            unsafe {
                PowerClearRequest(self.0.as_raw_handle(), PowerRequestDisplayRequired);
                PowerClearRequest(self.0.as_raw_handle(), PowerRequestSystemRequired);
            }
        }
    }
}

#[cfg(windows)]
pub use windows::Guard;

#[cfg(not(any(windows, target_os = "macos")))]
pub struct Guard;

#[cfg(not(any(windows, target_os = "macos")))]
impl Guard {
    pub fn acquire() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
