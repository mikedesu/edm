//! The spectrum bent into a circle. Bars stand all round a disc and point outward, the low
//! notes at the bottom and the high ones at the top, the same on both sides. The disc swells
//! with the bass and holds the waveform as a ring of its own. Everything drawn streams
//! outward as it fades, so the bars throw rays of their colour to the edge of the picture.

use std::f32::consts::TAU;

use super::{Effect, Scene, keep};
use crate::analysis::{Analysis, WAVE_LEN};
use crate::canvas::{Canvas, Rgb, hsv, mix, scale};

/// Bars up one side of the disc. The other side mirrors them.
const BARS: usize = 24;

/// The share of the room for a bar that is left empty between it and the next.
const GAP: f32 = 0.28;

/// The disc and the bars are measured in shares of the way from the middle of the picture to
/// its top. How big the disc is at rest, what full bass and a full beat add, and how long a
/// bar at full level is.
const DISC: f32 = 0.38;
const DISC_BASS: f32 = 0.05;
const DISC_BEAT: f32 = 0.04;
const BAR: f32 = 0.52;

/// How far round the colour wheel the bars go from the bottom of the disc to the top, how
/// many turns of the wheel they all drift each second, and how much dimmer the foot of a bar
/// is than its tip.
const HUES: f32 = 0.7;
const DRIFT: f32 = 0.04;
const FOOT: f32 = 0.5;

/// How fast the ring of bars turns, in turns each second: at rest, and what full middle
/// adds.
const SPIN: f32 = 0.01;
const SPIN_MID: f32 = 0.05;

/// The rays: how fast the picture streams outward, as a share of its size each second, at
/// rest and what a full beat adds, and the seconds a ray takes to fade most of the way.
const STREAM: f32 = 0.9;
const STREAM_BEAT: f32 = 1.5;
const RAY: f32 = 0.6;

/// How bright the bars are: at rest, and what a full beat adds.
const LIT: f32 = 0.85;
const LIT_BEAT: f32 = 0.4;

/// The waveform inside the disc: how far out its ring lies as a share of the disc, how far
/// the wave pushes it in and out as a share of that, and how thick its line is, in pixels.
const WAVE: f32 = 0.6;
const SWING: f32 = 0.45;
const LINE: f32 = 1.1;

/// How brightly the disc glows in its middle at full bass.
const GLOW: f32 = 0.4;

/// The colour of the marker that hangs where a bar last peaked, and of the edge of the disc.
const MARKER: Rgb = [0.95, 0.95, 1.00];

/// Where a pixel is, as seen from the middle of the picture.
#[derive(Clone, Copy)]
struct Place {
    /// How far out, as a share of the way to the top of the picture.
    out: f32,
    /// How far round from the bottom, in turns.
    round: f32,
}

#[derive(Default)]
pub struct Ring {
    /// The size and pixel shape the table below was worked out for.
    laid_out: (usize, usize, f32),
    places: Vec<Place>,
    /// The picture drawn last time.
    last: Option<Canvas>,
    /// How far the ring has turned, and how far the colours have drifted, both in turns.
    spun: f32,
    drifted: f32,
}

/// The level and the peak of each bar: those of the bands it stands for.
fn bars_of(sound: &Analysis) -> [(f32, f32); BARS] {
    let bands = sound.bands.len();
    std::array::from_fn(|bar| {
        let (from, to) = (
            bar * bands / BARS,
            ((bar + 1) * bands / BARS).max(bar * bands / BARS + 1),
        );
        let (from, to) = (from.min(bands), to.min(bands));
        let level = sound.bands[from..to].iter().sum::<f32>() / (to - from).max(1) as f32;
        let peak = sound.peaks[from..to]
            .iter()
            .fold(0.0f32, |most, &peak| most.max(peak));
        (level.clamp(0.0, 1.0), peak.clamp(0.0, 1.0))
    })
}

/// The wave at a point of the way up one side of the disc, from 0 at the bottom to 1 at the
/// top. Both sides show the same stretch of it, so that its ring closes.
pub(super) fn wave_at(sound: &Analysis, up: f32) -> f32 {
    let span = WAVE_LEN / 2;
    let position = up.clamp(0.0, 1.0) * (span - 1) as f32;
    let before = (position as usize).min(span - 2);
    let share = position - before as f32;
    let value = |channel: &[f32]| channel[before] * (1.0 - share) + channel[before + 1] * share;
    (value(&sound.left) + value(&sound.right)) / 2.0
}

impl Ring {
    /// Work out where each pixel is, as seen from the middle.
    fn lay_out(&mut self, width: usize, height: usize, aspect: f32) {
        self.laid_out = (width, height, aspect);
        let centre = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);
        let reach = (height as f32 / 2.0).max(1.0);
        self.places.clear();
        for y in 0..height {
            for x in 0..width {
                let (across, down) = ((x as f32 - centre.0) * aspect, y as f32 - centre.1);
                self.places.push(Place {
                    out: across.hypot(down) / reach,
                    round: (across.atan2(down) / TAU).rem_euclid(1.0),
                });
            }
        }
    }
}

impl Effect for Ring {
    fn name(&self) -> &'static str {
        "ring"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        if self.laid_out != (width, height, scene.pixel_aspect) {
            self.lay_out(width, height, scene.pixel_aspect);
        }
        let (sound, dt) = (scene.sound, scene.dt);
        let centre = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);
        // Pixels to the top of the picture, to turn shares of the way out into pixels.
        let reach = (height as f32 / 2.0).max(1.0);

        self.spun = (self.spun + dt * (SPIN + SPIN_MID * sound.mid)).rem_euclid(1.0);
        self.drifted = (self.drifted + dt * DRIFT).rem_euclid(1.0);
        let bars = bars_of(sound);
        let disc = DISC + DISC_BASS * sound.bass + DISC_BEAT * sound.beat;
        let lit = LIT + LIT_BEAT * sound.beat;
        let glow = hsv(self.drifted, 0.7, GLOW * sound.bass);

        // The rays: each pixel takes its light from a point nearer the middle, so what was
        // drawn before streams outward. With no picture of its own to go on, as when another
        // effect was showing, this one starts from what is there.
        let last = match self.last.take() {
            Some(last) if last.width() == width && last.height() == height => last,
            _ => canvas.clone(),
        };
        let stream = (dt * (STREAM + STREAM_BEAT * sound.beat)).exp();
        let kept = keep(dt, RAY);

        // First what streams outward: the rays, and the bars that feed them.
        let pixels = canvas.pixels_mut().iter_mut().zip(&self.places);
        for (index, (pixel, place)) in pixels.enumerate() {
            // Nothing streams out of the disc itself.
            if place.out < disc * stream {
                *pixel = [0.0; 3];
            } else {
                let (x, y) = ((index % width) as f32, (index / width) as f32);
                let from = (
                    centre.0 + (x - centre.0) / stream,
                    centre.1 + (y - centre.1) / stream,
                );
                *pixel = scale(last.sample(from.0, from.1), kept);
            }
            if place.out < disc {
                continue;
            }

            let (bar, within) = self.bar_at(place, reach);
            // A bar shorter than a pixel is let fade away to nothing with its length.
            let length = BAR * bars[bar].0;
            let whole = (length * reach).min(1.0);
            let cover =
                ((disc + length - place.out) * reach + 0.5).clamp(0.0, 1.0) * within * whole;
            if cover > 0.0 {
                let up = self.up(place);
                let along = ((place.out - disc) / BAR).clamp(0.0, 1.0);
                let bright = lit * (FOOT + (1.0 - FOOT) * along);
                let own = hsv(self.drifted + HUES * up, 0.85, bright);
                *pixel = mix(*pixel, own, cover);
            }
        }
        self.last = Some(canvas.clone());

        // Then what stays where it is: the disc with the ring of the waveform in it, and
        // the markers that hang where the bars last peaked.
        for (pixel, place) in canvas.pixels_mut().iter_mut().zip(&self.places) {
            if place.out < disc {
                let middle = 1.0 - place.out / disc;
                let wave = disc * WAVE * (1.0 + SWING * wave_at(sound, self.up(place)));
                let line = (1.0 - (place.out - wave).abs() * reach / LINE).max(0.0);
                let edge = (1.0 - (disc - place.out) * reach / LINE).max(0.0);
                let white = (line + edge * 0.6).min(1.0) * lit;
                *pixel = [0, 1, 2].map(|part| glow[part] * middle * middle + MARKER[part] * white);
            } else if place.out < disc + BAR + 2.0 / reach {
                let (bar, within) = self.bar_at(place, reach);
                let peak = bars[bar].1;
                // A pixel and a half thick.
                let off = (place.out - (disc + BAR * peak)).abs() * reach;
                let shown = (1.25 - off).clamp(0.0, 1.0) * within;
                if shown > 0.0 && peak > 0.02 {
                    *pixel = mix(*pixel, MARKER, shown);
                }
            }
        }
    }
}

impl Ring {
    /// How far up the side of the disc a pixel is: from 0 at the bottom of the ring of bars
    /// to 1 at its top, the same on both sides.
    fn up(&self, place: &Place) -> f32 {
        let turn = (place.round + self.spun).rem_euclid(1.0);
        1.0 - (2.0 * turn - 1.0).abs()
    }

    /// The bar a pixel is over, and how much of the pixel lies within the bar's two sides
    /// rather than in the gap beside it: from 0 to 1. `reach` is the pixels from the middle
    /// of the picture to its top.
    fn bar_at(&self, place: &Place, reach: f32) -> (usize, f32) {
        let place_in_bars = self.up(place) * BARS as f32;
        let bar = (place_in_bars as usize).min(BARS - 1);
        let across = place_in_bars - bar as f32;
        // How wide the room for a bar is here, in pixels.
        let room = TAU * place.out * reach / (2 * BARS) as f32;
        let side = (across.min(1.0 - across) - GAP / 2.0) * room;
        (bar, (side + 0.5).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::testing::busy_sound;

    fn scene(sound: &Analysis, dt: f32) -> Scene<'_> {
        Scene {
            dt,
            sound,
            pixel_aspect: 1.0,
        }
    }

    /// A sound with a flat wave that does nothing but hold its bands where they are.
    fn steady(bands: impl Fn(usize) -> f32) -> Analysis {
        let mut sound = busy_sound();
        for (band, level) in sound.bands.iter_mut().enumerate() {
            *level = bands(band);
        }
        sound.peaks.fill(0.0);
        sound.left.fill(0.0);
        sound.right.fill(0.0);
        (sound.bass, sound.mid, sound.treble, sound.beat) = (0.0, 0.0, 0.0, 0.0);
        sound
    }

    fn light_at(canvas: &Canvas, x: usize, y: usize) -> f32 {
        canvas.pixels()[y * canvas.width() + x].iter().sum()
    }

    /// The furthest lit pixel from the middle along a line from it: straight down, straight
    /// up, or to the right.
    fn reach_of(canvas: &Canvas, toward: (i32, i32)) -> usize {
        (0..100)
            .filter(|&step| {
                let (x, y) = (100 + toward.0 * step, 100 + toward.1 * step);
                (0..201).contains(&x)
                    && (0..201).contains(&y)
                    && light_at(canvas, x as usize, y as usize) > 0.3
            })
            .max()
            .unwrap_or(0) as usize
    }

    #[test]
    fn each_bar_takes_the_level_and_the_peak_of_its_bands() {
        let mut sound = steady(|band| if band < 8 { 0.5 } else { 0.0 });
        sound.peaks[5] = 0.9;
        let bars = bars_of(&sound);
        // Ninety-six bands in twenty-four bars: four to a bar. Band 5 is in the second.
        assert_eq!(bars[0], (0.5, 0.0));
        assert_eq!(bars[1], (0.5, 0.9));
        assert_eq!(bars[2], (0.0, 0.0));
        assert_eq!(bars[BARS - 1], (0.0, 0.0));
    }

    #[test]
    fn low_notes_stand_at_the_bottom_of_the_disc_and_high_ones_at_the_top() {
        let bands = busy_sound().bands.len();
        let low = steady(|band| if band < bands / 6 { 1.0 } else { 0.0 });
        let mut canvas = Canvas::new(201, 201);
        // No time passes, so the ring has not turned and there are no rays.
        Ring::default().draw(&mut canvas, &scene(&low, 0.0));
        // The disc reaches 38 pixels of the 100 to the edge, and a full bar 52 more. A
        // pixel either side of straight down is clear of the gap between two bars.
        let lit_below = (100..201).filter(|&y| light_at(&canvas, 102, y) > 0.3);
        let down = lit_below.max().map_or(0, |y| y - 100);
        assert!((86..=92).contains(&down), "the low bars reach {down}");
        let (up, right) = (reach_of(&canvas, (0, -1)), reach_of(&canvas, (1, 0)));
        assert!((36..=40).contains(&up), "the top is lit out to {up}");
        assert!((36..=40).contains(&right), "the side is lit out to {right}");
    }

    #[test]
    fn the_ring_is_the_same_on_both_sides() {
        let sound = steady(|band| band as f32 / 96.0);
        let mut canvas = Canvas::new(201, 201);
        Ring::default().draw(&mut canvas, &scene(&sound, 0.0));
        for y in (0..201).step_by(7) {
            for x in 0..100 {
                let (left, right) = (
                    canvas.pixels()[y * 201 + x],
                    canvas.pixels()[y * 201 + 200 - x],
                );
                assert!(
                    (0..3).all(|part| (left[part] - right[part]).abs() < 1e-3),
                    "{left:?} and {right:?} at {x}, {y}"
                );
            }
        }
    }

    #[test]
    fn the_disc_swells_with_the_bass() {
        let edge = |bass: f32| {
            let mut sound = steady(|_| 0.0);
            sound.bass = bass;
            let mut canvas = Canvas::new(201, 201);
            Ring::default().draw(&mut canvas, &scene(&sound, 0.0));
            reach_of(&canvas, (1, 0))
        };
        assert!(
            edge(1.0) >= edge(0.0) + 4,
            "{} and {}",
            edge(1.0),
            edge(0.0)
        );
    }

    #[test]
    fn the_waveform_is_a_ring_inside_the_disc() {
        let mut sound = steady(|_| 0.0);
        let mut canvas = Canvas::new(201, 201);
        Ring::default().draw(&mut canvas, &scene(&sound, 0.0));
        // A flat wave is a circle at 0.6 of the disc: 22.8 pixels out.
        let ring_at =
            |canvas: &Canvas| (5..34).find(|&step| light_at(canvas, 100 + step, 100) > 0.5);
        assert!(
            ring_at(&canvas).is_some_and(|out| (22..=23).contains(&out)),
            "{:?}",
            ring_at(&canvas)
        );
        // A wave pushes it out.
        sound.left.fill(0.8);
        sound.right.fill(0.8);
        Ring::default().draw(&mut canvas, &scene(&sound, 0.0));
        assert!(
            ring_at(&canvas).is_some_and(|out| out >= 29),
            "{:?}",
            ring_at(&canvas)
        );
    }

    #[test]
    fn what_was_drawn_streams_outward_and_fades() {
        let loud = steady(|_| 0.5);
        let mut ring = Ring::default();
        let mut canvas = Canvas::new(201, 201);
        ring.draw(&mut canvas, &scene(&loud, 0.0));
        // Half-length bars reach 64 pixels out. Beyond them it is dark.
        let beyond = |canvas: &Canvas| -> f32 {
            (70..100)
                .map(|step| light_at(canvas, 100 + step, 110))
                .sum()
        };
        assert_eq!(beyond(&canvas), 0.0);
        for _ in 0..20 {
            ring.draw(&mut canvas, &scene(&loud, 1.0 / 60.0));
        }
        let rays = beyond(&canvas);
        assert!(rays > 1.0, "no rays: {rays}");
        // When the bars are gone, the rays stream off and fade.
        let silence = steady(|_| 0.0);
        for _ in 0..180 {
            ring.draw(&mut canvas, &scene(&silence, 1.0 / 60.0));
        }
        assert!(
            beyond(&canvas) < 0.01 * rays,
            "{} left of {rays}",
            beyond(&canvas)
        );
    }
}
