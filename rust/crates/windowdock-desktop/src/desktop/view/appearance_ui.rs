mod editor;
mod picker;

use std::io;

use windowdock_appearance::Color;
use windowdock_layout::Rect;
use windowdock_profile::SurfaceStyle;
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::HDC,
    UI::WindowsAndMessaging::*,
};

use super::{Desktop, Pane};
use crate::desktop::{
    appearance::{APPEARANCE_TIMER, Brush, FRAME_MS, Theme, colorref, from_colorref},
    ui::{Palette, redraw},
};

pub(in crate::desktop) use picker::THEME_ACTION;
pub(super) use picker::ThemePicker;

pub(super) const STYLE_ACTIONS: &[&str] = &[
    "MainWindowCommands.Appearance",
    "BackgroundWindow.TabBackground",
    "Surface.Header",
    "Surface.AllWindows",
    "Surface.AllTabs",
    "Surface.Colors",
];

impl Desktop {
    fn edit_surface(&mut self, owner: HWND, target: Target) -> io::Result<bool> {
        let profile = &self.session.profile;
        let settings = &profile.settings;
        let (caption, current, inherited, opacity, titles, scoped) = match &target {
            Target::Header => (
                self.locale.get("Surface.Header"),
                settings.header_style.as_ref(),
                None,
                Some(0),
                false,
                false,
            ),
            Target::Windows => (
                self.locale.get("Surface.AllWindows"),
                settings.window_style.as_ref(),
                None,
                Some(15),
                true,
                false,
            ),
            Target::Tabs => (
                self.locale.get("Surface.AllTabs"),
                settings.tab_style.as_ref(),
                None,
                None,
                false,
                false,
            ),
            Target::Tab(id) => {
                let Some(tab) = settings.workspace(id) else {
                    return Ok(false);
                };
                (
                    tab.name.as_str(),
                    tab.tab_style.as_ref(),
                    settings.tab_style.as_ref(),
                    None,
                    false,
                    true,
                )
            }
            Target::Panel(id) => {
                let Some(panel) = profile.groups.panels.iter().find(|panel| &panel.id == id) else {
                    return Ok(false);
                };
                let opacity = self
                    .session
                    .live
                    .get(id)
                    .filter(|window| self.session.host.supports_opacity(**window))
                    .map(|_| 15);
                let caption = if panel.alias.is_empty() {
                    &panel.title
                } else {
                    &panel.alias
                };
                (
                    caption.as_str(),
                    panel.style.as_ref(),
                    settings.window_style.as_ref(),
                    opacity,
                    true,
                    true,
                )
            }
        };
        let title = format!("{} · {caption}", self.locale.get("Surface.Colors"));
        let fallback =
            [self.palette.chrome, self.palette.focus, self.palette.text].map(from_colorref);
        let editor = editor::SurfaceEditor {
            title: &title,
            current,
            inherited,
            scoped,
            opacity,
            titles,
            fallback,
        };
        let Some(style) = editor::edit_surface(owner, self.locale, editor)? else {
            return Ok(false);
        };
        let profile = &mut self.session.profile;
        match target {
            Target::Header => profile.settings.header_style = style,
            Target::Windows => profile.settings.window_style = style,
            Target::Tabs => profile.settings.tab_style = style,
            Target::Tab(id) => {
                if let Some(tab) = profile.settings.workspace_mut(&id) {
                    tab.tab_style = style;
                }
            }
            Target::Panel(id) => {
                if let Some(panel) = profile
                    .groups
                    .panels
                    .iter_mut()
                    .find(|panel| panel.id == id)
                {
                    panel.style = style;
                }
            }
        }
        self.session.changed();
        Ok(true)
    }

    pub(super) fn style_action(&mut self, index: usize) -> io::Result<bool> {
        match index {
            0 => self.open_theme_picker(),
            1 => {
                self.edit_tab_background(&self.session.profile.settings.selected_workspace.clone())
            }
            2 => self.edit_surface(self.window, Target::Header),
            3 => self.edit_surface(self.window, Target::Windows),
            4 => self.edit_surface(self.window, Target::Tabs),
            5 => self.edit_tab_surface(&self.session.profile.settings.selected_workspace.clone()),
            _ => Ok(false),
        }
    }

    pub(super) fn edit_panel_surface(&mut self, panel: &str) -> io::Result<bool> {
        self.edit_panel_surface_in(self.window, panel)
    }

    pub(super) fn edit_panel_surface_in(&mut self, owner: HWND, panel: &str) -> io::Result<bool> {
        self.edit_surface(owner, Target::Panel(panel.to_owned()))
    }

    pub(super) fn edit_tab_surface(&mut self, tab: &str) -> io::Result<bool> {
        self.edit_surface(self.window, Target::Tab(tab.to_owned()))
    }

    pub(super) fn edit_tab_background(&mut self, id: &str) -> io::Result<bool> {
        let Some(tab) = self.session.profile.settings.workspace(id) else {
            return Ok(false);
        };
        let Some(background) = editor::edit_background(self.window, self.locale, tab)? else {
            return Ok(false);
        };
        if let Some(tab) = self.session.profile.settings.workspace_mut(id) {
            tab.background_mode = background.mode;
            tab.background_path = background.path;
            tab.background_color = background.color.0 as i32;
            self.session.changed();
        }
        Ok(true)
    }

    fn open_theme_picker(&mut self) -> io::Result<bool> {
        if self.theme_picker.is_none() {
            let current = Theme::from_id(&self.session.profile.settings.theme_id);
            self.theme_picker = Some(ThemePicker::open(self.window, self.locale, current)?);
        }
        Ok(false)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn show_theme_picker_for_test(&mut self) -> io::Result<()> {
        self.open_theme_picker().map(drop)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn previewed_theme_for_test(&self) -> Option<&'static str> {
        self.preview_theme.map(Theme::id)
    }

    pub(in crate::desktop) fn theme_picker_window(&self) -> Option<HWND> {
        self.theme_picker.as_ref().map(ThemePicker::window)
    }

    pub(in crate::desktop) fn process_theme_picker(&mut self, sender: HWND, command: usize) {
        if self.theme_picker_window() != Some(sender) {
            return;
        }
        match picker::action(command) {
            Some(picker::Action::Preview(theme)) => self.preview_theme = Some(theme),
            Some(picker::Action::Save(theme)) => {
                self.session.profile.settings.theme_id = theme.id().to_owned();
                self.session.changed();
                self.preview_theme = None;
                self.theme_picker.take();
            }
            Some(picker::Action::Cancel) => {
                self.preview_theme = None;
                self.theme_picker.take();
            }
            None => return,
        }
        self.refresh_appearance();
        self.refresh_workspace_windows();
        self.repaint_surfaces();
    }

    pub(super) fn refresh_appearance(&mut self) {
        let settings = &self.session.profile.settings;
        let theme = self
            .preview_theme
            .unwrap_or_else(|| Theme::from_id(&settings.theme_id));
        self.palette = Palette::from_theme(theme.id());
        if let Err(error) = self
            .appearance
            .configure(self.window, theme, settings.current())
        {
            self.appearance_error(error);
        }
        self.update_appearance_timer();
    }

    pub(super) fn apply_window_opacity(&mut self) {
        let default = self.session.profile.settings.window_style.as_ref();
        for panel in &self.session.profile.groups.panels {
            if let Some(&window) = self.session.live.get(&panel.id) {
                let opacity = SurfaceStyle::effective(default, panel.style.as_ref())
                    .opacity_percent(15) as u8;
                let _ = self.session.host.set_opacity(window, opacity);
            }
        }
    }

    pub(in crate::desktop) fn refresh_material(&mut self) {
        self.appearance.refresh_material(self.window);
        self.repaint_surfaces();
    }

    pub(in crate::desktop) fn wallpaper_ready(&mut self) {
        match self.appearance.take_wallpaper() {
            Ok(true) => redraw(self.window),
            Ok(false) => {}
            Err(error) => self.appearance_error(error),
        }
        self.update_appearance_timer();
    }

    pub(in crate::desktop) fn tick_appearance(&mut self) {
        let flow = self.header_flow || !self.flow_controls.is_empty();
        if self.appearance_timer && self.appearance.tick(flow) {
            if self.header_flow || self.appearance.animating_beams() {
                redraw(self.window);
            }
            for &control in &self.flow_controls {
                redraw(control);
            }
        }
        self.update_appearance_timer();
    }

    pub(super) fn refresh_flow_controls(&mut self) {
        let settings = &self.session.profile.settings;
        self.header_flow = flow(settings.header_style.as_ref(), None);
        self.flow_controls.clear();
        for (id, button) in &self.tabs {
            if button.bounds().is_some()
                && flow(
                    settings.tab_style.as_ref(),
                    settings
                        .workspace(id)
                        .and_then(|tab| tab.tab_style.as_ref()),
                )
            {
                self.flow_controls.push(button.hwnd);
            }
        }
        let defaults = settings.window_style.as_ref();
        for pane in &self.panes {
            if pane.outline.is_some() && flow(defaults, self.pane_style(pane)) {
                if pane.header.bounds().is_some() {
                    self.flow_controls.push(pane.header.hwnd);
                }
                if pane.menu.bounds().is_some() {
                    self.flow_controls.push(pane.menu.hwnd);
                }
            }
        }
    }

    pub(super) fn repaint_surfaces(&self) {
        redraw(self.window);
        for button in &self.toolbar {
            redraw(button.hwnd);
        }
        for button in [
            &self.toolbar_extras.grid,
            &self.toolbar_extras.magnet,
            &self.toolbar_extras.stack,
            &self.update.button,
        ] {
            redraw(button.hwnd);
        }
        if let Some(notes) = &self.update.notes {
            redraw(notes.tab.hwnd);
            redraw(notes.close.hwnd);
        }
        for (_, button) in &self.tabs {
            redraw(button.hwnd);
        }
        for pane in &self.panes {
            redraw(pane.header.hwnd);
            redraw(pane.menu.hwnd);
            if let Some(open_link) = &pane.open_link {
                redraw(open_link.hwnd);
            }
        }
    }

    pub(super) fn update_appearance_timer(&mut self) {
        // SAFETY: Queries only our window. The appearance timer has its own ID.
        unsafe {
            let running = self
                .appearance
                .animated(self.header_flow || !self.flow_controls.is_empty())
                && IsIconic(self.window) == 0
                && IsWindowVisible(self.window) != 0;
            if running != self.appearance_timer {
                if running {
                    self.appearance_timer =
                        SetTimer(self.window, APPEARANCE_TIMER, FRAME_MS, None) != 0;
                } else {
                    KillTimer(self.window, APPEARANCE_TIMER);
                    self.appearance_timer = false;
                }
            }
        }
    }

    fn appearance_error(&mut self, error: io::Error) {
        self.set_status(
            self.locale
                .get("WallpaperView.BackgroundCouldNotBeLoaded")
                .replace("{0}", &error.to_string()),
        );
    }

    pub(super) fn paint_toolbar(&self, dc: HDC, area: Rect) {
        let style =
            SurfaceStyle::effective(self.session.profile.settings.header_style.as_ref(), None);
        let base = from_colorref(self.palette.chrome);
        let brush = Brush::surface(
            &style,
            base,
            from_colorref(self.palette.focus),
            style.opacity_percent(0),
        );
        self.appearance.painter.paint(dc, area, brush);
    }

    pub(super) fn paint_button_style(&self, id: u16) -> Option<SurfaceStyle> {
        let settings = &self.session.profile.settings;
        if (super::FIRST_PANE..super::FIRST_LINK).contains(&id) || id >= super::FIRST_PANE_MENU {
            let base = if id >= super::FIRST_PANE_MENU {
                super::FIRST_PANE_MENU
            } else {
                super::FIRST_PANE
            };
            let pane = self.panes.get(usize::from(id - base))?;
            let defaults = settings.window_style.as_ref();
            let window = self.pane_style(pane);
            return (defaults.is_some() || window.is_some())
                .then(|| SurfaceStyle::effective(defaults, window));
        }
        if id >= super::FIRST_TAB {
            let (id, _) = self.tabs.get(usize::from(id - super::FIRST_TAB))?;
            let defaults = settings.tab_style.as_ref();
            let style = settings.workspace(id)?.tab_style.as_ref();
            return (defaults.is_some() || style.is_some())
                .then(|| SurfaceStyle::effective(defaults, style));
        }
        None
    }

    fn pane_style(&self, pane: &Pane) -> Option<&SurfaceStyle> {
        self.session
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == pane.id)?
            .style
            .as_ref()
    }

    pub(super) fn title_palette(
        &self,
        mut palette: Palette,
        style: Option<&SurfaceStyle>,
    ) -> Palette {
        if let Some(color) = style.and_then(|style| style.title_color) {
            palette.text = colorref(Color(color).over(from_colorref(palette.control)));
        }
        palette
    }

    pub(super) fn paint_styled_button(
        &self,
        dc: HDC,
        bounds: &RECT,
        style: Option<&SurfaceStyle>,
        palette: Palette,
        selected: bool,
    ) {
        if let Some(style) = style {
            let fallback = if selected {
                palette.selected
            } else {
                palette.control
            };
            let brush = Brush::surface(
                style,
                from_colorref(fallback),
                from_colorref(palette.focus),
                100,
            );
            let rect = Rect::new(
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
            );
            self.appearance.painter.paint(dc, rect, brush);
        }
    }
}

fn flow(default: Option<&SurfaceStyle>, local: Option<&SurfaceStyle>) -> bool {
    match local.and_then(|style| style.fill.as_deref()) {
        Some("flow") => true,
        Some("solid" | "gradient" | "theme") => false,
        _ => default.is_some_and(|style| style.fill.as_deref() == Some("flow")),
    }
}

enum Target {
    Header,
    Windows,
    Tabs,
    Tab(String),
    Panel(String),
}
