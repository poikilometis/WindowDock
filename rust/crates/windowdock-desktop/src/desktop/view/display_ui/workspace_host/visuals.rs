use std::{
    io,
    ptr::null,
    time::{Duration, Instant},
};

use windowdock_appearance::Color;
use windowdock_layout::Rect;
use windowdock_profile::{Settings, SurfaceStyle, Workspace};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{HDC, RDW_ALLCHILDREN, RDW_INVALIDATE, RedrawWindow},
    UI::{Controls::DRAWITEMSTRUCT, WindowsAndMessaging::*},
};

use crate::desktop::{
    appearance::{APPEARANCE_TIMER, Appearance, Brush, FRAME_MS, Theme, colorref, from_colorref},
    ui::{Font, Palette, draw_button_surface, redraw, scaled},
};

use super::{FIRST_PANEL, Panel};

const HIGHLIGHT_TIME: Duration = Duration::from_secs(4);

pub(super) struct Visuals {
    appearance: Appearance,
    palette: Palette,
    theme: Theme,
    dpi: u32,
    font: Font,
    header: SurfaceStyle,
    buttons: Vec<Option<SurfaceStyle>>,
    selected: Option<usize>,
    pub bounds: Vec<(String, Rect)>,
    highlight: Option<(String, Instant)>,
    flow: bool,
    timer: bool,
}

impl Visuals {
    pub fn new() -> Self {
        Self {
            appearance: Appearance::new(),
            palette: Palette::from_theme("frost"),
            theme: Theme::Frost,
            dpi: 96,
            font: Font::new(96),
            header: SurfaceStyle::default(),
            buttons: Vec::new(),
            selected: None,
            bounds: Vec::new(),
            highlight: None,
            flow: false,
            timer: false,
        }
    }

    pub fn configure(
        &mut self,
        window: HWND,
        theme: Theme,
        settings: &Settings,
        tab: &Workspace,
        panels: &[Panel],
    ) -> io::Result<()> {
        let header = SurfaceStyle::effective(settings.header_style.as_ref(), None);
        let buttons: Vec<_> = panels.iter().map(|panel| panel.style.clone()).collect();
        let selected = panels
            .iter()
            .position(|panel| tab.active_panel_id.as_ref() == Some(&panel.id));
        if self.theme != theme
            || self.header != header
            || self.buttons != buttons
            || self.selected != selected
        {
            self.palette = Palette::from_theme(theme.id());
            self.theme = theme;
            self.flow = flows(&header) || buttons.iter().flatten().any(flows);
            self.header = header;
            self.buttons = buttons;
            self.selected = selected;
            repaint(window);
        }
        self.appearance.configure(window, theme, tab)?;
        self.update_timer(window);
        Ok(())
    }

    pub fn dpi(&mut self, dpi: u32) {
        if self.dpi != dpi {
            self.dpi = dpi;
            self.font = Font::new(dpi);
        }
    }

    pub fn refresh_material(&mut self, window: HWND) {
        self.appearance.refresh_material(window);
        repaint(window);
    }

    pub fn wallpaper_ready(&mut self, window: HWND) {
        if self.appearance.take_wallpaper().unwrap_or(false) {
            redraw(window);
        }
        self.update_timer(window);
    }

    pub fn highlight(&mut self, window: HWND, panel: &str) {
        self.highlight = Some((panel.to_owned(), Instant::now()));
        self.update_timer(window);
        redraw(window);
    }

    pub fn tick(&mut self, window: HWND) {
        let highlight_needs_redraw = self.highlight.is_some();
        if self
            .highlight
            .as_ref()
            .is_some_and(|(_, start)| start.elapsed() >= HIGHLIGHT_TIME)
        {
            self.highlight = None;
        }
        if self.appearance.tick(self.flow) {
            repaint(window);
        } else if highlight_needs_redraw {
            redraw(window);
        }
        self.update_timer(window);
    }

    pub fn update_timer(&mut self, window: HWND) {
        // SAFETY: The native workspace owns this HWND and its own per-window timer ID.
        unsafe {
            let running = IsIconic(window) == 0
                && IsWindowVisible(window) != 0
                && (self.appearance.animated(self.flow) || self.highlight.is_some());
            if running != self.timer {
                if running {
                    self.timer = SetTimer(window, APPEARANCE_TIMER, FRAME_MS, None) != 0;
                } else {
                    KillTimer(window, APPEARANCE_TIMER);
                    self.timer = false;
                }
            }
        }
    }

    pub fn paint(&mut self, dc: HDC, area: Rect) {
        self.appearance.paint(dc, area);
        let bar = Rect::new(0, 0, area.width, scaled(self.dpi, 35));
        let toolbar = Brush::surface(
            &self.header,
            from_colorref(self.palette.chrome),
            from_colorref(self.palette.focus),
            self.header.opacity_percent(0),
        );
        self.appearance.painter.paint(dc, bar, toolbar);
        if let Some((id, start)) = &self.highlight
            && let Some((_, bounds)) = self.bounds.iter().find(|(target, _)| target == id)
        {
            self.appearance.notification(
                dc,
                *bounds,
                scaled(self.dpi, 2),
                start.elapsed().as_secs_f32(),
            );
        }
    }

    pub fn paint_button(&self, item: &DRAWITEMSTRUCT, label: &str) {
        let index = (item.CtlID as u16)
            .checked_sub(FIRST_PANEL)
            .map(usize::from);
        let selected = index.is_some() && self.selected == index;
        let style = index
            .and_then(|index| self.buttons.get(index))
            .and_then(Option::as_ref);
        let mut palette = self.palette;
        if let Some(color) = style.and_then(|style| style.title_color) {
            palette.text = colorref(Color(color).over(from_colorref(palette.control)));
        }
        draw_button_surface(
            item,
            label,
            &self.font,
            palette,
            selected,
            self.dpi,
            |dc, bounds: &RECT| {
                if let Some(style) = style {
                    let area = Rect::new(
                        bounds.left,
                        bounds.top,
                        bounds.right - bounds.left,
                        bounds.bottom - bounds.top,
                    );
                    let base = if selected {
                        palette.selected
                    } else {
                        palette.control
                    };
                    let brush = Brush::surface(
                        style,
                        from_colorref(base),
                        from_colorref(palette.focus),
                        100,
                    );
                    self.appearance.painter.paint(dc, area, brush);
                }
            },
        );
    }
}

fn repaint(window: HWND) {
    // SAFETY: The live HWND owns its independently drawn controls. Invalidating
    // is deferred so the caller can release its mutable paint borrow first.
    unsafe {
        RedrawWindow(
            window,
            null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN,
        )
    };
}

fn flows(style: &SurfaceStyle) -> bool {
    style.fill.as_deref() == Some("flow")
}
