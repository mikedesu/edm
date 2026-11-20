//! Fireworks. Each beat sets off a burst of sparks somewhere about the middle of the picture,
//! bigger and faster the stronger the beat. The sparks fly out as from a ball, slow down in
//! the air, sink a little and burn out, leaving short trails. Between the beats the treble
//! scatters glitter over the sky.

use std::f32::consts::TAU;

use super::{Effect, Random, Scene, keep};
use crate::canvas::{Canvas, Rgb, hsv, mix, scale};

/// Sparks in a burst for every hundred pixels of the picture's width: from the weakest beat
/// that counts, and what a full beat adds. And the most sparks there can be at once.
const SPARKS: f32 = 30.0;
const SPARKS_BEAT: f32 = 100.0;
const MOST: usize = 8000;

/// How fast the fastest spark of a burst starts out, in heights of the picture each second:
/// from the weakest beat, and what a full beat adds.
const SPEED: f32 = 0.55;
const SPEED_BEAT: f32 = 0.75;

/// Seconds in which the air takes most of a spark's speed, and how fast sparks gain speed
/// downward, in heights of the picture each second, each second.
const SLOWS: f32 = 0.45;
const SINKS: f32 = 0.22;

/// How long a spark burns, in seconds: the shortest and the longest.
const BURNS: (f32, f32) = (0.9, 2.0);

/// How far from the middle a burst can go off, as shares of the picture's width and height.
const ABOUT: (f32, f32) = (0.30, 0.22);

/// Seconds the trail of a spark takes to fade most of the way.
const TRAIL: f32 = 0.28;

/// How bright the streak of a spark is drawn at the start, how bright the glow round its
/// head, and how much of its light the flicker of a spark near its end takes away at most.
const LIGHT: f32 = 0.8;
const HEAD: f32 = 0.3;
const FLICKER: f32 = 0.6;

/// How far round the colour wheel one burst is from the next, in turns. Near the golden
/// section, so that no two bursts in a row are alike and none comes round again soon.
const NEXT_HUE: f32 = 0.382;

/// The share of the sparks of a burst that are white hot rather than coloured.
const WHITE: f32 = 0.18;

/// The flash where a burst goes off: how bright it is in the middle for a full beat, and how
/// big, as a share of the picture's height.
const FLASH: f32 = 1.0;
const FLASH_SIZE: f32 = 0.05;

/// Specks of glitter full treble scatters each second for every hundred pixels of width,
/// how bright one is, and how long it lasts in seconds.
const GLITTER: f32 = 45.0;
const GLITTER_LIGHT: f32 = 0.55;
const GLITTER_LASTS: f32 = 0.35;

struct Spark {
    /// Where it is, in pixels.
    x: f32,
    y: f32,
    /// How fast it moves, in pixels each second: to the right, and downward.
    across: f32,
    down: f32,
    /// How much of its burning is left, from 1 down to nothing, and the share it loses each
    /// second.
    left: f32,
    burning: f32,
    colour: Rgb,
}

pub struct Burst {
    sparks: Vec<Spark>,
    /// The count of beats when the last picture was drawn.
    beats: Option<u64>,
    /// The hue of the next burst, in turns of the colour wheel.
    hue: f32,
    /// Specks of glitter owed so far: less than one.
    owed: f32,
    random: Random,
}

impl Default for Burst {
    fn default() -> Self {
        Self {
            sparks: Vec::new(),
            beats: None,
            hue: 0.08,
            owed: 0.0,
            random: Random::new(),
        }
    }
}

impl Burst {
    /// Set off a burst for a beat of this strength, in a picture of this size.
    fn set_off(&mut self, canvas: &mut Canvas, strength: f32, aspect: f32) {
        let (wide, tall) = (canvas.width() as f32, canvas.height() as f32);
        let middle = (
            (wide - 1.0) / 2.0 + self.random.between(-ABOUT.0, ABOUT.0) * wide,
            (tall - 1.0) / 2.0 + self.random.between(-ABOUT.1, ABOUT.1) * tall,
        );
        let colour = hsv(self.hue, 0.8, 1.0);
        self.hue = (self.hue + NEXT_HUE).rem_euclid(1.0);

        let count = ((SPARKS + SPARKS_BEAT * strength) * wide / 100.0) as usize;
        let fastest = (SPEED + SPEED_BEAT * strength) * tall;
        for _ in 0..count.min(MOST.saturating_sub(self.sparks.len())) {
            // A spark flies off in any direction from a ball. Seen from the side, the ones
            // that fly toward the eye or away from it hardly move across the picture.
            let toward = self.random.between(-1.0, 1.0);
            let sideways = (1.0 - toward * toward).sqrt();
            let (sin, cos) = (self.random.roll() * TAU).sin_cos();
            let speed = fastest * sideways * self.random.between(0.85, 1.0);
            let white = self.random.roll() < WHITE;
            self.sparks.push(Spark {
                x: middle.0,
                y: middle.1,
                across: speed * cos / aspect,
                down: speed * sin,
                left: 1.0,
                burning: 1.0 / self.random.between(BURNS.0, BURNS.1),
                colour: if white {
                    mix(colour, [1.0, 0.95, 0.8], 0.8)
                } else {
                    colour
                },
            });
        }

        // The flash, as round on screen as the shape of a pixel lets it be.
        let size = (tall * FLASH_SIZE).max(1.0);
        let reach = (size * 2.5).ceil() as i32;
        let light = scale(mix(colour, [1.0; 3], 0.6), FLASH * strength);
        for y in -reach..=reach {
            for x in -reach..=reach {
                let off = (x as f32 * aspect).hypot(y as f32) / size;
                canvas.add(
                    middle.0.round() as i32 + x,
                    middle.1.round() as i32 + y,
                    scale(light, (-off * off).exp()),
                );
            }
        }
    }
}

impl Effect for Burst {
    fn name(&self) -> &'static str {
        "burst"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        let (sound, dt, aspect) = (scene.sound, scene.dt, scene.pixel_aspect);
        let (wide, tall) = (width as f32, height as f32);

        // What was drawn before fades, which leaves a trail behind everything that moves.
        let kept = keep(dt, TRAIL);
        for pixel in canvas.pixels_mut() {
            *pixel = scale(*pixel, kept);
        }

        if self.beats.is_some_and(|before| sound.beats > before) {
            self.set_off(canvas, sound.beat.clamp(0.0, 1.0), aspect);
        }
        self.beats = Some(sound.beats);

        // The sparks fly on. The air slows them and they sink.
        let slowed = keep(dt, SLOWS);
        let sinking = SINKS * tall * dt;
        for spark in &mut self.sparks {
            let from = (spark.x, spark.y);
            let before = (spark.across, spark.down);
            spark.across *= slowed;
            spark.down = spark.down * slowed + sinking;
            // It moves at the mean of its speeds before and after, which comes out the
            // same however many pictures the time is cut into.
            spark.x += (before.0 + spark.across) / 2.0 * dt;
            spark.y += (before.1 + spark.down) / 2.0 * dt;
            spark.left -= spark.burning * dt;
            if spark.left <= 0.0 {
                continue;
            }
            // A spark burns evenly for the first half of its time, then dims and flickers.
            let dimmed = (spark.left * 2.0).min(1.0);
            let flicker = 1.0 - FLICKER * (1.0 - dimmed) * self.random.roll();
            let colour = scale(spark.colour, LIGHT * dimmed * flicker);
            canvas.line(from, (spark.x, spark.y), colour);
            // A streak one pixel wide is thin in a terminal, so the head of the spark gets
            // a glow that reaches the pixels round it.
            let glow = scale(spark.colour, HEAD * dimmed * flicker);
            for (off_x, off_y) in [(-0.7, 0.0), (0.7, 0.0), (0.0, -0.7), (0.0, 0.7)] {
                canvas.splat(spark.x + off_x, spark.y + off_y, glow);
            }
        }
        self.sparks.retain(|spark| {
            spark.left > 0.0
                && spark.x > -wide * 0.2
                && spark.x < wide * 1.2
                && spark.y < tall * 1.2
        });

        // Glitter: specks of light anywhere in the picture, for the treble.
        self.owed += GLITTER * sound.treble * wide / 100.0 * dt;
        let glint = hsv(self.hue + 0.5, 0.35, GLITTER_LIGHT);
        while self.owed >= 1.0 {
            self.owed -= 1.0;
            if self.sparks.len() >= MOST {
                continue;
            }
            self.sparks.push(Spark {
                x: self.random.roll() * wide,
                y: self.random.roll() * tall,
                across: 0.0,
                down: 0.0,
                left: 1.0,
                burning: 1.0 / GLITTER_LASTS,
                colour: glint,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;
    use crate::effects::testing::{busy_sound, light};

    fn scene(sound: &Analysis, dt: f32) -> Scene<'_> {
        Scene {
            dt,
            sound,
            pixel_aspect: 0.75,
        }
    }

    /// A sound with nothing going on.
    fn quiet() -> Analysis {
        let mut sound = busy_sound();
        (sound.bass, sound.mid, sound.treble, sound.beat) = (0.0, 0.0, 0.0, 0.0);
        sound
    }

    /// A burst that has just been set off by a beat of some strength.
    fn set_off(strength: f32) -> (Burst, Canvas, Analysis) {
        let mut sound = quiet();
        let mut burst = Burst::default();
        let mut canvas = Canvas::new(200, 100);
        burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        (sound.beat, sound.beats) = (strength, sound.beats + 1);
        burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        (burst, canvas, sound)
    }

    #[test]
    fn nothing_happens_without_a_beat_or_treble() {
        let sound = quiet();
        let mut burst = Burst::default();
        let mut canvas = Canvas::new(200, 100);
        for _ in 0..60 {
            burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        assert!(burst.sparks.is_empty());
        assert_eq!(light(&canvas), 0.0);
    }

    #[test]
    fn a_beat_sets_off_a_burst_about_the_middle_and_a_stronger_one_a_bigger_burst() {
        let (weak, canvas, _) = set_off(0.2);
        let (strong, _, _) = set_off(1.0);
        assert!(weak.sparks.len() >= 60, "{} sparks", weak.sparks.len());
        assert!(strong.sparks.len() > 2 * weak.sparks.len());
        // They all start from one place, which is within reach of the middle.
        let (x, y) = (weak.sparks[0].x, weak.sparks[0].y);
        assert!((x - 99.5).abs() <= 0.30 * 200.0 + 5.0 && (y - 49.5).abs() <= 0.22 * 100.0 + 5.0);
        assert!(weak.sparks.iter().all(|spark| (spark.x - x).abs() < 6.0));
        // There is a flash there.
        let flash = canvas.pixels()[y.round() as usize * 200 + x.round() as usize];
        assert!(flash.iter().sum::<f32>() > 0.3, "{flash:?}");

        let speed = |burst: &Burst| {
            let fastest = burst.sparks.iter().map(|spark| spark.down.abs());
            fastest.fold(0.0f32, f32::max)
        };
        assert!(speed(&strong) > 1.3 * speed(&weak));
    }

    #[test]
    fn one_beat_is_one_burst_however_long_its_pulse_lasts() {
        let (mut burst, mut canvas, sound) = set_off(1.0);
        let thrown = burst.sparks.len();
        for _ in 0..5 {
            burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        assert_eq!(burst.sparks.len(), thrown);
    }

    #[test]
    fn sparks_fly_out_slow_down_and_burn_out() {
        let (mut burst, mut canvas, mut sound) = set_off(1.0);
        sound.beat = 0.0;
        let middle = (burst.sparks[0].x, burst.sparks[0].y);
        // How far the sparks are from where they started, at most, as it looks on screen.
        let spread = |burst: &Burst| {
            let far = burst
                .sparks
                .iter()
                .map(|spark| ((spark.x - middle.0) * 0.75).hypot(spark.y - middle.1));
            far.fold(0.0f32, f32::max)
        };
        let mut spreads = vec![spread(&burst)];
        for _ in 0..3 {
            for _ in 0..12 {
                burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
            }
            spreads.push(spread(&burst));
        }
        // They get further in the first fifth of a second than in the third.
        let steps: Vec<f32> = spreads.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert!(steps[0] > 10.0, "{spreads:?}");
        assert!(
            steps[0] > 1.3 * steps[1] && steps[1] > steps[2],
            "{spreads:?}"
        );

        for _ in 0..240 {
            burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        assert!(burst.sparks.is_empty(), "sparks that never burn out");
        let brightest = canvas
            .pixels()
            .iter()
            .flatten()
            .fold(0.0f32, |a, &b| a.max(b));
        assert!(brightest < 0.01, "the sky is still lit: {brightest}");
    }

    #[test]
    fn sparks_end_up_in_the_same_place_at_any_frame_rate() {
        let spread_after = |rate: usize| {
            let (mut burst, mut canvas, mut sound) = set_off(1.0);
            sound.beat = 0.0;
            let middle = burst.sparks[0].y;
            for _ in 0..rate / 2 {
                burst.draw(&mut canvas, &scene(&sound, 1.0 / rate as f32));
            }
            let lowest = burst.sparks.iter().map(|spark| spark.y - middle);
            lowest.fold(0.0f32, f32::max)
        };
        let (slow, fast) = (spread_after(30), spread_after(120));
        assert!(
            (slow / fast - 1.0).abs() < 0.12,
            "{slow} pixels at 30 a second, {fast} at 120"
        );
    }

    #[test]
    fn treble_scatters_glitter() {
        let mut sound = quiet();
        sound.treble = 1.0;
        let mut burst = Burst::default();
        let mut canvas = Canvas::new(200, 100);
        for _ in 0..60 {
            burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        // Ninety specks a second, each lasting a third of one.
        assert!(
            (15..50).contains(&burst.sparks.len()),
            "{} specks",
            burst.sparks.len()
        );
        assert!(light(&canvas) > 1.0);
        assert!(burst.sparks.iter().all(|speck| speck.across == 0.0));
    }

    #[test]
    fn no_two_bursts_in_a_row_have_the_same_colour() {
        let mut sound = quiet();
        let mut burst = Burst::default();
        let mut canvas = Canvas::new(200, 100);
        let mut hues = Vec::new();
        burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        for _ in 0..8 {
            hues.push(burst.hue);
            (sound.beat, sound.beats) = (1.0, sound.beats + 1);
            burst.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        for pair in hues.windows(2) {
            let apart = (pair[0] - pair[1]).abs();
            assert!(apart.min(1.0 - apart) > 0.2, "{hues:?}");
        }
    }
}
