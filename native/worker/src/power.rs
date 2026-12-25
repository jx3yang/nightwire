//! A per-turn Windows system sleep request. Safe to move across Tokio threads.
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::{
        Power::{
            PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
        },
        Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
    },
};

pub struct Awake(OwnedHandle);

impl Awake {
    pub fn new() -> io::Result<Self> {
        let mut reason: Vec<u16> = "Nightwire agent working\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: 0, // POWER_REQUEST_CONTEXT_VERSION
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: the UTF-16 reason remains valid until PowerCreateRequest returns.
        // Own the resulting handle immediately, including on PowerSetRequest failure.
        unsafe {
            let raw = PowerCreateRequest(&context);
            if raw == INVALID_HANDLE_VALUE || raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let handle = OwnedHandle::from_raw_handle(raw);
            if PowerSetRequest(handle.as_raw_handle(), PowerRequestSystemRequired) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(handle))
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: this guard owns one active request and the handle closes after Drop.
        unsafe {
            PowerClearRequest(self.0.as_raw_handle(), PowerRequestSystemRequired);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_turns_can_release_from_another_thread() {
        let a = Awake::new().unwrap();
        let b = Awake::new().unwrap();
        std::thread::spawn(move || drop(a)).join().unwrap();
        drop(b);
    }
}
