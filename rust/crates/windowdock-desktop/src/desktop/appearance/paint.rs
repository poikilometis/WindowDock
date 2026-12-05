use std::{cell::RefCell, collections::HashMap, time::Instant};

use windowdock_appearance::{Color, Frame};
use windowdock_layout::Rect;
use windowdock_profile::SurfaceStyle;
use windows_sys::Win32::Graphics::Gdi::HDC;

use super::bitmap::Bitmap;
use crate::desktop::ui::{fill, native_rect};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Solid,
    Linear,
    Flow,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::desktop) struct Brush {
    kind: Kind,
    start: Color,
    end: Color,
}

impl Brush {
    pub fn solid(color: Color) -> Self {
        Self {
            kind: Kind::Solid,
            start: color,
            end: color,
        }
    }

    pub fn surface(style: &SurfaceStyle, fallback: Color, accent: Color, opacity: i32) -> Self {
        let kind = match style.fill.as_deref() {
            Some("gradient") => Kind::Linear,
            Some("flow") => Kind::Flow,
            _ => Kind::Solid,
        };
        let start = match style.fill.as_deref() {
            Some("solid" | "gradient" | "flow") => style.start_color.map_or(fallback, Color),
            _ => fallback,
        };
        let end = style.end_color.map_or(accent, Color);
        Self {
            kind,
            start: start.with_opacity(opacity),
            end: end.with_opacity(opacity),
        }
    }

    fn frame(self, elapsed: f32) -> Frame {
        let (width, height) = if self.kind == Kind::Solid {
            (1, 1)
        } else {
            (64, 32)
        };
        let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
        let angle = elapsed * 32.0 / 360.0;
        for y in 0..height {
            for x in 0..width {
                let phase = match self.kind {
                    Kind::Solid => 0.0,
                    Kind::Linear => {
                        (x as f32 / (width - 1) as f32 + y as f32 / (height - 1) as f32) / 2.0
                    }
                    Kind::Flow => {
                        let u = (x as f32 + 0.5) / width as f32 - 0.5;
                        let v = (y as f32 + 0.5) / height as f32 - 0.5;
                        let turn = (v.atan2(u) / std::f32::consts::TAU - angle).rem_euclid(1.0);
                        1.0 - (2.0 * turn - 1.0).abs()
                    }
                };
                bgra.extend(self.start.interpolate(self.end, phase).premultiplied_bgra());
            }
        }
        Frame {
            width,
            height,
            bgra,
            delay: None,
        }
    }
}

pub(in crate::desktop) struct SurfacePainter {
    clock: Instant,
    motion: bool,
    cache: RefCell<Cache>,
}

#[derive(Default)]
struct Cache {
    sequence: u32,
    still: HashMap<Brush, Bitmap>,
    animated: HashMap<Brush, Bitmap>,
}

impl SurfacePainter {
    pub fn new(motion: bool) -> Self {
        Self {
            clock: Instant::now(),
            motion,
            cache: RefCell::default(),
        }
    }

    pub fn paint(&self, dc: HDC, area: Rect, brush: Brush) {
        if area.width <= 0
            || area.height <= 0
            || (brush.start.components()[3] == 0 && brush.kind == Kind::Solid)
        {
            return;
        }
        if brush.kind == Kind::Solid && brush.start.components()[3] == 255 {
            fill(dc, &native_rect(area), colorref(brush.start));
            return;
        }
        let mut cache = self.cache.borrow_mut();
        let moving = self.motion && brush.kind == Kind::Flow;
        let elapsed = if moving {
            let frame = (self.clock.elapsed().as_millis() / 42) as u32;
            if frame != cache.sequence {
                cache.sequence = frame;
                cache.animated.clear();
            }
            frame as f32 * 0.042
        } else {
            0.0
        };
        let lookup = if moving {
            &mut cache.animated
        } else {
            &mut cache.still
        };
        if let Some(bitmap) = lookup.get(&brush) {
            bitmap.draw(dc, area, false);
        } else if let Ok(bitmap) = Bitmap::from_frame(&brush.frame(elapsed)) {
            bitmap.draw(dc, area, false);
            if lookup.len() >= 48 {
                lookup.clear();
            }
            lookup.insert(brush, bitmap);
        }
    }
}

pub(in crate::desktop) fn colorref(color: Color) -> u32 {
    let [r, g, b, _] = color.components();
    u32::from_le_bytes([r, g, b, 0])
}

pub(in crate::desktop) fn from_colorref(value: u32) -> Color {
    let [r, g, b, _] = value.to_le_bytes();
    Color::rgb(r, g, b)
}
