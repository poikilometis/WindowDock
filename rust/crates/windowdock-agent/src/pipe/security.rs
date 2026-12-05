use std::io;
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::{mem, ptr, slice};

use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_INFORMATION_CLASS, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenOwner,
    TokenUser,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

use super::{owned_handle, win_error};

#[derive(Clone, Debug)]
pub(super) struct Identity {
    user: String,
    owner: String,
}

impl Identity {
    pub fn current() -> io::Result<Self> {
        // SAFETY: the pseudo handle refers to the current process and must not be closed.
        let token = process_token(unsafe { GetCurrentProcess() })?;
        Ok(Self {
            user: token_sid(&token, SidKind::User)?,
            owner: token_sid(&token, SidKind::Owner)?,
        })
    }

    pub fn descriptor(&self) -> io::Result<LocalMemory> {
        // .NET 10 clients recognize the token owner. Grant full access to the actual
        // user SID and restrict implicit rights when the owner's SID is a group.
        let sddl: Vec<_> = format!("O:{}D:P(A;;GA;;;{})(A;;RC;;;OW)", self.owner, self.user)
            .encode_utf16()
            .chain([0])
            .collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: the input is NUL-terminated and the output slot accepts the allocated descriptor.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(LocalMemory(descriptor))
    }

    pub fn verify_client(&self, pipe: &OwnedHandle) -> io::Result<()> {
        self.verify_peer_process(pipe, GetNamedPipeClientProcessId)
    }

    pub fn verify_server(&self, pipe: &OwnedHandle) -> io::Result<()> {
        self.verify_peer_process(pipe, GetNamedPipeServerProcessId)?;
        let mut owner: PSID = ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: the pipe handle is live and GetSecurityInfo can initialize these output slots.
        let result = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if result != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        let _descriptor = LocalMemory(descriptor);
        let owner = sid_string(owner)?;
        if owner != self.owner && owner != self.user {
            return Err(wrong_user());
        }
        Ok(())
    }

    fn verify_peer_process(
        &self,
        handle: &OwnedHandle,
        get_pid: unsafe extern "system" fn(HANDLE, *mut u32) -> i32,
    ) -> io::Result<()> {
        let mut pid = 0;
        // SAFETY: handle is connected and pid is a valid output slot.
        if unsafe { get_pid(handle.as_raw_handle(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            return Err(wrong_user());
        }
        // SAFETY: requests a noninheritable query handle for the kernel-reported peer PID.
        let process =
            owned_handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
        let token = process_token(process.as_raw_handle())?;
        if token_sid(&token, SidKind::User)? != self.user {
            return Err(wrong_user());
        }
        Ok(())
    }
}

pub(super) struct LocalMemory(PSECURITY_DESCRIPTOR);

impl LocalMemory {
    pub fn security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for LocalMemory {
    fn drop(&mut self) {
        // SAFETY: this allocation came from a Win32 API that transfers LocalFree ownership.
        unsafe { LocalFree(self.0) };
    }
}

fn process_token(process: HANDLE) -> io::Result<OwnedHandle> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: caller provides a live process handle and token is writable output storage.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    owned_handle(token)
}

enum SidKind {
    User,
    Owner,
}

impl SidKind {
    fn class(&self) -> TOKEN_INFORMATION_CLASS {
        match self {
            Self::User => TokenUser,
            Self::Owner => TokenOwner,
        }
    }

    fn header_size(&self) -> usize {
        match self {
            Self::User => mem::size_of::<TOKEN_USER>(),
            Self::Owner => mem::size_of::<TOKEN_OWNER>(),
        }
    }
}

fn token_sid(token: &OwnedHandle, kind: SidKind) -> io::Result<String> {
    let mut bytes = 0;
    let class = kind.class();
    // SAFETY: a zero-length buffer asks Windows for the required size.
    unsafe { GetTokenInformation(token.as_raw_handle(), class, ptr::null_mut(), 0, &mut bytes) };
    let error = io::Error::last_os_error();
    if !win_error(&error, ERROR_INSUFFICIENT_BUFFER) || (bytes as usize) < kind.header_size() {
        return Err(error);
    }
    let mut buffer = vec![0_usize; (bytes as usize).div_ceil(mem::size_of::<usize>())];
    // SAFETY: buffer is aligned for TOKEN_USER/TOKEN_OWNER and has at least bytes of storage.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call wrote the selected header and SID into the aligned buffer.
    let sid = unsafe {
        match kind {
            SidKind::User => (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            SidKind::Owner => (*buffer.as_ptr().cast::<TOKEN_OWNER>()).Owner,
        }
    };
    sid_string(sid)
}

fn sid_string(sid: PSID) -> io::Result<String> {
    if sid.is_null() {
        return Err(wrong_user());
    }
    let mut text = ptr::null_mut();
    // SAFETY: sid originates from the live token buffer or the allocated security descriptor.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _allocation = LocalMemory(text.cast());
    let mut length = 0;
    // SAFETY: ConvertSidToStringSidW returned a NUL-terminated UTF-16 allocation.
    let wide = unsafe {
        while *text.add(length) != 0 {
            length += 1;
        }
        slice::from_raw_parts(text, length)
    };
    String::from_utf16(wide).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn wrong_user() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The WindowDock pipe peer is outside the current Windows account",
    )
}
