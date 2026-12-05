use std::{
    io,
    ptr::{copy_nonoverlapping, null_mut},
};

use windowdock_appearance::Frame;
use windowdock_layout::Rect;
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiAlphaBlend,
    HBITMAP, HDC, HGDIOBJ, SelectObject,
};

pub(in crate::desktop) struct Bitmap {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Bitmap {
    pub fn from_frame(frame: &Frame) -> io::Result<Self> {
        let width = i32::try_from(frame.width).map_err(io::Error::other)?;
        let height = i32::try_from(frame.height).map_err(io::Error::other)?;
        let bytes = u64::from(frame.width) * u64::from(frame.height) * 4;
        if width <= 0 || height <= 0 || bytes != frame.bgra.len() as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid wallpaper raster.",
            ));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };
        // SAFETY: Own the memory DC and the top-down BGRA section on the paint thread.
        // The layout is validated above. The source bytes live through the copy.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut raw = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut raw, null_mut(), 0);
            if bitmap.is_null() || raw.is_null() {
                let error = io::Error::last_os_error();
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(dc);
                return Err(error);
            }
            copy_nonoverlapping(frame.bgra.as_ptr(), raw.cast::<u8>(), frame.bgra.len());
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() || previous as isize == -1 {
                let error = io::Error::last_os_error();
                DeleteObject(bitmap);
                DeleteDC(dc);
                return Err(error);
            }
            Ok(Self {
                dc,
                bitmap,
                previous,
                width,
                height,
            })
        }
    }

    pub fn draw(&self, dc: HDC, bounds: Rect, cover: bool) {
        if bounds.width < 1 || bounds.height < 1 {
            return;
        }
        let mut source = Rect::new(0, 0, self.width, self.height);
        if cover {
            let destination_aspect = f64::from(bounds.width) / f64::from(bounds.height);
            let source_aspect = f64::from(self.width) / f64::from(self.height);
            if destination_aspect > source_aspect {
                source.height = (f64::from(self.width) / destination_aspect).round() as i32;
                source.height = source.height.clamp(1, self.height);
                source.y = (self.height - source.height) / 2;
            } else {
                source.width = (f64::from(self.height) * destination_aspect).round() as i32;
                source.width = source.width.clamp(1, self.width);
                source.x = (self.width - source.width) / 2;
            }
        }
        // SAFETY: The caller owns a valid destination paint DC. The source memory DC
        // owns the selected premultiplied BGRA DIB and remains live through the blit.
        unsafe {
            GdiAlphaBlend(
                dc,
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
                self.dc,
                source.x,
                source.y,
                source.width,
                source.height,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            );
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: Restore the stock bitmap before releasing both owned GDI resources.
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}
