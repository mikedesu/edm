//! Visuals that move to music. Each one is written once against a [`Canvas`] and a [`Scene`],
//! and knows nothing of terminals or sound devices.

mod bars;
mod bars3d;
mod burst;
mod fall;
mod fire;
mod firewheel;
mod plasma;
mod ridges;
mod ring;
mod scope;
mod smoke;
mod tunnel;
mod view;
mod vortex;
mod whirlpool;

use crate::analysis::Analysis;
use crate::canvas::Canvas;

/// What an effect is told about the moment it is drawing.
pub struct Scene<'a> {
    /// Seconds since the last picture.
    pub dt: f32,
    /// What the sound is doing.
    pub sound: &'a Analysis,
    /// Width of one pixel over its height, as they come out on screen. Pixels of a terminal
    /// are seldom square, and an effect that draws a circle has to know.
    pub pixel_aspect: f32,
}

pub trait Effect {
    /// The name to pick the effect by.
    fn name(&self) -> &'static str;

    /// Draw the next picture. The canvas still holds the last one, unless its size changed:
    /// then it is black.
    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene);
}

/// Every effect, in the order they are stepped through.
pub fn all() -> Vec<Box<dyn Effect>> {
    vec![
        Box::new(bars::Bars),
        Box::new(vortex::Vortex::default()),
        Box::new(scope::Scope::default()),
        Box::new(fall::Fall::default()),
        Box::new(fire::Fire::default()),
        Box::new(smoke::Smoke::default()),
        Box::new(bars3d::Bars3d::default()),
        Box::new(whirlpool::Whirlpool::default()),
        Box::new(plasma::Plasma::default()),
        Box::new(tunnel::Tunnel::default()),
        Box::new(ridges::Ridges::default()),
        Box::new(burst::Burst::default()),
        Box::new(ring::Ring::default()),
        Box::new(firewheel::Firewheel::default()),
    ]
}

/// Share of its brightness that light keeps after `dt` seconds, when it takes `seconds` to
/// fade most of the way: to about a third.
fn keep(dt: f32, seconds: f32) -> f32 {
    (-dt / seconds).exp()
}

/// Numbers with no pattern to them, for sparks and the like. The run of them is the same
/// every time, so that a test sees the same picture twice.
struct Random(u32);

impl Random {
    fn new() -> Self {
        Self(0x2545_F491)
    }

    /// The next number, from 0 up to but not including 1.
    fn roll(&mut self) -> f32 {
        // Marsaglia's xorshift.
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1 << 24) as f32
    }

    /// The next number, from `low` up to `high`.
    fn between(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.roll()
    }
}

/// How far [`noise`] goes each way before it repeats. A power of two.
const NOISE_PERIOD: i32 = 1024;

/// The random number at the point of the grid with these whole coordinates, from 0 up to but
/// not including 1. It is the same again every [`NOISE_PERIOD`] in both directions.
fn speck(x: i32, y: i32) -> f32 {
    let (x, y) = (x & (NOISE_PERIOD - 1), y & (NOISE_PERIOD - 1));
    // Mix the bits of the two coordinates until nothing of their order is left.
    let mut bits = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
    bits ^= bits >> 15;
    bits = bits.wrapping_mul(0x2C1B_3C6D);
    bits ^= bits >> 12;
    bits = bits.wrapping_mul(0x297A_2D39);
    bits ^= bits >> 15;
    (bits >> 8) as f32 / (1 << 24) as f32
}

/// The noise at a place between two columns of the grid: `right_share` of the way from
/// column `left` to column `right`, and `y` down.
fn noise_between(left: i32, right: i32, right_share: f32, y: f32) -> f32 {
    let top = y.floor();
    // Eased shares, so that the blend has no kink where it passes a point of the grid.
    let ease = |share: f32| share * share * (3.0 - 2.0 * share);
    let (right_share, bottom_share) = (ease(right_share), ease(y - top));
    let top = top as i32;
    let upper = speck(left, top) + (speck(right, top) - speck(left, top)) * right_share;
    let lower = speck(left, top + 1) + (speck(right, top + 1) - speck(left, top + 1)) * right_share;
    upper + (lower - upper) * bottom_share
}

/// A number from 0 to 1 that changes smoothly from place to place and has no pattern to it.
/// There is one random number for every point with whole coordinates, and in between they
/// are blended. It repeats every [`NOISE_PERIOD`] in both directions, so a position that
/// keeps moving can be wrapped round at that distance without a jump.
fn noise(x: f32, y: f32) -> f32 {
    let left = x.floor();
    noise_between(left as i32, left as i32 + 1, x - left, y)
}

/// [`noise`] bent into a ring. From side to side it comes back to where it began every
/// `around`, a whole number of at least 1, so a place that goes once round a ring can take
/// `x` from 0 to `around` and find no seam where the two ends meet. Up and down it repeats
/// as `noise` does.
fn noise_round(x: f32, y: f32, around: i32) -> f32 {
    let left = x.floor();
    let column = (left as i32).rem_euclid(around);
    let next = if column + 1 == around { 0 } else { column + 1 };
    noise_between(column, next, x - left, y)
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::analysis::{BANDS, WAVE_LEN};

    /// A sound with something going on in every part of it.
    pub fn busy_sound() -> Analysis {
        let wave = |shift: f32| {
            (0..WAVE_LEN)
                .map(|n| (n as f32 * 0.05 + shift).sin() * 0.8)
                .collect()
        };
        Analysis {
            left: wave(0.0),
            right: wave(1.0),
            bands: (0..BANDS)
                .map(|band| 0.2 + 0.7 * (band as f32 * 0.3).sin().abs())
                .collect(),
            peaks: vec![0.95; BANDS],
            bass: 0.8,
            mid: 0.5,
            treble: 0.4,
            intensity: 0.9,
            hardness: 0.7,
            beat: 1.0,
            beats: 3,
        }
    }

    /// Draw `frames` pictures of `effect` to a busy sound and return the last.
    pub fn run(effect: &mut dyn Effect, width: usize, height: usize, frames: usize) -> Canvas {
        let sound = busy_sound();
        let mut canvas = Canvas::new(width, height);
        for _ in 0..frames {
            let scene = Scene {
                dt: 1.0 / 60.0,
                sound: &sound,
                pixel_aspect: 0.75,
            };
            effect.draw(&mut canvas, &scene);
        }
        canvas
    }

    /// Total light in a picture.
    pub fn light(canvas: &Canvas) -> f32 {
        canvas.pixels().iter().flatten().sum()
    }

    #[test]
    fn every_effect_has_its_own_name_and_draws_something() {
        let mut effects = all();
        let names: Vec<&str> = effects.iter().map(|effect| effect.name()).collect();
        for (index, name) in names.iter().enumerate() {
            assert!(
                !names[..index].contains(name),
                "two effects are called {name}"
            );
        }
        for effect in &mut effects {
            let canvas = run(effect.as_mut(), 120, 60, 30);
            assert!(
                light(&canvas) > 10.0,
                "{} left the picture dark",
                effect.name()
            );
            let finite = canvas
                .pixels()
                .iter()
                .flatten()
                .all(|part| part.is_finite());
            assert!(
                finite,
                "{} drew something that is not a number",
                effect.name()
            );
        }
    }

    #[test]
    fn every_effect_copes_with_any_size_of_picture() {
        for effect in &mut all() {
            for (width, height) in [(1, 1), (2, 3), (7, 200), (300, 2), (0, 0)] {
                run(effect.as_mut(), width, height, 3);
            }
            // The size changes under an effect when the terminal is resized.
            let sound = busy_sound();
            for (width, height) in [(80, 40), (20, 90), (160, 30)] {
                let scene = Scene {
                    dt: 1.0 / 60.0,
                    sound: &sound,
                    pixel_aspect: 0.75,
                };
                effect.draw(&mut Canvas::new(width, height), &scene);
            }
        }
    }

    #[test]
    fn silence_does_not_break_an_effect() {
        let silence = Analysis {
            left: vec![0.0; WAVE_LEN],
            right: vec![0.0; WAVE_LEN],
            bands: vec![0.0; BANDS],
            peaks: vec![0.0; BANDS],
            bass: 0.0,
            mid: 0.0,
            treble: 0.0,
            intensity: 0.0,
            hardness: 0.0,
            beat: 0.0,
            beats: 0,
        };
        for effect in &mut all() {
            let mut canvas = Canvas::new(64, 32);
            for _ in 0..10 {
                let scene = Scene {
                    dt: 1.0 / 60.0,
                    sound: &silence,
                    pixel_aspect: 0.75,
                };
                effect.draw(&mut canvas, &scene);
            }
            let finite = canvas
                .pixels()
                .iter()
                .flatten()
                .all(|part| part.is_finite());
            assert!(finite, "{} broke in silence", effect.name());
        }
    }

    /// Not a check but a measurement, for when an effect is written or changed. Run it with
    /// `cargo test --release how_long -- --ignored --nocapture`. The size is that of a
    /// full-screen terminal drawn with sextants.
    #[test]
    #[ignore]
    fn how_long_each_effect_takes_to_draw() {
        let sound = busy_sound();
        for effect in &mut all() {
            let mut canvas = Canvas::new(380, 150);
            let started = std::time::Instant::now();
            for _ in 0..300 {
                let scene = Scene {
                    dt: 1.0 / 60.0,
                    sound: &sound,
                    pixel_aspect: 0.75,
                };
                effect.draw(&mut canvas, &scene);
            }
            let each = started.elapsed().as_secs_f64() * 1000.0 / 300.0;
            println!("{:8} {each:.2} ms a picture", effect.name());
        }
    }

    #[test]
    fn random_numbers_cover_their_range_evenly() {
        let mut random = Random::new();
        let rolls: Vec<f32> = (0..10_000).map(|_| random.roll()).collect();
        assert!(rolls.iter().all(|roll| (0.0..1.0).contains(roll)));
        let mean = rolls.iter().sum::<f32>() / rolls.len() as f32;
        assert!((mean - 0.5).abs() < 0.02, "the mean is {mean}");
        for tenth in 0..10 {
            let (low, high) = (tenth as f32 / 10.0, (tenth + 1) as f32 / 10.0);
            let count = rolls
                .iter()
                .filter(|&&roll| roll >= low && roll < high)
                .count();
            assert!((850..1150).contains(&count), "{count} from {low} to {high}");
        }
        let between = random.between(3.0, 5.0);
        assert!((3.0..5.0).contains(&between));
    }

    #[test]
    fn noise_is_smooth_and_varied_and_repeats_at_its_period() {
        let period = NOISE_PERIOD as f32;
        let (mut low, mut high) = (1.0f32, 0.0f32);
        for step in 0..4000 {
            let (x, y) = (step as f32 * 0.37, step as f32 * 0.11);
            let here = noise(x, y);
            assert!((0.0..=1.0).contains(&here));
            (low, high) = (low.min(here), high.max(here));
            // A small step moves it a little.
            assert!((noise(x + 0.01, y) - here).abs() < 0.03);
            assert!((noise(x, y + 0.01) - here).abs() < 0.03);
            assert!((noise(x + period, y) - here).abs() < 1e-3);
            assert!((noise(x, y - period) - here).abs() < 1e-3);
        }
        assert!(low < 0.1 && high > 0.9, "it stays between {low} and {high}");
        // It carries on through zero without a seam.
        assert!((noise(-0.001, 5.5) - noise(0.001, 5.5)).abs() < 0.01);
    }

    #[test]
    fn noise_bent_into_a_ring_has_no_seam() {
        for around in [1, 2, 7, 48] {
            let ring = around as f32;
            let (mut low, mut high) = (1.0f32, 0.0f32);
            for step in 0..4000 {
                let (x, y) = (step as f32 * 0.37 % ring, step as f32 * 0.11);
                let here = noise_round(x, y, around);
                assert!((0.0..=1.0).contains(&here));
                (low, high) = (low.min(here), high.max(here));
                // Once round the ring it is the same again, whichever way round.
                assert!((noise_round(x + ring, y, around) - here).abs() < 1e-3);
                assert!((noise_round(x - ring, y, around) - here).abs() < 1e-3);
                assert!((noise_round(x + 3.0 * ring, y, around) - here).abs() < 1e-3);
                // A small step moves it a little, where the ends meet as anywhere else.
                assert!((noise_round(x + 0.01, y, around) - here).abs() < 0.03);
                assert!((noise_round(x, y + 0.01, around) - here).abs() < 0.03);
            }
            assert!(
                low < 0.1 && high > 0.9,
                "a ring of {around} stays between {low} and {high}"
            );
            let join = noise_round(ring - 0.001, 5.5, around) - noise_round(0.001, 5.5, around);
            assert!(join.abs() < 0.01, "a seam of {join} in a ring of {around}");
            let join = noise_round(-0.001, 5.5, around) - noise_round(0.001, 5.5, around);
            assert!(join.abs() < 0.01, "a seam of {join} in a ring of {around}");
        }
        // On a ring of two there are two numbers, and they are not the same one.
        assert!((noise_round(0.0, 3.0, 2) - noise_round(1.0, 3.0, 2)).abs() > 0.01);
        // A ring as long as the noise takes to repeat is the noise itself.
        for step in 0..500 {
            let (x, y) = (step as f32 * 0.73 - 100.0, step as f32 * 0.19);
            assert_eq!(noise_round(x, y, NOISE_PERIOD), noise(x, y));
        }
    }
}
