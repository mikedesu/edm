//! The spectrum as a row of bars standing on a glossy floor.

use super::{Effect, Scene};
use crate::canvas::{Canvas, Gradient, Rgb, mix, scale};

/// The colour of a bar by height: cool at the foot, hot at the top.
pub(super) const HEAT: Gradient = Gradient(&[
    (0.0, [0.10, 0.25, 1.00]),
    (0.35, [0.65, 0.20, 1.00]),
    (0.60, [1.00, 0.20, 0.55]),
    (0.82, [1.00, 0.60, 0.15]),
    (1.0, [1.00, 0.95, 0.55]),
]);

/// The sky behind the bars, at the top and down at the floor.
pub(super) const SKY_TOP: Rgb = [0.015, 0.010, 0.040];
pub(super) const SKY_LOW: Rgb = [0.060, 0.020, 0.120];

/// The glow the bass lights along the floor.
pub(super) const GLOW: Rgb = [0.35, 0.08, 0.55];

/// The marker that hangs where a bar last peaked.
const MARKER: Rgb = [0.95, 0.95, 1.00];

/// How far down the picture the floor is, as a share of its height.
const FLOOR: f32 = 0.78;

/// About how many bars there are across the picture, and the gap between two, in pixels.
const BARS: f32 = 90.0;
const GAP: usize = 1;

/// How bright the floor shows what stands on it.
const GLOSS: f32 = 0.30;

pub struct Bars;

impl Effect for Bars {
    fn name(&self) -> &'static str {
        "bars"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        let sound = scene.sound;
        // Rows above the floor, where the bars stand, and rows below it, which mirror them.
        let floor = ((height as f32 * FLOOR) as usize).clamp(1, height);
        let depth = height - floor;

        for y in 0..height {
            let colour = if y < floor {
                let down = y as f32 / floor as f32;
                let near = (floor - y) as f32 / (height as f32 * 0.16);
                let glow = sound.bass * (-near).exp();
                let sky = mix(SKY_TOP, SKY_LOW, down);
                [0, 1, 2].map(|part| sky[part] + GLOW[part] * glow)
            } else {
                let down = (y - floor) as f32 / depth as f32;
                scale(SKY_LOW, 0.5 * (1.0 - down))
            };
            canvas.pixels_mut()[y * width..(y + 1) * width].fill(colour);
        }

        let pitch = ((width as f32 / BARS).round() as usize).max(GAP + 1);
        let count = ((width + GAP) / pitch).max(1);
        let margin = (width + GAP).saturating_sub(count * pitch) / 2;
        let lit = 0.85 + 0.35 * sound.beat;
        for bar in 0..count {
            let point = bar as f32 / (count - 1).max(1) as f32;
            let top = sound.band_at(point) * floor as f32;
            let marker = (sound.peak_at(point) * floor as f32) as usize;
            let columns = margin + bar * pitch..(margin + (bar + 1) * pitch - GAP).min(width);

            // `rise` counts rows up from the floor.
            for rise in 0..floor {
                // The topmost row of a bar is lit by how much of it the bar covers.
                let cover = (top - rise as f32).clamp(0.0, 1.0);
                if cover == 0.0 && rise != marker {
                    continue;
                }
                let colour = scale(HEAT.at((rise as f32 + 0.5) / floor as f32), lit);
                let y = floor - 1 - rise;
                for x in columns.clone() {
                    let pixel = &mut canvas.pixels_mut()[y * width + x];
                    *pixel = mix(*pixel, colour, cover);
                    if rise == marker && marker > 0 {
                        *pixel = MARKER;
                    }
                }
                // The floor mirrors the foot of the bar, fainter the deeper it goes.
                if rise < depth && cover > 0.0 {
                    let fade = 1.0 - rise as f32 / depth as f32;
                    let gloss = scale(colour, GLOSS * fade * fade * cover);
                    for x in columns.clone() {
                        canvas.add(x as i32, (floor + rise) as i32, gloss);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::testing::{busy_sound, run};

    #[test]
    fn a_louder_band_makes_a_taller_bar() {
        let mut sound = busy_sound();
        sound.bands.fill(0.2);
        sound.peaks.fill(0.0);
        let last = sound.bands.len() - 1;
        sound.bands[last] = 0.9;

        let mut canvas = Canvas::new(200, 100);
        let scene = Scene {
            dt: 1.0 / 60.0,
            sound: &sound,
            pixel_aspect: 0.75,
        };
        Bars.draw(&mut canvas, &scene);
        // Half way up the bars' part of the picture, only the loud band on the right reaches.
        let row = &canvas.pixels()[39 * 200..40 * 200];
        let bright = |pixel: &Rgb| pixel.iter().sum::<f32>() > 1.0;
        assert!(!row[..150].iter().any(bright));
        assert!(row[190..].iter().any(bright));
    }

    #[test]
    fn the_whole_picture_is_repainted_every_time() {
        let mut bars = Bars;
        let first = run(&mut bars, 64, 32, 1);
        let later = run(&mut bars, 64, 32, 5);
        assert_eq!(first.pixels(), later.pixels());
    }
}
