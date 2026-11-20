//! The waveform as a glowing trace, the way an oscilloscope draws it.

use super::{Effect, Scene, keep};
use crate::analysis::WAVE_LEN;
use crate::canvas::{Canvas, Rgb, hsv, scale};

/// Samples of the waveform drawn across the picture. The rest is room to choose where the
/// trace starts.
const SPAN: usize = WAVE_LEN / 2;

/// The trace is lined up with the one before by comparing every so many samples of each.
const THIN: usize = 4;

/// Seconds the trace takes to fade most of the way, as the glow of a screen does.
const AFTERGLOW: f32 = 0.07;

/// How far the trace swings from the middle at full scale, as a share of the height. Music
/// seldom comes near full scale, so this is more than fits, and the loudest peaks go off the
/// picture.
const SWING: f32 = 0.75;

/// Turns of the colour wheel the trace goes through each second.
const DRIFT: f32 = 0.04;

pub struct Scope {
    hue: f32,
    /// The stretch of sound drawn last time, thinned out, for the next to line up with.
    last: Vec<f32>,
    /// Room to work in while the glow spreads.
    spread: Vec<Rgb>,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            hue: 0.52,
            last: Vec::new(),
            spread: Vec::new(),
        }
    }
}

impl Scope {
    /// Where in the waveform the trace should start, so that it lies as nearly as it can over
    /// the one before. A trace that started anywhere would jump about. This one stands still
    /// while the sound repeats, and changes shape smoothly while it does not.
    fn start(&self, wave: &dyn Fn(usize) -> f32) -> usize {
        // How far a trace from `start` would be from the last one: the sum of the squares of
        // the gaps between them. For a sound that repeats, this is nothing where they meet.
        let gap = |start: usize| -> f32 {
            self.last
                .iter()
                .enumerate()
                .map(|(index, before)| (wave(start + index * THIN) - before).powi(2))
                .sum()
        };
        let mut best = (0, f32::INFINITY);
        for start in 0..WAVE_LEN - SPAN {
            let gap = gap(start);
            if gap < best.1 {
                best = (start, gap);
            }
        }
        best.0
    }

    /// Fade what is on the canvas and let it bleed a little up and down, which leaves a soft
    /// glow about the trace.
    fn glow(&mut self, canvas: &mut Canvas, kept: f32) {
        let (width, height) = (canvas.width(), canvas.height());
        self.spread.clear();
        self.spread.extend_from_slice(canvas.pixels());
        let before = &self.spread;
        for (index, pixel) in canvas.pixels_mut().iter_mut().enumerate() {
            let above = if index >= width {
                before[index - width]
            } else {
                before[index]
            };
            let below = if index + width < width * height {
                before[index + width]
            } else {
                before[index]
            };
            let here = before[index];
            *pixel = [0, 1, 2]
                .map(|part| (above[part] * 0.25 + here[part] * 0.5 + below[part] * 0.25) * kept);
        }
    }
}

impl Effect for Scope {
    fn name(&self) -> &'static str {
        "scope"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        self.glow(canvas, keep(scene.dt, AFTERGLOW));
        self.hue += scene.dt * DRIFT;
        if width < 2 || height < 2 {
            return;
        }
        let sound = scene.sound;

        let both = |index: usize| sound.left[index] + sound.right[index];
        let start = self.start(&both);
        self.last.clear();
        self.last
            .extend((0..SPAN / THIN).map(|index| both(start + index * THIN)));

        let middle = (height - 1) as f32 / 2.0;
        let swing = height as f32 * SWING;
        let brightness = 1.0 + 0.8 * sound.beat;
        // The two channels are drawn in opposite colours. Where they agree the colours add up
        // to white, and where the sound is wide they come apart.
        for (channel, turn) in [(&sound.left, 0.0), (&sound.right, 0.5)] {
            let colour = hsv(self.hue + turn, 0.75, brightness);
            let point = |x: usize| {
                let position = start as f32 + x as f32 * (SPAN - 1) as f32 / (width - 1) as f32;
                let before = position as usize;
                let share = position - before as f32;
                let value = channel[before] * (1.0 - share) + channel[before + 1] * share;
                (x as f32, middle - value * swing)
            };
            for x in 1..width {
                let (from, to) = (point(x - 1), point(x));
                // A beam that moves fast lights the screen less, so a steep stroke is fainter.
                let length = (to.1 - from.1).hypot(1.0);
                canvas.line(from, to, scale(colour, 1.0 / length.sqrt()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::testing::{busy_sound, light, run};

    #[test]
    fn the_trace_fades_when_the_sound_stops() {
        let mut scope = Scope::default();
        let mut canvas = run(&mut scope, 100, 50, 10);
        let lit = light(&canvas);

        let mut silence = busy_sound();
        silence.left.fill(0.0);
        silence.right.fill(0.0);
        silence.beat = 0.0;
        for _ in 0..60 {
            let scene = Scene {
                dt: 1.0 / 60.0,
                sound: &silence,
                pixel_aspect: 0.75,
            };
            scope.draw(&mut canvas, &scene);
        }
        // What is left is a flat line across the middle, with its glow.
        let rows: Vec<f32> = canvas
            .pixels()
            .chunks(100)
            .map(|row| row.iter().flatten().sum())
            .collect();
        assert!(light(&canvas) < lit);
        let middle: f32 = rows[19..31].iter().sum();
        assert!(middle > 0.97 * light(&canvas), "{rows:?}");
        assert!(rows[24] > rows[21] && rows[25] > rows[28], "{rows:?}");
    }

    #[test]
    fn a_wave_that_repeats_gives_a_picture_that_stands_still() {
        let mut sound = busy_sound();
        let mut scope = Scope::default();
        let mut pictures = Vec::new();
        for shift in [0.0f32, 1.7, 4.1] {
            // The same wave, caught at different moments.
            let wave: Vec<f32> = (0..WAVE_LEN)
                .map(|n| (n as f32 * 0.02 + shift).sin() * 0.8)
                .collect();
            sound.left = wave.clone();
            sound.right = wave;
            // Each picture is drawn on a clean canvas, to compare the traces alone.
            let mut canvas = Canvas::new(100, 50);
            let scene = Scene {
                dt: 0.0,
                sound: &sound,
                pixel_aspect: 0.75,
            };
            scope.draw(&mut canvas, &scene);
            pictures.push(canvas);
        }
        // The first trace starts anywhere. The later ones line up with the one before, to
        // within half a sample: two pictures that did not line up would differ by all of the
        // light in both.
        let difference: f32 = pictures[1]
            .pixels()
            .iter()
            .flatten()
            .zip(pictures[2].pixels().iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(
            difference < 0.5 * light(&pictures[1]),
            "the pictures differ by {difference} of {}",
            light(&pictures[1])
        );
    }

    #[test]
    fn the_glow_spreads_light_without_making_any() {
        let mut scope = Scope::default();
        let mut canvas = Canvas::new(3, 5);
        canvas.add(1, 2, [1.0, 0.0, 0.0]);
        scope.glow(&mut canvas, 1.0);
        let column: Vec<f32> = (0..5).map(|y| canvas.pixels()[y * 3 + 1][0]).collect();
        assert_eq!(column, [0.0, 0.25, 0.5, 0.25, 0.0]);
        assert_eq!(light(&canvas), 1.0);
    }
}
