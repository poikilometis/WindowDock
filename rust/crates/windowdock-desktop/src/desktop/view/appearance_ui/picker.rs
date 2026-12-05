use std::{cell::Cell, io};

use windowdock_appearance::BeamField;
use windowdock_l10n::Locale;
use windowdock_layout::Rect;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    UI::{
        Controls::{DRAWITEMSTRUCT, ODS_FOCUS},
        Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled},
        WindowsAndMessaging::*,
    },
};

use crate::desktop::{
    appearance::{Bitmap, Theme},
    dialogs::DialogTemplate,
    ui::{Font, Palette, fill, native_rect, redraw, scaled},
    window_dpi,
};

pub(in crate::desktop) const THEME_ACTION: u32 = WM_APP + 77;
const FIRST: u16 = 100;
const SAVE: usize = 10;
const CANCEL: usize = 20;
const THEMES: [(Theme, &str); 5] = [
    (Theme::Graphite, "ThemePreview.Graphite"),
    (Theme::Light, "ThemePreview.Light"),
    (Theme::Frost, "ThemePreview.FrostedGlass"),
    (Theme::Glass, "ThemePreview.ClearGlass"),
    (Theme::Beams, "ThemePreview.LightBeams"),
];

pub(super) enum Action {
    Preview(Theme),
    Save(Theme),
    Cancel,
}

pub(super) fn action(value: usize) -> Option<Action> {
    if value == CANCEL {
        Some(Action::Cancel)
    } else if let Some(index) = value.checked_sub(SAVE) {
        THEMES.get(index).map(|(theme, _)| Action::Save(*theme))
    } else {
        THEMES.get(value).map(|(theme, _)| Action::Preview(*theme))
    }
}

struct State {
    owner: HWND,
    dpi: u32,
    locale: Locale,
    selected: Cell<usize>,
    font: Font,
    beams: Option<Bitmap>,
}

pub(in crate::desktop::view) struct ThemePicker {
    window: HWND,
    was_enabled: bool,
    state: Box<State>,
}

impl ThemePicker {
    pub fn open(owner: HWND, locale: Locale, theme: Theme) -> io::Result<Self> {
        let dpi = window_dpi(owner);
        let selected = THEMES.iter().position(|(id, _)| *id == theme).unwrap_or(0);
        let beams = Bitmap::from_frame(BeamField::default().render(3.2, 0.8)).ok();
        let state = Box::new(State {
            owner,
            dpi,
            locale,
            selected: Cell::new(selected),
            font: Font::new(dpi),
            beams,
        });
        let mut template =
            DialogTemplate::new(locale.get("ThemePreview.WorkspaceAppearance"), [431, 211]);
        template.item(
            0x82,
            u16::MAX,
            [11, 9, 410, 23],
            0,
            locale.get("ThemePreview.SelectAThemeToPreviewItImmediately"),
        );
        for (index, (_, key)) in THEMES.iter().enumerate() {
            let row = index as u16 / 3;
            let column = index as u16 % 3;
            template.item(
                0x80,
                FIRST + index as u16,
                [11 + 139 * column, 37 + 69 * row, 131, 61],
                BS_OWNERDRAW as u32 | WS_TABSTOP,
                locale.get(key),
            );
        }
        template.item(
            0x80,
            IDOK as u16,
            [266, 183, 73, 17],
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            locale.get("BackgroundWindow.Save"),
        );
        template.item(
            0x80,
            IDCANCEL as u16,
            [347, 183, 73, 17],
            WS_TABSTOP | BS_PUSHBUTTON as u32,
            locale.get("EditorWindow.Cancel"),
        );
        // SAFETY: The callback reads a stable Box held until the HWND has been destroyed.
        unsafe {
            let window =
                template.modeless(owner, Some(theme_proc), (&*state as *const State) as LPARAM)?;
            let was_enabled = IsWindowEnabled(owner) != 0;
            if was_enabled {
                EnableWindow(owner, 0);
            }
            ShowWindow(window, SW_SHOWNORMAL);
            Ok(Self {
                window,
                was_enabled,
                state,
            })
        }
    }

    pub fn window(&self) -> HWND {
        self.window
    }
}

impl Drop for ThemePicker {
    fn drop(&mut self) {
        // SAFETY: Destroy the HWND before freeing its context. Re-enable its owner
        // only if this picker disabled it.
        unsafe {
            if self.was_enabled && IsWindow(self.state.owner) != 0 {
                EnableWindow(self.state.owner, 1);
            }
            DestroyWindow(self.window);
        }
    }
}

fn paint_card(state: &State, item: &DRAWITEMSTRUCT, index: usize) {
    let (theme, name) = THEMES[index];
    let palette = Palette::from_theme(theme.id());
    let bounds = item.rcItem;
    let height = bounds.bottom - bounds.top;
    let width = bounds.right - bounds.left;
    let selected = state.selected.get() == index;
    let focus = item.itemState & ODS_FOCUS != 0;
    let border = if selected || focus {
        palette.focus
    } else {
        palette.border
    };
    fill(item.hDC, &bounds, border);
    let inset = if selected || focus { 2 } else { 1 };
    fill(
        item.hDC,
        &RECT {
            left: bounds.left + inset,
            top: bounds.top + inset,
            right: bounds.right - inset,
            bottom: bounds.bottom - inset,
        },
        palette.chrome,
    );
    let pad = scaled(state.dpi, 7);
    let caption = scaled(state.dpi, 21);
    let scene = Rect::new(
        bounds.left + pad,
        bounds.top + pad,
        width - 2 * pad,
        height - 2 * pad - caption,
    );
    let material = match theme {
        Theme::Frost => 0x00696b61,
        Theme::Glass => 0x00938576,
        _ => palette.background,
    };
    fill(item.hDC, &native_rect(scene), material);
    if theme == Theme::Beams
        && let Some(beams) = &state.beams
    {
        beams.draw(item.hDC, scene, false);
    }
    let tiles = (scene.width - 3 * pad) / 2;
    for column in 0..2 {
        let x = scene.x + pad + column * (tiles + pad);
        fill(
            item.hDC,
            &native_rect(Rect::new(
                x,
                scene.y + pad / 2,
                tiles,
                (scene.height - pad).max(0),
            )),
            palette.control,
        );
        for row in 0..3 {
            let line = (tiles - pad).max(0) * (4 - (row + column) % 3) / 4;
            let y = scene.y + pad + row * scaled(state.dpi, 5);
            fill(
                item.hDC,
                &native_rect(Rect::new(x + pad / 2, y, line, 1)),
                if row == 0 {
                    palette.focus
                } else {
                    palette.secondary
                },
            );
        }
    }
    state.font.text(
        item.hDC,
        state.locale.get(name),
        native_rect(Rect::new(scene.x, scene.bottom(), scene.width, caption)),
        palette.text,
        0,
    );
}

unsafe extern "system" fn theme_proc(
    dialog: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: Only our modeless picker installs this pointer. Scalar messages go
    // back to the owner, which checks the sender HWND before applying an appearance.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
            return 1;
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, 0);
            return 0;
        }
        let Some(state) = (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const State).as_ref()
        else {
            return 0;
        };
        if msg == WM_DRAWITEM
            && let Some(item) = (lparam as *const DRAWITEMSTRUCT).as_ref()
            && let Some(index) = item
                .CtlID
                .checked_sub(u32::from(FIRST))
                .map(|index| index as usize)
            && index < THEMES.len()
        {
            paint_card(state, item, index);
            return 1;
        }
        let choice = wparam as u16;
        let event = if msg == WM_CLOSE || msg == WM_COMMAND && choice == IDCANCEL as u16 {
            CANCEL
        } else if msg == WM_COMMAND && choice == IDOK as u16 {
            SAVE + state.selected.get()
        } else if msg == WM_COMMAND
            && let Some(index) = choice.checked_sub(FIRST).map(usize::from)
            && index < THEMES.len()
        {
            let previous = state.selected.replace(index);
            for index in [previous, index] {
                redraw(GetDlgItem(dialog, i32::from(FIRST) + index as i32));
            }
            index
        } else {
            return 0;
        };
        PostMessageW(state.owner, THEME_ACTION, event, dialog as LPARAM);
        1
    }
}
