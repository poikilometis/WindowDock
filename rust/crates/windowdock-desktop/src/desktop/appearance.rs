mod bitmap;
mod paint;
#[cfg(test)]
mod tests;
mod worker;

use std::{io, mem::size_of, path::PathBuf, time::Instant};

use windowdock_appearance::{BeamField, Color};
use windowdock_layout::Rect;
use windowdock_profile::{DEFAULT_BACKGROUND, Workspace};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::{
        Dwm::{
            DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
            DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
        },
        Gdi::HDC,
    },
    UI::{Controls::MARGINS, WindowsAndMessaging::*},
};

use self::worker::{Request, WallpaperWorker};
use super::ui::{Palette, fill, native_rect};
pub(super) use bitmap::Bitmap;
pub(super) use paint::{Brush, SurfacePainter, colorref, from_colorref};

pub(super) const WALLPAPER_READY: u32 = WM_APP + 76;
pub(super) const APPEARANCE_TIMER: usize = 7;
pub(super) const FRAME_MS: u32 = 42;
const COLOR_KEY: u32 = 0x00_01_fc_fd;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Theme {
    Graphite,
    Light,
    Frost,
    Glass,
    Beams,
}

impl Theme {
    pub fn from_id(id: &str) -> Self {
        match id {
            "graphite" => Self::Graphite,
            "light" => Self::Light,
            "glass" => Self::Glass,
            "beams" => Self::Beams,
            _ => Self::Frost,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Graphite => "graphite",
            Self::Light => "light",
            Self::Frost => "frost",
            Self::Glass => "glass",
            Self::Beams => "beams",
        }
    }

    fn blur(self) -> f32 {
        match self {
            Self::Frost => 2.5,
            Self::Glass => 1.5,
            _ => 0.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Material {
    Solid,
    Acrylic,
    Clear,
}

pub(super) struct Appearance {
    pub painter: SurfacePainter,
    started: Instant,
    motion: bool,
    theme: Theme,
    material: Material,
    backdrop: Material,
    material_dirty: bool,
    background: Color,
    beams: bool,
    field: BeamField,
    beam_frame: Option<(u32, i32, i32, Bitmap)>,
    request: Option<(PathBuf, Theme)>,
    worker: Option<WallpaperWorker>,
    generation: u64,
    frame: Option<Bitmap>,
    next: Option<Instant>,
}

impl Appearance {
    pub fn new() -> Self {
        let motion = motion_enabled();
        Self {
            painter: SurfacePainter::new(motion),
            started: Instant::now(),
            motion,
            theme: Theme::Frost,
            material: Material::Solid,
            backdrop: Material::Solid,
            material_dirty: true,
            background: Color::rgb(24, 25, 29),
            beams: false,
            field: BeamField::default(),
            beam_frame: None,
            request: None,
            worker: None,
            generation: 0,
            frame: None,
            next: None,
        }
    }

    pub fn configure(&mut self, owner: HWND, theme: Theme, tab: &Workspace) -> io::Result<()> {
        let default = tab.background_color == DEFAULT_BACKGROUND;
        let transparent = tab.background_mode == "transparent";
        let image = tab.background_mode == "image" && !tab.background_path.is_empty();
        self.background = if default || transparent {
            from_colorref(Palette::from_theme(theme.id()).background)
        } else {
            Color(tab.background_color as u32)
        };
        let enabled = theme == Theme::Beams && tab.background_mode == "solid" && default;
        if enabled != self.beams {
            self.started = Instant::now();
            self.beam_frame = None;
            self.beams = enabled;
        }
        let material = if transparent {
            Material::Clear
        } else if default && !image {
            match theme {
                Theme::Frost => Material::Acrylic,
                Theme::Glass => Material::Clear,
                _ => Material::Solid,
            }
        } else {
            Material::Solid
        };
        if self.material_dirty || self.theme != theme || self.material != material {
            self.theme = theme;
            self.material = material;
            self.refresh_material(owner);
        }
        let request = image.then(|| (PathBuf::from(&tab.background_path), theme));
        if request == self.request {
            return Ok(());
        }
        self.generation = self.generation.wrapping_add(1);
        self.frame = None;
        self.next = None;
        if let Some((path, theme)) = &request {
            if self.worker.is_none() {
                self.worker = Some(WallpaperWorker::spawn(owner)?);
            }
            if let Some(worker) = &self.worker {
                worker.replace(Request::Open {
                    key: self.generation,
                    path: path.clone(),
                    blur: theme.blur(),
                });
            }
        } else if let Some(worker) = &self.worker {
            worker.replace(Request::Clear);
        }
        self.request = request;
        Ok(())
    }

    pub fn refresh_material(&mut self, owner: HWND) {
        self.backdrop = apply_material(owner, self.theme, self.material);
        self.material_dirty = false;
    }

    pub fn take_wallpaper(&mut self) -> io::Result<bool> {
        let Some(worker) = &self.worker else {
            return Ok(false);
        };
        let mut changed = false;
        for reply in worker.replies.try_iter() {
            if reply.key != self.generation {
                continue;
            }
            if let Some(frame) = reply.result? {
                self.frame = Some(Bitmap::from_frame(&frame)?);
                self.next = frame.delay.map(|delay| Instant::now() + delay);
                changed = true;
            } else {
                self.next = None;
            }
        }
        Ok(changed)
    }

    pub fn animated(&self, flow: bool) -> bool {
        self.next.is_some() || (self.motion && (self.beams || flow))
    }

    pub fn animating_beams(&self) -> bool {
        self.motion && self.beams
    }

    pub fn tick(&mut self, flow: bool) -> bool {
        if self.next.is_some_and(|due| Instant::now() >= due)
            && let Some(worker) = &self.worker
        {
            self.next = None;
            worker.replace(Request::Next {
                key: self.generation,
            });
        }
        self.motion && (self.beams || flow)
    }

    pub fn notification(&self, dc: HDC, area: Rect, depth: i32, elapsed: f32) {
        let edge = depth.min(area.width / 2).min(area.height / 2);
        if edge < 1 {
            return;
        }
        let motion = if self.motion { elapsed * 0.8 } else { 0.0 };
        let opacity = ((4.0 - elapsed) * 400.0).clamp(0.0, 100.0) as i32;
        let colors = [
            Color(0xff00_ccb1),
            Color(0xff1c_a0fb),
            Color(0xff7b_61ff),
            Color(0xffff_c414),
        ];
        for side in 0..4 {
            let horizontal = side % 2 == 0;
            let length = if horizontal { area.width } else { area.height };
            for part in 0..16 {
                let offset = part * length / 16;
                let span = (part + 1) * length / 16 - offset;
                let offset = if side >= 2 {
                    length - offset - span
                } else {
                    offset
                };
                let strip = match side {
                    0 => Rect::new(area.x + offset, area.y, span, edge),
                    1 => Rect::new(area.right() - edge, area.y + offset, edge, span),
                    2 => Rect::new(area.x + offset, area.bottom() - edge, span, edge),
                    _ => Rect::new(area.x, area.y + offset, edge, span),
                };
                let position = (side as f32 + part as f32 / 16.0 + motion).rem_euclid(4.0);
                let index = position as usize;
                let color =
                    colors[index].interpolate(colors[(index + 1) % colors.len()], position.fract());
                self.painter
                    .paint(dc, strip, Brush::solid(color.with_opacity(opacity)));
            }
        }
    }

    pub fn paint(&mut self, dc: HDC, area: Rect) {
        if area.width <= 0 || area.height <= 0 {
            return;
        }
        let base = match self.backdrop {
            Material::Acrylic => 0,
            Material::Clear => COLOR_KEY,
            Material::Solid => colorref(self.background.over(from_colorref(
                Palette::from_theme(self.theme.id()).background,
            ))),
        };
        fill(dc, &native_rect(area), base);
        if let Some(image) = &self.frame {
            image.draw(dc, area, true);
            let tint = match self.theme {
                Theme::Frost => Color(0x36_00_00_00),
                Theme::Glass => Color(0x18_00_00_00),
                _ => return,
            };
            self.painter.paint(dc, area, Brush::solid(tint));
        } else if self.beams {
            let frame = if self.motion {
                (self.started.elapsed().as_millis() / u128::from(FRAME_MS)) as u32
            } else {
                0
            };
            let requested = (frame, area.width, area.height);
            if self
                .beam_frame
                .as_ref()
                .is_none_or(|(step, width, height, _)| (*step, *width, *height) != requested)
            {
                let elapsed = frame as f32 * FRAME_MS as f32 / 1_000.0;
                let buffer = self
                    .field
                    .render(area.width as f32 / area.height as f32, elapsed);
                self.beam_frame = Bitmap::from_frame(buffer)
                    .ok()
                    .map(|bitmap| (frame, area.width, area.height, bitmap));
            }
            if let Some((_, _, _, bitmap)) = &self.beam_frame {
                bitmap.draw(dc, area, false);
            }
        }
    }
}

fn motion_enabled() -> bool {
    let mut enabled = 1_i32;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL into the supplied storage.
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0);
    }
    enabled != 0
}

fn apply_material(owner: HWND, theme: Theme, material: Material) -> Material {
    let dark = i32::from(theme != Theme::Light);
    let acrylic = material == Material::Acrylic;
    let extent = if acrylic { -1 } else { 0 };
    let margins = MARGINS {
        cxLeftWidth: extent,
        cxRightWidth: extent,
        cyTopHeight: extent,
        cyBottomHeight: extent,
    };
    let backdrop = if acrylic {
        DWMSBT_TRANSIENTWINDOW
    } else {
        DWMSBT_NONE
    };
    // SAFETY: The caller owns this top-level HWND. DWM copies the BOOL, attributes,
    // and margins synchronously. A color key changes only this host.
    unsafe {
        let style = GetWindowLongPtrW(owner, GWL_EXSTYLE);
        if material == Material::Clear {
            SetWindowLongPtrW(owner, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
        } else if style & WS_EX_LAYERED as isize != 0 {
            SetWindowLongPtrW(owner, GWL_EXSTYLE, style & !(WS_EX_LAYERED as isize));
        }
        let size = size_of::<i32>() as u32;
        DwmSetWindowAttribute(
            owner,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const dark).cast(),
            size,
        );
        let extended = DwmExtendFrameIntoClientArea(owner, &margins);
        let applied = DwmSetWindowAttribute(
            owner,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            (&raw const backdrop).cast(),
            size,
        );
        match material {
            Material::Acrylic if extended >= 0 && applied >= 0 => Material::Acrylic,
            Material::Clear
                if SetLayeredWindowAttributes(owner, COLOR_KEY, 255, LWA_COLORKEY) != 0 =>
            {
                Material::Clear
            }
            _ => {
                if material == Material::Clear {
                    SetWindowLongPtrW(owner, GWL_EXSTYLE, style);
                }
                Material::Solid
            }
        }
    }
}
