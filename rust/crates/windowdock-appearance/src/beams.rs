use crate::{Color, Frame};

const GROUND: Color = Color::rgb(9, 12, 21);
const COLORS: [Color; 4] = [
    Color::rgb(66, 205, 233),
    Color::rgb(75, 156, 248),
    Color::rgb(97, 110, 255),
    Color::rgb(145, 105, 251),
];

#[derive(Clone, Copy)]
struct Beam {
    x: f32,
    phase: f32,
    width: f32,
    speed: f32,
    angle: f32,
    tint: Color,
}

pub struct BeamField {
    beams: [Beam; 14],
    frame: Frame,
}

impl Default for BeamField {
    fn default() -> Self {
        let mut seed = 35_u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1_u32 << 24) as f32
        };
        let beams = std::array::from_fn(|index| Beam {
            x: (index as f32 + 0.5) / 14.0 + (random() - 0.5) * 0.14,
            phase: 0.17 + random() * 0.66,
            width: 0.11 + random() * 0.16,
            speed: 0.009 + random() * 0.008,
            angle: (-35.0 + random() * 10.0).to_radians(),
            tint: COLORS[index % COLORS.len()],
        });
        Self {
            beams,
            frame: Frame {
                width: 0,
                height: 0,
                bgra: Vec::new(),
                delay: None,
            },
        }
    }
}

impl BeamField {
    /// Render a small soft field that can be bilinearly scaled into a workspace.
    pub fn render(&mut self, aspect: f32, seconds: f32) -> &Frame {
        let aspect = aspect.clamp(0.35, 3.9);
        let height = 112;
        let width = ((height as f32 * aspect).round() as u32).clamp(72, 280);
        self.frame.width = width;
        self.frame.height = height;
        self.frame
            .bgra
            .resize(width as usize * height as usize * 4, 0);

        let length = 2.1_f32.max(aspect * 0.45);
        let shafts = self.beams.map(|beam| {
            let (sin, cos) = beam.angle.sin_cos();
            let span = (aspect * beam.width).min(length * 0.30);
            let extent = (length * cos + span * sin.abs()) / 2.0;
            let progress = (beam.phase + seconds * beam.speed).rem_euclid(1.0);
            let pulse = (seconds * 0.65 + beam.phase * std::f32::consts::TAU).sin();
            Shaft {
                x: aspect * beam.x + span * 0.12 * pulse,
                y: 1.0 + extent - progress * (1.0 + 2.0 * extent),
                along_x: 2.0 * sin / length,
                along_y: 2.0 * cos / length,
                cross_x: 2.0 * cos / span,
                cross_y: -2.0 * sin / span,
                alpha: 0.8 + 0.18 * pulse,
                tint: beam.tint,
            }
        });
        for (row, pixels) in self
            .frame
            .bgra
            .chunks_exact_mut(width as usize * 4)
            .enumerate()
        {
            let y = (row as f32 + 0.5) / height as f32;
            for (column, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let u = (column as f32 + 0.5) / width as f32;
                let x = u * aspect;
                let mut color = GROUND;
                for shaft in &shafts {
                    if let Some(alpha) = shaft.intensity(x, y) {
                        color = color.interpolate(shaft.tint, alpha);
                    }
                }
                let shade = (0.50 - (u - 0.5).hypot(y - 0.5) * 0.85).max(0.0);
                *pixel = color.interpolate(GROUND, shade).premultiplied_bgra();
            }
        }
        &self.frame
    }
}

struct Shaft {
    x: f32,
    y: f32,
    along_x: f32,
    along_y: f32,
    cross_x: f32,
    cross_y: f32,
    alpha: f32,
    tint: Color,
}

impl Shaft {
    fn intensity(&self, x: f32, y: f32) -> Option<f32> {
        let dx = x - self.x;
        let dy = y - self.y;
        let along = self.along_x * dx + self.along_y * dy;
        let cross = self.cross_x * dx + self.cross_y * dy;
        let radius = along * along + cross * cross;
        if radius >= 1.0 {
            return None;
        }
        let smooth = 1.0 - radius;
        Some(smooth * smooth * self.alpha * 0.53)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beam_field_has_bounded_opaque_rasters_and_moves_with_time() {
        let mut field = BeamField::default();
        let initial = field.render(2.2, 0.0).bgra.clone();
        let next = field.render(2.2, 2.0);
        assert_eq!((next.width, next.height), (246, 112));
        assert_eq!(initial.len(), next.bgra.len());
        assert_ne!(initial, next.bgra);
        assert!(
            next.bgra
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
        assert_eq!(field.render(0.1, 0.0).width, 72);
        assert_eq!(field.render(20.0, 0.0).width, 280);
    }
}
