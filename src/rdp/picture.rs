//! Clipboard pictures: Windows bitmaps (CF_DIB) to PNG and back, for
//! native/session.c. Pictures come from the remote server, so the bitmap
//! reader checks every size before it reads.

use gtk::gdk_pixbuf::{Colorspace, Pixbuf, PixbufLoader};
use gtk::glib;
use gtk::prelude::*;

/// Largest side of a picture converted either way.
const MAX_SIDE: u32 = 16384;

/// A CF_DIB (BITMAPINFOHEADER and pixels) as PNG. 24- and 32-bit
/// uncompressed or bitfield bitmaps, top-down or bottom-up, are read.
pub fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |i: usize| dib.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |i: usize| dib.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let header = u32_at(0)? as usize;
    let width = u32_at(4)? as i32;
    let height = u32_at(8)? as i32;
    let bpp = u16_at(14)?;
    let compression = u32_at(16)?;
    let colors_used = u32_at(32)?;
    if header < 40 || width <= 0 || height == 0 || !matches!(bpp, 24 | 32) {
        return None;
    }
    let (w, h) = (width as u32, height.unsigned_abs());
    if w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    // BI_RGB (0), or BI_BITFIELDS (3) with three masks after a 40-byte
    // header; only the usual BGR order is read.
    let masks = match compression {
        0 => 0,
        3 if header == 40 => 12,
        3 => 0,
        _ => return None,
    };
    let start = header + masks + colors_used as usize * 4;
    let row = (w as usize * bpp as usize / 8).div_ceil(4) * 4;
    let pixels = dib.get(start..start.checked_add(row.checked_mul(h as usize)?)?)?;
    let bottom_up = height > 0;
    let step = bpp as usize / 8;

    // 32-bit bitmaps on the clipboard usually have a zero alpha byte; take
    // the alpha only when some pixel has one.
    let has_alpha = bpp == 32 && pixels.chunks(4).any(|p| p[3] != 0);
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h as usize {
        let src = if bottom_up { h as usize - 1 - y } else { y };
        let line = &pixels[src * row..src * row + w as usize * step];
        for p in line.chunks(step) {
            let a = if has_alpha { p[3] } else { 255 };
            rgba.extend_from_slice(&[p[2], p[1], p[0], a]);
        }
    }
    let pixbuf = Pixbuf::from_bytes(&glib::Bytes::from_owned(rgba), Colorspace::Rgb, true, 8, w as i32, h as i32, w as i32 * 4);
    pixbuf.save_to_bufferv("png", &[]).ok()
}

/// A PNG (or any picture gdk-pixbuf reads) as a 24-bit bottom-up CF_DIB.
pub fn png_to_dib(png: &[u8]) -> Option<Vec<u8>> {
    let loader = PixbufLoader::new();
    loader.write(png).ok()?;
    loader.close().ok()?;
    let pixbuf = loader.pixbuf()?;
    let (w, h) = (pixbuf.width() as u32, pixbuf.height() as u32);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let channels = pixbuf.n_channels() as usize;
    let stride = pixbuf.rowstride() as usize;
    let bytes = pixbuf.read_pixel_bytes();
    let row = (w as usize * 3).div_ceil(4) * 4;
    let mut dib = Vec::with_capacity(40 + row * h as usize);
    dib.extend(40u32.to_le_bytes());
    dib.extend((w as i32).to_le_bytes());
    dib.extend((h as i32).to_le_bytes());
    dib.extend(1u16.to_le_bytes());
    dib.extend(24u16.to_le_bytes());
    dib.extend(0u32.to_le_bytes());
    dib.extend(((row * h as usize) as u32).to_le_bytes());
    dib.extend([0u8; 16]);
    for y in (0..h as usize).rev() {
        let line = &bytes[y * stride..];
        for x in 0..w as usize {
            let p = &line[x * channels..x * channels + channels];
            // Transparent parts go on white, as Windows shows them.
            let a = if channels == 4 { p[3] as u32 } else { 255 };
            let over = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
            dib.extend_from_slice(&[over(p[2]), over(p[1]), over(p[0])]);
        }
        dib.resize(dib.len() + row - w as usize * 3, 0);
    }
    Some(dib)
}

/// Copies `bytes` into a malloc'd buffer for C, setting `out_len`.
fn to_c(bytes: Option<Vec<u8>>, out_len: *mut usize) -> *mut u8 {
    let Some(bytes) = bytes else { return std::ptr::null_mut() };
    unsafe {
        let p = libc::malloc(bytes.len().max(1)) as *mut u8;
        if p.is_null() {
            return p;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        *out_len = bytes.len();
        p
    }
}

/// For native/session.c.
///
/// # Safety
/// `dib` must point to `len` readable bytes and `out_len` be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pr_dib_to_png(dib: *const u8, len: usize, out_len: *mut usize) -> *mut u8 {
    if dib.is_null() {
        return std::ptr::null_mut();
    }
    to_c(dib_to_png(unsafe { std::slice::from_raw_parts(dib, len) }), out_len)
}

/// For native/session.c.
///
/// # Safety
/// `png` must point to `len` readable bytes and `out_len` be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pr_png_to_dib(png: *const u8, len: usize, out_len: *mut usize) -> *mut u8 {
    if png.is_null() {
        return std::ptr::null_mut();
    }
    to_c(png_to_dib(unsafe { std::slice::from_raw_parts(png, len) }), out_len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
    }

    /// A 40-byte BITMAPINFOHEADER for a w×h picture.
    fn header(w: i32, h: i32, bpp: u16, compression: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(40u32.to_le_bytes());
        v.extend(w.to_le_bytes());
        v.extend(h.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(bpp.to_le_bytes());
        v.extend(compression.to_le_bytes());
        v.extend([0u8; 20]);
        v
    }

    /// Pixel (x, y), counted from the top, of a 24-bit bottom-up DIB, as RGB.
    fn dib24_pixel(dib: &[u8], x: usize, y: usize) -> (u8, u8, u8) {
        let (w, h) = (u32_at(dib, 4) as usize, u32_at(dib, 8) as usize);
        let row = (w * 3).div_ceil(4) * 4;
        let p = 40 + (h - 1 - y) * row + x * 3;
        (dib[p + 2], dib[p + 1], dib[p])
    }

    #[test]
    fn converts_windows_bitmaps_and_back() {
        // 3×2, top row red, green, blue; bottom row white, black, grey.
        // 32-bit BI_RGB with the fourth byte zero, as Windows writes it.
        let top = [(255, 0, 0), (0, 255, 0), (0, 0, 255)];
        let bottom = [(255, 255, 255), (0, 0, 0), (128, 128, 128)];
        let mut dib = header(3, 2, 32, 0);
        for row in [bottom, top] {
            for (r, g, b) in row {
                dib.extend([b, g, r, 0]);
            }
        }
        let png = dib_to_png(&dib).expect("DIB to PNG");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");

        let back = png_to_dib(&png).expect("PNG to DIB");
        assert_eq!((u32_at(&back, 0), u32_at(&back, 4), u32_at(&back, 8)), (40, 3, 2));
        assert_eq!(u16::from_le_bytes([back[14], back[15]]), 24);
        for (x, c) in top.iter().enumerate() {
            assert_eq!(dib24_pixel(&back, x, 0), *c, "top {x}");
        }
        for (x, c) in bottom.iter().enumerate() {
            assert_eq!(dib24_pixel(&back, x, 1), *c, "bottom {x}");
        }
    }

    #[test]
    fn reads_top_down_and_24_bit_bitmaps() {
        // 2×2 24-bit, top-down (negative height), rows padded to 8 bytes.
        let mut dib = header(2, -2, 24, 0);
        dib.extend([0, 0, 255, 0, 255, 0, 0, 0]); // red, green
        dib.extend([255, 0, 0, 255, 255, 255, 0, 0]); // blue, white
        let back = png_to_dib(&dib_to_png(&dib).unwrap()).unwrap();
        assert_eq!(dib24_pixel(&back, 0, 0), (255, 0, 0));
        assert_eq!(dib24_pixel(&back, 1, 0), (0, 255, 0));
        assert_eq!(dib24_pixel(&back, 0, 1), (0, 0, 255));
        assert_eq!(dib24_pixel(&back, 1, 1), (255, 255, 255));
    }

    #[test]
    fn refuses_broken_bitmaps() {
        assert!(dib_to_png(&header(100, 100, 32, 0)).is_none()); // no pixels
        assert!(dib_to_png(&header(70000, 1, 32, 0)).is_none()); // too wide
        assert!(dib_to_png(&header(2, 2, 8, 0)).is_none()); // palette
        assert!(dib_to_png(&[1, 2, 3]).is_none());
        assert!(png_to_dib(&[1, 2, 3]).is_none());
    }
}
