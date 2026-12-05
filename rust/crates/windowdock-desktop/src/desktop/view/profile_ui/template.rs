use std::{cell::RefCell, collections::HashMap, io};

use windowdock_l10n::Locale;
use windowdock_profile::{TemplateBinding, TemplateBindingKind, WorkspaceTemplate};
use windowdock_windows::Monitor;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::SystemServices::SS_NOPREFIX,
    UI::{
        Controls::{BST_CHECKED, IsDlgButtonChecked},
        Input::KeyboardAndMouse::EnableWindow,
        WindowsAndMessaging::*,
    },
};

use super::{BUTTON, CURRENT, EDIT, LABEL, STATIC, add_confirm};
use crate::desktop::{
    dialogs::{DialogTemplate, pick_directory, pick_local_file},
    ui::{popup, report, wide},
};

const LIST: u16 = 0x0083;
const BINDINGS: u16 = 15;
const PICK_BINDING: u16 = 16;
const CLEAR_BINDING: u16 = 17;
const ENABLE_RULES: u16 = 18;

struct TemplateMapping<'a> {
    locale: Locale,
    bindings: Vec<TemplateBinding>,
    monitors: &'a [Monitor],
    mappings: RefCell<HashMap<String, String>>,
}

impl TemplateMapping<'_> {
    fn fill(&self, dialog: HWND, selection: usize) {
        let mappings = self.mappings.borrow();
        // SAFETY: The listbox copies strings before returning. Its lifetime is the modal dialog.
        unsafe {
            let list = GetDlgItem(dialog, i32::from(BINDINGS));
            SendMessageW(list, LB_RESETCONTENT, 0, 0);
            for binding in &self.bindings {
                let kind = format!("Snapshots.Binding.{}", binding.kind.label());
                let description = format!(
                    "{} · {} · {}",
                    self.locale.get(&kind),
                    binding.used_by.join(", "),
                    mappings.get(&binding.id).map_or("—", String::as_str)
                );
                SendMessageW(list, LB_ADDSTRING, 0, wide(&description).as_ptr() as LPARAM);
            }
            if self.bindings.is_empty() {
                EnableWindow(GetDlgItem(dialog, i32::from(PICK_BINDING)), 0);
                EnableWindow(GetDlgItem(dialog, i32::from(CLEAR_BINDING)), 0);
            } else {
                SendMessageW(list, LB_SETCURSEL, selection, 0);
            }
        }
    }

    fn choose(&self, dialog: HWND, anchor: HWND, binding: &TemplateBinding) -> io::Result<()> {
        let key = format!("Snapshots.Binding.{}", binding.kind.label());
        let title = self.locale.get(&key);
        let path = match binding.kind {
            TemplateBindingKind::Directory => pick_directory(dialog, title)?,
            TemplateBindingKind::Executable => {
                pick_local_file(dialog, title, title, "*.exe", None)?
            }
            TemplateBindingKind::Image => pick_local_file(
                dialog,
                title,
                title,
                "*.png;*.jpg;*.jpeg;*.gif;*.bmp;*.webp",
                None,
            )?,
            TemplateBindingKind::Display => {
                let labels = [(self.locale.get("Snapshots.MainWindow").to_owned(), true)]
                    .into_iter()
                    .chain(
                        self.monitors
                            .iter()
                            .map(|monitor| (monitor.device.clone(), true)),
                    );
                if let Some(selected) = popup(dialog, anchor, labels) {
                    if let Some(monitor) = selected
                        .checked_sub(1)
                        .and_then(|index| self.monitors.get(index))
                    {
                        self.mappings
                            .borrow_mut()
                            .insert(binding.id.clone(), monitor.device.clone());
                    } else {
                        self.mappings.borrow_mut().remove(&binding.id);
                    }
                }
                return Ok(());
            }
        };
        if let Some(path) = path {
            let value = path.to_str().ok_or_else(|| {
                io::Error::other(self.locale.get("Snapshots.LocalFileRequired").to_owned())
            })?;
            self.mappings
                .borrow_mut()
                .insert(binding.id.clone(), value.to_owned());
        }
        Ok(())
    }
}

type MappingSelection = (HashMap<String, String>, bool);

pub(super) fn map_template(
    owner: HWND,
    locale: Locale,
    template: &WorkspaceTemplate,
    monitors: &[Monitor],
) -> io::Result<Option<MappingSelection>> {
    let context = TemplateMapping {
        locale,
        bindings: template.bindings(),
        monitors,
        mappings: RefCell::default(),
    };
    let mut dialog = DialogTemplate::new(locale.get("Snapshots.ImportTemplate"), [481, 259]);
    dialog.item(
        STATIC,
        LABEL,
        [10, 7, 461, 24],
        SS_NOPREFIX,
        locale.get("Snapshots.ImportHelp"),
    );
    let names = template
        .tabs()
        .iter()
        .map(|tab| tab.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    dialog.item(
        EDIT,
        CURRENT,
        [10, 33, 461, 22],
        WS_BORDER | WS_TABSTOP | ES_READONLY as u32,
        &names,
    );
    dialog.item(
        STATIC,
        LABEL,
        [10, 60, 461, 23],
        0,
        locale.get("Snapshots.MappingHelp"),
    );
    dialog.item(
        LIST,
        BINDINGS,
        [10, 85, 461, 86],
        WS_BORDER | WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY as u32,
        "",
    );
    dialog.item(
        BUTTON,
        PICK_BINDING,
        [10, 176, 128, 17],
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        locale.get("BackgroundWindow.Browse"),
    );
    dialog.item(
        BUTTON,
        CLEAR_BINDING,
        [145, 176, 142, 17],
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        locale.get("MainWindowCommands.ClearSelection"),
    );
    dialog.item(
        BUTTON,
        ENABLE_RULES,
        [10, 201, 461, 14],
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        locale.get("Snapshots.EnableRules"),
    );
    add_confirm(&mut dialog, locale, [278, 230], "Snapshots.Import");
    // SAFETY: The borrowed template state and monitor choices outlive the modal dialog.
    let result = unsafe { dialog.show(owner, Some(mapping_proc), (&raw const context) as LPARAM) }?;
    Ok((result > 0).then(|| (context.mappings.into_inner(), result == 2)))
}

unsafe extern "system" fn mapping_proc(
    dialog: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: The modal call keeps the context live. The listbox and all dialog buttons are
    // created and used on this UI thread. File and folder selection runs modally with this owner.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
            let context = &*(lparam as *const TemplateMapping<'_>);
            context.fill(dialog, 0);
            return 1;
        }
        let command = wparam as u16;
        if msg == WM_CLOSE || (msg == WM_COMMAND && command == IDCANCEL as u16) {
            EndDialog(dialog, 0);
            return 1;
        }
        if msg != WM_COMMAND {
            return 0;
        }
        if command == IDOK as u16 {
            let enabled = IsDlgButtonChecked(dialog, i32::from(ENABLE_RULES)) == BST_CHECKED;
            EndDialog(dialog, if enabled { 2 } else { 1 });
            return 1;
        }
        if let Some(context) =
            (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const TemplateMapping<'_>).as_ref()
            && let Ok(index) = usize::try_from(SendDlgItemMessageW(
                dialog,
                i32::from(BINDINGS),
                LB_GETCURSEL,
                0,
                0,
            ))
            && let Some(binding) = context.bindings.get(index)
        {
            if command == CLEAR_BINDING {
                context.mappings.borrow_mut().remove(&binding.id);
            } else if command == PICK_BINDING
                || (command == BINDINGS && (wparam >> 16) as u32 == LBN_DBLCLK)
            {
                if let Err(error) =
                    context.choose(dialog, GetDlgItem(dialog, i32::from(PICK_BINDING)), binding)
                {
                    report(dialog, &error.to_string());
                }
            } else {
                return 0;
            }
            context.fill(dialog, index);
            return 1;
        }
        0
    }
}
