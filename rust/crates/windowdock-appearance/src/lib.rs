#![forbid(unsafe_code)]

mod beams;
mod color;
mod wallpaper;

pub use beams::BeamField;
pub use color::Color;
pub use wallpaper::{Decoder, Frame};
