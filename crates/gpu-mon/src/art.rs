//! The tray and window icons, drawn in code so there are no binary assets.
//!
//! The tray icon is a small live gauge: a bar that fills with GPU load, blue
//! when sampling is healthy, amber when degraded, red when the GPU or the
//! sampler is down. The tooltip carries the numbers.

/// Colour of the gauge bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Live,
    Degraded,
    Down,
}

const BG: [u8; 3] = [0x19, 0x19, 0x19];
const TRACK: [u8; 3] = [0x30, 0x30, 0x30];

fn tone_rgb(t: Tone) -> [u8; 3] {
    match t {
        Tone::Live => [0x33, 0x8c, 0xed],
        Tone::Degraded => [0xfb, 0xb3, 0x15],
        Tone::Down => [0xdc, 0x3c, 0x3d],
    }
}

/// Draws a `size`×`size` RGBA gauge: `load` is 0..=100 (ignored when `Down`,
/// which shows a full red bar).
pub fn gauge(size: u32, load: u32, tone: Tone) -> Vec<u8> {
    let s = size as f32;
    let radius = s * 0.2;
    // Bar area inside the rounded square.
    let (bx0, bx1) = (s * 0.3, s * 0.7);
    let (by0, by1) = (s * 0.16, s * 0.84);
    let share = if tone == Tone::Down {
        1.0
    } else {
        load.min(100) as f32 / 100.0
    };
    // At least a sliver, so an idle GPU still shows a live icon.
    let fill_top = by1 - (by1 - by0) * share.max(0.06);
    let fg = tone_rgb(tone);
    let mut px = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        for col in 0..size {
            let (fx, fy) = (col as f32 + 0.5, row as f32 + 0.5);
            let alpha = rounded_square_coverage(fx, fy, s, radius);
            let in_bar = fx >= bx0 && fx < bx1 && fy >= by0 && fy < by1;
            let rgb = if in_bar && fy >= fill_top {
                fg
            } else if in_bar {
                TRACK
            } else {
                BG
            };
            px.extend_from_slice(&rgb);
            px.push((alpha * 255.0).round() as u8);
        }
    }
    px
}

/// Anti-aliased coverage of a rounded square at a pixel centre.
fn rounded_square_coverage(px: f32, py: f32, side: f32, radius: f32) -> f32 {
    let near_x = px.clamp(radius, side - radius);
    let near_y = py.clamp(radius, side - radius);
    let dist = ((px - near_x).powi(2) + (py - near_y).powi(2)).sqrt();
    (radius - dist + 0.5).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(buf: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn size_and_corners() {
        let g = gauge(32, 50, Tone::Live);
        assert_eq!(g.len(), 32 * 32 * 4);
        assert_eq!(pixel(&g, 32, 0, 0)[3], 0, "corner should be transparent");
        assert_eq!(pixel(&g, 32, 16, 2)[3], 255);
    }

    #[test]
    fn bar_fills_with_load() {
        let low = gauge(32, 10, Tone::Live);
        let high = gauge(32, 90, Tone::Live);
        // A point a third of the way down the bar is lit only at high load.
        let p = |g: &[u8]| pixel(g, 32, 16, 12);
        assert_eq!(&p(&high)[..3], &tone_rgb(Tone::Live));
        assert_eq!(&p(&low)[..3], &TRACK);
    }

    #[test]
    fn down_is_full_red() {
        let g = gauge(32, 0, Tone::Down);
        assert_eq!(&pixel(&g, 32, 16, 8)[..3], &tone_rgb(Tone::Down));
    }
}
