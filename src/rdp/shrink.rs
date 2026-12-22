//! Shrinks a session's picture for the Overview. GTK's own filters either
//! skip pixels, which breaks up text, or blur; this averages exactly the
//! pixels that fall on each one shown.

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

/// The pixels a session's frames have. Asking for the same means GTK
/// needn't convert them, which would take longer than the shrinking.
const FORMAT: gdk::MemoryFormat = gdk::MemoryFormat::B8g8r8x8;

/// `texture` at `width` x `height`, which must be no larger than it is.
pub fn shrink(texture: &gdk::Texture, width: usize, height: usize) -> gdk::Texture {
    let mut downloader = gdk::TextureDownloader::new(texture);
    downloader.set_format(FORMAT);
    let (pixels, stride) = downloader.download_bytes();
    let from = (texture.width() as usize, texture.height() as usize);
    let small = average(&pixels, stride, from, (width, height));
    gdk::MemoryTexture::new(width as i32, height as i32, FORMAT, &glib::Bytes::from_owned(small), width * 4).upcast()
}

/// What each weight in a span adds up to: small enough that a sum of
/// weighted bytes fits 16 bits, which keeps `average` quick.
const WHOLE: u16 = 256;

/// For each of `to` pixels along one side, the first of the `from` pixels
/// it covers and how much of it each makes up, adding up to `WHOLE`.
fn spans(from: usize, to: usize) -> Vec<(usize, Vec<u16>)> {
    let step = from as f64 / to as f64;
    (0..to)
        .map(|i| {
            let (start, end) = (i as f64 * step, ((i + 1) as f64 * step).min(from as f64));
            let first = start as usize;
            let last = (end.ceil() as usize).clamp(first + 1, from);
            // Rounds the running total, not each weight, so none is lost.
            let upto = |p: usize| ((end.min(p as f64) - start).max(0.0) / (end - start) * WHOLE as f64).round() as u16;
            (first, (first..last).map(|p| upto(p + 1) - upto(p)).collect())
        })
        .collect()
}

/// Averages four-channel pixels, in rows `stride` bytes apart, from one size
/// to a smaller one: down the columns first, whole rows at a time, then
/// along what's left.
fn average(pixels: &[u8], stride: usize, (sw, sh): (usize, usize), (width, height): (usize, usize)) -> Vec<u8> {
    let columns = spans(sw, width);
    let mut out = Vec::with_capacity(width * height * 4);
    let mut sums = vec![0u16; sw * 4];
    for (top, weights) in spans(sh, height) {
        sums.fill(0);
        for (row, &weight) in pixels[top * stride..].chunks(stride).zip(&weights) {
            for (sum, &value) in sums.iter_mut().zip(row) {
                *sum += value as u16 * weight;
            }
        }
        for (left, weights) in &columns {
            let mut pixel = [0u32; 4];
            for (sum, &weight) in sums[left * 4..].chunks_exact(4).zip(weights) {
                for c in 0..4 {
                    pixel[c] += sum[c] as u32 * weight as u32;
                }
            }
            // Two weights to take out again, rounding to nearest.
            let whole = WHOLE as u32 * WHOLE as u32;
            out.extend(pixel.map(|v| ((v + whole / 2) / whole) as u8));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_every_pixel() {
        // Four pixels to one, then a side that doesn't divide evenly.
        let grey = |values: &[u8]| values.iter().flat_map(|&v| [v; 4]).collect::<Vec<u8>>();
        assert_eq!(average(&grey(&[0, 100, 200, 100]), 8, (2, 2), (1, 1)), grey(&[100]));
        assert_eq!(average(&grey(&[0, 90, 240]), 12, (3, 1), (2, 1)), grey(&[30, 190]));
    }

    #[test]
    fn skips_what_pads_a_row() {
        // One pixel wide and two high, with a pixel of padding.
        assert_eq!(average(&[10, 10, 10, 10, 99, 99, 99, 99, 30, 30, 30, 30], 8, (1, 2), (1, 1)), [20; 4]);
    }

    #[test]
    fn keeps_flat_colours_and_the_same_size() {
        assert!(average(&[255; 107 * 61 * 4], 107 * 4, (107, 61), (33, 19)).iter().all(|&v| v == 255));
        let same: Vec<u8> = (0..5 * 3 * 4).collect();
        assert_eq!(average(&same, 20, (5, 3), (5, 3)), same);
    }
}
