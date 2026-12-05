use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::ptr;
use std::time::Instant;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, HANDLE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::core::BOOL;

use super::{owned_handle, win_error};

pub(super) fn remaining_millis(deadline: Instant) -> u32 {
    deadline
        .saturating_duration_since(Instant::now())
        .as_nanos()
        .div_ceil(1_000_000)
        .min(u128::from(u32::MAX - 1)) as u32
}

pub(super) fn complete(
    handle: &OwnedHandle,
    deadline: Instant,
    start: impl FnOnce(*mut OVERLAPPED) -> BOOL,
) -> io::Result<u32> {
    let pipe = handle.as_raw_handle();
    // SAFETY: null attributes and name create a private, noninheritable event.
    let event = owned_handle(unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) })?;
    let mut operation = OVERLAPPED {
        hEvent: event.as_raw_handle(),
        ..OVERLAPPED::default()
    };
    let operation = &raw mut operation;
    let started = start(operation);
    let mut count = 0;
    if started != 0 {
        // SAFETY: this operation already completed and the counters are still live.
        return (unsafe { GetOverlappedResult(pipe, operation, &mut count, 0) } != 0)
            .then_some(count)
            .ok_or_else(io::Error::last_os_error);
    }
    let error = io::Error::last_os_error();
    if !win_error(&error, ERROR_IO_PENDING) {
        return Err(error);
    }

    // SAFETY: the pending operation and its private manual-reset event outlive this wait.
    if unsafe { GetOverlappedResultEx(pipe, operation, &mut count, remaining_millis(deadline), 0) }
        != 0
    {
        return Ok(count);
    }
    let error = io::Error::last_os_error();
    // SAFETY: drain this operation before releasing the OVERLAPPED structure, event,
    // or buffer. A successful result here means it completed as the wait failed.
    unsafe {
        CancelIoEx(pipe, operation);
        if GetOverlappedResult(pipe, operation, &mut count, 1) != 0 {
            return Ok(count);
        }
    }
    if win_error(&error, WAIT_TIMEOUT) || win_error(&error, ERROR_IO_INCOMPLETE) {
        Err(io::Error::from(io::ErrorKind::TimedOut))
    } else {
        Err(error)
    }
}

pub(super) struct Stream<'a> {
    pub handle: &'a OwnedHandle,
    pub deadline: Instant,
}

impl Stream<'_> {
    fn ready(&self) -> io::Result<HANDLE> {
        if self.deadline <= Instant::now() {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        Ok(self.handle.as_raw_handle())
    }
}

impl Read for Stream<'_> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let handle = self.ready()?;
        let length = data.len().min(u32::MAX as usize) as u32;
        match complete(self.handle, self.deadline, |operation| {
            // SAFETY: complete waits for this single operation while the writable buffer
            // and the pipe handle remain live and exclusively borrowed.
            unsafe {
                ReadFile(
                    handle,
                    data.as_mut_ptr(),
                    length,
                    ptr::null_mut(),
                    operation,
                )
            }
        }) {
            Ok(count) => Ok(count as usize),
            Err(error) if win_error(&error, ERROR_BROKEN_PIPE) => Ok(0),
            Err(error) => Err(error),
        }
    }
}

impl Write for Stream<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let handle = self.ready()?;
        let length = data.len().min(u32::MAX as usize) as u32;
        complete(self.handle, self.deadline, |operation| {
            // SAFETY: complete waits for this single operation while the source slice
            // and the pipe handle remain live.
            unsafe { WriteFile(handle, data.as_ptr(), length, ptr::null_mut(), operation) }
        })
        .map(|count| count as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        // No userspace buffer. The application-level ACK confirms receipt.
        Ok(())
    }
}
