use std::{
    io,
    mem::size_of,
    ptr::{null, null_mut},
};

use windowdock_l10n::Locale;
use windowdock_layout::Rect;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT},
    Graphics::Gdi::{CreatePen, DeleteObject, HDC, PS_SOLID, Polyline, SelectObject},
    UI::{
        Controls::{
            ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TOOLTIPS_CLASSW,
            TTF_IDISHWND, TTF_SUBCLASS, TTM_ADDTOOLW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW,
        },
        Input::KeyboardAndMouse::EnableWindow,
        WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SendMessageW, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_POPUP,
        },
    },
};

use crate::desktop::ui::{Button, popup, redraw, scaled, wide};

use super::{ADD, AGENTS, COLLECT, Desktop, NEW_TAB, WORKSPACES, terminal_ui::show_readonly_text};

pub(super) const GRID: u16 = 9;
pub(super) const MAGNET: u16 = 10;
pub(super) const STACK: u16 = 11;

pub(super) struct ToolbarExtras {
    _tips: Option<Tooltips>,
    pub grid: Button,
    pub magnet: Button,
    pub stack: Button,
    pub unread: usize,
}

impl ToolbarExtras {
    pub fn new(window: HWND, locale: Locale, buttons: &[Button; 5]) -> io::Result<Self> {
        let grid = Button::create(
            window,
            GRID,
            locale.get("MainWindow.GridShowAllWindowsAndResetThe"),
        )?;
        let magnet = Button::create(
            window,
            MAGNET,
            locale.get("MainWindow.CaptureWindowsAsYouDragThem"),
        )?;
        let stack = Button::create(window, STACK, locale.get("Workflow.Stack"))?;
        let mut tips = Tooltips::new(window);
        if let Some(tips) = &mut tips {
            let labels = [
                "MainWindow.AddWindowsCtrlAltA",
                "MainWindow.CollectDesktopWindowsMinimizedWindowsAreSkipped",
                "MainWindow.NewTabCtrlN",
                "MainWindow.WindowDockMenu",
                "Workflow.AgentActivity",
            ];
            for (button, key) in buttons.iter().zip(labels) {
                tips.add(window, button.hwnd, locale.get(key));
            }
            tips.add(window, grid.hwnd, &grid.label);
            tips.add(window, magnet.hwnd, &magnet.label);
            tips.add(window, stack.hwnd, &stack.label);
        }
        Ok(Self {
            _tips: tips,
            grid,
            magnet,
            stack,
            unread: 0,
        })
    }

    pub fn button(&self, id: u16) -> Option<&Button> {
        match id {
            GRID => Some(&self.grid),
            MAGNET => Some(&self.magnet),
            STACK => Some(&self.stack),
            _ => None,
        }
    }
}

impl Desktop {
    pub(super) fn layout_toolbar(&mut self, margin: i32, height: i32) -> i32 {
        let order = [WORKSPACES, AGENTS, MAGNET, GRID, NEW_TAB, ADD, COLLECT];
        let growth = self
            .client
            .width
            .saturating_sub(scaled(self.dpi, 590))
            .max(0)
            / 4;
        let collect = (scaled(self.dpi, 108) + growth).min(scaled(self.dpi, 170));
        let widths = [28, 38, 28, 28, 28, 28, 108];
        let mut right = self.client.width - margin;
        for (id, width) in order.into_iter().zip(widths) {
            let button = match id {
                GRID => &mut self.toolbar_extras.grid,
                MAGNET => &mut self.toolbar_extras.magnet,
                _ => &mut self.toolbar[usize::from(id - ADD)],
            };
            let width = if id == COLLECT {
                collect
            } else {
                scaled(self.dpi, width)
            };
            place(button, &mut right, width, margin, height);
        }
        if self.update.enabled() {
            let width = (scaled(self.dpi, 67) + growth).min(scaled(self.dpi, 82));
            place(&mut self.update.button, &mut right, width, margin, height);
        }
        let grid_available = !self.panes.is_empty()
            && !self.workspace_is_detached(&self.session.profile.settings.selected_workspace);
        // SAFETY: this changes only an owned control on the current thread.
        unsafe {
            EnableWindow(self.toolbar_extras.grid.hwnd, i32::from(grid_available));
        }
        right
    }

    pub(super) fn set_magnet(&mut self, enabled: bool) -> io::Result<()> {
        self.magnet.set(enabled)?;
        self.session.profile.settings.magnet = enabled;
        self.session.changed();
        redraw(self.toolbar_extras.magnet.hwnd);
        Ok(())
    }

    pub(super) fn stack_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let active = self
            .session
            .profile
            .settings
            .current()
            .stack_panel_id
            .as_deref();
        let rows = self.panes.iter().map(|pane| {
            let caption = self.stack_caption(&pane.id, &pane.caption);
            let marker = if Some(pane.id.as_str()) == active {
                "✓ "
            } else {
                ""
            };
            (format!("{marker}{caption}"), true)
        });
        if let Some(index) = popup(self.window, anchor, rows)
            && let Some(pane) = self.panes.get(index)
        {
            return self.activate_window(&pane.id.clone());
        }
        Ok(false)
    }

    pub(super) fn stack_caption(&self, id: &str, title: &str) -> String {
        let status = self
            .agents
            .as_ref()
            .and_then(|agents| agents.activity.panel(id))
            .map(|state| {
                self.locale
                    .get(crate::desktop::agents::status_key(state.status))
            })
            .unwrap_or_default();
        if status.is_empty() {
            title.to_owned()
        } else {
            format!("{title} · {status}")
        }
    }

    pub(super) fn show_help(&self) -> io::Result<bool> {
        let paragraphs = [
            "BasicDialogs.AddWindowsSelectsExistingApplicationsCollectWindows",
            "BasicDialogs.DoubleClickAPanelHeaderToZoom",
            "BasicDialogs.CtrlShiftClickHeadersToSelectPanels",
            "BasicDialogs.CtrlAltTabsCtrlAltEnterZoom",
            "BasicDialogs.CtrlAltDMinimizeTheGroupCtrl",
            "BasicDialogs.RulesProjectsGroupRestoreAndAgentIntegrations",
        ];
        let body = std::iter::once(concat!("WindowDock ", env!("CARGO_PKG_VERSION")))
            .chain(paragraphs.map(|key| self.locale.get(key)))
            .collect::<Vec<_>>()
            .join("\r\n\r\n");
        show_readonly_text(self.window, self.locale, "WindowDock", &body)?;
        Ok(false)
    }
}

fn place(button: &mut Button, right: &mut i32, width: i32, margin: i32, height: i32) {
    let left = *right - width;
    button.position((left >= 0).then_some(Rect::new(left, margin, width, height)));
    *right = left - margin;
}

struct Tooltips {
    hwnd: HWND,
    labels: Vec<Box<[u16]>>,
}

impl Tooltips {
    fn new(owner: HWND) -> Option<Self> {
        let init = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_WIN95_CLASSES,
        };
        // SAFETY: The class registration struct and constant string remain valid for
        // the calls. The tooltip window is owned by our own HWND on this thread.
        let hwnd = unsafe {
            InitCommonControlsEx(&init);
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                TOOLTIPS_CLASSW,
                null(),
                WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
                0,
                0,
                0,
                0,
                owner,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        (!hwnd.is_null()).then_some(Self {
            hwnd,
            labels: Vec::new(),
        })
    }

    fn add(&mut self, owner: HWND, control: HWND, label: &str) {
        let mut label = wide(label).into_boxed_slice();
        let info = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_IDISHWND | TTF_SUBCLASS,
            hwnd: owner,
            uId: control as usize,
            lpszText: label.as_mut_ptr(),
            ..TTTOOLINFOW::default()
        };
        // SAFETY: Both HWNDs are local. The structure lives through the synchronous
        // message and the text allocation lives until the tooltip window is destroyed.
        let result =
            unsafe { SendMessageW(self.hwnd, TTM_ADDTOOLW, 0, (&raw const info) as LPARAM) };
        if result != 0 {
            self.labels.push(label);
        }
    }
}

impl Drop for Tooltips {
    fn drop(&mut self) {
        // SAFETY: The tooltip belongs to the calling thread.
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

pub(super) fn icon(id: u16, compact: bool) -> Option<&'static [&'static [(i32, i32)]]> {
    match (id, compact) {
        (GRID, _) => Some(&[
            &[(2, 2), (7, 2), (7, 7), (2, 7), (2, 2)],
            &[(10, 2), (15, 2), (15, 7), (10, 7), (10, 2)],
            &[(2, 10), (7, 10), (7, 15), (2, 15), (2, 10)],
            &[(10, 10), (15, 10), (15, 15), (10, 15), (10, 10)],
        ]),
        (MAGNET, _) => Some(&[
            &[
                (2, 2),
                (2, 9),
                (3, 12),
                (5, 14),
                (8, 15),
                (11, 14),
                (13, 12),
                (14, 9),
                (14, 2),
                (10, 2),
                (10, 9),
                (9, 10),
                (7, 10),
                (6, 9),
                (6, 2),
                (2, 2),
            ],
            &[(2, 5), (6, 5)],
            &[(10, 5), (14, 5)],
        ]),
        (ADD, true) => Some(&[
            &[(7, 13), (2, 13), (2, 3), (14, 3), (14, 8)],
            &[(9, 12), (15, 12)],
            &[(12, 9), (12, 15)],
        ]),
        (NEW_TAB, true) => Some(&[&[(3, 8), (13, 8)], &[(8, 3), (8, 13)]]),
        (WORKSPACES, true) => Some(&[&[(3, 8), (4, 8)], &[(8, 8), (9, 8)], &[(13, 8), (14, 8)]]),
        (AGENTS, true) => Some(&[
            &[
                (3, 12),
                (13, 12),
                (12, 9),
                (12, 6),
                (11, 4),
                (8, 3),
                (5, 4),
                (4, 6),
                (4, 9),
                (3, 12),
            ],
            &[(6, 14), (8, 15), (10, 14)],
        ]),
        _ => None,
    }
}

pub(super) fn paint_icon(dc: HDC, bounds: &RECT, dpi: u32, color: u32, paths: &[&[(i32, i32)]]) {
    let size = scaled(dpi, 16);
    let center = |start: i32, end: i32| start + (end - start - size) / 2;
    let x = center(bounds.left, bounds.right);
    let y = center(bounds.top, bounds.bottom);
    // SAFETY: The caller owns a valid paint DC. Each polyline borrows a local
    // point array. The created pen is released after restoring the old pen.
    unsafe {
        let pen = CreatePen(PS_SOLID, scaled(dpi, 1), color);
        if pen.is_null() {
            return;
        }
        let previous = SelectObject(dc, pen);
        for path in paths {
            let mut points = [POINT::default(); 16];
            for (point, (px, py)) in points.iter_mut().zip(path.iter().copied()) {
                point.x = x + scaled(dpi, px);
                point.y = y + scaled(dpi, py);
            }
            Polyline(dc, points.as_ptr(), path.len().min(points.len()) as i32);
        }
        SelectObject(dc, previous);
        DeleteObject(pen);
    }
}
