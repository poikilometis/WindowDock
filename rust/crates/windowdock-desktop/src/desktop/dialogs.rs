use std::{ffi::OsString, io, os::windows::ffi::OsStringExt as _, path::PathBuf, ptr::null};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{
            Dialogs::{
                CommDlgExtendedError, GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST,
                OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
            },
            EM_SETLIMITTEXT, EM_SETSEL,
        },
        Input::KeyboardAndMouse::SetFocus,
        Shell::{
            BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
            SHGetPathFromIDListEx,
        },
        WindowsAndMessaging::*,
    },
};

use super::ui::wide;

const EDIT: i32 = 200;
const MAX_LEN: usize = 48;

pub(in crate::desktop) fn pick_local_file(
    owner: HWND,
    title: &str,
    kind: &str,
    pattern: &str,
    save_as: Option<(&str, &str)>,
) -> io::Result<Option<PathBuf>> {
    let title = wide(title);
    let mut filter = wide(kind);
    filter.extend(wide(pattern));
    filter.push(0);
    let mut filename = vec![0; 32_768];
    let mut extension = Vec::new();
    if let Some((name, suffix)) = save_as {
        let name = wide(name);
        filename[..name.len()].copy_from_slice(&name);
        extension = wide(suffix);
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: filename.as_mut_ptr(),
        nMaxFile: filename.len() as u32,
        lpstrTitle: title.as_ptr(),
        lpstrDefExt: if extension.is_empty() {
            null()
        } else {
            extension.as_ptr()
        },
        Flags: OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | if save_as.is_some() {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..OPENFILENAMEW::default()
    };
    // SAFETY: All strings are terminated, the filter is double-terminated, and the
    // writable UTF-16 output buffer is live through the synchronous dialog.
    unsafe {
        let selected = if save_as.is_some() {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        };
        if selected != 0 {
            let end = filename
                .iter()
                .position(|&word| word == 0)
                .unwrap_or(filename.len());
            return Ok(Some(PathBuf::from(OsString::from_wide(&filename[..end]))));
        }
        let error = CommDlgExtendedError();
        if error == 0 {
            Ok(None)
        } else {
            Err(io::Error::other(format!(
                "File picker failed ({error:#x})."
            )))
        }
    }
}

pub(super) fn pick_directory(owner: HWND, caption: &str) -> io::Result<Option<PathBuf>> {
    let caption = wide(caption);
    let mut name = [0; 260];
    let mut path = vec![0; 32_768];
    // SAFETY: COM is initialized and balanced on this UI thread. The dialog copies no Rust
    // pointers beyond its return, and the shell-allocated item is freed once converted.
    unsafe {
        let com = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        if com < 0 {
            return Err(io::Error::other(format!(
                "Could not open the folder picker ({com:#x})."
            )));
        }
        let dialog = BROWSEINFOW {
            hwndOwner: owner,
            pszDisplayName: name.as_mut_ptr(),
            lpszTitle: caption.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            ..BROWSEINFOW::default()
        };
        let item = SHBrowseForFolderW(&dialog);
        let result = if item.is_null() {
            Ok(None)
        } else {
            let converted =
                SHGetPathFromIDListEx(item, path.as_mut_ptr(), path.len() as u32, 0) != 0;
            CoTaskMemFree(item.cast());
            if converted {
                let end = path
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(path.len());
                Ok(Some(PathBuf::from(OsString::from_wide(&path[..end]))))
            } else {
                Err(io::Error::other(
                    "The selected folder has no filesystem path.",
                ))
            }
        };
        CoUninitialize();
        result
    }
}

struct RenameDialog {
    initial: Vec<u16>,
    output: Option<String>,
}

pub(super) fn rename_tab(
    owner: HWND,
    title: &str,
    label: &str,
    initial: &str,
    save: &str,
    cancel: &str,
) -> io::Result<Option<String>> {
    let style =
        WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_SETFONT | DS_MODALFRAME | DS_CENTER) as u32;
    let mut template = Vec::new();
    dword(&mut template, style);
    dword(&mut template, 0);
    template.extend([4, 0, 0, 196, 74, 0, 0]);
    template.extend(wide(title));
    template.push(9);
    template.extend(wide("Segoe UI"));
    control(
        &mut template,
        WS_CHILD | WS_VISIBLE,
        [9, 8, 177, 10],
        u16::MAX,
        0x0082,
        label,
    );
    control(
        &mut template,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32,
        [9, 20, 177, 14],
        EDIT as u16,
        0x0081,
        "",
    );
    control(
        &mut template,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        [82, 48, 50, 16],
        IDOK as u16,
        0x0080,
        save,
    );
    control(
        &mut template,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
        [136, 48, 50, 16],
        IDCANCEL as u16,
        0x0080,
        cancel,
    );
    if !template.len().is_multiple_of(2) {
        template.push(0);
    }
    let aligned: Vec<u32> = template
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u32::from(pair[0]) | (u32::from(pair[1]) << 16))
        .collect();
    let mut editor = RenameDialog {
        initial: wide(initial),
        output: None,
    };
    // SAFETY: The DWORD-aligned template and editor live through the synchronous dialog call.
    // Item headers use DWORD alignment, and every encoded string has a trailing NUL.
    let result = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            aligned.as_ptr().cast(),
            owner,
            Some(edit_proc),
            (&raw mut editor) as LPARAM,
        )
    };
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(editor.output)
    }
}

fn dword(words: &mut Vec<u16>, value: u32) {
    words.extend([value as u16, (value >> 16) as u16]);
}

fn control(words: &mut Vec<u16>, style: u32, bounds: [u16; 4], id: u16, class: u16, label: &str) {
    if !words.len().is_multiple_of(2) {
        words.push(0);
    }
    dword(words, style);
    dword(words, 0);
    words.extend(bounds);
    words.extend([id, u16::MAX, class]);
    words.extend(wide(label));
    words.push(0);
}

pub(in crate::desktop) struct DialogTemplate(Vec<u16>);

impl DialogTemplate {
    pub fn new(title: &str, [width, height]: [u16; 2]) -> Self {
        let style =
            WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_SETFONT | DS_MODALFRAME | DS_CENTER) as u32;
        let mut words = Vec::new();
        dword(&mut words, style);
        dword(&mut words, 0);
        words.extend([0, 0, 0, width, height, 0, 0]);
        words.extend(wide(title));
        words.push(9);
        words.extend(wide("Segoe UI"));
        Self(words)
    }

    pub fn item(&mut self, class: u16, id: u16, rect: [u16; 4], style: u32, label: &str) {
        self.0[4] += 1;
        control(
            &mut self.0,
            WS_CHILD | WS_VISIBLE | style,
            rect,
            id,
            class,
            label,
        );
    }

    fn aligned(mut self) -> Vec<u32> {
        if !self.0.len().is_multiple_of(2) {
            self.0.push(0);
        }
        self.0
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u32::from(pair[0]) | (u32::from(pair[1]) << 16))
            .collect()
    }

    /// The callback data must stay valid for the modeless dialog's lifetime.
    pub unsafe fn modeless(self, owner: HWND, proc: DLGPROC, context: LPARAM) -> io::Result<HWND> {
        let aligned = self.aligned();
        // SAFETY: The aligned template lasts through creation. The caller owns the
        // callback context until the resulting HWND is destroyed on this thread.
        let window = unsafe {
            CreateDialogIndirectParamW(
                GetModuleHandleW(null()),
                aligned.as_ptr().cast(),
                owner,
                proc,
                context,
            )
        };
        if window.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(window)
        }
    }

    /// The callback data must be valid for every call made during the modal dialog.
    pub unsafe fn show(self, owner: HWND, proc: DLGPROC, context: LPARAM) -> io::Result<isize> {
        let aligned = self.aligned();
        // SAFETY: The template is DWORD-aligned and held throughout the modal call.
        // The caller guarantees the callback context is valid until the dialog ends.
        let result = unsafe {
            DialogBoxIndirectParamW(
                GetModuleHandleW(null()),
                aligned.as_ptr().cast(),
                owner,
                proc,
                context,
            )
        };
        if result == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result)
        }
    }
}

unsafe extern "system" fn edit_proc(
    dialog: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: Modal lifetime guarantees editor and control handles remain valid until EndDialog.
    // The UTF-16 buffers passed to user32 live through the synchronous calls.
    unsafe {
        match msg {
            WM_INITDIALOG => {
                let editor = &*(lparam as *const RenameDialog);
                SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
                let input = GetDlgItem(dialog, EDIT);
                SendMessageW(input, EM_SETLIMITTEXT, MAX_LEN, 0);
                SetDlgItemTextW(dialog, EDIT, editor.initial.as_ptr());
                SetFocus(input);
                SendMessageW(input, EM_SETSEL, 0, -1);
                0
            }
            WM_COMMAND if wparam as u16 == IDOK as u16 => {
                let mut value = [0; MAX_LEN + 1];
                let length = GetDlgItemTextW(dialog, EDIT, value.as_mut_ptr(), value.len() as i32);
                let name = String::from_utf16_lossy(&value[..length as usize]);
                let name = name.trim();
                if !name.is_empty() {
                    let editor = GetWindowLongPtrW(dialog, GWLP_USERDATA) as *mut RenameDialog;
                    if let Some(editor) = editor.as_mut() {
                        editor.output = Some(name.to_owned());
                    }
                    EndDialog(dialog, 1);
                }
                1
            }
            WM_CLOSE => {
                EndDialog(dialog, 0);
                1
            }
            WM_COMMAND if wparam as u16 == IDCANCEL as u16 => {
                EndDialog(dialog, 0);
                1
            }
            _ => 0,
        }
    }
}
