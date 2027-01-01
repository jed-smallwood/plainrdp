//! Lays a desktop out over several displays.
//!
//! The desktop here arranges monitors in logical pixels, which aren't as many
//! real ones on each. The computer gets real ones, with displays that touch and
//! don't overlap.

use crate::rdp::ipc::Display;

/// What servers take for one display.
const MIN_SIDE: f64 = 200.0;
const MAX_SIDE: f64 = 8192.0;
/// Largest side of the whole desktop: see `rdp/session.rs`.
const MAX_DESKTOP: i32 = 16384;
/// As many as RDP has.
const MAX_COUNT: usize = 16;

/// A monitor. The place and size are in logical pixels.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// What the desktop gets of it, in real pixels.
    pub pixels: (f64, f64),
    /// Real pixels in a logical one.
    pub scale: f64,
}

/// A part of the desktop, in pixels from its top left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Where each display goes, in the same order. The first is the primary one.
/// If they're too much for one desktop, only that is used.
pub fn arrange(screens: &[Screen]) -> Vec<Display> {
    let screens = &screens[..screens.len().min(MAX_COUNT)];
    let sharp: Vec<Display> = screens.iter().map(|s| display(s.pixels, s.scale)).collect();
    // Blurry on HiDPI, but there.
    let small = screens.iter().map(|s| display((s.width, s.height), 1.0)).collect();
    let once: Vec<Screen> = screens.iter().map(|s| Screen { scale: 1.0, ..*s }).collect();
    for (screens, displays) in [(screens, sharp.clone()), (&once, small)] {
        let placed = keep_places(screens, displays.clone()).unwrap_or_else(|| in_a_row(screens, displays));
        let (width, height) = size(&placed);
        if width <= MAX_DESKTOP as u32 && height <= MAX_DESKTOP as u32 {
            return placed;
        }
    }
    let mut first = sharp;
    first.truncate(1);
    first
}

/// One display, at the start.
pub fn display((width, height): (f64, f64), scale: f64) -> Display {
    let side = |v: f64| v.round().clamp(MIN_SIDE, MAX_SIDE) as u32;
    Display {
        x: 0,
        y: 0,
        // RDP wants it even.
        width: side(width) & !1,
        height: side(height),
        scale: (scale * 100.0).round().clamp(100.0, 500.0) as u32,
        primary: true,
    }
}

/// Places each beside one that it touches here. None if that doesn't work
/// out in pixels.
fn keep_places(screens: &[Screen], mut displays: Vec<Display>) -> Option<Vec<Display>> {
    let mut placed = vec![0];
    while placed.len() < displays.len() {
        let (new, x, y) = (0..displays.len()).filter(|i| !placed.contains(i)).find_map(|new| {
            placed.iter().find_map(|&old| {
                let (x, y) = beside((&screens[old], &displays[old]), (&screens[new], &displays[new]))?;
                Some((new, x, y))
            })
        })?;
        (displays[new].x, displays[new].y, displays[new].primary) = (x, y, false);
        if placed.iter().any(|&old| overlap(&displays[old], &displays[new])) {
            return None;
        }
        placed.push(new);
    }
    Some(displays)
}

/// Where a display goes that touches one which has its place.
fn beside((old_screen, old): (&Screen, &Display), (new_screen, new): (&Screen, &Display)) -> Option<(i32, i32)> {
    let near = |a: f64, b: f64| (a - b).abs() < 1.0;
    let meet = |a: f64, a_size: f64, b: f64, b_size: f64| a + 1.0 <= b + b_size && b + 1.0 <= a + a_size;
    // How far it sticks out is in its own pixels, and how far it's in, in the other's.
    let along = |by: f64| (by * if by < 0.0 { new_screen.scale } else { old_screen.scale }).round() as i32;
    let (o, n) = (old_screen, new_screen);
    if meet(o.y, o.height, n.y, n.height) {
        let y = old.y + along(n.y - o.y).clamp(1 - new.height as i32, old.height as i32 - 1);
        if near(n.x, o.x + o.width) {
            return Some((old.x + old.width as i32, y));
        }
        if near(n.x + n.width, o.x) {
            return Some((old.x - new.width as i32, y));
        }
    }
    if meet(o.x, o.width, n.x, n.width) {
        let x = old.x + along(n.x - o.x).clamp(1 - new.width as i32, old.width as i32 - 1);
        if near(n.y, o.y + o.height) {
            return Some((x, old.y + old.height as i32));
        }
        if near(n.y + n.height, o.y) {
            return Some((x, old.y - new.height as i32));
        }
    }
    None
}

fn overlap(a: &Display, b: &Display) -> bool {
    a.x < b.x + b.width as i32
        && b.x < a.x + a.width as i32
        && a.y < b.y + b.height as i32
        && b.y < a.y + a.height as i32
}

/// From left to right, with their tops in line.
fn in_a_row(screens: &[Screen], mut displays: Vec<Display>) -> Vec<Display> {
    let mut order: Vec<usize> = (0..displays.len()).collect();
    order.sort_by(|&a, &b| {
        let at = |i: usize| (screens[i].x, screens[i].y);
        at(a).partial_cmp(&at(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut x = 0;
    for i in order {
        displays[i].x = x;
        x += displays[i].width as i32;
    }
    let start = displays[0].x;
    for (i, d) in displays.iter_mut().enumerate() {
        d.x -= start;
        d.primary = i == 0;
    }
    displays
}

/// The size of the desktop that holds them all.
pub fn size(displays: &[Display]) -> (u32, u32) {
    let parts = parts(displays);
    (
        parts.iter().map(|p| p.x + p.width).max().unwrap_or(0),
        parts.iter().map(|p| p.y + p.height).max().unwrap_or(0),
    )
}

/// Which part of the desktop each shows.
pub fn parts(displays: &[Display]) -> Vec<Area> {
    let left = displays.iter().map(|d| d.x).min().unwrap_or(0);
    let top = displays.iter().map(|d| d.y).min().unwrap_or(0);
    let part = |d: &Display| Area {
        x: (d.x - left) as u32,
        y: (d.y - top) as u32,
        width: d.width,
        height: d.height,
    };
    displays.iter().map(part).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: f64, y: f64, width: f64, height: f64, scale: f64) -> Screen {
        Screen {
            x,
            y,
            width,
            height,
            pixels: (width * scale, height * scale),
            scale,
        }
    }

    /// Such as "1920x1080+0+0@100* 1280x720-1280+0@100".
    fn show(displays: &[Display]) -> String {
        let one = |d: &Display| {
            let primary = if d.primary { "*" } else { "" };
            format!("{}x{}{:+}{:+}@{}{primary}", d.width, d.height, d.x, d.y, d.scale)
        };
        displays.iter().map(one).collect::<Vec<_>>().join(" ")
    }

    fn arranged(screens: &[Screen]) -> String {
        show(&arrange(screens))
    }

    #[test]
    fn displays_that_are_alike_stay_where_they_are() {
        let middle = screen(0.0, 0.0, 1920.0, 1080.0, 1.0);
        let left = screen(-1280.0, 200.0, 1280.0, 720.0, 1.0);
        let above = screen(300.0, -900.0, 1440.0, 900.0, 1.0);
        assert_eq!(arranged(&[middle]), "1920x1080+0+0@100*");
        assert_eq!(
            arranged(&[middle, left, above]),
            "1920x1080+0+0@100* 1280x720-1280+200@100 1440x900+300-900@100"
        );
    }

    #[test]
    fn hidpi_beside_another_still_touches_it() {
        let laptop = screen(0.0, 0.0, 1440.0, 900.0, 2.0);
        let right = screen(1440.0, 100.0, 1920.0, 1080.0, 1.0);
        assert_eq!(arranged(&[laptop, right]), "2880x1800+0+0@200* 1920x1080+2880+200@100");
        // It sticks out above by its own 180 pixels.
        let higher = screen(1440.0, -180.0, 1920.0, 1080.0, 1.0);
        assert_eq!(arranged(&[laptop, higher]), "2880x1800+0+0@200* 1920x1080+2880-180@100");
        // The laptop below a display that is the primary one.
        let wide = screen(0.0, 0.0, 2560.0, 1440.0, 1.0);
        let below = screen(560.0, 1440.0, 1440.0, 900.0, 2.0);
        assert_eq!(arranged(&[wide, below]), "2560x1440+0+0@100* 2880x1800+560+1440@200");
    }

    #[test]
    fn a_display_beyond_another_finds_its_place() {
        let first = screen(0.0, 0.0, 1000.0, 1000.0, 1.0);
        let third = screen(2000.0, 0.0, 1000.0, 1000.0, 1.0);
        let second = screen(1000.0, 0.0, 1000.0, 1000.0, 2.0);
        assert_eq!(
            arranged(&[first, third, second]),
            "1000x1000+0+0@100* 1000x1000+3000+0@100 2000x2000+1000+0@200"
        );
    }

    #[test]
    fn what_would_overlap_goes_in_a_row() {
        // In real pixels, the HiDPI one reaches into the one below its neighbour.
        let first = screen(0.0, 0.0, 1000.0, 1000.0, 1.0);
        let right = screen(1000.0, 0.0, 1000.0, 1000.0, 2.0);
        let corner = screen(500.0, 1000.0, 1000.0, 1000.0, 1.0);
        let displays = arrange(&[first, right, corner]);
        assert_eq!(
            show(&displays),
            "1000x1000+0+0@100* 2000x2000+2000+0@200 1000x1000+1000+0@100"
        );
        // And so do ones that touch nowhere.
        let far = screen(5000.0, 0.0, 1000.0, 1000.0, 1.0);
        assert_eq!(arranged(&[first, far]), "1000x1000+0+0@100* 1000x1000+1000+0@100");
    }

    #[test]
    fn too_much_for_one_desktop_is_made_smaller() {
        let big = |x: f64| screen(x, 0.0, 3008.0, 1692.0, 2.0);
        let three = [big(0.0), big(3008.0), big(-3008.0)];
        assert_eq!(
            arranged(&three),
            "3008x1692+0+0@100* 3008x1692+3008+0@100 3008x1692-3008+0@100"
        );
        let many: Vec<Screen> = (0..7).map(|i| big(i as f64 * 3008.0)).collect();
        assert_eq!(arranged(&many), "6016x3384+0+0@200*");
    }

    #[test]
    fn each_display_shows_its_part() {
        let displays = arrange(&[
            screen(0.0, 0.0, 1920.0, 1080.0, 1.0),
            screen(-1280.0, -100.0, 1280.0, 720.0, 1.0),
        ]);
        assert_eq!(size(&displays), (3200, 1180));
        let area = |x, y, width, height| Area { x, y, width, height };
        assert_eq!(parts(&displays), [area(1280, 100, 1920, 1080), area(0, 0, 1280, 720)]);
    }

    #[test]
    fn odd_sizes_are_made_even() {
        let odd = Screen {
            pixels: (3023.0, 1890.0),
            ..screen(0.0, 0.0, 1512.0, 982.0, 2.0)
        };
        assert_eq!(arranged(&[odd]), "3022x1890+0+0@200*");
    }
}
