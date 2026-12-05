#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

impl Color {
    pub const fn rgb(red: u8, green: u8, blue: u8) -> Self {
        Self(u32::from_be_bytes([255, red, green, blue]))
    }

    pub const fn components(self) -> [u8; 4] {
        let [alpha, red, green, blue] = self.0.to_be_bytes();
        [red, green, blue, alpha]
    }

    pub fn parse(hex: &str) -> Option<Self> {
        let clean = hex.trim();
        let digits = clean.strip_prefix('#').unwrap_or(clean);
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let raw = u32::from_str_radix(digits, 16).ok()?;
        match digits.len() {
            6 => Some(Self(raw | 0xff00_0000)),
            8 => Some(Self(raw)),
            _ => None,
        }
    }

    pub fn hex(self) -> String {
        if self.0 >> 24 == 255 {
            format!("#{:06X}", self.0 & 0x00ff_ffff)
        } else {
            format!("#{:08X}", self.0)
        }
    }

    pub fn interpolate(self, right: Self, amount: f32) -> Self {
        let left = self.0.to_be_bytes();
        let right = right.0.to_be_bytes();
        let amount = amount.clamp(0.0, 1.0);
        Self(u32::from_be_bytes(std::array::from_fn(|index| {
            let a = f32::from(left[index]);
            let b = f32::from(right[index]);
            (a + (b - a) * amount).round() as u8
        })))
    }

    pub fn with_opacity(self, percent: i32) -> Self {
        let [alpha, r, g, b] = self.0.to_be_bytes();
        let alpha = (i32::from(alpha) * percent.clamp(0, 100) + 50) / 100;
        Self(u32::from_be_bytes([alpha as u8, r, g, b]))
    }

    pub fn over(self, base: Self) -> Self {
        let alpha = f32::from(self.components()[3]) / 255.0;
        Self(base.interpolate(self, alpha).0 | 0xff00_0000)
    }

    pub fn premultiplied_bgra(self) -> [u8; 4] {
        let [r, g, b, a] = self.components();
        let channel = |value| ((u16::from(value) * u16::from(a) + 127) / 255) as u8;
        [channel(b), channel(g), channel(r), a]
    }

    /// Hue in degrees, saturation and value in percent.
    pub fn hsv(self) -> [u16; 3] {
        let [r, g, b, _] = self.components().map(|channel| f32::from(channel) / 255.0);
        let high = r.max(g).max(b);
        let delta = high - r.min(g).min(b);
        let hue = if delta == 0.0 {
            0.0
        } else if high == r {
            ((g - b) / delta).rem_euclid(6.0)
        } else if high == g {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        let saturation = if high == 0.0 { 0.0 } else { delta / high };
        [
            ((hue * 60.0).round() as u16) % 360,
            (saturation * 100.0).round() as u16,
            (high * 100.0).round() as u16,
        ]
    }

    pub fn from_hsv(hue: u16, saturation: u8, value: u8, alpha: u8) -> Self {
        let hue = f32::from(hue % 360) / 60.0;
        let value = f32::from(value.min(100)) / 100.0;
        let chroma = value * f32::from(saturation.min(100)) / 100.0;
        let x = chroma * (1.0 - (hue.rem_euclid(2.0) - 1.0).abs());
        let [r, g, b] = match hue as u8 {
            0 => [chroma, x, 0.0],
            1 => [x, chroma, 0.0],
            2 => [0.0, chroma, x],
            3 => [0.0, x, chroma],
            4 => [x, 0.0, chroma],
            _ => [chroma, 0.0, x],
        };
        let floor = value - chroma;
        let channel = |color: f32| ((floor + color) * 255.0_f32).round() as u8;
        Self(u32::from_be_bytes([
            alpha,
            channel(r),
            channel(g),
            channel(b),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_argb_values_keep_their_channels_across_native_appearance() {
        let color = Color::parse("#8042CDE9").unwrap();
        assert_eq!(color.components(), [66, 205, 233, 128]);
        assert_eq!(color.premultiplied_bgra(), [117, 103, 33, 128]);
        assert_eq!(color.hex(), "#8042CDE9");
        assert_eq!(Color::from_hsv(180, 100, 100, 128).hex(), "#8000FFFF");
        assert_eq!(Color::rgb(0, 255, 255).hsv(), [180, 100, 100]);
        assert_eq!(Color::parse("##42cde9"), None);
        assert_eq!(Color::parse("+42cde"), None);
        assert_eq!(Color::parse("00FF00"), Some(Color::rgb(0, 255, 0)));
    }
}
