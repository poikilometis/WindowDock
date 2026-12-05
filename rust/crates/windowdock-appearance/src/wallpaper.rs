use std::{
    fs::File,
    io::{self, Cursor, Read},
    path::Path,
    sync::Arc,
    time::Duration,
};

use image::{
    AnimationDecoder, Frames, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    imageops::{FilterType, fast_blur, resize},
};

use crate::Color;

const INPUT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SOURCE_EDGE: u32 = 8_192;
const MAX_ALLOC: u64 = 128 * 1024 * 1024;

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub delay: Option<Duration>,
}

enum Source {
    Still(Option<RgbaImage>),
    Animation(Frames<'static>),
}

pub struct Decoder {
    bytes: Arc<[u8]>,
    format: ImageFormat,
    source: Source,
    edge: u32,
    blur: f32,
    cycle_frames: usize,
}

impl Decoder {
    pub fn open(path: &Path, edge: u32, blur: f32) -> io::Result<Self> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > INPUT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid wallpaper file size.",
            ));
        }
        let mut bytes = Vec::new();
        file.take(INPUT_BYTES + 1).read_to_end(&mut bytes)?;
        Self::from_bytes(bytes, edge, blur)
    }

    fn from_bytes(bytes: Vec<u8>, edge: u32, blur: f32) -> io::Result<Self> {
        if bytes.len() as u64 > INPUT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Wallpaper is larger than 64 MB.",
            ));
        }
        let format = image::guess_format(&bytes).map_err(invalid)?;
        if !matches!(
            format,
            ImageFormat::Bmp
                | ImageFormat::Gif
                | ImageFormat::Jpeg
                | ImageFormat::Png
                | ImageFormat::WebP
        ) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported wallpaper format.",
            ));
        }
        let bytes = Arc::from(bytes);
        let source = source(Arc::clone(&bytes), format)?;
        Ok(Self {
            bytes,
            format,
            source,
            edge: edge.clamp(1, 4_096),
            blur: blur.clamp(0.0, 5.0),
            cycle_frames: 0,
        })
    }

    pub fn advance(&mut self) -> io::Result<Option<Frame>> {
        let (image, delay) = match &mut self.source {
            Source::Still(image) => {
                let Some(image) = image.take() else {
                    return Ok(None);
                };
                (image, None)
            }
            Source::Animation(frames) => {
                let next = match frames.next() {
                    Some(frame) => {
                        self.cycle_frames += 1;
                        frame.map_err(invalid)?
                    }
                    None if self.cycle_frames > 1 => {
                        let Source::Animation(mut restart) =
                            source(Arc::clone(&self.bytes), self.format)?
                        else {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "Wallpaper animation could not restart.",
                            ));
                        };
                        let first =
                            restart
                                .next()
                                .transpose()
                                .map_err(invalid)?
                                .ok_or_else(|| {
                                    io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        "Wallpaper animation has no frames.",
                                    )
                                })?;
                        *frames = restart;
                        self.cycle_frames = 1;
                        first
                    }
                    None if self.cycle_frames == 1 => return Ok(None),
                    None => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Wallpaper animation has no frames.",
                        ));
                    }
                };
                let (numerator, denominator) = next.delay().numer_denom_ms();
                let millis = (f64::from(numerator) / f64::from(denominator)).ceil() as u64;
                (
                    next.into_buffer(),
                    Some(Duration::from_millis(millis.clamp(20, 10_000))),
                )
            }
        };
        Ok(Some(make_frame(image, self.edge, self.blur, delay)))
    }
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_EDGE);
    limits.max_image_height = Some(MAX_SOURCE_EDGE);
    limits.max_alloc = Some(MAX_ALLOC);
    limits
}

fn source(bytes: Arc<[u8]>, format: ImageFormat) -> io::Result<Source> {
    if format == ImageFormat::Gif {
        let mut gif = GifDecoder::new(Cursor::new(bytes)).map_err(invalid)?;
        gif.set_limits(limits()).map_err(invalid)?;
        return Ok(Source::Animation(gif.into_frames()));
    }
    if format == ImageFormat::WebP {
        let mut webp = WebPDecoder::new(Cursor::new(Arc::clone(&bytes))).map_err(invalid)?;
        webp.set_limits(limits()).map_err(invalid)?;
        if webp.has_animation() {
            return Ok(Source::Animation(webp.into_frames()));
        }
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits());
    Ok(Source::Still(Some(
        reader.decode().map_err(invalid)?.into_rgba8(),
    )))
}

fn make_frame(image: RgbaImage, edge: u32, blur: f32, delay: Option<Duration>) -> Frame {
    let (width, height) = image.dimensions();
    let long = width.max(height).max(1);
    let image = if long > edge {
        let scaled =
            |length| (u64::from(length) * u64::from(edge)).div_ceil(u64::from(long)) as u32;
        resize(
            &image,
            scaled(width).max(1),
            scaled(height).max(1),
            FilterType::Triangle,
        )
    } else {
        image
    };
    let image = if blur > 0.0 {
        fast_blur(&image, blur)
    } else {
        image
    };
    let (width, height) = image.dimensions();
    let mut bgra = image.into_raw();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let [red, green, blue, alpha] = *pixel;
        *pixel = Color(u32::from_be_bytes([alpha, red, green, blue])).premultiplied_bgra();
    }
    Frame {
        width,
        height,
        bgra,
        delay,
    }
}

fn invalid(error: image::ImageError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Frame as ImageFrame, Rgba, codecs::gif::GifEncoder};

    #[test]
    fn streams_gif_frames_with_original_delay_and_repeats() {
        let mut bytes = Vec::new();
        {
            let mut gif = GifEncoder::new(&mut bytes);
            for rgba in [[242, 0, 0, 255], [0, 0, 242, 255]] {
                let image = RgbaImage::from_pixel(32, 16, Rgba(rgba));
                gif.encode_frame(ImageFrame::from_parts(
                    image,
                    0,
                    0,
                    Delay::from_numer_denom_ms(90, 1),
                ))
                .unwrap();
            }
        }
        let mut asset = Decoder::from_bytes(bytes, 16, 0.0).unwrap();
        let red = asset.advance().unwrap().unwrap();
        let blue = asset.advance().unwrap().unwrap();
        let repeated = asset.advance().unwrap().unwrap();
        assert_eq!(
            (red.width, red.height, red.delay),
            (16, 8, Some(Duration::from_millis(90)))
        );
        assert_eq!(&red.bgra[..4], &[0, 0, 242, 255]);
        assert_eq!(&blue.bgra[..4], &[242, 0, 0, 255]);
        assert_eq!(red.bgra, repeated.bgra);
    }
}
