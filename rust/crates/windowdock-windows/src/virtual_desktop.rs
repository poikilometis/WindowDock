use std::ffi::c_void;
use std::fmt;
use std::ptr::{NonNull, null, null_mut};
use std::str::FromStr;

use windows_sys::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows_sys::core::{GUID, HRESULT};

use crate::native::{WindowHandle, top_level, window_pid_tid};

const MANAGER_CLSID: GUID = GUID::from_u128(0xaa509086_5ca9_4c25_8f95_589d3c07b48a);
const MANAGER_IID: GUID = GUID::from_u128(0xa5cd92ff_29be_454c_8d04_d82879fb3f1b);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct VirtualDesktopId(pub u128);

impl fmt::Display for VirtualDesktopId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        uuid::Uuid::from_u128(self.0).hyphenated().fmt(formatter)
    }
}

impl FromStr for VirtualDesktopId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        uuid::Uuid::parse_str(value.trim()).map(|id| Self(id.as_u128()))
    }
}

impl From<GUID> for VirtualDesktopId {
    fn from(guid: GUID) -> Self {
        Self(
            (u128::from(guid.data1) << 96)
                | (u128::from(guid.data2) << 80)
                | (u128::from(guid.data3) << 64)
                | u128::from(u64::from_be_bytes(guid.data4)),
        )
    }
}

#[repr(C)]
struct Interface {
    vtable: *const VTable,
}

#[repr(C)]
struct VTable {
    query: unsafe extern "system" fn(*mut Interface, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut Interface) -> u32,
    release: unsafe extern "system" fn(*mut Interface) -> u32,
    is_current: unsafe extern "system" fn(*mut Interface, HWND, *mut i32) -> HRESULT,
    desktop_id: unsafe extern "system" fn(*mut Interface, HWND, *mut GUID) -> HRESULT,
    move_window: unsafe extern "system" fn(*mut Interface, HWND, *const GUID) -> HRESULT,
}

struct Manager {
    interface: NonNull<Interface>,
    _apartment: Apartment,
}

impl Manager {
    fn open() -> Option<Self> {
        // SAFETY: initializes this thread's COM apartment and reports an existing different
        // apartment without adding a reference in that case.
        let initialized = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        if initialized < 0 && initialized != RPC_E_CHANGED_MODE {
            return None;
        }
        let apartment = Apartment(initialized >= 0);
        let mut interface = null_mut();
        // SAFETY: the official class/interface GUIDs select IVirtualDesktopManager. The output
        // is an initialized pointer slot and a successful result transfers one COM reference.
        let status = unsafe {
            CoCreateInstance(
                &MANAGER_CLSID,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &MANAGER_IID,
                &mut interface,
            )
        };
        if status < 0 {
            return None;
        }
        Some(Self {
            interface: NonNull::new(interface.cast())?,
            _apartment: apartment,
        })
    }

    fn vtable(&self) -> &VTable {
        // SAFETY: while this COM reference is held, Windows guarantees the ABI vtable is live.
        unsafe { &*self.interface.as_ref().vtable }
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        // SAFETY: releases the single interface reference before the apartment is uninitialized.
        unsafe { (self.vtable().release)(self.interface.as_ptr()) };
    }
}

struct Apartment(bool);

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances exactly one successful CoInitializeEx on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Get the desktop identity for a native top-level window when the shell provides one.
pub fn current_desktop_for(window: WindowHandle) -> Option<VirtualDesktopId> {
    if !top_level(window.hwnd()) {
        return None;
    }
    let manager = Manager::open()?;
    let mut guid = GUID::from_u128(0);
    // SAFETY: the COM reference is valid and `guid` provides writable output storage.
    let status = unsafe {
        (manager.vtable().desktop_id)(manager.interface.as_ptr(), window.hwnd(), &mut guid)
    };
    let desktop = VirtualDesktopId::from(guid);
    (status >= 0 && desktop.0 != 0).then_some(desktop)
}

/// `None` means the Windows shell did not report a desktop for this window.
pub fn window_on_current_desktop(window: WindowHandle) -> Option<bool> {
    if !top_level(window.hwnd()) {
        return None;
    }
    let manager = Manager::open()?;
    let mut current = 0;
    // SAFETY: the COM reference is valid and a BOOL-sized output is writable.
    let status = unsafe {
        (manager.vtable().is_current)(manager.interface.as_ptr(), window.hwnd(), &mut current)
    };
    (status >= 0).then_some(current != 0)
}

/// Move a WindowDock-owned top-level host to a desktop explicitly selected by the user.
pub fn move_host_to_desktop(host: WindowHandle, desktop: VirtualDesktopId) -> bool {
    if desktop.0 == 0
        || !top_level(host.hwnd())
        || window_pid_tid(host.hwnd()).0 != std::process::id()
    {
        return false;
    }
    let Some(manager) = Manager::open() else {
        return false;
    };
    let guid = GUID::from_u128(desktop.0);
    // SAFETY: the interface reference and GUID are valid. Only an HWND owned by our
    // process is eligible, and the shell enforces the desktop membership operation.
    unsafe { (manager.vtable().move_window)(manager.interface.as_ptr(), host.hwnd(), &guid) >= 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_binding_uses_the_released_guid_representation() {
        let binding = VirtualDesktopId::from(MANAGER_IID);
        assert_eq!(binding.to_string(), "a5cd92ff-29be-454c-8d04-d82879fb3f1b");
        assert_eq!(
            "{A5CD92FF-29BE-454C-8D04-D82879FB3F1B}".parse::<VirtualDesktopId>(),
            Ok(binding)
        );
        assert!("display-1".parse::<VirtualDesktopId>().is_err());
    }
}
