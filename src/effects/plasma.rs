//! Plasma: waves of colour that run through each other. Each pixel adds up a handful of
//! waves, some straight and some spreading in rings from two wandering points, and the sum
//! picks its colour from a wheel. The bass sets how fast it all moves, the middle swells the
//! rings, and a beat kicks the wheel round.

use std::f32::consts::TAU;
use std::sync::LazyLock;

use super::{Effect, Scene};
use crate::canvas::{Canvas, Gradient, Rgb};

/// The wheel of colours. It ends as it begins, and has a dark stretch in it so that the
/// bright ones stand apart.
const WHEEL: Gradient = Gradient(&[
    (0.00, [0.02, 0.00, 0.08]),
    (0.15, [0.35, 0.02, 0.55]),
    (0.30, [0.95, 0.10, 0.55]),
    (0.45, [1.00, 0.55, 0.10]),
    (0.55, [1.00, 0.92, 0.45]),
    (0.70, [0.15, 0.80, 0.85]),
    (0.85, [0.05, 0.25, 0.80]),
    (1.00, [0.02, 0.00, 0.08]),
]);

/// Steps the wheel and a wave are worked out in ahead of time. Powers of two.
const SHADES: usize = 512;
const SINES: usize = 1024;

/// A whole wave, worked out once.
static SINE: LazyLock<Vec<f32>> = LazyLock::new(|| {
    (0..SINES)
        .map(|step| (step as f32 / SINES as f32 * TAU).sin())
        .collect()
});

/// The wheel, worked out once.
static SHADE: LazyLock<Vec<Rgb>> = LazyLock::new(|| {
    (0..SHADES)
        .map(|step| WHEEL.at(step as f32 / SHADES as f32))
        .collect()
});

/// The sine of an angle in radians, to the nearest of the steps worked out.
fn sine(angle: f32) -> f32 {
    // Cutting off the high bits wraps the angle round, below zero as well as above.
    SINE[(angle * (SINES as f32 / TAU)) as i32 as usize & (SINES - 1)]
}

/// How many waves fit in the height of the picture: the wave across, the wave down, the
/// slanted one, and the rings round each of the two points.
const WAVES: [f32; 5] = [1.05, 1.4, 0.85, 1.95, 1.5];

/// How fast each of them runs, in waves each second at rest. Below zero is the other way.
const RUNS: [f32; 5] = [0.14, -0.21, 0.11, -0.27, 0.17];

/// How strong each of them is. The second ring's is at rest, and full middle adds to it.
const STRENGTH: [f32; 5] = [1.0, 1.0, 0.8, 0.9, 0.3];
const RING_MID: f32 = 0.9;

/// How far the two points wander from the middle, as shares of the picture's height across
/// and down, and how many times a second each goes round its path.
const WANDER: [(f32, f32); 2] = [(0.55, 0.30), (0.60, 0.28)];
const ROUNDS: [(f32, f32); 2] = [(0.049, 0.068), (0.037, 0.059)];

/// How many times faster everything runs at full bass.
const RUN_BASS: f32 = 2.5;

/// Turns of the wheel from the lowest sum of waves to the highest.
const REACH: f32 = 1.5;

/// Turns of the wheel all colours drift each second, and how far a full beat kicks them.
const DRIFT: f32 = 0.03;
const KICK: f32 = 0.22;

/// How bright the picture is: at rest, and what full bass and a full beat add.
const LIT: f32 = 0.72;
const LIT_BASS: f32 = 0.18;
const LIT_BEAT: f32 = 0.25;

#[derive(Default)]
pub struct Plasma {
    /// How far each wave has run, in waves.
    run: [f32; 5],
    /// How far round its path each point has gone, in turns: across, and down.
    round: [(f32, f32); 2],
    /// How far the wheel has drifted, in turns.
    drift: f32,
    /// Room to work in: what the straight waves come to for each column and each row.
    columns: Vec<[f32; 3]>,
    rows: Vec<[f32; 3]>,
}

impl Effect for Plasma {
    fn name(&self) -> &'static str {
        "plasma"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        let (sound, aspect) = (scene.sound, scene.pixel_aspect);
        let tall = height as f32;
        let centre = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);

        // Everything that moves is kept as a share of a turn, so it never grows too big to
        // be exact.
        let passed = scene.dt * (1.0 + RUN_BASS * sound.bass);
        for (run, rate) in self.run.iter_mut().zip(RUNS) {
            *run = (*run + passed * rate).rem_euclid(1.0);
        }
        for (round, rate) in self.round.iter_mut().zip(ROUNDS) {
            round.0 = (round.0 + passed * rate.0).rem_euclid(1.0);
            round.1 = (round.1 + passed * rate.1).rem_euclid(1.0);
        }
        self.drift = (self.drift + scene.dt * DRIFT).rem_euclid(1.0);

        // Where the two points are, in pixels from the middle of the picture, measured as
        // they are on screen.
        let points: [(f32, f32); 2] = std::array::from_fn(|point| {
            let (round, wander) = (self.round[point], WANDER[point]);
            (
                wander.0 * tall * (round.0 * TAU).sin(),
                wander.1 * tall * (round.1 * TAU).cos(),
            )
        });

        // The straight waves change along one side of the picture only, or are the product
        // of two that do, so they are worked out once for each column and each row.
        let angle = |wave: usize, pixels: f32| (WAVES[wave] * pixels / tall + self.run[wave]) * TAU;
        self.columns.clear();
        self.columns.extend((0..width).map(|x| {
            let across = (x as f32 - centre.0) * aspect;
            let slant = angle(2, across);
            [
                STRENGTH[0] * sine(angle(0, across)),
                sine(slant),
                sine(slant + TAU / 4.0),
            ]
        }));
        self.rows.clear();
        self.rows.extend((0..height).map(|y| {
            let down = y as f32 - centre.1;
            let slant = WAVES[2] * down / tall * TAU;
            [
                STRENGTH[1] * sine(angle(1, down)),
                STRENGTH[2] * sine(slant),
                STRENGTH[2] * sine(slant + TAU / 4.0),
            ]
        }));

        let ring = [STRENGTH[3], STRENGTH[4] + RING_MID * sound.mid];
        let most = STRENGTH[0] + STRENGTH[1] + STRENGTH[2] + ring[0] + ring[1];
        // From the sum of the waves to a step on the wheel.
        let step = REACH / (2.0 * most) * SHADES as f32;
        let turned = (self.drift + KICK * sound.beat + 0.5 * REACH) * SHADES as f32;
        let lit = LIT + LIT_BASS * sound.bass + LIT_BEAT * sound.beat;
        // Rings are counted in waves to the pixel.
        let to_ring = [WAVES[3] / tall, WAVES[4] / tall];

        for y in 0..height {
            let down = y as f32 - centre.1;
            let row = self.rows[y];
            let pixels = &mut canvas.pixels_mut()[y * width..(y + 1) * width];
            for (x, (pixel, column)) in pixels.iter_mut().zip(&self.columns).enumerate() {
                let across = (x as f32 - centre.0) * aspect;
                let from = |point: usize| {
                    let (off_x, off_y) = (across - points[point].0, down - points[point].1);
                    (off_x * off_x + off_y * off_y).sqrt()
                };
                // The sine of a sum, from the sines and cosines of its two parts.
                let slanted = column[1] * row[2] + column[2] * row[1];
                let sum = column[0]
                    + row[0]
                    + slanted
                    + ring[0] * sine((from(0) * to_ring[0] + self.run[3]) * TAU)
                    + ring[1] * sine((from(1) * to_ring[1] + self.run[4]) * TAU);
                let shade = SHADE[(sum * step + turned) as i32 as usize & (SHADES - 1)];
                *pixel = shade.map(|part| part * lit);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;
    use crate::effects::testing::busy_sound;

    fn scene(sound: &Analysis, dt: f32) -> Scene<'_> {
        Scene {
            dt,
            sound,
            pixel_aspect: 0.75,
        }
    }

    fn quiet() -> Analysis {
        let mut sound = busy_sound();
        (sound.bass, sound.mid, sound.treble, sound.beat) = (0.0, 0.0, 0.0, 0.0);
        sound
    }

    /// The plasma after some seconds of a sound, drawn in steps of `dt`.
    fn after(sound: &Analysis, seconds: f32, dt: f32) -> Canvas {
        let mut plasma = Plasma::default();
        let mut canvas = Canvas::new(120, 60);
        for _ in 0..(seconds / dt).round() as usize {
            plasma.draw(&mut canvas, &scene(sound, dt));
        }
        canvas
    }

    /// How much two pictures differ: the mean gap between their pixels.
    fn gap(a: &Canvas, b: &Canvas) -> f32 {
        let total: f32 = (a.pixels().iter().flatten())
            .zip(b.pixels().iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .sum();
        total / (a.pixels().len() * 3) as f32
    }

    #[test]
    fn the_worked_out_sine_is_close_to_the_real_one() {
        for step in -4000..4000 {
            let angle = step as f32 * 0.01;
            assert!(
                (sine(angle) - angle.sin()).abs() < 0.007,
                "at {angle}: {} for {}",
                sine(angle),
                angle.sin()
            );
        }
    }

    #[test]
    fn the_wheel_of_colours_closes() {
        let (first, last) = (SHADE[0], SHADE[SHADES - 1]);
        assert!((0..3).all(|part| (first[part] - last[part]).abs() < 0.02));
        // And no step of it is a jump.
        for step in 0..SHADES {
            let (here, next) = (SHADE[step], SHADE[(step + 1) % SHADES]);
            assert!((0..3).all(|part| (here[part] - next[part]).abs() < 0.03));
        }
    }

    #[test]
    fn the_picture_is_smooth_and_uses_the_whole_wheel() {
        let canvas = after(&quiet(), 2.0, 1.0 / 60.0);
        let pixels = canvas.pixels();
        // No pixel is far from the one beside it.
        for y in 0..60 {
            for x in 0..119 {
                let (here, next) = (pixels[y * 120 + x], pixels[y * 120 + x + 1]);
                let apart = (0..3)
                    .map(|part| (here[part] - next[part]).abs())
                    .sum::<f32>();
                assert!(apart < 0.4, "a jump of {apart} at {x}, {y}");
            }
        }
        // There is red, green and blue in it, and dark as well as bright.
        for part in 0..3 {
            assert!(pixels.iter().any(|pixel| pixel[part] > 0.55));
        }
        assert!(pixels.iter().any(|pixel| pixel.iter().sum::<f32>() < 0.3));
    }

    #[test]
    fn the_same_time_gives_the_same_picture_at_any_frame_rate() {
        let sound = quiet();
        let (slow, fast) = (
            after(&sound, 2.0, 1.0 / 25.0),
            after(&sound, 2.0, 1.0 / 100.0),
        );
        assert!(
            gap(&slow, &fast) < 0.01,
            "they differ by {}",
            gap(&slow, &fast)
        );
    }

    #[test]
    fn it_moves_and_bass_makes_it_move_faster() {
        let mut loud = quiet();
        loud.bass = 1.0;
        let moved = |sound: &Analysis| {
            let mut plasma = Plasma::default();
            let mut canvas = Canvas::new(120, 60);
            plasma.draw(&mut canvas, &scene(sound, 1.0));
            let before = canvas.clone();
            plasma.draw(&mut canvas, &scene(sound, 0.05));
            gap(&before, &canvas)
        };
        let (at_rest, with_bass) = (moved(&quiet()), moved(&loud));
        assert!(at_rest > 0.005, "it stands still: {at_rest}");
        assert!(
            with_bass > 2.0 * at_rest,
            "{with_bass} with bass, {at_rest} without"
        );
    }

    #[test]
    fn a_beat_kicks_the_colours_round() {
        let mut beat = quiet();
        beat.beat = 1.0;
        let mut plasma = Plasma::default();
        let (mut calm, mut kicked) = (Canvas::new(120, 60), Canvas::new(120, 60));
        plasma.draw(&mut calm, &scene(&quiet(), 0.0));
        plasma.draw(&mut kicked, &scene(&beat, 0.0));
        assert!(gap(&calm, &kicked) > 0.15, "{}", gap(&calm, &kicked));
    }
}
