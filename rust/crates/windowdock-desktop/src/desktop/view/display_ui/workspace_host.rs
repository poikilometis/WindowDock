mod visuals;

use std::{
    cell::{Cell, RefCell},
    io,
    ptr::{null, null_mut},
};

use windowdock_l10n::Locale;
use windowdock_layout::{LayoutMetrics, LayoutMode, Rect, Size, plan_custom, plan_workspace};
use windowdock_profile::{Settings, SurfaceStyle, Workspace};
use windowdock_windows::{Monitor, Placement, WindowHandle};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
        },
        Graphics::Gdi::{BeginPaint, ClientToScreen, EndPaint, PAINTSTRUCT},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::DRAWITEMSTRUCT, WindowsAndMessaging::*},
    },
    core::w,
};

use crate::desktop::{
    appearance::{APPEARANCE_TIMER, Theme, WALLPAPER_READY},
    ui::{Button, redraw, scaled, wide},
    view::{ClientPlacement, divider::layout_settings},
    window_dpi,
};
use visuals::Visuals;

const CLASS: *const u16 = w!("WindowDock.Rust.Workspace");
pub(in crate::desktop) const HOST_EVENT: u32 = WM_APP + 94;
pub(super) const SYNC: usize = 0;
pub(super) const WHEEL: usize = 65_536;
pub(super) const ADD: u16 = 1;
pub(super) const RETURN: u16 = 2;
const FIRST_PANEL: u16 = 1_000;
const FIRST_LINK: u16 = 2_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Panel {
    pub id: String,
    pub slot: usize,
    pub handle: WindowHandle,
    pub caption: String,
    pub linked: bool,
    pub style: Option<SurfaceStyle>,
}

struct Card {
    panel: Panel,
    header: Button,
    link: Option<Button>,
}

pub(super) struct WorkspaceHost {
    cards: Vec<Card>,
    add: Button,
    return_tab: Button,
    window: NativeWindow,
    shown: bool,
    title: String,
    monitor: Monitor,
    layout: Option<LayoutInput>,
    positions: Vec<ClientPlacement>,
    zoomed: Option<String>,
    scroll: i32,
    scroll_limit: i32,
    horizontal_scroll: i32,
    horizontal_limit: i32,
    pub desktop_binding: Option<String>,
}

#[derive(PartialEq)]
struct LayoutInput {
    viewport: Size,
    dpi: u32,
    minimum: Size,
    tab: Workspace,
}

impl WorkspaceHost {
    pub fn new(
        parent: HWND,
        tab: &Workspace,
        monitor: Monitor,
        locale: Locale,
    ) -> io::Result<Self> {
        let window = NativeWindow::new(parent)?;
        let add = Button::create(window.handle, ADD, locale.get("MainWindow.AddWindows"))?;
        let return_tab =
            Button::create(window.handle, RETURN, locale.get("Presentation.ReturnTab"))?;
        let mut host = Self {
            cards: Vec::new(),
            add,
            return_tab,
            window,
            shown: false,
            title: String::new(),
            monitor: monitor.clone(),
            layout: None,
            positions: Vec::new(),
            zoomed: None,
            scroll: 0,
            scroll_limit: 0,
            horizontal_scroll: 0,
            horizontal_limit: 0,
            desktop_binding: None,
        };
        host.set_title(&tab.name);
        host.position_on(&monitor)?;
        Ok(host)
    }

    pub fn handle(&self) -> WindowHandle {
        WindowHandle(self.window.handle as isize)
    }

    pub fn hwnd(&self) -> HWND {
        self.window.handle
    }

    pub fn show(&mut self) {
        if self.shown {
            return;
        }
        // SAFETY: The unowned HWND belongs to the calling thread and remains live.
        unsafe { ShowWindow(self.hwnd(), SW_SHOWNOACTIVATE) };
        self.shown = true;
    }

    pub fn reveal(&self) {
        // SAFETY: This explicit user action targets the live workspace host.
        unsafe {
            ShowWindow(
                self.hwnd(),
                if IsIconic(self.hwnd()) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(self.hwnd());
        }
    }

    pub fn update_monitor(&mut self, monitor: Monitor) -> io::Result<()> {
        if self.monitor != monitor {
            // SAFETY: This queries the show state of our detached HWND. Keep it
            // minimized and retry the placement when the user next opens it.
            if unsafe { IsIconic(self.hwnd()) } != 0 {
                return Ok(());
            }
            self.position_on(&monitor)?;
            self.monitor = monitor;
        }
        Ok(())
    }

    pub fn refresh(
        &mut self,
        tab: &Workspace,
        panels: &[Panel],
        locale: Locale,
        theme: Theme,
        settings: &Settings,
    ) -> io::Result<()> {
        self.set_title(&tab.name);
        let groups_changed = self.cards.len() != panels.len()
            || self.cards.iter().zip(panels).any(|(before, after)| {
                before.panel.id != after.id
                    || before.panel.handle != after.handle
                    || before.panel.linked != after.linked
            });
        let hwnd = self.hwnd();
        if groups_changed {
            self.cards = panels
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, panel)| {
                    let header = Button::create(hwnd, FIRST_PANEL + index as u16, &panel.caption)?;
                    let link = panel
                        .linked
                        .then(|| {
                            Button::create(
                                hwnd,
                                FIRST_LINK + index as u16,
                                locale.get("Compatibility.OpenLinked"),
                            )
                        })
                        .transpose()?;
                    Ok(Card {
                        panel,
                        header,
                        link,
                    })
                })
                .collect::<io::Result<_>>()?;
            self.layout = None;
        } else {
            for (card, panel) in self.cards.iter_mut().zip(panels) {
                if card.panel.slot != panel.slot {
                    card.panel.slot = panel.slot;
                    self.layout = None;
                }
                card.header.label(panel.caption.clone());
            }
        }
        self.window
            .state
            .visuals
            .borrow_mut()
            .configure(hwnd, theme, settings, tab, panels)?;
        if self
            .zoomed
            .as_ref()
            .is_some_and(|id| !panels.iter().any(|panel| &panel.id == id))
        {
            self.zoomed = None;
            self.layout = None;
        }
        Ok(())
    }

    pub fn placements(&mut self, settings: &Settings, tab: &Workspace) -> (bool, Vec<Placement>) {
        let hwnd = self.hwnd();
        let mut rect = RECT::default();
        let mut origin = POINT::default();
        // SAFETY: Win32 writes into our local rect and origin. This HWND is alive on the UI thread.
        let visible = unsafe {
            IsWindowVisible(hwnd) != 0
                && IsIconic(hwnd) == 0
                && GetClientRect(hwnd, &mut rect) != 0
                && ClientToScreen(hwnd, &mut origin) != 0
        };
        if !visible {
            return (false, Vec::new());
        }
        let dpi = window_dpi(hwnd).max(96);
        let viewport = Size::new(rect.right.max(1), rect.bottom.max(1));
        let minimum = Size::new(
            scaled(dpi, settings.min_width),
            scaled(dpi, settings.min_height),
        );
        if self.layout.as_ref().is_none_or(|old| {
            old.viewport != viewport || old.dpi != dpi || old.minimum != minimum || old.tab != *tab
        }) {
            let input = LayoutInput {
                viewport,
                dpi,
                minimum,
                tab: tab.clone(),
            };
            self.layout_controls(&input);
            self.layout = Some(input);
            redraw(hwnd);
        }
        let positions = self
            .positions
            .iter()
            .map(|placement| placement.on_screen(origin))
            .collect();
        (true, positions)
    }

    pub fn panel(&self, command: u16) -> Option<(Panel, bool)> {
        let linked = command >= FIRST_LINK;
        let index = command.checked_sub(if linked { FIRST_LINK } else { FIRST_PANEL })?;
        let card = self.cards.get(usize::from(index))?;
        Some((card.panel.clone(), linked && card.link.is_some()))
    }

    pub fn zoom(&mut self, panel: Option<String>) {
        if self.zoomed != panel {
            self.zoomed = panel;
            self.scroll = 0;
            self.horizontal_scroll = 0;
            self.layout = None;
        }
    }

    pub fn zoomed(&self) -> Option<&str> {
        self.zoomed.as_deref()
    }

    pub fn contains_placement(&self, handle: WindowHandle) -> bool {
        if self
            .positions
            .iter()
            .any(|placement| placement.window == handle)
        {
            return true;
        }
        let visuals = self.window.state.visuals.borrow();
        self.cards.iter().any(|card| {
            card.panel.linked
                && card.panel.handle == handle
                && visuals.bounds.iter().any(|(id, _)| *id == card.panel.id)
        })
    }

    pub fn highlight(&self, id: &str) {
        self.window
            .state
            .visuals
            .borrow_mut()
            .highlight(self.hwnd(), id);
    }

    pub fn scroll(&mut self, message: u32, delta: i32) -> bool {
        let amount = delta * scaled(window_dpi(self.hwnd()), 72) / 120;
        let (position, limit, direction) = match message {
            WM_MOUSEWHEEL => (&mut self.scroll, self.scroll_limit, -1),
            WM_MOUSEHWHEEL => (&mut self.horizontal_scroll, self.horizontal_limit, 1),
            _ => return false,
        };
        if limit == 0 {
            return false;
        }
        let target = (*position + direction * amount).clamp(0, limit);
        if *position != target {
            *position = target;
            self.layout = None;
        }
        true
    }

    pub fn take_wheel(&self) -> Option<(u32, WPARAM, LPARAM)> {
        self.window.state.wheel.take()
    }

    pub fn clear_pending_sync(&self) {
        self.window.state.sync_pending.set(false);
    }

    fn set_title(&mut self, name: &str) {
        if self.title != name {
            self.title = name.to_owned();
            let caption = wide(&format!("{name} · WindowDock"));
            // SAFETY: Title text is terminated and Win32 copies it synchronously.
            unsafe { SetWindowTextW(self.hwnd(), caption.as_ptr()) };
        }
    }

    fn position_on(&mut self, monitor: &Monitor) -> io::Result<()> {
        let area = monitor.work_area;
        if area.width <= 0 || area.height <= 0 {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let dpi = monitor.dpi;
        let inset = scaled(dpi, 14);
        let width = scaled(dpi, 1_200).min((area.width - inset).max(1));
        let height = scaled(dpi, 840).min((area.height - inset).max(1));
        let window = self.hwnd();
        // SAFETY: Only our own top-level window is positioned. The target rect
        // lies within the monitor's work area, and a maximized view stays maximized.
        unsafe {
            let maximized = IsZoomed(window) != 0;
            if maximized {
                ShowWindow(window, SW_SHOWNOACTIVATE);
            }
            let placed = SetWindowPos(
                window,
                null_mut(),
                area.x + inset.min(area.width - width),
                area.y + inset.min(area.height - height),
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            let result = if placed != 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            };
            if maximized {
                ShowWindow(window, SW_SHOWMAXIMIZED);
            }
            result?;
        }
        self.layout = None;
        Ok(())
    }

    fn layout_controls(&mut self, input: &LayoutInput) {
        let top = scaled(input.dpi, 35);
        let margin = scaled(input.dpi, 6);
        let button_height = scaled(input.dpi, 24);
        let button_width = scaled(input.dpi, 150);
        self.add
            .position(Some(Rect::new(margin, margin, button_width, button_height)));
        self.return_tab.position(Some(Rect::new(
            margin * 2 + button_width,
            margin,
            button_width,
            button_height,
        )));
        let viewport = Size::new(input.viewport.width, (input.viewport.height - top).max(1));
        let metrics = LayoutMetrics::new(viewport, input.minimum, scaled(input.dpi, 6));
        let tab = &input.tab;
        let config = layout_settings(tab);
        let slots: Vec<_> = self.cards.iter().map(|card| card.panel.slot).collect();
        let slot_for = |id: Option<&str>| {
            self.cards
                .iter()
                .find(|card| Some(card.panel.id.as_str()) == id)
                .map(|card| card.panel.slot)
        };
        let zoom = slot_for(self.zoomed.as_deref());
        let split = (config.mode == LayoutMode::Custom && zoom.is_none())
            .then(|| tab.split_area())
            .flatten();
        let (extent, tiles) =
            if let Some(plan) = split.as_ref().and_then(|split| plan_custom(split, metrics)) {
                (
                    plan.extent,
                    plan.tiles
                        .into_iter()
                        .filter_map(|tile| slot_for(tile.panel_id).map(|slot| (slot, tile.bounds)))
                        .collect::<Vec<_>>(),
                )
            } else {
                let active = tab
                    .stack_panel_id
                    .as_deref()
                    .or(tab.active_panel_id.as_deref());
                let plan = plan_workspace(
                    metrics,
                    &config,
                    &slots,
                    tab.layout_slot_count,
                    slot_for(active),
                    slot_for(tab.pinned_panel_id.as_deref()),
                    zoom,
                );
                (
                    plan.extent,
                    plan.tiles
                        .into_iter()
                        .map(|tile| (tile.slot, tile.bounds))
                        .collect(),
                )
            };
        self.scroll_limit = extent.height.saturating_sub(viewport.height).max(0);
        self.scroll = self.scroll.min(self.scroll_limit);
        self.horizontal_limit = extent.width.saturating_sub(viewport.width).max(0);
        self.horizontal_scroll = self.horizontal_scroll.min(self.horizontal_limit);
        self.positions.clear();
        let clip = Rect::new(0, top, viewport.width, viewport.height);
        let header = scaled(input.dpi, 25);
        let edge = scaled(input.dpi, 2);
        let mut visuals = self.window.state.visuals.borrow_mut();
        visuals.dpi(input.dpi);
        visuals.bounds.clear();
        for card in &mut self.cards {
            let Some((_, tile)) = tiles.iter().find(|(slot, _)| *slot == card.panel.slot) else {
                card.header.position(None);
                if let Some(link) = &mut card.link {
                    link.position(None);
                }
                continue;
            };
            let y = top + tile.y - self.scroll;
            let x = tile.x - self.horizontal_scroll;
            if let Some(bounds) = Rect::new(x, y, tile.width, tile.height).intersection(clip) {
                visuals.bounds.push((card.panel.id.clone(), bounds));
            }
            let x = x + edge;
            let width = tile.width.saturating_sub(2 * edge);
            card.header
                .position(Rect::new(x, y + edge, width, header).intersection(clip));
            let content = Rect::new(
                x,
                y + header + edge,
                width,
                tile.height.saturating_sub(header + 2 * edge),
            );
            if let Some(link) = &mut card.link {
                let width = scaled(input.dpi, 184).min(content.width);
                let height = scaled(input.dpi, 30).min(content.height);
                link.position(
                    Rect::new(
                        content.x + (content.width - width) / 2,
                        content.y + (content.height - height) / 2,
                        width,
                        height,
                    )
                    .intersection(clip),
                );
            } else if let Some(clip) = content.intersection(clip) {
                self.positions.push(ClientPlacement {
                    window: card.panel.handle,
                    bounds: content,
                    clip,
                });
            }
        }
    }
}

struct NativeWindow {
    handle: HWND,
    state: Box<Bridge>,
}

struct Bridge {
    parent: HWND,
    sync_pending: Cell<bool>,
    wheel: Cell<Option<(u32, WPARAM, LPARAM)>>,
    visuals: RefCell<Visuals>,
}

impl NativeWindow {
    fn new(parent: HWND) -> io::Result<Self> {
        register()?;
        let state = Box::new(Bridge {
            parent,
            sync_pending: Cell::new(false),
            wheel: Cell::new(None),
            visuals: RefCell::new(Visuals::new()),
        });
        // SAFETY: The pointer remains stable in the Box until after HWND destruction.
        // The detached host is an independent top-level window on the shared UI thread.
        let handle = unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW,
                CLASS,
                w!("WindowDock"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                640,
                480,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                (&raw const *state).cast(),
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { handle, state })
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        // SAFETY: All HWNDs owned by this instance are destroyed on their creation
        // thread. The event bridge remains valid through WM_NCDESTROY.
        unsafe { DestroyWindow(self.handle) };
    }
}

fn register() -> io::Result<()> {
    // SAFETY: The class uses the module handle, system cursor, and static procedure.
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            hInstance: instance,
            hIcon: LoadIconW(instance, 101usize as *const u16),
            hIconSm: LoadIconW(instance, 101usize as *const u16),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpfnWndProc: Some(workspace_proc),
            lpszClassName: CLASS,
            ..WNDCLASSEXW::default()
        };
        if RegisterClassExW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

unsafe extern "system" fn workspace_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Window data is the immutable Bridge pointer installed at creation.
    // Controls are created and dispatched on this thread. Interior mutability
    // keeps synchronous native paints from aliasing the owner application state.
    unsafe {
        if message == WM_NCCREATE {
            let details = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, details.lpCreateParams as isize);
        }
        if message == WM_NCDESTROY {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        }
        let state = (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Bridge).as_ref();
        if let Some(state) = state {
            match message {
                WM_WINDOWPOSCHANGED => {
                    if let Ok(mut visuals) = state.visuals.try_borrow_mut() {
                        visuals.update_timer(window);
                    }
                    notify_sync(state, window);
                }
                WM_DPICHANGED => {
                    let rect = &*(lparam as *const RECT);
                    SetWindowPos(
                        window,
                        null_mut(),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    return 0;
                }
                WM_GETMINMAXINFO => {
                    let limits = &mut *(lparam as *mut MINMAXINFO);
                    let dpi = window_dpi(window);
                    limits.ptMinTrackSize.x = scaled(dpi, 340);
                    limits.ptMinTrackSize.y = scaled(dpi, 220);
                    return 0;
                }
                WM_CLOSE => {
                    PostMessageW(
                        state.parent,
                        HOST_EVENT,
                        usize::from(RETURN),
                        window as LPARAM,
                    );
                    return 0;
                }
                WM_COMMAND
                    if wparam >> 16 == 0 && lparam != 0 && GetParent(lparam as HWND) == window =>
                {
                    PostMessageW(state.parent, HOST_EVENT, wparam, window as LPARAM);
                    return 0;
                }
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    state.wheel.set(Some((message, wparam, lparam)));
                    if SendMessageW(state.parent, HOST_EVENT, WHEEL, window as LPARAM) != 0 {
                        return 0;
                    }
                    state.wheel.take();
                }
                WM_ERASEBKGND => return 1,
                WM_DWMCOMPOSITIONCHANGED => {
                    if let Ok(mut visuals) = state.visuals.try_borrow_mut() {
                        visuals.refresh_material(window);
                    }
                }
                WM_TIMER if wparam == APPEARANCE_TIMER => {
                    if let Ok(mut visuals) = state.visuals.try_borrow_mut() {
                        visuals.tick(window);
                    }
                    return 0;
                }
                WALLPAPER_READY => {
                    if let Ok(mut visuals) = state.visuals.try_borrow_mut() {
                        visuals.wallpaper_ready(window);
                    }
                    return 0;
                }
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(window, &mut paint);
                    if !dc.is_null()
                        && let Ok(mut visuals) = state.visuals.try_borrow_mut()
                    {
                        let mut rect = RECT::default();
                        if GetClientRect(window, &mut rect) != 0 {
                            visuals.paint(dc, Rect::new(0, 0, rect.right, rect.bottom));
                        }
                    }
                    EndPaint(window, &paint);
                    return 0;
                }
                WM_DRAWITEM => {
                    let item = &*(lparam as *const DRAWITEMSTRUCT);
                    if let Ok(visuals) = state.visuals.try_borrow() {
                        let mut text = [0; 512];
                        let length =
                            GetWindowTextW(item.hwndItem, text.as_mut_ptr(), text.len() as i32);
                        let label = String::from_utf16_lossy(&text[..length.max(0) as usize]);
                        visuals.paint_button(item, &label);
                        return 1;
                    }
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

fn notify_sync(state: &Bridge, window: HWND) {
    // SAFETY: These two HWNDs are our application's windows on the same thread.
    // Only opaque target handles and a scalar action are sent.
    unsafe {
        if SendMessageW(state.parent, HOST_EVENT, SYNC, window as LPARAM) == 0
            && !state.sync_pending.replace(true)
        {
            PostMessageW(state.parent, HOST_EVENT, SYNC, window as LPARAM);
        }
    }
}
